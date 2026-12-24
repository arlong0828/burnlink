use crate::{
    Anonymous, AppError, Application,
    tokens::{KEY_VERSION, Purpose, encode, equal, new_token},
};
use securelink_domain::upload::UploadRejection;
use securelink_infrastructure::{media, rate_limit, storage::StorageError};
use sqlx::Row;
use std::time::Duration;
use uuid::Uuid;

/// A crashed completion may be taken over after this time.
const COMPLETION_TAKEOVER_SECONDS: u32 = 60;

pub struct InitUpload<'a> {
    pub mime: &'a str,
    pub extension: &'a str,
    pub bytes: u64,
    pub expires_in_seconds: u32,
    pub challenge: &'a str,
    pub invite: &'a str,
    pub idempotency_key: &'a str,
}

pub struct StartedUpload {
    pub upload_id: Uuid,
    pub media_id: Uuid,
    pub put_url: String,
    pub media_expires_at: String,
    /// Shown once. Only its hash is stored.
    pub management_credential: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UploadStatus {
    AwaitingUpload,
    Processing,
    InReview,
    Ready,
    Rejected,
    Cancelled,
}

impl From<UploadRejection> for AppError {
    fn from(rejection: UploadRejection) -> Self {
        match rejection {
            UploadRejection::UnsupportedType => Self::UnsupportedType,
            UploadRejection::TooLarge => Self::TooLarge,
            UploadRejection::Empty => Self::Invalid("empty_file"),
            UploadRejection::InvalidExpiry => Self::Invalid("invalid_expiry"),
        }
    }
}

pub(crate) fn valid_idempotency_key(key: &str) -> bool {
    (16..=128).contains(&key.len()) && key.bytes().all(|byte| byte.is_ascii_graphic())
}

impl Application {
    /// `client` is the daily pseudonym of the caller's address.
    pub async fn init_upload(
        &self,
        anonymous: Anonymous,
        client: &[u8; 32],
        input: &InitUpload<'_>,
    ) -> Result<StartedUpload, AppError> {
        if !self.settings.upload_enabled {
            return Err(AppError::UploadsDisabled);
        }
        self.limit(
            "upload",
            &encode(client),
            self.settings.upload_init_per_minute,
        )
        .await?;
        if !equal(
            self.settings.upload_invite.expose().as_bytes(),
            input.invite.as_bytes(),
        ) {
            return Err(AppError::Forbidden("invalid_invite"));
        }
        if !valid_idempotency_key(input.idempotency_key) {
            return Err(AppError::Invalid("invalid_idempotency_key"));
        }
        let kind = self.settings.upload_limits.check(
            input.mime,
            input.extension,
            input.bytes,
            input.expires_in_seconds,
        )?;
        let idempotency_hash = self
            .tokens
            .hash(Purpose::Idempotency, &[input.idempotency_key.as_bytes()])
            .to_vec();
        // The challenge differs between retries and is therefore not part of the request.
        let request_hash = self
            .tokens
            .hash(
                Purpose::Request,
                &[
                    b"upload-init",
                    input.mime.as_bytes(),
                    &input.bytes.to_be_bytes(),
                    &input.expires_in_seconds.to_be_bytes(),
                ],
            )
            .to_vec();
        if let Some(upload) = self
            .replay_init(anonymous, input, &idempotency_hash, &request_hash)
            .await?
        {
            return Ok(upload);
        }
        self.verify_challenge(input.challenge).await?;

        let (upload_id, media_id) = (Uuid::new_v4(), Uuid::new_v4());
        let quarantine_key = format!("uploads/{}", Uuid::new_v4().simple());
        let credential = new_token().map_err(|_| AppError::Unavailable)?;

        let mut transaction = self.pool().begin().await?;
        sqlx::query("SELECT id FROM quota_gate WHERE id = 1 FOR UPDATE")
            .fetch_one(&mut *transaction)
            .await?;
        let usage = sqlx::query(
            "SELECT \
             (SELECT COUNT(*) FROM quota_reservations WHERE subject_hash = ? AND day = UTC_DATE()) AS by_client, \
             (SELECT COUNT(*) FROM upload_sessions WHERE anonymous_session_id = ? AND created_at >= UTC_DATE()) AS by_session, \
             (SELECT CAST(COALESCE(SUM(bytes), 0) AS UNSIGNED) FROM quota_reservations \
              WHERE status IN ('reserved', 'committed')) AS stored_bytes, \
             (SELECT COUNT(*) FROM media_jobs WHERE kind = 'process' AND status IN ('queued', 'running', 'retry')) AS queued",
        )
        .bind(client.to_vec())
        .bind(anonymous.id)
        .fetch_one(&mut *transaction)
        .await?;
        let daily = i64::from(self.settings.daily_upload_limit);
        if usage.try_get::<i64, _>("by_client")? >= daily
            || usage.try_get::<i64, _>("by_session")? >= daily
        {
            return Err(AppError::RateLimited(3600));
        }
        if usage
            .try_get::<u64, _>("stored_bytes")?
            .saturating_add(input.bytes)
            > self.settings.storage_limit_bytes
            || usage.try_get::<i64, _>("queued")? >= i64::from(self.settings.queue_limit)
        {
            tracing::warn!(event = "upload_capacity_exhausted");
            return Err(AppError::UploadsDisabled);
        }
        let media = sqlx::query(
            "INSERT INTO media_files (resource_id, kind, size, expires_at) \
             VALUES (?, ?, ?, NOW(6) + INTERVAL ? SECOND)",
        )
        .bind(media_id.as_bytes().to_vec())
        .bind(kind.as_str())
        .bind(input.bytes)
        .bind(input.expires_in_seconds)
        .execute(&mut *transaction)
        .await?
        .last_insert_id();
        let upload = sqlx::query(
            "INSERT INTO upload_sessions (resource_id, media_id, anonymous_session_id, expected_bytes, \
             declared_mime, quarantine_key, expires_at, idempotency_hash, request_hash) \
             VALUES (?, ?, ?, ?, ?, ?, NOW(6) + INTERVAL ? SECOND, ?, ?)",
        )
        .bind(upload_id.as_bytes().to_vec())
        .bind(media)
        .bind(anonymous.id)
        .bind(input.bytes)
        .bind(input.mime)
        .bind(&quarantine_key)
        .bind(self.settings.upload_session_seconds)
        .bind(idempotency_hash)
        .bind(request_hash)
        .execute(&mut *transaction)
        .await;
        let upload = match upload {
            Ok(result) => result.last_insert_id(),
            // The same request is being processed in parallel; a retry finds its result.
            Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
                return Err(AppError::Conflict("request_in_progress"));
            }
            Err(error) => return Err(error.into()),
        };
        sqlx::query(
            "INSERT INTO quota_reservations (upload_id, bytes, day, subject_hash) \
             VALUES (?, ?, UTC_DATE(), ?)",
        )
        .bind(upload)
        .bind(input.bytes)
        .bind(client.to_vec())
        .execute(&mut *transaction)
        .await?;
        self.insert_credential(&mut transaction, media, &credential)
            .await?;
        let media_expires_at = expiry(&mut transaction, media).await?;
        transaction.commit().await?;

        Ok(StartedUpload {
            upload_id,
            media_id,
            put_url: self.store.presign_upload(
                &quarantine_key,
                input.mime,
                input.bytes,
                Duration::from_secs(self.settings.presign_seconds.into()),
            ),
            media_expires_at,
            management_credential: credential,
        })
    }

    /// The first response may have been lost. The old credential cannot be shown again, so it
    /// is replaced; this is only possible before the upload was completed.
    async fn replay_init(
        &self,
        anonymous: Anonymous,
        input: &InitUpload<'_>,
        idempotency_hash: &[u8],
        request_hash: &[u8],
    ) -> Result<Option<StartedUpload>, AppError> {
        let found: Option<u64> = sqlx::query_scalar(
            "SELECT media_id FROM upload_sessions WHERE anonymous_session_id = ? AND idempotency_hash = ?",
        )
        .bind(anonymous.id)
        .bind(idempotency_hash.to_vec())
        .fetch_optional(self.pool())
        .await?;
        let Some(media) = found else {
            return Ok(None);
        };
        let mut transaction = self.pool().begin().await?;
        media::lock(&mut transaction, media).await?;
        let row = sqlx::query(
            "SELECT u.resource_id, u.request_hash, u.quarantine_key, \
             m.resource_id AS media_resource_id, \
             u.status = 'created' AND m.deletion_status = 'active' AS replayable, \
             CAST(GREATEST(TIMESTAMPDIFF(SECOND, NOW(6), u.expires_at), 0) AS UNSIGNED) AS remaining \
             FROM upload_sessions u JOIN media_files m ON m.id = u.media_id \
             WHERE u.anonymous_session_id = ? AND u.idempotency_hash = ?",
        )
        .bind(anonymous.id)
        .bind(idempotency_hash.to_vec())
        .fetch_one(&mut *transaction)
        .await?;
        let remaining: u64 = row.try_get("remaining")?;
        if row.try_get::<Vec<u8>, _>("request_hash")? != request_hash {
            return Err(AppError::Conflict("idempotency_mismatch"));
        }
        if !row.try_get::<bool, _>("replayable")? || remaining == 0 {
            return Err(AppError::Conflict("upload_already_used"));
        }
        sqlx::query("UPDATE management_tokens SET revoked_at = NOW(6) WHERE media_id = ? AND revoked_at IS NULL")
            .bind(media)
            .execute(&mut *transaction)
            .await?;
        let credential = new_token().map_err(|_| AppError::Unavailable)?;
        self.insert_credential(&mut transaction, media, &credential)
            .await?;
        let media_expires_at = expiry(&mut transaction, media).await?;
        transaction.commit().await?;
        // Never valid longer than the upload session: cleanup relies on it.
        let valid = remaining.min(self.settings.presign_seconds.into());
        Ok(Some(StartedUpload {
            upload_id: uuid_column(&row, "resource_id")?,
            media_id: uuid_column(&row, "media_resource_id")?,
            put_url: self.store.presign_upload(
                &row.try_get::<String, _>("quarantine_key")?,
                input.mime,
                input.bytes,
                Duration::from_secs(valid),
            ),
            media_expires_at,
            management_credential: credential,
        }))
    }

    async fn insert_credential(
        &self,
        connection: &mut sqlx::MySqlConnection,
        media: u64,
        credential: &str,
    ) -> Result<(), AppError> {
        sqlx::query(
            "INSERT INTO management_tokens (media_id, token_hash, key_version, expires_at) \
             SELECT id, ?, ?, expires_at FROM media_files WHERE id = ?",
        )
        .bind(
            self.tokens
                .hash(Purpose::ManagementCredential, &[credential.as_bytes()])
                .to_vec(),
        )
        .bind(KEY_VERSION)
        .bind(media)
        .execute(connection)
        .await?;
        Ok(())
    }

    async fn verify_challenge(&self, challenge: &str) -> Result<(), AppError> {
        if challenge.is_empty() || challenge.len() > 2048 {
            return Err(AppError::Forbidden("challenge_failed"));
        }
        // Development keys accept one constant dummy token, which cannot be made single-use.
        if !self.turnstile.is_testing() {
            let subject = encode(
                &self
                    .tokens
                    .hash(Purpose::Challenge, &[challenge.as_bytes()]),
            );
            let first =
                rate_limit::claim_once(self.dependencies.redis(), "challenge", &subject, 600)
                    .await
                    .map_err(|_| AppError::Unavailable)?;
            if !first {
                return Err(AppError::Forbidden("challenge_failed"));
            }
        }
        match self.turnstile.verify(challenge).await {
            Ok(true) => Ok(()),
            Ok(false) => Err(AppError::Forbidden("challenge_failed")),
            Err(_) => {
                tracing::error!(event = "challenge_service_unavailable");
                Err(AppError::Unavailable)
            }
        }
    }

    /// Seals the upload into a private snapshot and queues processing. Repeating is safe.
    pub async fn complete_upload(
        &self,
        anonymous: Anonymous,
        upload_id: Uuid,
    ) -> Result<UploadStatus, AppError> {
        let snapshot_key = format!("snapshots/{}", Uuid::new_v4().simple());
        let media = self.media_of_upload(anonymous, upload_id).await?;
        let mut transaction = self.pool().begin().await?;
        // Lock order is always media first, then its children, and state is read only
        // after the lock is held.
        media::lock(&mut transaction, media).await?;
        let row = sqlx::query(
            "SELECT u.id, u.expected_bytes, u.quarantine_key, u.snapshot_key, \
             CAST(u.status AS CHAR) AS status, m.deletion_status = 'active' AS active, \
             u.expires_at > NOW(6) AS open, \
             u.updated_at <= NOW(6) - INTERVAL ? SECOND AS abandoned \
             FROM upload_sessions u JOIN media_files m ON m.id = u.media_id \
             WHERE u.resource_id = ? AND u.anonymous_session_id = ?",
        )
        .bind(COMPLETION_TAKEOVER_SECONDS)
        .bind(upload_id.as_bytes().to_vec())
        .bind(anonymous.id)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(AppError::NotFound)?;
        if !row.try_get::<bool, _>("active")? {
            return Err(AppError::Conflict("upload_cancelled"));
        }
        match row.try_get::<String, _>("status")?.as_str() {
            "queued" => {
                drop(transaction);
                return self.upload_status(anonymous, upload_id).await;
            }
            "uploaded" if !row.try_get::<bool, _>("abandoned")? => {
                return Err(AppError::Conflict("request_in_progress"));
            }
            "created" | "uploaded" if row.try_get::<bool, _>("open")? => {}
            _ => return Err(AppError::Conflict("upload_expired")),
        }
        let upload: u64 = row.try_get("id")?;
        let quarantine_key: String = row.try_get("quarantine_key")?;
        // Recorded before the copy, so cleanup knows the object even after a crash.
        sqlx::query(
            "UPDATE upload_sessions SET status = 'uploaded', snapshot_key = ? WHERE id = ?",
        )
        .bind(&snapshot_key)
        .bind(upload)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        if let Some(abandoned) = row.try_get::<Option<String>, _>("snapshot_key")? {
            self.store.delete_quarantine(&abandoned).await?;
        }

        let etag = match self
            .seal(
                &quarantine_key,
                &snapshot_key,
                row.try_get("expected_bytes")?,
            )
            .await
        {
            Ok(etag) => etag,
            Err(error) => {
                // Lets the browser retry right away, for example when it called too early.
                sqlx::query(
                    "UPDATE upload_sessions SET status = 'created' \
                     WHERE id = ? AND status = 'uploaded' AND snapshot_key = ?",
                )
                .bind(upload)
                .bind(&snapshot_key)
                .execute(self.pool())
                .await?;
                return Err(error);
            }
        };

        let mut transaction = self.pool().begin().await?;
        let active: bool = sqlx::query_scalar(
            "SELECT deletion_status = 'active' FROM media_files WHERE id = ? FOR UPDATE",
        )
        .bind(media)
        .fetch_one(&mut *transaction)
        .await?;
        let sealed = sqlx::query(
            "UPDATE upload_sessions SET status = 'queued', etag = ? \
             WHERE id = ? AND status = 'uploaded' AND snapshot_key = ?",
        )
        .bind(etag)
        .bind(upload)
        .bind(&snapshot_key)
        .execute(&mut *transaction)
        .await?
        .rows_affected();
        if !active || sealed != 1 {
            return Err(AppError::Conflict("upload_cancelled"));
        }
        sqlx::query("UPDATE quota_reservations SET status = 'committed' WHERE upload_id = ?")
            .bind(upload)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(
            "UPDATE media_files SET status = 'processing', version = version + 1 WHERE id = ?",
        )
        .bind(media)
        .execute(&mut *transaction)
        .await?;
        sqlx::query("INSERT INTO media_jobs (media_id, kind, dedupe_key) VALUES (?, 'process', ?)")
            .bind(media)
            .bind(format!("process:{media}"))
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(UploadStatus::Processing)
    }

    async fn seal(&self, source: &str, target: &str, expected: u64) -> Result<String, AppError> {
        let object = self.store.head_quarantine(source).await?;
        if object.bytes != expected {
            return Err(AppError::Invalid("size_mismatch"));
        }
        self.store.snapshot(source, target, &object.etag).await?;
        let snapshot = match self.store.head_quarantine(target).await {
            Err(StorageError::NotFound) => return Err(AppError::Unavailable),
            result => result?,
        };
        if snapshot.bytes != expected {
            return Err(AppError::Unavailable);
        }
        Ok(snapshot.etag)
    }

    pub async fn upload_status(
        &self,
        anonymous: Anonymous,
        upload_id: Uuid,
    ) -> Result<UploadStatus, AppError> {
        let row = sqlx::query(
            "SELECT CAST(u.status AS CHAR) AS upload, CAST(m.status AS CHAR) AS media, \
             m.deletion_status = 'active' AND m.expires_at > NOW(6) AS active \
             FROM upload_sessions u JOIN media_files m ON m.id = u.media_id \
             WHERE u.resource_id = ? AND u.anonymous_session_id = ?",
        )
        .bind(upload_id.as_bytes().to_vec())
        .bind(anonymous.id)
        .fetch_optional(self.pool())
        .await?
        .ok_or(AppError::NotFound)?;
        if !row.try_get::<bool, _>("active")? {
            return Ok(UploadStatus::Cancelled);
        }
        Ok(
            match (
                row.try_get::<String, _>("upload")?.as_str(),
                row.try_get::<String, _>("media")?.as_str(),
            ) {
                ("created", _) => UploadStatus::AwaitingUpload,
                ("failed" | "expired", _) => UploadStatus::Cancelled,
                (_, "review") => UploadStatus::InReview,
                (_, "ready") => UploadStatus::Ready,
                (_, "rejected") => UploadStatus::Rejected,
                _ => UploadStatus::Processing,
            },
        )
    }

    async fn media_of_upload(
        &self,
        anonymous: Anonymous,
        upload_id: Uuid,
    ) -> Result<u64, AppError> {
        sqlx::query_scalar(
            "SELECT media_id FROM upload_sessions WHERE resource_id = ? AND anonymous_session_id = ?",
        )
        .bind(upload_id.as_bytes().to_vec())
        .bind(anonymous.id)
        .fetch_optional(self.pool())
        .await?
        .ok_or(AppError::NotFound)
    }

    pub async fn cancel_upload(
        &self,
        anonymous: Anonymous,
        upload_id: Uuid,
    ) -> Result<(), AppError> {
        let media = self.media_of_upload(anonymous, upload_id).await?;
        let mut transaction = self.pool().begin().await?;
        media::lock(&mut transaction, media).await?;
        media::revoke_and_mark_for_deletion(&mut transaction, media).await?;
        transaction.commit().await?;
        Ok(())
    }
}

/// RFC 3339 in UTC. Sessions always run in UTC.
async fn expiry(connection: &mut sqlx::MySqlConnection, media: u64) -> Result<String, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT DATE_FORMAT(expires_at, '%Y-%m-%dT%H:%i:%s.%fZ') FROM media_files WHERE id = ?",
    )
    .bind(media)
    .fetch_one(connection)
    .await
}

fn uuid_column(row: &sqlx::mysql::MySqlRow, column: &str) -> Result<Uuid, AppError> {
    Uuid::from_slice(&row.try_get::<Vec<u8>, _>(column)?).map_err(|_| AppError::Unavailable)
}
