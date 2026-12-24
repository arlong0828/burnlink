//! Human publication decisions. Every function expects the caller's transaction and takes
//! the media row lock itself.

use crate::media;
use sqlx::MySqlConnection;

/// `policy_version` of media a person has decided about.
pub const MANUAL_POLICY: &str = "manual";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Approve,
    Reject,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecisionOutcome {
    Applied,
    /// Another decision, an expiry or a deletion came first.
    NotInReview,
    /// Scanning and re-encoding have not produced the safe files yet.
    NotProcessed,
}

pub async fn decide(
    connection: &mut MySqlConnection,
    media_id: u64,
    decision: Decision,
    reason: &str,
) -> Result<DecisionOutcome, sqlx::Error> {
    media::lock(connection, media_id).await?;
    let (in_review, processed): (bool, bool) = sqlx::query_as(
        "SELECT m.status = 'review' AND m.deletion_status = 'active' AND m.expires_at > NOW(6), \
         (SELECT COUNT(DISTINCT v.kind) FROM media_variants v WHERE v.media_id = m.id) = 2 \
         FROM media_files m WHERE m.id = ?",
    )
    .bind(media_id)
    .fetch_one(&mut *connection)
    .await?;
    if !in_review {
        return Ok(DecisionOutcome::NotInReview);
    }
    let (status, moderation) = match decision {
        Decision::Approve if !processed => return Ok(DecisionOutcome::NotProcessed),
        Decision::Approve => ("ready", "eligible"),
        Decision::Reject => ("rejected", "rejected"),
    };
    sqlx::query(
        "UPDATE media_files SET status = ?, moderation_status = ?, policy_version = ?, \
         decision_reason = ?, version = version + 1 WHERE id = ?",
    )
    .bind(status)
    .bind(moderation)
    .bind(MANUAL_POLICY)
    .bind(reason)
    .bind(media_id)
    .execute(connection)
    .await?;
    Ok(DecisionOutcome::Applied)
}

/// Withdraws published media until a person has looked at it, and ends every running view.
/// Media a person already approved stays published, so repeated reports cannot be used to
/// take it down again. Returns whether access was withdrawn.
pub async fn restrict_pending_review(
    connection: &mut MySqlConnection,
    media_id: u64,
) -> Result<bool, sqlx::Error> {
    media::lock(connection, media_id).await?;
    let restricted = sqlx::query(
        "UPDATE media_files SET status = 'review', moderation_status = 'review_required', \
         decision_reason = 'urgent_report', version = version + 1 \
         WHERE id = ? AND status = 'ready' AND deletion_status = 'active' \
         AND (policy_version IS NULL OR policy_version <> ?)",
    )
    .bind(media_id)
    .bind(MANUAL_POLICY)
    .execute(&mut *connection)
    .await?
    .rows_affected()
        == 1;
    if restricted {
        for statement in [
            "UPDATE share_links SET authorization_version = authorization_version + 1 \
             WHERE media_id = ? AND status IN ('ready', 'viewing')",
            "UPDATE view_sessions v JOIN share_links l ON l.id = v.link_id \
             SET v.revoked_at = NOW(6) WHERE l.media_id = ? AND v.revoked_at IS NULL",
        ] {
            sqlx::query(statement)
                .bind(media_id)
                .execute(&mut *connection)
                .await?;
        }
    }
    Ok(restricted)
}
