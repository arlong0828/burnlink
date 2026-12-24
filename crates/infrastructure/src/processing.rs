//! State changes of processed media. Every change holds the media row lock first and then
//! verifies the job's fence, so a worker that lost its lease can never publish.

use crate::{
    jobs::{ClaimedJob, JobError, JobQueue},
    media,
    storage::{ObjectStore, StorageError},
};
use sqlx::{MySqlConnection, MySqlPool, Row};

/// No automatic content policy exists yet, so by default every processed file waits for a reviewer.
pub const POLICY_VERSION: &str = "manual-review-1";
/// `policy_version` of media published without a reviewer on a personal installation.
pub const PERSONAL_POLICY: &str = "personal-1";

#[derive(Debug)]
pub struct Source {
    pub snapshot_key: String,
    pub etag: String,
    pub bytes: u64,
    pub mime: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VariantKind {
    Processed,
    Thumbnail,
}

impl VariantKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Processed => "processed",
            Self::Thumbnail => "thumbnail",
        }
    }
}

#[derive(Debug)]
pub struct Variant {
    pub kind: VariantKind,
    pub object_key: String,
    pub mime: &'static str,
    pub bytes: u64,
    pub width: u32,
    pub height: u32,
    pub duration_ms: Option<u64>,
    pub checksum: [u8; 32],
}

/// Returns `None` when there is nothing left to process, for example after a cancellation.
pub async fn load_source(pool: &MySqlPool, media_id: u64) -> Result<Option<Source>, sqlx::Error> {
    sqlx::query(
        "SELECT u.snapshot_key, u.etag, u.expected_bytes, u.declared_mime \
         FROM upload_sessions u JOIN media_files m ON m.id = u.media_id \
         WHERE m.id = ? AND m.status = 'processing' AND m.deletion_status = 'active' \
         AND m.expires_at > NOW(6) AND u.status = 'queued' AND u.sources_deleted_at IS NULL",
    )
    .bind(media_id)
    .fetch_optional(pool)
    .await?
    .map(|row| {
        Ok(Source {
            snapshot_key: row.try_get("snapshot_key")?,
            etag: row.try_get("etag")?,
            bytes: row.try_get("expected_bytes")?,
            mime: row.try_get("declared_mime")?,
        })
    })
    .transpose()
}

/// Locks media and job. False when the media no longer waits for this result.
async fn hold(
    connection: &mut MySqlConnection,
    queue: &JobQueue,
    job: &ClaimedJob,
) -> Result<bool, JobError> {
    media::lock(connection, job.media_id).await?;
    queue.lock(connection, job).await?;
    Ok(sqlx::query_scalar(
        "SELECT status = 'processing' AND deletion_status = 'active' FROM media_files WHERE id = ?",
    )
    .bind(job.media_id)
    .fetch_one(connection)
    .await?)
}

/// Records object keys before the upload, so deletion finds the objects even after a crash.
pub async fn stage_variants(
    pool: &MySqlPool,
    queue: &JobQueue,
    job: &ClaimedJob,
    variants: &[Variant],
) -> Result<bool, JobError> {
    let mut transaction = pool.begin().await?;
    if !hold(&mut transaction, queue, job).await? {
        return Ok(false);
    }
    for variant in variants {
        sqlx::query(
            "INSERT INTO media_variants (media_id, kind, object_key, mime, bytes, width, height, \
             duration_ms, checksum, generation) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(job.media_id)
        .bind(variant.kind.as_str())
        .bind(&variant.object_key)
        .bind(variant.mime)
        .bind(variant.bytes)
        .bind(variant.width)
        .bind(variant.height)
        .bind(variant.duration_ms)
        .bind(variant.checksum.to_vec())
        .bind(job.fence)
        .execute(&mut *transaction)
        .await?;
    }
    transaction.commit().await?;
    Ok(true)
}

/// Hands the media to the reviewers, or publishes it on a personal installation, and
/// finishes the job in one transaction.
pub async fn finish(
    pool: &MySqlPool,
    queue: &JobQueue,
    job: &ClaimedJob,
    personal: bool,
) -> Result<bool, JobError> {
    let mut transaction = pool.begin().await?;
    if !hold(&mut transaction, queue, job).await? {
        return Ok(false);
    }
    let (status, moderation, policy) = if personal {
        ("ready", "eligible", PERSONAL_POLICY)
    } else {
        ("review", "review_required", POLICY_VERSION)
    };
    sqlx::query(
        "UPDATE media_files SET status = ?, moderation_status = ?, \
         policy_version = ?, decision_reason = NULL, version = version + 1 WHERE id = ?",
    )
    .bind(status)
    .bind(moderation)
    .bind(policy)
    .bind(job.media_id)
    .execute(&mut *transaction)
    .await?;
    queue.complete_in(&mut transaction, job).await?;
    transaction.commit().await?;
    Ok(true)
}

/// A final verdict about the file. `reason` must be a fixed identifier.
pub async fn reject(
    pool: &MySqlPool,
    queue: &JobQueue,
    job: &ClaimedJob,
    reason: &'static str,
) -> Result<bool, JobError> {
    let mut transaction = pool.begin().await?;
    if !hold(&mut transaction, queue, job).await? {
        return Ok(false);
    }
    sqlx::query(
        "UPDATE media_files SET status = 'rejected', moderation_status = 'rejected', \
         policy_version = ?, decision_reason = ?, version = version + 1 WHERE id = ?",
    )
    .bind(POLICY_VERSION)
    .bind(reason)
    .bind(job.media_id)
    .execute(&mut *transaction)
    .await?;
    sqlx::query(
        "INSERT INTO security_events (event_type, severity, safe_details) \
         VALUES ('media_rejected', ?, JSON_OBJECT('job', ?, 'reason', ?))",
    )
    .bind(if reason == "malware" {
        "warning"
    } else {
        "info"
    })
    .bind(job.id)
    .bind(reason)
    .execute(&mut *transaction)
    .await?;
    queue.complete_in(&mut transaction, job).await?;
    transaction.commit().await?;
    Ok(true)
}

/// Removes results of other attempts. `keep` is the published generation, if any.
pub async fn discard_variants(
    pool: &MySqlPool,
    store: &ObjectStore,
    media_id: u64,
    keep: Option<u64>,
) -> Result<(), media::DeletionError> {
    let rows = sqlx::query(
        "SELECT id, object_key FROM media_variants WHERE media_id = ? AND generation <> COALESCE(?, 0)",
    )
    .bind(media_id)
    .bind(keep)
    .fetch_all(pool)
    .await?;
    for row in rows {
        store
            .delete_private(&row.try_get::<String, _>("object_key")?)
            .await?;
        sqlx::query("DELETE FROM media_variants WHERE id = ?")
            .bind(row.try_get::<u64, _>("id")?)
            .execute(pool)
            .await?;
    }
    Ok(())
}

/// Deletes untrusted originals once processing ended and their upload URL has expired.
/// The media row stays locked meanwhile, so a legal hold cannot appear in between.
pub async fn discard_sources(
    pool: &MySqlPool,
    store: &ObjectStore,
    batch_size: u32,
) -> Result<u32, media::DeletionError> {
    let candidates = sqlx::query(
        "SELECT u.id, u.media_id, u.quarantine_key, u.snapshot_key FROM upload_sessions u \
         JOIN media_files m ON m.id = u.media_id \
         WHERE u.sources_deleted_at IS NULL AND u.status = 'queued' AND u.expires_at <= NOW(6) \
         AND m.status IN ('review', 'ready', 'rejected') AND m.deletion_status = 'active' \
         AND NOT EXISTS (SELECT 1 FROM legal_holds h WHERE h.media_id = m.id AND h.status = 'active') \
         ORDER BY u.expires_at, u.id LIMIT ?",
    )
    .bind(batch_size)
    .fetch_all(pool)
    .await?;
    let mut discarded = 0;
    for row in candidates {
        let (upload, media_id): (u64, u64) = (row.try_get("id")?, row.try_get("media_id")?);
        let mut transaction = pool.begin().await?;
        media::lock(&mut transaction, media_id).await?;
        let blocked: bool = sqlx::query_scalar(
            "SELECT deletion_status <> 'active' OR EXISTS (SELECT 1 FROM legal_holds h \
             WHERE h.media_id = m.id AND h.status = 'active') FROM media_files m WHERE m.id = ?",
        )
        .bind(media_id)
        .fetch_one(&mut *transaction)
        .await?;
        if blocked {
            continue;
        }
        for key in ["quarantine_key", "snapshot_key"] {
            store
                .delete_quarantine(&row.try_get::<String, _>(key)?)
                .await?;
        }
        sqlx::query("UPDATE upload_sessions SET sources_deleted_at = NOW(6) WHERE id = ?")
            .bind(upload)
            .execute(&mut *transaction)
            .await?;
        // From now on only the processed files occupy storage.
        sqlx::query(
            "UPDATE quota_reservations SET bytes = (SELECT CAST(COALESCE(SUM(v.bytes), 0) AS UNSIGNED) \
             FROM media_variants v WHERE v.media_id = ?) WHERE upload_id = ? AND status = 'committed'",
        )
        .bind(media_id)
        .bind(upload)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        discarded += 1;
    }
    Ok(discarded)
}

/// Marks media whose processing was given up. It stays unpublished until it expires.
pub async fn flag_given_up(pool: &MySqlPool, batch_size: u32) -> Result<u32, sqlx::Error> {
    let media: Vec<u64> = sqlx::query_scalar(
        "SELECT m.id FROM media_jobs j JOIN media_files m ON m.id = j.media_id \
         WHERE j.kind = 'process' AND j.status = 'dead' AND m.status = 'processing' \
         AND m.moderation_status = 'pending' LIMIT ?",
    )
    .bind(batch_size)
    .fetch_all(pool)
    .await?;
    let mut flagged = 0;
    for id in media {
        flagged += sqlx::query(
            "UPDATE media_files SET moderation_status = 'error', policy_version = ?, \
             decision_reason = 'processing_failed', version = version + 1 \
             WHERE id = ? AND status = 'processing' AND moderation_status = 'pending'",
        )
        .bind(POLICY_VERSION)
        .bind(id)
        .execute(pool)
        .await?
        .rows_affected() as u32;
    }
    Ok(flagged)
}

/// Removes uploads of an attempt whose result was not accepted.
pub async fn remove_objects(store: &ObjectStore, variants: &[Variant]) -> Result<(), StorageError> {
    for variant in variants {
        store.delete_private(&variant.object_key).await?;
    }
    Ok(())
}
