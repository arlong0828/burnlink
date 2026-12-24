//! Durable job worker: processes uploads, recovers crashed jobs, expires media and deletes objects.

use securelink_common::{
    ConfigError, Secret, bounded_from_env, flag_from_env, read_env, required_env,
};
use securelink_infrastructure::{
    MySqlPool,
    jobs::{JobError, JobKind, JobQueue},
    links,
    media::{self, DeletionError},
    mysql_pool, processing,
    scanner::Scanner,
    shutdown_signal,
    storage::{ObjectStore, StorageConfig},
};
use securelink_worker::{
    image_tool,
    pipeline::{self, Processor},
    sandbox,
    video::VideoLimits,
};
use std::{io::Error, path::Path, path::PathBuf, time::Duration};

/// Stays below the minimum lease, so a lease cannot expire while its job still runs.
const CYCLE_TIMEOUT: Duration = Duration::from_secs(45);
const HEARTBEAT_MAX_AGE: Duration = Duration::from_secs(120);
const DELETIONS_PER_CYCLE: u32 = 4;
/// Each upload takes two deletions; a cycle must end within its timeout.
const SOURCES_PER_CYCLE: u32 = 2;
/// Installed with the worker image.
const FONT: &str = "/usr/share/fonts/dejavu/DejaVuSans.ttf";

struct Worker {
    pool: MySqlPool,
    queue: JobQueue,
    store: ObjectStore,
    batch_size: u32,
}

fn store_from_env() -> Result<ObjectStore, Box<dyn std::error::Error>> {
    let endpoint = required_env("S3_ENDPOINT")?;
    Ok(ObjectStore::new(&StorageConfig {
        endpoint: &endpoint,
        public_endpoint: &endpoint,
        region: &required_env("S3_REGION")?,
        path_style: flag_from_env("S3_FORCE_PATH_STYLE")?,
        access_key: &required_env("S3_ACCESS_KEY_ID")?,
        secret_key: Secret::from_env("S3_SECRET_ACCESS_KEY")?.expose(),
        quarantine_bucket: &required_env("S3_QUARANTINE_BUCKET")?,
        private_bucket: &required_env("S3_PRIVATE_BUCKET")?,
    })?)
}

fn queue_from_env(pool: &MySqlPool) -> Result<JobQueue, ConfigError> {
    Ok(JobQueue::new(
        pool.clone(),
        uuid::Uuid::new_v4().to_string(),
        bounded_from_env("WORKER_LEASE_SECONDS", 60, 60..=3600)?,
        bounded_from_env("WORKER_MAX_ATTEMPTS", 5, 1..=20)?,
    ))
}

fn processor_from_env(pool: &MySqlPool) -> Result<Processor, Box<dyn std::error::Error>> {
    let seconds = |key, default, range| {
        bounded_from_env(key, default, range).map(|value: u32| Duration::from_secs(value.into()))
    };
    let personal = flag_from_env("PERSONAL_MODE")?;
    if personal && flag_from_env("PUBLIC_UPLOAD_ENABLED")? {
        return Err(ConfigError::new(
            "PERSONAL_MODE publishes without review and excludes PUBLIC_UPLOAD_ENABLED",
        )
        .into());
    }
    let watermark = read_env("WATERMARK_TEXT")?.unwrap_or_else(|| "SecureLink".to_owned());
    if watermark.is_empty()
        || watermark.chars().count() > 100
        || watermark.len() > 400
        || watermark.chars().any(char::is_control)
    {
        return Err(
            ConfigError::new("WATERMARK_TEXT must have 1 to 100 printable characters").into(),
        );
    }
    Ok(Processor {
        pool: pool.clone(),
        queue: queue_from_env(pool)?,
        store: store_from_env()?,
        scanner: Scanner::new(
            required_env("CLAMAV_ADDRESS")?,
            seconds(
                "CLAMAV_MAX_SIGNATURE_AGE_SECONDS",
                259_200,
                3600..=2_592_000,
            )?,
            seconds("CLAMAV_TIMEOUT_SECONDS", 180, 10..=600)?,
        ),
        settings: pipeline::Settings {
            temp_dir: std::env::temp_dir(),
            program: std::env::current_exe()?,
            font: FONT.to_owned(),
            watermark,
            image_max_side: bounded_from_env("IMAGE_MAX_DIMENSION", 12_000, 16..=12_000)?,
            image_max_pixels: bounded_from_env("IMAGE_MAX_PIXELS", 40_000_000, 256..=40_000_000)?,
            image_output_max_bytes: 80_000_000,
            video: VideoLimits {
                max_seconds: bounded_from_env("VIDEO_MAX_SECONDS", 600, 1..=600)?,
                max_width: bounded_from_env("VIDEO_MAX_WIDTH", 3840, 16..=3840)?,
                max_height: bounded_from_env("VIDEO_MAX_HEIGHT", 2160, 16..=2160)?,
                max_fps: bounded_from_env("VIDEO_MAX_FPS", 60, 1..=60)?,
                output_max_bytes: 100_000_000,
            },
            job_timeout: seconds("WORKER_JOB_TIMEOUT_SECONDS", 900, 60..=3600)?,
            heartbeat: seconds("WORKER_HEARTBEAT_SECONDS", 15, 5..=20)?,
            personal,
        },
    })
}

impl Worker {
    fn from_env(pool: MySqlPool) -> Result<Self, Box<dyn std::error::Error>> {
        Ok(Self {
            queue: queue_from_env(&pool)?,
            pool,
            store: store_from_env()?,
            batch_size: bounded_from_env("CLEANUP_BATCH_SIZE", 100, 1..=1000)?,
        })
    }

    async fn cycle(&self) -> Result<(), JobError> {
        let recovered = self.queue.recover_expired(self.batch_size).await?;
        if recovered > 0 {
            tracing::warn!(event = "expired_leases_recovered", recovered);
        }
        let ended = links::close_finished(&self.pool, self.batch_size).await?;
        if ended > 0 {
            tracing::info!(event = "links_ended", media = ended);
        }
        let expired = media::expire(&self.pool, self.batch_size).await?;
        let queued = media::enqueue_deletions(&self.pool, self.batch_size).await?;
        if expired > 0 || queued > 0 {
            tracing::info!(event = "cleanup_scheduled", expired, queued);
        }
        let given_up = processing::flag_given_up(&self.pool, self.batch_size).await?;
        if given_up > 0 {
            tracing::error!(event = "processing_given_up", given_up);
        }
        match processing::discard_sources(&self.pool, &self.store, SOURCES_PER_CYCLE).await {
            Ok(_) => {}
            Err(DeletionError::Database(error)) => return Err(error.into()),
            Err(DeletionError::Storage(_)) => tracing::error!(event = "source_cleanup_failed"),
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

/// One job at a time: transcoding is the dominant cost. Add workers to process more.
async fn process(processor: Processor) {
    let mut scanner_ready = true;
    loop {
        let state = processor.scanner.ready().await;
        if state.is_ok() != scanner_ready {
            scanner_ready = state.is_ok();
            match state {
                Ok(()) => tracing::info!(event = "scanner_ready"),
                Err(reason) => tracing::error!(event = "scanner_not_ready", ?reason),
            }
        }
        if !scanner_ready {
            tokio::time::sleep(Duration::from_secs(5)).await;
            continue;
        }
        let pause = match processor.process_next().await {
            Ok(true) => continue,
            Ok(false) => Duration::from_secs(2),
            Err(_) => {
                tracing::error!(event = "processing_cycle_failed");
                Duration::from_secs(10)
            }
        };
        tokio::time::sleep(pause).await;
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let heartbeat = heartbeat_path();
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("healthcheck") => {
            return check_heartbeat(&heartbeat, HEARTBEAT_MAX_AGE).map_err(Into::into);
        }
        Some("sandbox") => std::process::exit(sandbox::enter(&args[1..])),
        Some("process-image") => std::process::exit(image_tool::main(&args[1..])),
        _ => {}
    }
    tracing_subscriber::fmt().json().with_target(false).init();
    let interval = bounded_from_env("CLEANUP_INTERVAL_SECONDS", 5, 1..=30)?;
    let pool = mysql_pool(Secret::from_env("DATABASE_URL")?.expose(), 6)?;
    let processor = processor_from_env(&pool)?;
    let worker = Worker::from_env(pool)?;
    pipeline::clean_temp_dir(&processor.settings.temp_dir)?;
    let mut processing = tokio::spawn(process(processor));
    let mut ticker = tokio::time::interval(Duration::from_secs(interval.into()));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let shutdown = shutdown_signal();
    tokio::pin!(shutdown);
    tracing::info!(event = "worker_started");
    loop {
        tokio::select! {
            () = &mut shutdown => break,
            _ = ticker.tick() => {}
            // It never ends on its own; the orchestrator restarts the worker.
            _ = &mut processing => return Err("processing stopped unexpectedly".into()),
        }
        // The heartbeat is written only after a successful cycle.
        match tokio::time::timeout(CYCLE_TIMEOUT, worker.cycle()).await {
            Ok(Ok(())) => std::fs::write(&heartbeat, b"")?,
            Ok(Err(_)) => tracing::error!(event = "worker_cycle_failed"),
            Err(_) => tracing::error!(event = "worker_cycle_timeout"),
        }
    }
    // Stops running programs. The lease expires and another worker repeats the job.
    processing.abort();
    let _ = processing.await;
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
