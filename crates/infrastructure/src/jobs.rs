//! Durable media jobs in MySQL. Every state change of a claimed job is guarded by
//! owner and fence, so a worker whose lease was taken over cannot overwrite newer results.

use sqlx::{MySqlConnection, MySqlPool, Row};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobKind {
    Process,
    Delete,
    Reconcile,
}

impl JobKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Process => "process",
            Self::Delete => "delete",
            Self::Reconcile => "reconcile",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimedJob {
    pub id: u64,
    pub media_id: u64,
    pub kind: JobKind,
    /// Includes the current attempt.
    pub attempts: u32,
    pub fence: u64,
}

#[derive(Debug)]
pub enum JobError {
    /// Another worker took over, or the job is already finished.
    StaleLease,
    Database(sqlx::Error),
}

impl std::fmt::Display for JobError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::StaleLease => "Job lease is no longer held",
            Self::Database(_) => "Job database operation failed",
        })
    }
}
impl std::error::Error for JobError {}
impl From<sqlx::Error> for JobError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

// Exponential backoff: 5s doubling up to 600s, with 50-100% jitter.
macro_rules! next_attempt_at {
    () => {
        "DATE_ADD(NOW(6), INTERVAL CAST(LEAST(600, 5 * POW(2, attempts - 1)) \
         * (0.5 + RAND() * 0.5) * 1000000 AS UNSIGNED) MICROSECOND)"
    };
}

pub struct JobQueue {
    pool: MySqlPool,
    owner: String,
    lease_seconds: u32,
    max_attempts: u32,
}

impl JobQueue {
    /// `owner` must be unique per process (at most 64 characters).
    pub fn new(pool: MySqlPool, owner: String, lease_seconds: u32, max_attempts: u32) -> Self {
        Self {
            pool,
            owner,
            lease_seconds,
            max_attempts,
        }
    }

    /// Idempotent: returns false when a job with the same key already exists.
    pub async fn enqueue(
        &self,
        media_id: u64,
        kind: JobKind,
        dedupe_key: &str,
    ) -> Result<bool, JobError> {
        let result =
            sqlx::query("INSERT INTO media_jobs (media_id, kind, dedupe_key) VALUES (?, ?, ?)")
                .bind(media_id)
                .bind(kind.as_str())
                .bind(dedupe_key)
                .execute(&self.pool)
                .await;
        match result {
            Ok(_) => Ok(true),
            Err(sqlx::Error::Database(error)) if error.is_unique_violation() => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    pub async fn claim(&self, kind: JobKind) -> Result<Option<ClaimedJob>, JobError> {
        let mut transaction = self.pool.begin().await?;
        // One status per query plus the forced index keep index order, so LIMIT 1 locks a
        // single row. On small tables MySQL otherwise prefers a full scan with filesort,
        // which locks every job and makes concurrent claimers see an empty queue.
        for status in ["retry", "queued"] {
            let row = sqlx::query(
                "SELECT id, media_id, attempts, fence FROM media_jobs FORCE INDEX (ix_job_claim) \
                 WHERE kind = ? AND status = ? AND available_at <= NOW(6) \
                 ORDER BY available_at, id LIMIT 1 FOR UPDATE SKIP LOCKED",
            )
            .bind(kind.as_str())
            .bind(status)
            .fetch_optional(&mut *transaction)
            .await?;
            let Some(row) = row else { continue };
            let job = ClaimedJob {
                id: row.try_get("id")?,
                media_id: row.try_get("media_id")?,
                kind,
                attempts: row.try_get::<u32, _>("attempts")? + 1,
                fence: row.try_get::<u64, _>("fence")? + 1,
            };
            sqlx::query(
                "UPDATE media_jobs SET status = 'running', attempts = ?, fence = ?, owner = ?, \
                 lease_until = DATE_ADD(NOW(6), INTERVAL ? SECOND) WHERE id = ?",
            )
            .bind(job.attempts)
            .bind(job.fence)
            .bind(&self.owner)
            .bind(self.lease_seconds)
            .bind(job.id)
            .execute(&mut *transaction)
            .await?;
            transaction.commit().await?;
            return Ok(Some(job));
        }
        Ok(None)
    }

    pub async fn heartbeat(&self, job: &ClaimedJob) -> Result<(), JobError> {
        let result = sqlx::query(
            "UPDATE media_jobs SET lease_until = DATE_ADD(NOW(6), INTERVAL ? SECOND) \
             WHERE id = ? AND status = 'running' AND owner = ? AND fence = ?",
        )
        .bind(self.lease_seconds)
        .bind(job.id)
        .bind(&self.owner)
        .bind(job.fence)
        .execute(&self.pool)
        .await?;
        require_held(result.rows_affected())
    }

    /// Verifies ownership and keeps it for the rest of the caller's transaction.
    pub async fn lock(
        &self,
        connection: &mut MySqlConnection,
        job: &ClaimedJob,
    ) -> Result<(), JobError> {
        sqlx::query(
            "SELECT id FROM media_jobs WHERE id = ? AND status = 'running' AND owner = ? \
             AND fence = ? FOR UPDATE",
        )
        .bind(job.id)
        .bind(&self.owner)
        .bind(job.fence)
        .fetch_optional(connection)
        .await?
        .map(|_| ())
        .ok_or(JobError::StaleLease)
    }

    pub async fn complete(&self, job: &ClaimedJob) -> Result<(), JobError> {
        let mut connection = self.pool.acquire().await?;
        self.complete_in(&mut connection, job).await
    }

    /// Finishes the job together with its result.
    pub async fn complete_in(
        &self,
        connection: &mut MySqlConnection,
        job: &ClaimedJob,
    ) -> Result<(), JobError> {
        let result = sqlx::query(
            "UPDATE media_jobs SET status = 'done', owner = NULL, lease_until = NULL, \
             error_code = NULL WHERE id = ? AND status = 'running' AND owner = ? AND fence = ?",
        )
        .bind(job.id)
        .bind(&self.owner)
        .bind(job.fence)
        .execute(connection)
        .await?;
        require_held(result.rows_affected())
    }

    /// `error_code` must be a fixed identifier, never tool output or user input.
    pub async fn fail(
        &self,
        job: &ClaimedJob,
        error_code: &'static str,
        retryable: bool,
    ) -> Result<(), JobError> {
        let result = sqlx::query(concat!(
            "UPDATE media_jobs SET status = IF(? AND attempts < ?, 'retry', 'dead'), \
             available_at = ",
            next_attempt_at!(),
            ", owner = NULL, lease_until = NULL, error_code = ? \
             WHERE id = ? AND status = 'running' AND owner = ? AND fence = ?"
        ))
        .bind(retryable)
        .bind(self.max_attempts)
        .bind(error_code)
        .bind(job.id)
        .bind(&self.owner)
        .bind(job.fence)
        .execute(&self.pool)
        .await?;
        require_held(result.rows_affected())
    }

    /// Returns jobs of crashed workers to the queue. Bumping the fence locks out the old owner.
    pub async fn recover_expired(&self, batch_size: u32) -> Result<u64, JobError> {
        let result = sqlx::query(concat!(
            "UPDATE media_jobs FORCE INDEX (ix_job_lease) SET status = IF(attempts < ?, 'retry', 'dead'), available_at = ",
            next_attempt_at!(),
            ", owner = NULL, lease_until = NULL, fence = fence + 1, error_code = 'lease_expired' \
             WHERE status = 'running' AND lease_until <= NOW(6) ORDER BY lease_until, id LIMIT ?"
        ))
        .bind(self.max_attempts)
        .bind(batch_size)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }
}

fn require_held(matched_rows: u64) -> Result<(), JobError> {
    if matched_rows == 1 {
        Ok(())
    } else {
        Err(JobError::StaleLease)
    }
}
