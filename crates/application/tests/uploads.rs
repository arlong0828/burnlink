//! Upload lifecycle against real MySQL, Redis and S3-compatible storage, and Cloudflare's
//! Turnstile testing keys (needs internet access). Run `scripts/test-integration.ps1`.

use futures_util::future::join_all;
use securelink_application::{
    Anonymous, AppError, Application, InitUpload, Settings, StartedUpload, TokenKey, UploadStatus,
    ViewingSettings,
};
use securelink_common::Secret;
use securelink_domain::upload::UploadLimits;
use securelink_infrastructure::{
    Dependencies, MySqlPool,
    jobs::{JobKind, JobQueue},
    media, migrate, mysql_pool,
    password::PasswordHasher,
    rate_limit::claim_once,
    storage::{ObjectStore, StorageConfig, StorageError},
    turnstile::Turnstile,
};
use sqlx::AssertSqlSafe;
use std::{path::Path, sync::Arc, time::Duration};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const ALWAYS_PASSES: &str = "1x0000000000000000000000000000000AA";
const ALWAYS_FAILS: &str = "2x0000000000000000000000000000000AA";
const INVITE: &str = "test-invite";
const BODY: &str = "hello";

fn secret(value: &str) -> Result<Secret, securelink_common::ConfigError> {
    Secret::from_sources("TEST", Some(value), None)
}

fn store(endpoint: &str) -> Result<ObjectStore, Box<dyn std::error::Error>> {
    Ok(ObjectStore::new(&StorageConfig {
        endpoint,
        public_endpoint: endpoint,
        region: "us-east-1",
        path_style: true,
        access_key: &std::env::var("TEST_S3_ACCESS_KEY")?,
        secret_key: &std::env::var("TEST_S3_SECRET_KEY")?,
        quarantine_bucket: "securelink-quarantine",
        private_bucket: "securelink-private",
    })?)
}

struct Fixture {
    app: Application,
    store: ObjectStore,
    pool: MySqlPool,
    admin: MySqlPool,
    name: String,
    client: [u8; 32],
}

impl Fixture {
    async fn new(change: impl FnOnce(&mut Settings)) -> Result<Self, Box<dyn std::error::Error>> {
        Self::with_turnstile(ALWAYS_PASSES, change).await
    }

    async fn with_turnstile(
        turnstile: &str,
        change: impl FnOnce(&mut Settings),
    ) -> Result<Self, Box<dyn std::error::Error>> {
        // Shown by the test runner for failed tests only.
        let _ = tracing_subscriber::fmt().with_test_writer().try_init();
        let server = std::env::var("TEST_MYSQL_SERVER_URL")?;
        let endpoint = std::env::var("TEST_S3_ENDPOINT")?;
        let admin = mysql_pool(&server, 1)?;
        let name = format!("securelink_test_{}", Uuid::new_v4().simple());
        sqlx::query(AssertSqlSafe(format!("CREATE DATABASE {name}")))
            .execute(&admin)
            .await?;
        let url = format!("{server}/{name}");
        let pool = mysql_pool(&url, 5)?;
        migrate(
            &pool,
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../migrations"),
        )
        .await?;
        let mut settings = Settings {
            upload_enabled: true,
            upload_invite: secret(INVITE)?,
            upload_limits: UploadLimits {
                image_max_bytes: 100,
                video_max_bytes: 100,
                max_retention_seconds: 3600,
            },
            daily_upload_limit: 100,
            storage_limit_bytes: 1_000,
            queue_limit: 100,
            presign_seconds: 300,
            upload_session_seconds: 900,
            anonymous_session_seconds: 3600,
            management_session_seconds: 600,
            upload_init_per_minute: 1_000,
            token_attempts_per_minute: 5,
            viewing: ViewingSettings {
                passwords: PasswordHasher::new(64, 1, 1, 1)?,
                session_seconds: 60,
                password_grant_seconds: 60,
                password_attempts_per_minute: 5,
                requests_per_minute: 1_000,
                max_streams: 10,
                max_streams_per_session: 2,
                range_max_bytes: 1_048_576,
                chunk_bytes: 65_536,
                recheck: Duration::from_millis(250),
                idle_timeout: Duration::from_secs(5),
            },
            reports_per_session_per_hour: 5,
        };
        change(&mut settings);
        let mut client = [0; 32];
        client[..16].copy_from_slice(Uuid::new_v4().as_bytes());
        Ok(Self {
            app: Application::new(
                Arc::new(Dependencies::new(
                    &url,
                    &std::env::var("TEST_REDIS_URL")?,
                    20,
                )?),
                store(&endpoint)?,
                Turnstile::new(turnstile.into(), vec![], "upload".into())?,
                TokenKey::from_secret("TEST", &secret(&"a".repeat(64))?)?,
                settings,
            ),
            store: store(&endpoint)?,
            pool,
            admin,
            name,
            client,
        })
    }

    async fn drop(self) -> TestResult {
        self.pool.close().await;
        sqlx::query(AssertSqlSafe(format!("DROP DATABASE {}", self.name)))
            .execute(&self.admin)
            .await?;
        Ok(())
    }

    async fn visitor(&self) -> Result<Anonymous, AppError> {
        let token = self
            .app
            .create_anonymous_session(&Uuid::new_v4().to_string())
            .await?;
        self.app.anonymous_session(&token).await
    }

    async fn init(
        &self,
        visitor: Anonymous,
        change: impl FnOnce(&mut InitUpload<'_>),
    ) -> Result<StartedUpload, AppError> {
        let key = Uuid::new_v4().to_string();
        let mut input = InitUpload {
            mime: "image/png",
            extension: "png",
            bytes: BODY.len() as u64,
            expires_in_seconds: 600,
            challenge: "XXXX.DUMMY.TOKEN.XXXX",
            invite: INVITE,
            idempotency_key: &key,
        };
        change(&mut input);
        self.app.init_upload(visitor, &self.client, &input).await
    }

    async fn sql(&self, statement: &'static str) -> Result<(), sqlx::Error> {
        sqlx::query(statement).execute(&self.pool).await.map(|_| ())
    }

    async fn number(&self, query: &'static str) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar(query).fetch_one(&self.pool).await
    }

    async fn text(&self, query: &'static str) -> Result<String, sqlx::Error> {
        sqlx::query_scalar(query).fetch_one(&self.pool).await
    }
}

async fn put(url: &str, mime: &str, body: &'static str) -> Result<u16, reqwest::Error> {
    Ok(reqwest::Client::new()
        .put(url)
        .header("content-type", mime)
        .header("if-none-match", "*")
        .body(body)
        .send()
        .await?
        .status()
        .as_u16())
}

const MEDIA_ID: &str = "SELECT CAST(MAX(id) AS SIGNED) FROM media_files";
const PROCESS_JOBS: &str = "SELECT COUNT(*) FROM media_jobs WHERE kind = 'process'";

#[tokio::test]
#[ignore = "requires test servers"]
async fn upload_is_sealed_managed_and_deleted() -> TestResult {
    let f = Fixture::new(|_| {}).await?;
    let visitor = f.visitor().await?;
    let upload = f.init(visitor, |_| {}).await?;
    let status = async || f.app.upload_status(visitor, upload.upload_id).await;
    assert_eq!(status().await?, UploadStatus::AwaitingUpload);

    // Completing too early fails without spoiling the upload.
    assert_eq!(
        f.app.complete_upload(visitor, upload.upload_id).await,
        Err(AppError::Conflict("upload_incomplete"))
    );
    // The URL accepts only the reserved size and type, once.
    assert_eq!(put(&upload.put_url, "image/png", "too long").await?, 403);
    assert_eq!(put(&upload.put_url, "text/html", BODY).await?, 403);
    assert_eq!(put(&upload.put_url, "image/png", BODY).await?, 200);
    assert_eq!(put(&upload.put_url, "image/png", "other").await?, 412);

    // Parallel completions queue exactly one job.
    let results = join_all((0..5).map(|_| f.app.complete_upload(visitor, upload.upload_id))).await;
    assert!(results.contains(&Ok(UploadStatus::Processing)));
    assert!(results.iter().all(|result| matches!(
        result,
        Ok(UploadStatus::Processing) | Err(AppError::Conflict("request_in_progress"))
    )));
    assert_eq!(
        f.app.complete_upload(visitor, upload.upload_id).await,
        Ok(UploadStatus::Processing)
    );
    assert_eq!(f.number(PROCESS_JOBS).await?, 1);
    let snapshot = f.text("SELECT snapshot_key FROM upload_sessions").await?;
    assert_eq!(f.store.head_quarantine(&snapshot).await?.bytes, 5);

    // Only hashes are stored.
    assert!(
        !f.text("SELECT HEX(token_hash) FROM management_tokens")
            .await?
            .is_empty()
    );
    let (session, view) = f
        .app
        .create_management_session("manager", &upload.management_credential)
        .await?;
    assert_eq!((view.media_id, view.bytes), (upload.media_id, 5));
    assert_eq!(view.status, "processing");

    let id = upload.media_id;
    assert_eq!(
        f.app.delete_media(&session, id, view.version + 1).await,
        Err(AppError::StaleVersion)
    );
    f.app.delete_media(&session, id, view.version).await?;
    // Access ends at once, for the session and the credential.
    assert_eq!(
        f.app.managed_media(&session, id).await.err(),
        Some(AppError::Unauthenticated)
    );
    assert_eq!(
        f.app
            .create_management_session("manager", &upload.management_credential)
            .await
            .err(),
        Some(AppError::Unauthenticated)
    );
    assert_eq!(status().await?, UploadStatus::Cancelled);

    // Deletion waits while the upload URL could still create the object again.
    assert_eq!(media::enqueue_deletions(&f.pool, 10).await?, 0);
    f.sql("UPDATE upload_sessions SET expires_at = NOW(6)")
        .await?;
    assert_eq!(media::enqueue_deletions(&f.pool, 10).await?, 1);
    assert_eq!(media::enqueue_deletions(&f.pool, 10).await?, 0);

    // A storage outage must not lose the deletion.
    let media_id = u64::try_from(f.number(MEDIA_ID).await?)?;
    let broken = store("http://127.0.0.1:1")?;
    assert!(
        media::delete_objects(&f.pool, &broken, media_id)
            .await
            .is_err()
    );
    let state = "SELECT CAST(deletion_status AS CHAR) FROM media_files";
    assert_eq!(f.text(state).await?, "deleting");
    for _ in 0..2 {
        assert!(matches!(
            media::delete_objects(&f.pool, &f.store, media_id).await,
            Ok(true)
        ));
    }
    assert_eq!(f.text(state).await?, "deleted");
    for key in [
        snapshot,
        f.text("SELECT quarantine_key FROM upload_sessions").await?,
    ] {
        assert!(matches!(
            f.store.head_quarantine(&key).await,
            Err(StorageError::NotFound)
        ));
    }
    assert_eq!(
        f.number("SELECT COUNT(*) FROM deletion_tombstones").await?,
        1
    );
    assert_eq!(
        f.text("SELECT CAST(status AS CHAR) FROM quota_reservations")
            .await?,
        "released"
    );
    f.drop().await
}

#[tokio::test]
#[ignore = "requires test servers"]
async fn invalid_requests_reserve_nothing() -> TestResult {
    let f = Fixture::new(|_| {}).await?;
    let visitor = f.visitor().await?;
    let check = async |change: fn(&mut InitUpload<'_>), expected| {
        assert_eq!(f.init(visitor, change).await.err(), Some(expected));
    };
    check(
        |i| i.invite = "wrong",
        AppError::Forbidden("invalid_invite"),
    )
    .await;
    check(|i| i.mime = "image/svg+xml", AppError::UnsupportedType).await;
    check(|i| i.extension = "exe", AppError::UnsupportedType).await;
    check(|i| i.bytes = 101, AppError::TooLarge).await;
    check(|i| i.bytes = 0, AppError::Invalid("empty_file")).await;
    check(
        |i| i.expires_in_seconds = 3601,
        AppError::Invalid("invalid_expiry"),
    )
    .await;
    check(
        |i| i.idempotency_key = "short",
        AppError::Invalid("invalid_idempotency_key"),
    )
    .await;
    check(
        |i| i.challenge = "",
        AppError::Forbidden("challenge_failed"),
    )
    .await;
    assert_eq!(f.number("SELECT COUNT(*) FROM media_files").await?, 0);
    f.drop().await?;

    let f = Fixture::with_turnstile(ALWAYS_FAILS, |_| {}).await?;
    let visitor = f.visitor().await?;
    assert_eq!(
        f.init(visitor, |_| {}).await.err(),
        Some(AppError::Forbidden("challenge_failed"))
    );
    f.drop().await?;

    let f = Fixture::new(|settings| settings.upload_enabled = false).await?;
    let visitor = f.visitor().await?;
    assert_eq!(
        f.init(visitor, |_| {}).await.err(),
        Some(AppError::UploadsDisabled)
    );
    f.drop().await
}

#[tokio::test]
#[ignore = "requires test servers"]
async fn parallel_uploads_cannot_exceed_quotas() -> TestResult {
    let daily: fn(&mut Settings) = |settings| settings.daily_upload_limit = 3;
    let storage: fn(&mut Settings) = |settings| settings.storage_limit_bytes = 3 * 5 + 4;
    for (change, expected) in [
        (daily, AppError::RateLimited(3600)),
        (storage, AppError::UploadsDisabled),
    ] {
        let f = Fixture::new(change).await?;
        // Fresh sessions from the same address share the address limit.
        let visitors = join_all((0..8).map(|_| f.visitor())).await;
        let results = join_all(
            visitors
                .into_iter()
                .map(async |visitor| f.init(visitor?, |_| {}).await),
        )
        .await;
        assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 3);
        assert!(
            results
                .iter()
                .filter_map(|r| r.as_ref().err())
                .all(|e| *e == expected)
        );
        assert_eq!(
            f.number("SELECT COUNT(*) FROM quota_reservations").await?,
            3
        );
        f.drop().await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires test servers"]
async fn retried_init_returns_the_same_upload_with_a_new_credential() -> TestResult {
    let f = Fixture::new(|_| {}).await?;
    let visitor = f.visitor().await?;
    let key = "retry-key-0123456789";
    let first = f.init(visitor, |i| i.idempotency_key = key).await?;
    let second = f.init(visitor, |i| i.idempotency_key = key).await?;
    assert_eq!(first.upload_id, second.upload_id);
    assert_eq!(f.number("SELECT COUNT(*) FROM media_files").await?, 1);
    let manage =
        async |credential: &str| f.app.create_management_session("m", credential).await.err();
    assert_eq!(
        manage(&first.management_credential).await,
        Some(AppError::Unauthenticated)
    );
    assert_eq!(manage(&second.management_credential).await, None);

    let changed = f
        .init(visitor, |i| {
            i.idempotency_key = key;
            i.bytes = 6;
        })
        .await;
    assert_eq!(
        changed.err(),
        Some(AppError::Conflict("idempotency_mismatch"))
    );
    // The key belongs to one session; another visitor starts an own upload.
    let other = f.visitor().await?;
    let separate = f.init(other, |i| i.idempotency_key = key).await?;
    assert_ne!(separate.upload_id, first.upload_id);

    assert_eq!(put(&second.put_url, "image/png", BODY).await?, 200);
    f.app.complete_upload(visitor, second.upload_id).await?;
    let late = f.init(visitor, |i| i.idempotency_key = key).await;
    assert_eq!(late.err(), Some(AppError::Conflict("upload_already_used")));
    f.drop().await
}

#[tokio::test]
#[ignore = "requires test servers"]
async fn capabilities_never_reach_other_media() -> TestResult {
    let f = Fixture::new(|_| {}).await?;
    let (alice, bob) = (f.visitor().await?, f.visitor().await?);
    let (a, b) = (f.init(alice, |_| {}).await?, f.init(bob, |_| {}).await?);
    assert_eq!(
        f.app.upload_status(bob, a.upload_id).await,
        Err(AppError::NotFound)
    );
    assert_eq!(
        f.app.complete_upload(bob, a.upload_id).await,
        Err(AppError::NotFound)
    );
    assert_eq!(
        f.app.cancel_upload(bob, a.upload_id).await,
        Err(AppError::NotFound)
    );

    let (session, view) = f
        .app
        .create_management_session("m", &b.management_credential)
        .await?;
    assert_eq!(
        f.app.managed_media(&session, a.media_id).await.err(),
        Some(AppError::NotFound)
    );
    assert_eq!(
        f.app.delete_media(&session, a.media_id, view.version).await,
        Err(AppError::NotFound)
    );
    f.app.end_management_session(&session).await?;
    assert_eq!(
        f.app.managed_media(&session, b.media_id).await.err(),
        Some(AppError::Unauthenticated)
    );

    // Guessing credentials is limited, and the limit also covers the correct one.
    let client = Uuid::new_v4().to_string();
    for _ in 0..5 {
        let guess = f
            .app
            .create_management_session(&client, &"A".repeat(43))
            .await;
        assert_eq!(guess.err(), Some(AppError::Unauthenticated));
    }
    assert!(matches!(
        f.app
            .create_management_session(&client, &a.management_credential)
            .await,
        Err(AppError::RateLimited(1..=60))
    ));
    f.drop().await
}

#[tokio::test]
#[ignore = "requires test servers"]
async fn cancelled_and_abandoned_uploads_are_cleaned_up_unless_held() -> TestResult {
    let f = Fixture::new(|_| {}).await?;
    let visitor = f.visitor().await?;
    let cancelled = f.init(visitor, |_| {}).await?;
    assert_eq!(put(&cancelled.put_url, "image/png", BODY).await?, 200);
    f.app.cancel_upload(visitor, cancelled.upload_id).await?;
    f.app.cancel_upload(visitor, cancelled.upload_id).await?;
    assert_eq!(
        f.app.complete_upload(visitor, cancelled.upload_id).await,
        Err(AppError::Conflict("upload_cancelled"))
    );

    f.init(visitor, |_| {}).await?;
    assert_eq!(media::expire(&f.pool, 10).await?, 0);
    f.sql("UPDATE upload_sessions SET expires_at = NOW(6)")
        .await?;
    // The cancelled upload is closed as well.
    assert_eq!(media::expire(&f.pool, 10).await?, 2);
    assert_eq!(media::expire(&f.pool, 10).await?, 0);

    f.sql(
        "INSERT INTO admin_users (issuer, subject, role) VALUES ('test', 'test', 'administrator')",
    )
    .await?;
    f.sql(
        "INSERT INTO legal_holds (resource_id, media_id, case_id, authority_reference, legal_basis, scope, \
         reason, starts_at, review_at, retain_until, created_by) \
         SELECT UNHEX(REPLACE(UUID(), '-', '')), MIN(m.id), 'case', 'ref', 'basis', 'all', 'test', \
         NOW(6), '2099-01-01', '2099-01-01', MIN(a.id) FROM media_files m JOIN admin_users a",
    )
    .await?;
    // Only the media without a hold is deleted; the held one stays inaccessible.
    assert_eq!(media::enqueue_deletions(&f.pool, 10).await?, 1);
    let held = sqlx::query_scalar("SELECT media_id FROM legal_holds")
        .fetch_one(&f.pool)
        .await?;
    assert!(matches!(
        media::delete_objects(&f.pool, &f.store, held).await,
        Ok(false)
    ));
    let queue = JobQueue::new(f.pool.clone(), "test".into(), 60, 5);
    let job = queue
        .claim(JobKind::Delete)
        .await?
        .ok_or("no deletion job")?;
    assert_ne!(job.media_id, held);
    assert_eq!(
        f.app.upload_status(visitor, cancelled.upload_id).await,
        Ok(UploadStatus::Cancelled)
    );
    f.drop().await
}

#[tokio::test]
#[ignore = "requires test servers"]
async fn challenge_tokens_are_single_use() -> TestResult {
    let f = Fixture::new(|_| {}).await?;
    let url = std::env::var("TEST_REDIS_URL")?;
    let dependencies = Dependencies::new("mysql://u:p@127.0.0.1:1/x", &url, 1)?;
    let subject = Uuid::new_v4().to_string();
    let claims =
        join_all((0..10).map(|_| claim_once(dependencies.redis(), "test", &subject, 60))).await;
    assert_eq!(
        claims.into_iter().filter(|c| matches!(c, Ok(true))).count(),
        1
    );
    f.drop().await
}
