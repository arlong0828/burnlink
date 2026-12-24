//! Moderation and administration. Identity comes only from the OIDC provider; accounts are
//! provisioned outside of the application. Every change writes its audit entry in the same
//! transaction.

use crate::{
    AppError,
    tokens::{KEY_VERSION, Purpose, TokenKey, encode, equal, is_well_formed, new_token},
};
use securelink_infrastructure::{
    Dependencies, MySqlPool,
    audit::{self, AuditEntry, Severity},
    media,
    moderation::{self, Decision, DecisionOutcome},
    oidc::{LoginBinding, OidcClient, OidcError},
    rate_limit::{self, RateLimit},
    storage::ObjectStore,
};
use serde::Serialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::{MySqlConnection, Row, mysql::MySqlRow};
use std::{
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use utoipa::ToSchema;
use uuid::Uuid;

const LOGIN_TTL_SECONDS: u32 = 300;
const LOGINS_PER_MINUTE: u32 = 10;
const MAX_PAGE: u32 = 100;
const MAX_PREVIEW_BYTES: u64 = 5_000_000;
const PREVIEW_TYPES: [&str; 3] = ["image/jpeg", "image/png", "image/webp"];

pub struct Admin {
    dependencies: Arc<Dependencies>,
    store: ObjectStore,
    oidc: OidcClient,
    tokens: TokenKey,
    pub session_seconds: u32,
}

/// An enabled account with a valid session. The role is read again for every request.
#[derive(Debug, Clone, Copy)]
pub struct AdminIdentity {
    id: u64,
    administrator: bool,
}

impl AdminIdentity {
    pub fn role(&self) -> &'static str {
        if self.administrator {
            "administrator"
        } else {
            "reviewer"
        }
    }

    fn require_administrator(&self) -> Result<(), AppError> {
        self.administrator
            .then_some(())
            .ok_or(AppError::Forbidden("administrator_required"))
    }
}

pub struct AdminSession {
    /// For the cookie.
    pub token: String,
}

#[derive(Serialize, ToSchema)]
pub struct Page<T> {
    pub items: Vec<T>,
    /// Pass as `cursor` for older entries.
    pub next_cursor: Option<u64>,
}

#[derive(Serialize, ToSchema)]
pub struct MediaItem {
    pub media_id: Uuid,
    pub kind: String,
    pub status: String,
    pub moderation_status: String,
    pub deletion_status: String,
    pub decision_reason: Option<String>,
    pub bytes: u64,
    pub created_at: String,
    pub expires_at: String,
    pub version: u64,
    pub open_reports: i64,
    pub held: bool,
    /// Only administrators may preview or decide.
    pub restricted: bool,
    pub has_preview: bool,
}

#[derive(Serialize, ToSchema)]
pub struct ReportItem {
    pub report_id: Uuid,
    pub media_id: Option<Uuid>,
    pub category: String,
    pub description: String,
    pub status: String,
    pub created_at: String,
    pub resolved_at: Option<String>,
    pub version: u64,
}

#[derive(Serialize, ToSchema)]
pub struct HoldView {
    pub hold_id: Uuid,
    pub media_id: Uuid,
    pub case_id: String,
    pub status: String,
    pub authority_reference: String,
    pub legal_basis: String,
    pub scope: String,
    pub reason: String,
    pub review_at: String,
    pub retain_until: String,
    pub version: u64,
}

#[derive(Serialize, ToSchema)]
pub struct SecurityEvent {
    pub event_type: String,
    pub severity: String,
    pub request_id: Option<String>,
    #[schema(value_type = Object)]
    pub details: serde_json::Value,
    pub created_at: String,
}

pub struct ReportResolution<'a> {
    pub status: &'a str,
    pub reason: &'a str,
    pub expected_version: u64,
}

pub struct MediaReview<'a> {
    pub approve: bool,
    pub reason: &'a str,
    pub expected_version: u64,
}

pub struct HoldRequest<'a> {
    pub case_id: &'a str,
    pub authority_reference: &'a str,
    pub legal_basis: &'a str,
    pub scope: &'a str,
    pub reason: &'a str,
    pub review_in_days: u32,
    pub retain_days: u32,
}

/// Held media and open child safety cases are limited to administrators.
macro_rules! restricted {
    () => {
        "(EXISTS (SELECT 1 FROM legal_holds h WHERE h.media_id = m.id AND h.status = 'active') \
         OR EXISTS (SELECT 1 FROM reports c WHERE c.media_id = m.id AND c.category = 'child_safety' \
            AND c.status <> 'dismissed'))"
    };
}

fn text(value: &str, max: usize) -> Result<&str, AppError> {
    let value = value.trim();
    if value.is_empty() || value.chars().count() > max || value.chars().any(char::is_control) {
        return Err(AppError::Invalid("invalid_text"));
    }
    Ok(value)
}

fn uuid(row: &MySqlRow, column: &str) -> Result<Uuid, AppError> {
    Uuid::from_slice(&row.try_get::<Vec<u8>, _>(column)?).map_err(|_| AppError::Unavailable)
}

/// The query fetches one row more than the page holds.
fn page<T>(
    mut rows: Vec<MySqlRow>,
    limit: u32,
    map: impl Fn(&MySqlRow) -> Result<T, AppError>,
) -> Result<Page<T>, AppError> {
    let limit = limit as usize;
    let more = rows.len() > limit;
    rows.truncate(limit);
    let next_cursor = match rows.last() {
        Some(last) if more => Some(last.try_get("id")?),
        _ => None,
    };
    Ok(Page {
        items: rows.iter().map(map).collect::<Result<_, _>>()?,
        next_cursor,
    })
}

impl Admin {
    pub fn new(
        dependencies: Arc<Dependencies>,
        store: ObjectStore,
        oidc: OidcClient,
        tokens: TokenKey,
        session_seconds: u32,
    ) -> Self {
        Self {
            dependencies,
            store,
            oidc,
            tokens,
            session_seconds,
        }
    }

    fn pool(&self) -> &MySqlPool {
        self.dependencies.mysql()
    }

    async fn limit_logins(&self, client: &str) -> Result<(), AppError> {
        let redis = self.dependencies.redis();
        match rate_limit::hit(redis, "admin-login", client, LOGINS_PER_MINUTE, 60).await {
            Ok(RateLimit::Allowed) => Ok(()),
            Ok(RateLimit::Limited(seconds)) => Err(AppError::RateLimited(seconds)),
            Err(_) => Err(AppError::Unavailable),
        }
    }

    /// Everything derives from a random value that only the starting browser holds.
    fn login_values(&self, browser: &str) -> [String; 4] {
        let derive = |purpose| encode(&self.tokens.hash(purpose, &[browser.as_bytes()]));
        let verifier = derive(Purpose::LoginVerifier);
        let challenge = encode(&Sha256::digest(verifier.as_bytes()));
        [
            derive(Purpose::LoginState),
            derive(Purpose::LoginNonce),
            verifier,
            challenge,
        ]
    }

    /// Returns the value for the login cookie and the provider's address.
    pub async fn start_login(&self, client: &str) -> Result<(String, String), AppError> {
        self.limit_logins(client).await?;
        let browser = new_token().map_err(|_| AppError::Unavailable)?;
        let [state, nonce, code_verifier, code_challenge] = self.login_values(&browser);
        let url = self
            .oidc
            .authorization_url(&LoginBinding {
                state: &state,
                nonce: &nonce,
                code_verifier: &code_verifier,
                code_challenge: &code_challenge,
            })
            .await
            .map_err(|error| {
                tracing::error!(event = "admin_login_unavailable", code = error.code());
                AppError::Unavailable
            })?;
        let redis = self.dependencies.redis();
        rate_limit::claim_once(redis, "login", &state, LOGIN_TTL_SECONDS)
            .await
            .map_err(|_| AppError::Unavailable)?;
        Ok((browser, url))
    }

    /// All refusals look alike to the caller; the cause is in the security events.
    pub async fn finish_login(
        &self,
        client: &str,
        browser: &str,
        state: &str,
        code: &str,
        request_id: &str,
    ) -> Result<AdminSession, AppError> {
        self.limit_logins(client).await?;
        let refused = match self.authenticate(browser, state, code).await? {
            Ok(admin) => {
                let token = new_token().map_err(|_| AppError::Unavailable)?;
                let mut transaction = self.pool().begin().await?;
                sqlx::query(
                    "INSERT INTO auth_sessions (token_hash, key_version, kind, admin_id, authorization_version, expires_at) \
                     VALUES (?, ?, 'admin', ?, 1, NOW(6) + INTERVAL ? SECOND)",
                )
                .bind(self.session_hash(&token))
                .bind(KEY_VERSION)
                .bind(admin)
                .bind(self.session_seconds)
                .execute(&mut *transaction)
                .await?;
                audit::security_event(
                    &mut *transaction,
                    "admin_login",
                    Severity::Info,
                    request_id,
                    json!({ "admin": admin }).to_string(),
                )
                .await?;
                transaction.commit().await?;
                return Ok(AdminSession { token });
            }
            Err(reason) => reason,
        };
        tracing::warn!(event = "admin_login_refused", request_id, reason = refused);
        audit::security_event(
            self.pool(),
            "admin_login_refused",
            Severity::Warning,
            request_id,
            json!({ "reason": refused }).to_string(),
        )
        .await?;
        Err(AppError::Forbidden("login_failed"))
    }

    async fn authenticate(
        &self,
        browser: &str,
        state: &str,
        code: &str,
    ) -> Result<Result<u64, &'static str>, AppError> {
        let [expected, nonce, code_verifier, code_challenge] = self.login_values(browser);
        if !is_well_formed(browser) || !equal(expected.as_bytes(), state.as_bytes()) {
            return Ok(Err("state_mismatch"));
        }
        let open = rate_limit::take(self.dependencies.redis(), "login", &expected)
            .await
            .map_err(|_| AppError::Unavailable)?;
        if !open {
            return Ok(Err("login_expired_or_replayed"));
        }
        if code.is_empty() || code.len() > 4096 {
            return Ok(Err("code_missing"));
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| AppError::Unavailable)?
            .as_secs();
        let binding = LoginBinding {
            state: &expected,
            nonce: &nonce,
            code_verifier: &code_verifier,
            code_challenge: &code_challenge,
        };
        let identity = match self.oidc.verify_code(code, &binding, now).await {
            Ok(identity) => identity,
            Err(OidcError::Unavailable) => return Err(AppError::Unavailable),
            Err(error) => return Ok(Err(error.code())),
        };
        let account: Option<(u64, bool)> = sqlx::query_as(
            "SELECT id, disabled_at IS NULL FROM admin_users WHERE issuer = ? AND subject = ?",
        )
        .bind(identity.issuer)
        .bind(identity.subject)
        .fetch_optional(self.pool())
        .await?;
        Ok(match account {
            Some((id, true)) => Ok(id),
            Some((_, false)) => Err("account_disabled"),
            None => Err("account_unknown"),
        })
    }

    pub async fn identity(&self, token: &str) -> Result<AdminIdentity, AppError> {
        if !is_well_formed(token) {
            return Err(AppError::Unauthenticated);
        }
        let (id, administrator) = sqlx::query_as(
            "SELECT u.id, u.role = 'administrator' FROM auth_sessions s \
             JOIN admin_users u ON u.id = s.admin_id \
             WHERE s.kind = 'admin' AND s.token_hash = ? AND s.revoked_at IS NULL \
             AND s.expires_at > NOW(6) AND u.disabled_at IS NULL",
        )
        .bind(self.session_hash(token))
        .fetch_optional(self.pool())
        .await?
        .ok_or(AppError::Unauthenticated)?;
        Ok(AdminIdentity { id, administrator })
    }

    pub async fn end_session(&self, token: &str) -> Result<(), AppError> {
        sqlx::query("UPDATE auth_sessions SET revoked_at = NOW(6) WHERE kind = 'admin' AND token_hash = ? AND revoked_at IS NULL")
            .bind(self.session_hash(token))
            .execute(self.pool())
            .await?;
        Ok(())
    }

    pub fn csrf_token(&self, session: &str) -> String {
        encode(&self.tokens.hash(Purpose::AdminCsrf, &[session.as_bytes()]))
    }

    pub fn csrf_matches(&self, session: &str, presented: &str) -> bool {
        equal(self.csrf_token(session).as_bytes(), presented.as_bytes())
    }

    fn session_hash(&self, token: &str) -> Vec<u8> {
        self.tokens
            .hash(Purpose::AdminSession, &[token.as_bytes()])
            .to_vec()
    }

    pub async fn list_media(
        &self,
        _: AdminIdentity,
        status: Option<&str>,
        media_id: Option<Uuid>,
        cursor: Option<u64>,
        limit: u32,
    ) -> Result<Page<MediaItem>, AppError> {
        let limit = limit.clamp(1, MAX_PAGE);
        let resource = media_id.map(|id| id.as_bytes().to_vec());
        let rows = sqlx::query(concat!(
            "SELECT m.id, m.resource_id, CAST(m.kind AS CHAR) AS kind, CAST(m.status AS CHAR) AS status, \
             CAST(m.moderation_status AS CHAR) AS moderation_status, \
             CAST(m.deletion_status AS CHAR) AS deletion_status, m.decision_reason, m.size, m.version, \
             DATE_FORMAT(m.created_at, '%Y-%m-%dT%H:%i:%s.%fZ') AS created_at, \
             DATE_FORMAT(m.expires_at, '%Y-%m-%dT%H:%i:%s.%fZ') AS expires_at, \
             (SELECT COUNT(*) FROM reports r WHERE r.media_id = m.id AND r.status IN ('new', 'triaged')) AS open_reports, \
             EXISTS (SELECT 1 FROM legal_holds a WHERE a.media_id = m.id AND a.status = 'active') AS held, \
             EXISTS (SELECT 1 FROM media_variants v WHERE v.media_id = m.id AND v.kind = 'thumbnail') AS has_preview, ",
            restricted!(),
            " AS restricted FROM media_files m \
             WHERE (? IS NULL OR m.id < ?) AND (? IS NULL OR m.status = ?) AND (? IS NULL OR m.resource_id = ?) \
             ORDER BY m.id DESC LIMIT ?"
        ))
        .bind(cursor)
        .bind(cursor)
        .bind(status)
        .bind(status)
        .bind(resource.clone())
        .bind(resource)
        .bind(limit + 1)
        .fetch_all(self.pool())
        .await?;
        page(rows, limit, |row| {
            Ok(MediaItem {
                media_id: uuid(row, "resource_id")?,
                kind: row.try_get("kind")?,
                status: row.try_get("status")?,
                moderation_status: row.try_get("moderation_status")?,
                deletion_status: row.try_get("deletion_status")?,
                decision_reason: row.try_get("decision_reason")?,
                bytes: row.try_get("size")?,
                created_at: row.try_get("created_at")?,
                expires_at: row.try_get("expires_at")?,
                version: row.try_get("version")?,
                open_reports: row.try_get("open_reports")?,
                held: row.try_get("held")?,
                restricted: row.try_get("restricted")?,
                has_preview: row.try_get("has_preview")?,
            })
        })
    }

    pub async fn list_reports(
        &self,
        _: AdminIdentity,
        status: Option<&str>,
        cursor: Option<u64>,
        limit: u32,
    ) -> Result<Page<ReportItem>, AppError> {
        let limit = limit.clamp(1, MAX_PAGE);
        let rows = sqlx::query(
            "SELECT r.id, r.resource_id, m.resource_id AS media, CAST(r.category AS CHAR) AS category, \
             r.description, CAST(r.status AS CHAR) AS status, r.version, \
             DATE_FORMAT(r.created_at, '%Y-%m-%dT%H:%i:%s.%fZ') AS created_at, \
             DATE_FORMAT(r.resolved_at, '%Y-%m-%dT%H:%i:%s.%fZ') AS resolved_at \
             FROM reports r LEFT JOIN media_files m ON m.id = r.media_id \
             WHERE (? IS NULL OR r.id < ?) AND (? IS NULL OR r.status = ?) ORDER BY r.id DESC LIMIT ?",
        )
        .bind(cursor)
        .bind(cursor)
        .bind(status)
        .bind(status)
        .bind(limit + 1)
        .fetch_all(self.pool())
        .await?;
        page(rows, limit, |row| {
            Ok(ReportItem {
                report_id: uuid(row, "resource_id")?,
                media_id: row
                    .try_get::<Option<Vec<u8>>, _>("media")?
                    .and_then(|bytes| Uuid::from_slice(&bytes).ok()),
                category: row.try_get("category")?,
                description: row.try_get("description")?,
                status: row.try_get("status")?,
                created_at: row.try_get("created_at")?,
                resolved_at: row.try_get("resolved_at")?,
                version: row.try_get("version")?,
            })
        })
    }

    pub async fn list_holds(
        &self,
        actor: AdminIdentity,
        cursor: Option<u64>,
        limit: u32,
    ) -> Result<Page<HoldView>, AppError> {
        actor.require_administrator()?;
        let limit = limit.clamp(1, MAX_PAGE);
        let rows = sqlx::query(
            "SELECT h.id, h.resource_id, m.resource_id AS media, h.case_id, CAST(h.status AS CHAR) AS status, \
             h.authority_reference, h.legal_basis, h.scope, h.reason, h.version, \
             DATE_FORMAT(h.review_at, '%Y-%m-%dT%H:%i:%s.%fZ') AS review_at, \
             DATE_FORMAT(h.retain_until, '%Y-%m-%dT%H:%i:%s.%fZ') AS retain_until \
             FROM legal_holds h JOIN media_files m ON m.id = h.media_id \
             WHERE (? IS NULL OR h.id < ?) ORDER BY h.id DESC LIMIT ?",
        )
        .bind(cursor)
        .bind(cursor)
        .bind(limit + 1)
        .fetch_all(self.pool())
        .await?;
        page(rows, limit, |row| {
            Ok(HoldView {
                hold_id: uuid(row, "resource_id")?,
                media_id: uuid(row, "media")?,
                case_id: row.try_get("case_id")?,
                status: row.try_get("status")?,
                authority_reference: row.try_get("authority_reference")?,
                legal_basis: row.try_get("legal_basis")?,
                scope: row.try_get("scope")?,
                reason: row.try_get("reason")?,
                review_at: row.try_get("review_at")?,
                retain_until: row.try_get("retain_until")?,
                version: row.try_get("version")?,
            })
        })
    }

    pub async fn list_security_events(
        &self,
        actor: AdminIdentity,
        cursor: Option<u64>,
        limit: u32,
    ) -> Result<Page<SecurityEvent>, AppError> {
        actor.require_administrator()?;
        let limit = limit.clamp(1, MAX_PAGE);
        let rows = sqlx::query(
            "SELECT id, event_type, CAST(severity AS CHAR) AS severity, request_id, \
             CAST(safe_details AS CHAR) AS details, \
             DATE_FORMAT(created_at, '%Y-%m-%dT%H:%i:%s.%fZ') AS created_at \
             FROM security_events WHERE (? IS NULL OR id < ?) ORDER BY id DESC LIMIT ?",
        )
        .bind(cursor)
        .bind(cursor)
        .bind(limit + 1)
        .fetch_all(self.pool())
        .await?;
        page(rows, limit, |row| {
            Ok(SecurityEvent {
                event_type: row.try_get("event_type")?,
                severity: row.try_get("severity")?,
                request_id: row.try_get("request_id")?,
                details: serde_json::from_str(&row.try_get::<String, _>("details")?)
                    .map_err(|_| AppError::Unavailable)?,
                created_at: row.try_get("created_at")?,
            })
        })
    }

    /// The scanned and re-encoded thumbnail; originals are never served. Viewing is audited.
    pub async fn preview(
        &self,
        actor: AdminIdentity,
        media_id: Uuid,
        request_id: &str,
    ) -> Result<(String, Vec<u8>), AppError> {
        let row = sqlx::query(concat!(
            "SELECT v.object_key, v.mime, ",
            restricted!(),
            " AS restricted FROM media_files m JOIN media_variants v ON v.media_id = m.id AND v.kind = 'thumbnail' \
             WHERE m.resource_id = ? ORDER BY v.generation DESC LIMIT 1"
        ))
        .bind(media_id.as_bytes().to_vec())
        .fetch_optional(self.pool())
        .await?
        .ok_or(AppError::NotFound)?;
        if row.try_get("restricted")? {
            actor.require_administrator()?;
        }
        let mime: String = row.try_get("mime")?;
        if !PREVIEW_TYPES.contains(&mime.as_str()) {
            return Err(AppError::NotFound);
        }
        // Recorded first: a failed read is noted once too often, never once too few.
        audit::record(
            self.pool(),
            AuditEntry {
                admin_id: actor.id,
                action: "media.previewed",
                target: media_id.as_bytes(),
                request_id,
                reason: "preview",
                safe_diff: "{}".into(),
            },
        )
        .await?;
        let key: String = row.try_get("object_key")?;
        let bytes = self
            .store
            .read_private_small(&key, MAX_PREVIEW_BYTES)
            .await
            .map_err(|_| AppError::Unavailable)?;
        Ok((mime, bytes))
    }

    pub async fn resolve_report(
        &self,
        actor: AdminIdentity,
        report_id: Uuid,
        resolution: &ReportResolution<'_>,
        request_id: &str,
    ) -> Result<(), AppError> {
        let reason = text(resolution.reason, 500)?;
        let mut transaction = self.pool().begin().await?;
        let (id, status, version): (u64, String, u64) = sqlx::query_as(
            "SELECT id, CAST(status AS CHAR), version FROM reports WHERE resource_id = ? FOR UPDATE",
        )
        .bind(report_id.as_bytes().to_vec())
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(AppError::NotFound)?;
        if version != resolution.expected_version {
            return Err(AppError::StaleVersion);
        }
        if !matches!(
            (status.as_str(), resolution.status),
            ("new", "triaged") | ("triaged", "actioned" | "dismissed")
        ) {
            return Err(AppError::Conflict("invalid_transition"));
        }
        sqlx::query(
            "UPDATE reports SET status = ?, assigned_admin_id = ?, version = version + 1, \
             resolved_at = IF(? = 'triaged', NULL, NOW(6)) WHERE id = ?",
        )
        .bind(resolution.status)
        .bind(actor.id)
        .bind(resolution.status)
        .bind(id)
        .execute(&mut *transaction)
        .await?;
        audit::record(
            &mut *transaction,
            AuditEntry {
                admin_id: actor.id,
                action: "report.updated",
                target: report_id.as_bytes(),
                request_id,
                reason,
                safe_diff: json!({ "status": [status, resolution.status] }).to_string(),
            },
        )
        .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Resolves the public ID and takes the row lock every change of a media item needs.
    async fn lock_media(
        connection: &mut MySqlConnection,
        media_id: Uuid,
    ) -> Result<(u64, u64, String), AppError> {
        sqlx::query_as(
            "SELECT id, version, CAST(deletion_status AS CHAR) FROM media_files WHERE resource_id = ? FOR UPDATE",
        )
        .bind(media_id.as_bytes().to_vec())
        .fetch_optional(connection)
        .await?
        .ok_or(AppError::NotFound)
    }

    pub async fn review_media(
        &self,
        actor: AdminIdentity,
        media_id: Uuid,
        review: &MediaReview<'_>,
        request_id: &str,
    ) -> Result<(), AppError> {
        let reason = text(review.reason, 500)?;
        let mut transaction = self.pool().begin().await?;
        let (id, version, _) = Self::lock_media(&mut transaction, media_id).await?;
        if version != review.expected_version {
            return Err(AppError::StaleVersion);
        }
        let restricted: bool = sqlx::query_scalar(concat!(
            "SELECT ",
            restricted!(),
            " FROM media_files m WHERE m.id = ?"
        ))
        .bind(id)
        .fetch_one(&mut *transaction)
        .await?;
        if restricted {
            actor.require_administrator()?;
        }
        let (decision, action) = if review.approve {
            (Decision::Approve, "media.approved")
        } else {
            (Decision::Reject, "media.rejected")
        };
        match moderation::decide(&mut transaction, id, decision, reason).await? {
            DecisionOutcome::Applied => {}
            DecisionOutcome::NotInReview => return Err(AppError::Conflict("not_in_review")),
            DecisionOutcome::NotProcessed => return Err(AppError::Conflict("not_processed")),
        }
        audit::record(
            &mut *transaction,
            AuditEntry {
                admin_id: actor.id,
                action,
                target: media_id.as_bytes(),
                request_id,
                reason,
                safe_diff: json!({ "version": version }).to_string(),
            },
        )
        .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Ends all access at once; the worker removes the objects afterwards.
    pub async fn take_down(
        &self,
        actor: AdminIdentity,
        media_id: Uuid,
        reason: &str,
        request_id: &str,
    ) -> Result<(), AppError> {
        actor.require_administrator()?;
        let reason = text(reason, 500)?;
        let mut transaction = self.pool().begin().await?;
        let (id, _, deletion) = Self::lock_media(&mut transaction, media_id).await?;
        if deletion != "active" {
            return Err(AppError::Conflict("already_removed"));
        }
        media::revoke_and_mark_for_deletion(&mut transaction, id).await?;
        audit::record(
            &mut *transaction,
            AuditEntry {
                admin_id: actor.id,
                action: "media.taken_down",
                target: media_id.as_bytes(),
                request_id,
                reason,
                safe_diff: json!({ "deletion_status": [deletion, "delete_pending"] }).to_string(),
            },
        )
        .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Isolates the media and keeps its objects. Access ends permanently: releasing the hold
    /// only lets the deletion continue.
    pub async fn create_hold(
        &self,
        actor: AdminIdentity,
        media_id: Uuid,
        hold: &HoldRequest<'_>,
        request_id: &str,
    ) -> Result<Uuid, AppError> {
        actor.require_administrator()?;
        let reason = text(hold.reason, 500)?;
        if !(1..=3650).contains(&hold.retain_days)
            || !(1..=hold.retain_days).contains(&hold.review_in_days)
        {
            return Err(AppError::Invalid("invalid_period"));
        }
        let hold_id = Uuid::new_v4();
        let mut transaction = self.pool().begin().await?;
        let (id, _, deletion) = Self::lock_media(&mut transaction, media_id).await?;
        // From here on objects may already be gone, so preservation cannot be promised.
        if deletion == "deleting" || deletion == "deleted" {
            return Err(AppError::Conflict("deletion_started"));
        }
        media::revoke_and_mark_for_deletion(&mut transaction, id).await?;
        let inserted = sqlx::query(
            "INSERT INTO legal_holds (resource_id, media_id, case_id, authority_reference, legal_basis, \
             scope, reason, starts_at, review_at, retain_until, created_by) \
             VALUES (?, ?, ?, ?, ?, ?, ?, NOW(6), NOW(6) + INTERVAL ? DAY, NOW(6) + INTERVAL ? DAY, ?)",
        )
        .bind(hold_id.as_bytes().to_vec())
        .bind(id)
        .bind(text(hold.case_id, 128)?)
        .bind(text(hold.authority_reference, 255)?)
        .bind(text(hold.legal_basis, 500)?)
        .bind(text(hold.scope, 500)?)
        .bind(reason)
        .bind(hold.review_in_days)
        .bind(hold.retain_days)
        .bind(actor.id)
        .execute(&mut *transaction)
        .await;
        match inserted {
            Ok(_) => {}
            Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
                return Err(AppError::Conflict("hold_exists"));
            }
            Err(error) => return Err(error.into()),
        }
        audit::record(
            &mut *transaction,
            AuditEntry {
                admin_id: actor.id,
                action: "hold.created",
                target: media_id.as_bytes(),
                request_id,
                reason,
                safe_diff: json!({ "hold": hold_id, "retain_days": hold.retain_days }).to_string(),
            },
        )
        .await?;
        transaction.commit().await?;
        Ok(hold_id)
    }

    pub async fn release_hold(
        &self,
        actor: AdminIdentity,
        hold_id: Uuid,
        expected_version: u64,
        reason: &str,
        request_id: &str,
    ) -> Result<(), AppError> {
        actor.require_administrator()?;
        let reason = text(reason, 500)?;
        let resource = hold_id.as_bytes().to_vec();
        let media: u64 =
            sqlx::query_scalar("SELECT media_id FROM legal_holds WHERE resource_id = ?")
                .bind(resource.clone())
                .fetch_optional(self.pool())
                .await?
                .ok_or(AppError::NotFound)?;
        let mut transaction = self.pool().begin().await?;
        media::lock(&mut transaction, media).await?;
        let (status, version): (String, u64) = sqlx::query_as(
            "SELECT CAST(status AS CHAR), version FROM legal_holds WHERE resource_id = ?",
        )
        .bind(resource.clone())
        .fetch_one(&mut *transaction)
        .await?;
        if version != expected_version {
            return Err(AppError::StaleVersion);
        }
        if status != "active" {
            return Err(AppError::Conflict("already_released"));
        }
        sqlx::query(
            "UPDATE legal_holds SET status = 'released', released_by = ?, released_at = NOW(6), \
             version = version + 1 WHERE resource_id = ?",
        )
        .bind(actor.id)
        .bind(resource)
        .execute(&mut *transaction)
        .await?;
        audit::record(
            &mut *transaction,
            AuditEntry {
                admin_id: actor.id,
                action: "hold.released",
                target: hold_id.as_bytes(),
                request_id,
                reason,
                safe_diff: json!({ "status": ["active", "released"] }).to_string(),
            },
        )
        .await?;
        transaction.commit().await?;
        Ok(())
    }
}
