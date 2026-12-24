//! Background closing of share links. Access never depends on it: every request compares
//! deadlines with the database clock itself.

use crate::media;
use sqlx::MySqlPool;

/// Marks finished links and schedules media whose last link has ended for deletion.
/// Returns how many media were scheduled.
pub async fn close_finished(pool: &MySqlPool, batch_size: u32) -> Result<u32, sqlx::Error> {
    for statement in [
        "UPDATE share_links SET status = 'burned' \
         WHERE status IN ('ready', 'viewing') AND burn_at <= NOW(6) LIMIT ?",
        "UPDATE share_links SET status = 'expired' \
         WHERE status IN ('ready', 'viewing') AND expires_at <= NOW(6) LIMIT ?",
        // All views are used and nobody is watching any more. Burning links have their own rule.
        "UPDATE share_links SET status = 'expired' \
         WHERE status = 'viewing' AND burn_at IS NULL AND view_count >= max_views \
           AND NOT EXISTS (SELECT 1 FROM view_sessions v WHERE v.link_id = share_links.id \
             AND v.revoked_at IS NULL AND v.expires_at > NOW(6)) LIMIT ?",
    ] {
        sqlx::query(statement)
            .bind(batch_size)
            .execute(pool)
            .await?;
    }
    // Links the owner revoked do not count as an ending: the owner may create another one.
    let candidates: Vec<u64> = sqlx::query_scalar(
        "SELECT m.id FROM media_files m WHERE m.deletion_status = 'active' \
           AND EXISTS (SELECT 1 FROM share_links l WHERE l.media_id = m.id AND l.status IN ('burned', 'expired')) \
           AND NOT EXISTS (SELECT 1 FROM share_links l WHERE l.media_id = m.id \
             AND l.status IN ('ready', 'claimed', 'viewing')) LIMIT ?",
    )
    .bind(batch_size)
    .fetch_all(pool)
    .await?;
    let mut scheduled = 0;
    for media_id in candidates {
        let mut transaction = pool.begin().await?;
        // Creating and opening links needs the same row, so none can slip in between.
        media::lock(&mut transaction, media_id).await?;
        let finished: bool = sqlx::query_scalar(
            "SELECT m.deletion_status = 'active' \
               AND NOT EXISTS (SELECT 1 FROM share_links l WHERE l.media_id = m.id \
                 AND l.status IN ('ready', 'claimed', 'viewing')) \
               AND NOT EXISTS (SELECT 1 FROM view_sessions v JOIN share_links l ON l.id = v.link_id \
                 WHERE l.media_id = m.id AND v.revoked_at IS NULL AND v.expires_at > NOW(6)) \
             FROM media_files m WHERE m.id = ?",
        )
        .bind(media_id)
        .fetch_one(&mut *transaction)
        .await?;
        if finished {
            media::revoke_and_mark_for_deletion(&mut transaction, media_id).await?;
            transaction.commit().await?;
            scheduled += 1;
        }
    }
    Ok(scheduled)
}
