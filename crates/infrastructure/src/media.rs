//! Media lifecycle shared by the API and the worker.

use crate::storage::{ObjectStore, StorageError};
use sqlx::{MySqlConnection, MySqlPool, Row};

/// Every multi-row change of a media item starts here, which gives one global lock order.
pub async fn lock(connection: &mut MySqlConnection, media_id: u64) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT id FROM media_files WHERE id = ? FOR UPDATE")
        .bind(media_id)
        .fetch_one(connection)
        .await
        .map(|_| ())
}

/// Ends all access in the caller's transaction. The caller must hold the media row lock.
/// Physical deletion follows in the worker; an active legal hold delays only that part.
pub async fn revoke_and_mark_for_deletion(
    connection: &mut MySqlConnection,
    media_id: u64,
) -> Result<(), sqlx::Error> {
    for statement in [
        // Recorded together with the revocation, so a database restore can never miss it.
        "INSERT IGNORE INTO deletion_tombstones (resource_id, deleted_at, reason) \
         SELECT resource_id, NOW(6), 'revoked' FROM media_files WHERE id = ?",
        "UPDATE media_files SET deletion_status = 'delete_pending', version = version + 1 \
         WHERE id = ? AND deletion_status = 'active'",
        "UPDATE share_links SET status = 'revoked', authorization_version = authorization_version + 1 \
         WHERE media_id = ? AND status IN ('ready', 'viewing')",
        "UPDATE view_sessions v JOIN share_links l ON l.id = v.link_id \
         SET v.revoked_at = NOW(6) WHERE l.media_id = ? AND v.revoked_at IS NULL",
        "UPDATE management_tokens SET revoked_at = NOW(6) WHERE media_id = ? AND revoked_at IS NULL",
        "UPDATE auth_sessions SET revoked_at = NOW(6) WHERE media_id = ? AND revoked_at IS NULL",
        "UPDATE auth_sessions a JOIN share_links l ON l.id = a.link_id \
         SET a.revoked_at = NOW(6) WHERE l.media_id = ? AND a.revoked_at IS NULL",
    ] {
        sqlx::query(statement)
            .bind(media_id)
            .execute(&mut *connection)
            .await?;
    }
    Ok(())
}

/// Marks expired media and abandoned uploads for deletion. Returns how many were marked.
pub async fn expire(pool: &MySqlPool, batch_size: u32) -> Result<u32, sqlx::Error> {
    let candidates: Vec<u64> = sqlx::query_scalar(
        "(SELECT id FROM media_files WHERE deletion_status = 'active' AND expires_at <= NOW(6) \
          ORDER BY expires_at, id LIMIT ?) \
         UNION \
         (SELECT media_id FROM upload_sessions \
          WHERE status IN ('created', 'uploaded') AND expires_at <= NOW(6) LIMIT ?)",
    )
    .bind(batch_size)
    .bind(batch_size)
    .fetch_all(pool)
    .await?;
    let mut expired = 0;
    for media_id in candidates {
        let mut transaction = pool.begin().await?;
        lock(&mut transaction, media_id).await?;
        // Decided again under the lock: the upload may have completed in the meantime.
        let due: bool = sqlx::query_scalar(
            "SELECT expires_at <= NOW(6) OR EXISTS (SELECT 1 FROM upload_sessions u \
             WHERE u.media_id = m.id AND u.status IN ('created', 'uploaded') AND u.expires_at <= NOW(6)) \
             FROM media_files m WHERE m.id = ?",
        )
        .bind(media_id)
        .fetch_one(&mut *transaction)
        .await?;
        if due {
            revoke_and_mark_for_deletion(&mut transaction, media_id).await?;
            sqlx::query(
                "UPDATE upload_sessions SET status = 'expired' \
                 WHERE media_id = ? AND status IN ('created', 'uploaded')",
            )
            .bind(media_id)
            .execute(&mut *transaction)
            .await?;
            transaction.commit().await?;
            expired += 1;
        }
    }
    Ok(expired)
}

/// Creates deletion jobs for media that has none pending. Waits until upload URLs have
/// expired, so nothing can be uploaded after its object was deleted. Dead jobs are
/// replaced after an hour, so deletion is never given up silently.
pub async fn enqueue_deletions(pool: &MySqlPool, batch_size: u32) -> Result<u64, sqlx::Error> {
    // The job count in the key makes concurrent sweepers collide instead of duplicating.
    let result = sqlx::query(
        "INSERT IGNORE INTO media_jobs (media_id, kind, dedupe_key) \
         SELECT m.id, 'delete', CONCAT('delete:', m.id, ':', \
             (SELECT COUNT(*) FROM media_jobs c WHERE c.media_id = m.id AND c.kind = 'delete')) \
         FROM media_files m \
         WHERE m.deletion_status IN ('delete_pending', 'deleting') \
           AND NOT EXISTS (SELECT 1 FROM upload_sessions u WHERE u.media_id = m.id AND u.expires_at > NOW(6)) \
           AND NOT EXISTS (SELECT 1 FROM legal_holds h WHERE h.media_id = m.id AND h.status = 'active') \
           AND NOT EXISTS (SELECT 1 FROM media_jobs j WHERE j.media_id = m.id AND j.kind = 'delete' \
             AND (j.status IN ('queued', 'running', 'retry') \
                  OR (j.status = 'dead' AND j.updated_at > NOW(6) - INTERVAL 1 HOUR))) \
         ORDER BY m.id LIMIT ?",
    )
    .bind(batch_size)
    .execute(pool)
    .await?;
    Ok(result.rows_affected())
}

#[derive(Debug)]
pub enum DeletionError {
    Database(sqlx::Error),
    Storage(StorageError),
}
impl From<sqlx::Error> for DeletionError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}
impl From<StorageError> for DeletionError {
    fn from(error: StorageError) -> Self {
        Self::Storage(error)
    }
}

/// Deletes all objects, then records the tombstone. Safe to repeat after a crash at any point.
/// Returns false when a legal hold prevents deletion.
pub async fn delete_objects(
    pool: &MySqlPool,
    store: &ObjectStore,
    media_id: u64,
) -> Result<bool, DeletionError> {
    let mut transaction = pool.begin().await?;
    let status: String = sqlx::query_scalar(
        "SELECT CAST(deletion_status AS CHAR) FROM media_files WHERE id = ? FOR UPDATE",
    )
    .bind(media_id)
    .fetch_one(&mut *transaction)
    .await?;
    if status == "deleted" {
        return Ok(true);
    }
    // Holds are created under the same row lock, so none can appear after this check
    // without seeing the irreversible 'deleting' state.
    let held: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM legal_holds WHERE media_id = ? AND status = 'active')",
    )
    .bind(media_id)
    .fetch_one(&mut *transaction)
    .await?;
    if held || status == "active" {
        return Ok(false);
    }
    sqlx::query("UPDATE media_files SET deletion_status = 'deleting' WHERE id = ?")
        .bind(media_id)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;

    let uploads =
        sqlx::query("SELECT quarantine_key, snapshot_key FROM upload_sessions WHERE media_id = ?")
            .bind(media_id)
            .fetch_all(pool)
            .await?;
    for upload in uploads {
        store
            .delete_quarantine(&upload.try_get::<String, _>("quarantine_key")?)
            .await?;
        if let Some(key) = upload.try_get::<Option<String>, _>("snapshot_key")? {
            store.delete_quarantine(&key).await?;
        }
    }
    let variants: Vec<String> =
        sqlx::query_scalar("SELECT object_key FROM media_variants WHERE media_id = ?")
            .bind(media_id)
            .fetch_all(pool)
            .await?;
    for key in variants {
        store.delete_private(&key).await?;
    }

    let mut transaction = pool.begin().await?;
    for statement in [
        "UPDATE media_files SET deletion_status = 'deleted', deleted_at = NOW(6) \
         WHERE id = ? AND deletion_status = 'deleting'",
        "UPDATE quota_reservations q JOIN upload_sessions u ON u.id = q.upload_id \
         SET q.status = 'released' WHERE u.media_id = ?",
        "DELETE FROM media_variants WHERE media_id = ?",
    ] {
        sqlx::query(statement)
            .bind(media_id)
            .execute(&mut *transaction)
            .await?;
    }
    transaction.commit().await?;
    Ok(true)
}
