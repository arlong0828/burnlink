//! Durable job worker: recovers crashed jobs, expires media and deletes objects.
//!
//! It deliberately does not claim `process` jobs yet: no scanner or transcoder exists, and
//! claiming without processing would burn attempts or publish unchecked media.

use securelink_common::{Secret, bounded_from_env, flag_from_env, required_env};
use securelink_infrastructure::{
    MySqlPool,
    jobs::{JobError, JobKind, JobQueue},
    media::{self, DeletionError},
    mysql_pool, shutdown_signal,
    storage::{ObjectStore, StorageConfig},
};
use std::{io::Error, path::Path, path::PathBuf, time::Duration};

/// Stays below the minimum lease, so a lease cannot expire while its job still runs.
const CYCLE_TIMEOUT: Duration = Duration::from_secs(45);
const HEARTBEAT_MAX_AGE: Duration = Duration::from_secs(120);
const DELETIONS_PER_CYCLE: u32 = 4;

struct Worker {
    pool: MySqlPool,
    queue: JobQueue,
    store: ObjectStore,
    batch_size: u32,
}

impl Worker {
    fn from_env() -> Result<Self, Box<dyn std::error::Error>> {
        let pool = mysql_pool(Secret::from_env("DATABASE_URL")?.expose(), 4)?;
        let endpoint = required_env("S3_ENDPOINT")?;
        Ok(Self {
            queue: JobQueue::new(
                pool.clone(),
                uuid::Uuid::new_v4().to_string(),
                bounded_from_env("WORKER_LEASE_SECONDS", 60, 60..=3600)?,
                bounded_from_env("WORKER_MAX_ATTEMPTS", 5, 1..=20)?,
            ),
            pool,
            store: ObjectStore::new(&StorageConfig {
                endpoint: &endpoint,
                public_endpoint: &endpoint,
                region: &required_env("S3_REGION")?,
                path_style: flag_from_env("S3_FORCE_PATH_STYLE")?,
                access_key: &required_env("S3_ACCESS_KEY_ID")?,
                secret_key: Secret::from_env("S3_SECRET_ACCESS_KEY")?.expose(),
                quarantine_bucket: &required_env("S3_QUARANTINE_BUCKET")?,
                private_bucket: &required_env("S3_PRIVATE_BUCKET")?,
            })?,
            batch_size: bounded_from_env("CLEANUP_BATCH_SIZE", 100, 1..=1000)?,
        })
    }

    async fn cycle(&self) -> Result<(), JobError> {
        let recovered = self.queue.recover_expired(self.batch_size).await?;
        if recovered > 0 {
            tracing::warn!(event = "expired_leases_recovered", recovered);
        }
        let expired = media::expire(&self.pool, self.batch_size).await?;
        let queued = media::enqueue_deletions(&self.pool, self.batch_size).await?;
        if expired > 0 || queued > 0 {
            tracing::info!(event = "cleanup_scheduled", expired, queued);
        }
        for _ in 0..DELETIONS_PER_CYCLE {
            if !self.delete_next().await? {
                break;
            }
        }
        Ok(())
    }

    async fn delete_next(&self) -> Result<bool, JobError> {
        let Some(job) = self.queue.claim(JobKind::Delete).await? else {
            return Ok(false);
        };
        let result = match media::delete_objects(&self.pool, &self.store, job.media_id).await {
            Ok(deleted) => {
                tracing::info!(event = "deletion_finished", job = job.id, deleted);
                self.queue.complete(&job).await
            }
            Err(error) => {
                let code = match error {
                    DeletionError::Database(_) => "database",
                    DeletionError::Storage(_) => "storage",
                };
                tracing::error!(
                    event = "deletion_failed",
                    job = job.id,
                    code,
                    attempts = job.attempts
                );
                self.queue.fail(&job, code, true).await
            }
        };
        match result {
            // Another worker took over; its result counts.
            Ok(()) | Err(JobError::StaleLease) => Ok(true),
            Err(error) => Err(error),
        }
    }
}

fn heartbeat_path() -> PathBuf {
    std::env::temp_dir().join("securelink-worker-heartbeat")
}

fn check_heartbeat(path: &Path, max_age: Duration) -> Result<(), Error> {
    let age = std::fs::metadata(path)?
        .modified()?
        .elapsed()
        .unwrap_or_default();
    if age <= max_age {
        Ok(())
    } else {
        Err(Error::other("Worker heartbeat is stale"))
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let heartbeat = heartbeat_path();
    if std::env::args().nth(1).as_deref() == Some("healthcheck") {
        return check_heartbeat(&heartbeat, HEARTBEAT_MAX_AGE).map_err(Into::into);
    }
    tracing_subscriber::fmt().json().with_target(false).init();
    let interval = bounded_from_env("CLEANUP_INTERVAL_SECONDS", 5, 1..=30)?;
    let worker = Worker::from_env()?;
    let mut ticker = tokio::time::interval(Duration::from_secs(interval.into()));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let shutdown = shutdown_signal();
    tokio::pin!(shutdown);
    tracing::info!(event = "worker_started");
    loop {
        tokio::select! {
            () = &mut shutdown => break,
            _ = ticker.tick() => {}
        }
        // The heartbeat is written only after a successful cycle.
        match tokio::time::timeout(CYCLE_TIMEOUT, worker.cycle()).await {
            Ok(Ok(())) => std::fs::write(&heartbeat, b"")?,
            Ok(Err(_)) => tracing::error!(event = "worker_cycle_failed"),
            Err(_) => tracing::error!(event = "worker_cycle_timeout"),
        }
    }
    tracing::info!(event = "worker_stopped");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heartbeat_must_exist_and_be_recent() -> Result<(), Error> {
        let path =
            std::env::temp_dir().join(format!("securelink-heartbeat-test-{}", std::process::id()));
        assert!(check_heartbeat(&path, HEARTBEAT_MAX_AGE).is_err());
        std::fs::write(&path, b"")?;
        let fresh = check_heartbeat(&path, HEARTBEAT_MAX_AGE);
        std::thread::sleep(Duration::from_millis(50));
        let stale = check_heartbeat(&path, Duration::from_millis(1));
        std::fs::remove_file(&path)?;
        assert!(fresh.is_ok());
        assert!(stale.is_err());
        Ok(())
    }
}
