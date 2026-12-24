//! Use cases. Authorization and state changes are decided in MySQL transactions.

mod admin;
mod error;
mod links;
mod management;
mod reports;
mod sessions;
mod tokens;
mod uploads;
mod viewing;

pub use admin::{
    Admin, AdminIdentity, AdminSession, HoldRequest, HoldView, MediaItem, MediaReview, Page,
    ReportItem, ReportResolution, SecurityEvent,
};
pub use error::AppError;
pub use links::{LinkChange, LinkView, NewLink};
pub use management::MediaView;
pub use reports::NewReport;
pub use sessions::Anonymous;
pub use tokens::{TokenKey, client_subject};
pub use uploads::{InitUpload, StartedUpload, UploadStatus};
pub use viewing::{StreamEnded, ViewState, ViewStream, ViewingSettings};

use securelink_common::Secret;
use securelink_domain::upload::UploadLimits;
use securelink_infrastructure::{
    Dependencies, MySqlPool,
    rate_limit::{self, RateLimit},
    storage::ObjectStore,
    turnstile::Turnstile,
};
use std::sync::Arc;
use tokio::sync::{Semaphore, watch};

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
    pub viewing: ViewingSettings,
    pub reports_per_session_per_hour: u32,
}

pub struct Application {
    dependencies: Arc<Dependencies>,
    store: ObjectStore,
    turnstile: Turnstile,
    streams: Arc<viewing::StreamSlots>,
    proof: watch::Receiver<viewing::Proof>,
    opening: Semaphore,
    tokens: TokenKey,
    pub settings: Settings,
}

impl Application {
    /// Must be called inside a Tokio runtime.
    pub fn new(
        dependencies: Arc<Dependencies>,
        store: ObjectStore,
        turnstile: Turnstile,
        tokens: TokenKey,
        settings: Settings,
    ) -> Self {
        let streams = Arc::default();
        let proof = viewing::watch_sessions(
            dependencies.mysql().clone(),
            &streams,
            settings.viewing.recheck,
        );
        Self {
            dependencies,
            store,
            turnstile,
            tokens,
            settings,
            streams,
            proof,
            opening: Semaphore::new(viewing::PARALLEL_OPENINGS),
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
