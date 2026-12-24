use crate::AppState;
use ipnet::IpNet;
use securelink_application::{Application, Settings, TokenKey};
use securelink_common::{
    ConfigError, Secret, bounded_from_env, flag_from_env, read_env, required_env,
};
use securelink_domain::upload::UploadLimits;
use securelink_infrastructure::{
    Dependencies,
    storage::{ObjectStore, StorageConfig},
    turnstile::{Turnstile, is_testing_secret},
};
use std::sync::Arc;

pub fn state_from_env() -> Result<AppState, Box<dyn std::error::Error>> {
    let development = match required_env("APP_ENV")?.as_str() {
        "development" => true,
        "closed-test" | "production" => false,
        _ => {
            return Err(
                ConfigError::new("APP_ENV must be development, closed-test or production").into(),
            );
        }
    };
    // Refused until content policy checks and report handling exist.
    if flag_from_env("PUBLIC_UPLOAD_ENABLED")? {
        return Err(ConfigError::new(
            "PUBLIC_UPLOAD_ENABLED is not supported before content moderation is implemented",
        )
        .into());
    }
    let turnstile_secret = Secret::from_env("TURNSTILE_SECRET")?;
    if is_testing_secret(turnstile_secret.expose()) && !development {
        return Err(
            ConfigError::new("Turnstile testing keys are only allowed in development").into(),
        );
    }
    let public_origin = required_env("PUBLIC_BASE_URL")?;
    if public_origin.ends_with('/') || !(development || public_origin.starts_with("https://")) {
        return Err(ConfigError::new(
            "PUBLIC_BASE_URL must be an HTTPS origin without a trailing slash",
        )
        .into());
    }
    let endpoint = required_env("S3_ENDPOINT")?;
    let public_endpoint = read_env("S3_PUBLIC_ENDPOINT")?
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| endpoint.clone());
    let store = ObjectStore::new(&StorageConfig {
        endpoint: &endpoint,
        public_endpoint: &public_endpoint,
        region: &required_env("S3_REGION")?,
        path_style: flag_from_env("S3_FORCE_PATH_STYLE")?,
        access_key: &required_env("S3_ACCESS_KEY_ID")?,
        secret_key: Secret::from_env("S3_SECRET_ACCESS_KEY")?.expose(),
        quarantine_bucket: &required_env("S3_QUARANTINE_BUCKET")?,
        private_bucket: &required_env("S3_PRIVATE_BUCKET")?,
    })?;
    let list = |value: String| -> Vec<String> {
        value
            .split(',')
            .map(|item| item.trim().to_owned())
            .filter(|item| !item.is_empty())
            .collect()
    };
    let trusted_proxies = list(read_env("TRUSTED_PROXY_CIDRS")?.unwrap_or_default())
        .iter()
        .map(|item| item.parse::<IpNet>())
        .collect::<Result<_, _>>()
        .map_err(|_| ConfigError::new("TRUSTED_PROXY_CIDRS must be a list of CIDR networks"))?;
    let retention = bounded_from_env("MEDIA_MAX_RETENTION_SECONDS", 604_800, 60..=604_800)?;
    let presign_seconds = bounded_from_env("UPLOAD_PRESIGN_SECONDS", 300, 30..=900)?;
    let settings = Settings {
        upload_enabled: flag_from_env("UPLOAD_ENABLED")?,
        upload_invite: Secret::from_env("UPLOAD_INVITE")?,
        upload_limits: UploadLimits {
            image_max_bytes: bounded_from_env("IMAGE_MAX_BYTES", 20_000_000, 1..=20_000_000)?,
            video_max_bytes: bounded_from_env("VIDEO_MAX_BYTES", 100_000_000, 1..=100_000_000)?,
            max_retention_seconds: retention,
        },
        daily_upload_limit: bounded_from_env("ANONYMOUS_DAILY_UPLOAD_LIMIT", 10, 1..=10_000)?,
        storage_limit_bytes: required_env("GLOBAL_STORAGE_LIMIT_BYTES")?
            .parse()
            .map_err(|_| ConfigError::new("GLOBAL_STORAGE_LIMIT_BYTES must be a number"))?,
        queue_limit: bounded_from_env("GLOBAL_WORKER_QUEUE_LIMIT", 100, 1..=100_000)?,
        presign_seconds,
        // Cleanup waits for this, so upload URLs must not outlive it.
        upload_session_seconds: bounded_from_env(
            "UPLOAD_SESSION_SECONDS",
            900,
            presign_seconds..=3600,
        )?,
        anonymous_session_seconds: bounded_from_env(
            "ANONYMOUS_SESSION_SECONDS",
            86_400,
            3600..=604_800,
        )?,
        management_session_seconds: bounded_from_env(
            "MANAGEMENT_SESSION_SECONDS",
            1800,
            60..=3600,
        )?,
        upload_init_per_minute: bounded_from_env("UPLOAD_INIT_PER_IP_PER_MINUTE", 5, 1..=1000)?,
        token_attempts_per_minute: bounded_from_env(
            "TOKEN_ATTEMPTS_PER_IP_PER_MINUTE",
            10,
            1..=1000,
        )?,
    };
    let dependencies = Dependencies::new(
        Secret::from_env("DATABASE_URL")?.expose(),
        Secret::from_env("REDIS_URL")?.expose(),
        bounded_from_env("DB_POOL_MAX_CONNECTIONS", 20, 1..=200)?,
    )?;
    Ok(AppState {
        application: Application::new(
            Arc::new(dependencies),
            store,
            Turnstile::new(
                turnstile_secret.expose().to_owned(),
                list(required_env("TURNSTILE_ALLOWED_HOSTNAMES")?),
                required_env("TURNSTILE_EXPECTED_ACTION")?,
            )?,
            TokenKey::from_secret("TOKEN_HASH_KEY", &Secret::from_env("TOKEN_HASH_KEY")?)?,
            settings,
        ),
        client_key: TokenKey::from_secret("IP_HASH_KEY", &Secret::from_env("IP_HASH_KEY")?)?,
        public_origin,
        trusted_proxies,
        turnstile_site_key: required_env("TURNSTILE_SITE_KEY")?,
    })
}
