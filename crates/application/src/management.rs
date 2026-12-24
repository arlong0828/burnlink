use crate::{
    AppError, Application, LinkView,
    tokens::{KEY_VERSION, Purpose, is_well_formed, new_token},
};
use securelink_infrastructure::media;
use sqlx::Row;
use uuid::Uuid;

pub struct MediaView {
    pub media_id: Uuid,
    pub kind: String,
    pub status: String,
    pub bytes: u64,
    pub created_at: String,
    pub expires_at: String,
    pub version: u64,
    pub links: Vec<LinkView>,
}

const VIEW: &str = "SELECT m.id, m.resource_id, CAST(m.kind AS CHAR) AS kind, \
    CAST(m.status AS CHAR) AS status, m.size, m.version, \
    DATE_FORMAT(m.created_at, '%Y-%m-%dT%H:%i:%s.%fZ') AS created_at, \
    DATE_FORMAT(m.expires_at, '%Y-%m-%dT%H:%i:%s.%fZ') AS expires_at \
    FROM auth_sessions a JOIN media_files m ON m.id = a.media_id \
    WHERE a.kind = 'management' AND a.token_hash = ? AND a.revoked_at IS NULL \
    AND a.expires_at > NOW(6) AND m.deletion_status = 'active' AND m.expires_at > NOW(6)";

impl Application {
    /// Exchanges the credential for a short session token. Unknown, revoked and expired
    /// credentials are indistinguishable.
    pub async fn create_management_session(
        &self,
        client: &str,
        credential: &str,
    ) -> Result<(String, MediaView), AppError> {
        self.limit(
            "credential",
            client,
            self.settings.token_attempts_per_minute,
        )
        .await?;
        if !is_well_formed(credential) {
            return Err(AppError::Unauthenticated);
        }
        let token = new_token().map_err(|_| AppError::Unavailable)?;
        let created = sqlx::query(
            "INSERT INTO auth_sessions (token_hash, key_version, kind, media_id, authorization_version, expires_at) \
             SELECT ?, ?, 'management', m.id, 1, LEAST(m.expires_at, NOW(6) + INTERVAL ? SECOND) \
             FROM management_tokens t JOIN media_files m ON m.id = t.media_id \
             WHERE t.token_hash = ? AND t.revoked_at IS NULL AND t.expires_at > NOW(6) \
             AND m.deletion_status = 'active' AND m.expires_at > NOW(6)",
        )
        .bind(self.session_hash(&token))
        .bind(KEY_VERSION)
        .bind(self.settings.management_session_seconds)
        .bind(
            self.tokens
                .hash(Purpose::ManagementCredential, &[credential.as_bytes()])
                .to_vec(),
        )
        .execute(self.pool())
        .await?;
        if created.rows_affected() != 1 {
            return Err(AppError::Unauthenticated);
        }
        let view = self.managed(&token).await?;
        Ok((token, view))
    }

    pub async fn end_management_session(&self, token: &str) -> Result<(), AppError> {
        sqlx::query("UPDATE auth_sessions SET revoked_at = NOW(6) WHERE token_hash = ? AND revoked_at IS NULL")
            .bind(self.session_hash(token))
            .execute(self.pool())
            .await?;
        Ok(())
    }

    pub async fn managed_media(&self, token: &str, media_id: Uuid) -> Result<MediaView, AppError> {
        let view = self.managed(token).await?;
        // Another media's session must not reveal whether this one exists.
        if view.media_id == media_id {
            Ok(view)
        } else {
            Err(AppError::NotFound)
        }
    }

    /// The internal ID of the media this session manages. Another media looks nonexistent.
    pub(crate) async fn managed_id(
        &self,
        token: &str,
        media_id: Option<Uuid>,
    ) -> Result<u64, AppError> {
        if !is_well_formed(token) {
            return Err(AppError::Unauthenticated);
        }
        let row = sqlx::query(VIEW)
            .bind(self.session_hash(token))
            .fetch_optional(self.pool())
            .await?
            .ok_or(AppError::Unauthenticated)?;
        if media_id.is_some_and(|id| {
            row.try_get::<Vec<u8>, _>("resource_id").ok().as_deref() != Some(id.as_bytes())
        }) {
            return Err(AppError::NotFound);
        }
        Ok(row.try_get("id")?)
    }

    async fn managed(&self, token: &str) -> Result<MediaView, AppError> {
        if !is_well_formed(token) {
            return Err(AppError::Unauthenticated);
        }
        let row = sqlx::query(VIEW)
            .bind(self.session_hash(token))
            .fetch_optional(self.pool())
            .await?
            .ok_or(AppError::Unauthenticated)?;
        Ok(MediaView {
            media_id: Uuid::from_slice(&row.try_get::<Vec<u8>, _>("resource_id")?)
                .map_err(|_| AppError::Unavailable)?,
            kind: row.try_get("kind")?,
            status: row.try_get("status")?,
            bytes: row.try_get("size")?,
            created_at: row.try_get("created_at")?,
            expires_at: row.try_get("expires_at")?,
            version: row.try_get("version")?,
            links: self.links_of(row.try_get("id")?).await?,
        })
    }

    /// Access ends when this returns; stored objects are removed by the worker afterwards.
    pub async fn delete_media(
        &self,
        token: &str,
        media_id: Uuid,
        expected_version: u64,
    ) -> Result<(), AppError> {
        self.managed_media(token, media_id).await?;
        let mut transaction = self.pool().begin().await?;
        let row = sqlx::query(
            "SELECT id, version, deletion_status = 'active' AS active FROM media_files \
             WHERE resource_id = ? FOR UPDATE",
        )
        .bind(media_id.as_bytes().to_vec())
        .fetch_one(&mut *transaction)
        .await?;
        if !row.try_get::<bool, _>("active")? {
            return Err(AppError::NotFound);
        }
        if row.try_get::<u64, _>("version")? != expected_version {
            return Err(AppError::StaleVersion);
        }
        media::revoke_and_mark_for_deletion(&mut transaction, row.try_get("id")?).await?;
        transaction.commit().await?;
        Ok(())
    }

    fn session_hash(&self, token: &str) -> Vec<u8> {
        self.tokens
            .hash(Purpose::ManagementSession, &[token.as_bytes()])
            .to_vec()
    }
}
