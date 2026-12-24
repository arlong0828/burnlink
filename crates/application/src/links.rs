//! Share link management by the owner of the management session.

use crate::{
    AppError, Application,
    tokens::{Purpose, encode},
    uploads::valid_idempotency_key,
};
use securelink_domain::links::{LinkRejection, check_password, view_limit};
use securelink_infrastructure::{media, password::PasswordBusy};
use sqlx::{MySqlConnection, Row, mysql::MySqlRow};
use uuid::Uuid;

const MAX_LINKS_PER_MEDIA: i64 = 50;

/// Time in RFC 3339, UTC. Database sessions always run in UTC.
macro_rules! rfc3339 {
    ($column:literal) => {
        concat!("DATE_FORMAT(", $column, ", '%Y-%m-%dT%H:%i:%s.%fZ')")
    };
}
pub(crate) use rfc3339;

pub struct LinkView {
    pub link_id: Uuid,
    pub code: String,
    /// `ready`, `viewing`, `burned`, `expired` or `revoked`, according to the clock and not
    /// to the background job.
    pub status: String,
    pub has_password: bool,
    pub expires_at: String,
    pub max_views: Option<u64>,
    pub view_count: u64,
    pub burn_after_seconds: Option<u8>,
    pub download_assistance: bool,
    pub version: u64,
}

pub struct NewLink<'a> {
    pub password: Option<&'a str>,
    /// Never outlives the media; without a value the link lives as long as the media.
    pub expires_in_seconds: Option<u32>,
    pub max_views: Option<u64>,
    pub burn_after_seconds: Option<u8>,
    pub download_assistance: bool,
}

/// An outer `None` keeps the current value, an inner `None` removes it.
#[derive(Default)]
pub struct LinkChange<'a> {
    pub password: Option<Option<&'a str>>,
    pub expires_in_seconds: Option<u32>,
    pub max_views: Option<Option<u64>>,
    pub burn_after_seconds: Option<Option<u8>>,
    pub download_assistance: Option<bool>,
}

impl From<LinkRejection> for AppError {
    fn from(rejection: LinkRejection) -> Self {
        Self::Invalid(match rejection {
            LinkRejection::InvalidMaxViews => "invalid_max_views",
            LinkRejection::InvalidBurn => "invalid_burn",
            LinkRejection::InvalidPassword => "invalid_password",
        })
    }
}

impl From<PasswordBusy> for AppError {
    fn from(_: PasswordBusy) -> Self {
        tracing::warn!(event = "password_capacity_exhausted");
        Self::Unavailable
    }
}

const VIEW: &str = concat!(
    "SELECT resource_id, short_code, password_hash IS NOT NULL AS has_password, max_views, \
     view_count, burn_after_seconds, download_assistance, authorization_version, ",
    rfc3339!("expires_at"),
    " AS expires_at, \
     CASE WHEN status IN ('ready', 'viewing') AND burn_at <= NOW(6) THEN 'burned' \
          WHEN status IN ('ready', 'viewing') AND expires_at <= NOW(6) THEN 'expired' \
          ELSE CAST(status AS CHAR) END AS state \
     FROM share_links WHERE media_id = ? AND (? IS NULL OR resource_id = ?) ORDER BY id"
);

fn view(row: &MySqlRow) -> Result<LinkView, AppError> {
    Ok(LinkView {
        link_id: Uuid::from_slice(&row.try_get::<Vec<u8>, _>("resource_id")?)
            .map_err(|_| AppError::Unavailable)?,
        code: row.try_get("short_code")?,
        status: row.try_get("state")?,
        has_password: row.try_get("has_password")?,
        expires_at: row.try_get("expires_at")?,
        max_views: row.try_get("max_views")?,
        view_count: row.try_get("view_count")?,
        burn_after_seconds: row.try_get("burn_after_seconds")?,
        download_assistance: row.try_get("download_assistance")?,
        version: row.try_get("authorization_version")?,
    })
}

fn check_expiry(seconds: Option<u32>) -> Result<(), AppError> {
    // The upper bound is the expiry of the media, applied by the database.
    match seconds {
        Some(0..60) => Err(AppError::Invalid("invalid_expiry")),
        _ => Ok(()),
    }
}

impl Application {
    pub(crate) async fn links_of(&self, media: u64) -> Result<Vec<LinkView>, AppError> {
        sqlx::query(VIEW)
            .bind(media)
            .bind(None::<Vec<u8>>)
            .bind(None::<Vec<u8>>)
            .fetch_all(self.pool())
            .await?
            .iter()
            .map(view)
            .collect()
    }

    async fn link_view(&self, media: u64, link_id: Uuid) -> Result<LinkView, AppError> {
        let id = link_id.as_bytes().to_vec();
        let row = sqlx::query(VIEW)
            .bind(media)
            .bind(id.clone())
            .bind(id)
            .fetch_optional(self.pool())
            .await?
            .ok_or(AppError::NotFound)?;
        view(&row)
    }

    pub async fn create_link(
        &self,
        token: &str,
        media_id: Uuid,
        idempotency_key: &str,
        input: &NewLink<'_>,
    ) -> Result<LinkView, AppError> {
        let media = self.managed_id(token, Some(media_id)).await?;
        if !valid_idempotency_key(idempotency_key) {
            return Err(AppError::Invalid("invalid_idempotency_key"));
        }
        let max_views = view_limit(input.max_views, input.burn_after_seconds)?;
        check_expiry(input.expires_in_seconds)?;
        if let Some(password) = input.password {
            check_password(password)?;
        }
        let idempotency_hash = self
            .tokens
            .hash(Purpose::Idempotency, &[idempotency_key.as_bytes()])
            .to_vec();
        // The password is compared through its Argon2 hash instead: a fast hash of it, even a
        // keyed one, must not be stored.
        let request = format!(
            "{:?}/{max_views:?}/{:?}/{}/{}",
            input.expires_in_seconds,
            input.burn_after_seconds,
            input.download_assistance,
            input.password.is_some()
        );
        let request_hash = self
            .tokens
            .hash(Purpose::Request, &[b"link-create", request.as_bytes()])
            .to_vec();
        if let Some(existing) = sqlx::query(
            "SELECT resource_id, request_hash, password_hash FROM share_links \
             WHERE media_id = ? AND idempotency_hash = ?",
        )
        .bind(media)
        .bind(&idempotency_hash)
        .fetch_optional(self.pool())
        .await?
        {
            let same_password = match (
                input.password,
                existing.try_get::<Option<String>, _>("password_hash")?,
            ) {
                (None, None) => true,
                (Some(password), Some(hash)) => {
                    self.settings
                        .viewing
                        .passwords
                        .verify(password.to_owned(), hash)
                        .await?
                }
                _ => false,
            };
            if !same_password || existing.try_get::<Vec<u8>, _>("request_hash")? != request_hash {
                return Err(AppError::Conflict("idempotency_mismatch"));
            }
            let id = Uuid::from_slice(&existing.try_get::<Vec<u8>, _>("resource_id")?)
                .map_err(|_| AppError::Unavailable)?;
            return self.link_view(media, id).await;
        }
        let password_hash = self.hash_password(input.password).await?;
        let link_id = Uuid::new_v4();
        let mut code = [0_u8; 16];
        getrandom::fill(&mut code).map_err(|_| AppError::Unavailable)?;

        let mut transaction = self.pool().begin().await?;
        lock_active(&mut transaction, media).await?;
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM share_links WHERE media_id = ?")
            .bind(media)
            .fetch_one(&mut *transaction)
            .await?;
        if count >= MAX_LINKS_PER_MEDIA {
            return Err(AppError::Conflict("too_many_links"));
        }
        let inserted = sqlx::query(
            "INSERT INTO share_links (resource_id, media_id, short_code, password_hash, expires_at, \
             burn_after_seconds, max_views, download_assistance, idempotency_hash, request_hash) \
             SELECT ?, id, ?, ?, LEAST(expires_at, COALESCE(NOW(6) + INTERVAL ? SECOND, expires_at)), \
             ?, ?, ?, ?, ? FROM media_files WHERE id = ?",
        )
        .bind(link_id.as_bytes().to_vec())
        .bind(encode(&code))
        .bind(password_hash)
        .bind(input.expires_in_seconds)
        .bind(input.burn_after_seconds)
        .bind(max_views)
        .bind(input.download_assistance)
        .bind(idempotency_hash)
        .bind(request_hash)
        .bind(media)
        .execute(&mut *transaction)
        .await;
        match inserted {
            Ok(_) => {}
            Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
                return Err(AppError::Conflict("request_in_progress"));
            }
            Err(error) => return Err(error.into()),
        }
        transaction.commit().await?;
        self.link_view(media, link_id).await
    }

    /// Every change ends the existing viewing sessions and password grants.
    pub async fn change_link(
        &self,
        token: &str,
        link_id: Uuid,
        expected_version: u64,
        change: &LinkChange<'_>,
    ) -> Result<LinkView, AppError> {
        let media = self.managed_id(token, None).await?;
        check_expiry(change.expires_in_seconds)?;
        if let Some(Some(password)) = change.password {
            check_password(password)?;
        }
        // Cheap refusals come before the expensive hash; they are repeated under the lock.
        let current = self.link_view(media, link_id).await?;
        changeable(&current, expected_version)?;
        let new_hash = self.hash_password(change.password.flatten()).await?;

        let mut transaction = self.pool().begin().await?;
        lock_active(&mut transaction, media).await?;
        let id = link_id.as_bytes().to_vec();
        // Opening takes only a shared media lock, so the link itself is needed as well.
        sqlx::query("SELECT id FROM share_links WHERE resource_id = ? FOR UPDATE")
            .bind(id.clone())
            .fetch_one(&mut *transaction)
            .await?;
        let current = view(
            &sqlx::query(VIEW)
                .bind(media)
                .bind(id.clone())
                .bind(id.clone())
                .fetch_one(&mut *transaction)
                .await?,
        )?;
        changeable(&current, expected_version)?;
        let burn = change
            .burn_after_seconds
            .unwrap_or(current.burn_after_seconds);
        let requested_views = match change.max_views {
            Some(views) => views,
            // Turning burning on replaces the earlier limit.
            None if change.burn_after_seconds.flatten().is_some() => None,
            None => current.max_views,
        };
        let max_views = view_limit(requested_views, burn)?;
        if burn.is_some() && current.view_count > 0 {
            return Err(AppError::Conflict("link_already_viewed"));
        }
        if max_views.is_some_and(|views| views <= current.view_count) {
            return Err(AppError::Invalid("invalid_max_views"));
        }
        sqlx::query(
            "UPDATE share_links l JOIN media_files m ON m.id = l.media_id SET \
             l.password_hash = IF(?, ?, l.password_hash), \
             l.expires_at = LEAST(m.expires_at, COALESCE(NOW(6) + INTERVAL ? SECOND, l.expires_at)), \
             l.burn_after_seconds = ?, l.max_views = ?, l.download_assistance = ?, \
             l.authorization_version = l.authorization_version + 1 WHERE l.resource_id = ?",
        )
        .bind(change.password.is_some())
        .bind(new_hash)
        .bind(change.expires_in_seconds)
        .bind(burn)
        .bind(max_views)
        .bind(
            change
                .download_assistance
                .unwrap_or(current.download_assistance),
        )
        .bind(id.clone())
        .execute(&mut *transaction)
        .await?;
        end_access(&mut transaction, &id).await?;
        transaction.commit().await?;
        self.link_view(media, link_id).await
    }

    /// Repeating is safe. A link that already ended keeps its final state.
    pub async fn revoke_link(&self, token: &str, link_id: Uuid) -> Result<(), AppError> {
        let media = self.managed_id(token, None).await?;
        self.link_view(media, link_id).await?;
        let id = link_id.as_bytes().to_vec();
        let mut transaction = self.pool().begin().await?;
        media::lock(&mut transaction, media).await?;
        sqlx::query(
            "UPDATE share_links SET status = 'revoked', authorization_version = authorization_version + 1 \
             WHERE resource_id = ? AND status IN ('ready', 'viewing')",
        )
        .bind(id.clone())
        .execute(&mut *transaction)
        .await?;
        end_access(&mut transaction, &id).await?;
        transaction.commit().await?;
        Ok(())
    }

    async fn hash_password(&self, password: Option<&str>) -> Result<Option<String>, AppError> {
        Ok(match password {
            Some(password) => Some(
                self.settings
                    .viewing
                    .passwords
                    .hash(password.to_owned())
                    .await?,
            ),
            None => None,
        })
    }
}

/// A used or finished link is final: changing it must not give out another view.
fn changeable(link: &LinkView, expected_version: u64) -> Result<(), AppError> {
    let used = link.max_views.is_some_and(|views| link.view_count >= views);
    if used || !matches!(link.status.as_str(), "ready" | "viewing") {
        Err(AppError::Conflict("link_closed"))
    } else if link.version != expected_version {
        Err(AppError::StaleVersion)
    } else {
        Ok(())
    }
}

async fn lock_active(connection: &mut MySqlConnection, media: u64) -> Result<(), AppError> {
    media::lock(connection, media).await?;
    let active: bool = sqlx::query_scalar(
        "SELECT deletion_status = 'active' AND expires_at > NOW(6) FROM media_files WHERE id = ?",
    )
    .bind(media)
    .fetch_one(connection)
    .await?;
    if active {
        Ok(())
    } else {
        Err(AppError::NotFound)
    }
}

async fn end_access(connection: &mut MySqlConnection, link: &[u8]) -> Result<(), sqlx::Error> {
    for statement in [
        "UPDATE view_sessions v JOIN share_links l ON l.id = v.link_id \
         SET v.revoked_at = NOW(6) WHERE l.resource_id = ? AND v.revoked_at IS NULL",
        "UPDATE auth_sessions a JOIN share_links l ON l.id = a.link_id \
         SET a.revoked_at = NOW(6) WHERE l.resource_id = ? AND a.revoked_at IS NULL",
    ] {
        sqlx::query(statement)
            .bind(link.to_vec())
            .execute(&mut *connection)
            .await?;
    }
    Ok(())
}
