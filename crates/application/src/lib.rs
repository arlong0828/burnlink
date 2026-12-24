//! Use cases. Authorization and state changes are decided in MySQL transactions.

mod error;
mod management;
mod sessions;
mod tokens;
mod uploads;

pub use error::AppError;
pub use management::MediaView;
pub use sessions::Anonymous;
pub use tokens::{TokenKey, client_subject};
pub use uploads::{InitUpload, StartedUpload, UploadStatus};

use securelink_common::Secret;
use securelink_domain::upload::UploadLimits;
use securelink_infrastructure::{
    Dependencies, MySqlPool,
    rate_limit::{self, RateLimit},
    storage::ObjectStore,
    turnstile::Turnstile,
};
use std::sync::Arc;

pub struct Settings {
    /// Kill switch for new uploads. Everything else keeps working.
    pub upload_enabled: bool,
    pub upload_invite: Secret,
    pub upload_limits: UploadLimits,
    pub daily_upload_limit: u32,
    pub storage_limit_bytes: u64,
    pub queue_limit: u32,
    pub presign_seconds: u32,
    pub upload_session_seconds: u32,
    pub anonymous_session_seconds: u32,
    pub management_session_seconds: u32,
    pub upload_init_per_minute: u32,
    pub token_attempts_per_minute: u32,
}

pub struct Application {
    dependencies: Arc<Dependencies>,
    store: ObjectStore,
    turnstile: Turnstile,
    tokens: TokenKey,
    pub settings: Settings,
}

impl Application {
    pub fn new(
        dependencies: Arc<Dependencies>,
        store: ObjectStore,
        turnstile: Turnstile,
        tokens: TokenKey,
        settings: Settings,
    ) -> Self {
        Self {
            dependencies,
            store,
            turnstile,
            tokens,
            settings,
        }
    }

    pub async fn ready(&self) -> bool {
        self.dependencies.ready().await
    }

    fn pool(&self) -> &MySqlPool {
        self.dependencies.mysql()
    }

    /// Redis failures refuse the request instead of skipping the limit.
    async fn limit(&self, scope: &str, subject: &str, limit: u32) -> Result<(), AppError> {
        match rate_limit::hit(self.dependencies.redis(), scope, subject, limit, 60).await {
            Ok(RateLimit::Allowed) => Ok(()),
            Ok(RateLimit::Limited(seconds)) => Err(AppError::RateLimited(seconds)),
            Err(_) => {
                tracing::error!(event = "rate_limit_unavailable");
                Err(AppError::Unavailable)
            }
        }
    }
}
