pub mod audit;
pub mod http;
pub mod jobs;
pub mod links;
pub mod media;
pub mod moderation;
pub mod oidc;
pub mod password;
pub mod processing;
pub mod rate_limit;
pub mod scanner;
mod shutdown;
pub mod storage;
pub mod turnstile;

pub use shutdown::shutdown_signal;
pub use sqlx::MySqlPool;

use sqlx::{ConnectOptions, mysql::MySqlPoolOptions};
use std::{str::FromStr, time::Duration};

/// Upper bound for one readiness check, including waiting for a probe slot.
const READY_TIMEOUT: Duration = Duration::from_secs(2);

pub struct Dependencies {
    mysql: MySqlPool,
    redis: redis::aio::ConnectionManager,
    probes: tokio::sync::Semaphore,
}

/// Names the component, never the configured value.
#[derive(Debug)]
pub struct DependencyError(pub &'static str);

impl std::fmt::Display for DependencyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Dependency is invalid or unavailable: {}", self.0)
    }
}
impl std::error::Error for DependencyError {}

/// Creates a lazy pool; the server is contacted on first use, not here.
pub fn mysql_pool(database_url: &str, max_connections: u32) -> Result<MySqlPool, DependencyError> {
    let options = sqlx::mysql::MySqlConnectOptions::from_str(database_url)
        .map_err(|_| DependencyError("mysql"))?
        .disable_statement_logging();
    Ok(MySqlPoolOptions::new()
        .max_connections(max_connections)
        .acquire_timeout(Duration::from_secs(2))
        .after_connect(|connection, _| {
            Box::pin(async move {
                // READ COMMITTED avoids gap locks between SKIP LOCKED job claimers.
                sqlx::query(
                    "SET SESSION time_zone = '+00:00', SESSION transaction_isolation = 'READ-COMMITTED'",
                )
                .execute(connection)
                .await?;
                Ok(())
            })
        })
        .connect_lazy_with(options))
}

impl Dependencies {
    /// Only validates configuration, so the process can start and report not-ready
    /// while a dependency is down, then recover without a restart.
    /// Must be called inside a Tokio runtime.
    pub fn new(
        database_url: &str,
        redis_url: &str,
        max_connections: u32,
    ) -> Result<Self, DependencyError> {
        http::install_tls_provider();
        let mysql = mysql_pool(database_url, max_connections)?;
        let config = redis::aio::ConnectionManagerConfig::new()
            .set_connection_timeout(Some(Duration::from_secs(1)))
            .set_response_timeout(Some(Duration::from_secs(1)))
            .set_number_of_retries(1)
            .set_max_delay(Duration::from_millis(200));
        let redis = redis::Client::open(redis_url)
            .and_then(|client| client.get_connection_manager_lazy(config))
            .map_err(|_| DependencyError("redis"))?;
        Ok(Self {
            mysql,
            redis,
            probes: tokio::sync::Semaphore::new(2),
        })
    }

    pub fn mysql(&self) -> &MySqlPool {
        &self.mysql
    }

    pub fn redis(&self) -> &redis::aio::ConnectionManager {
        &self.redis
    }

    pub async fn ready(&self) -> bool {
        tokio::time::timeout(READY_TIMEOUT, async {
            let Ok(_permit) = self.probes.acquire().await else {
                return false;
            };
            let (mysql, redis) = tokio::join!(self.mysql_ready(), self.redis_ready());
            mysql && redis
        })
        .await
        .unwrap_or(false)
    }

    async fn mysql_ready(&self) -> bool {
        sqlx::query("SELECT 1").execute(&self.mysql).await.is_ok()
    }

    async fn redis_ready(&self) -> bool {
        let mut connection = self.redis.clone();
        matches!(
            redis::cmd("PING").query_async::<String>(&mut connection).await,
            Ok(value) if value == "PONG"
        )
    }
}

pub async fn migrate(
    pool: &MySqlPool,
    directory: &std::path::Path,
) -> Result<(), sqlx::migrate::MigrateError> {
    sqlx::migrate::Migrator::new(directory)
        .await?
        .run(pool)
        .await
}
