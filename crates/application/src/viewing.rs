//! Anonymous viewing. A view is spent only by `open_share`, inside one transaction, and every
//! deadline is fixed at that moment by the database clock.

use crate::{
    Anonymous, AppError, Application,
    links::rfc3339,
    tokens::{KEY_VERSION, Purpose, encode, is_share_code, is_well_formed, new_token},
    uploads::valid_idempotency_key,
};
use bytes::Bytes;
use futures_util::{Stream, stream};
use securelink_infrastructure::{password::PasswordHasher, storage::ObjectReader};
use sqlx::{MySql, MySqlConnection, MySqlPool, QueryBuilder, Row, pool::PoolConnection};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};
use tokio::{
    sync::watch,
    time::{Instant, MissedTickBehavior},
};
use uuid::Uuid;

/// Attempts on one link by everybody together, as a multiple of the limit for one client.
const LINK_ATTEMPT_FACTOR: u32 = 20;
/// Openings that may use a database connection at the same time.
pub(crate) const PARALLEL_OPENINGS: usize = 4;
/// A stream ends when its last successful check is older, so within half a second of a
/// revocation even if the database stops answering.
const MAX_PROOF_AGE: Duration = Duration::from_millis(450);

pub struct ViewingSettings {
    pub passwords: PasswordHasher,
    pub session_seconds: u32,
    pub password_grant_seconds: u32,
    /// For one client on one link.
    pub password_attempts_per_minute: u32,
    pub requests_per_minute: u32,
    pub max_streams: u32,
    pub max_streams_per_session: u32,
    pub range_max_bytes: u32,
    pub chunk_bytes: u32,
    /// Interval of the shared check of all active streams.
    pub recheck: Duration,
    pub idle_timeout: Duration,
}

/// Everything the viewer page may know. Times come from the server; the page only needs
/// their distance.
pub struct ViewState {
    pub alias: String,
    pub server_now: String,
    pub expires_at: String,
    pub burn_at: Option<String>,
    pub kind: String,
    pub mime: String,
    pub width: u32,
    pub height: u32,
    pub download_assistance: bool,
}

/// An authorized object read. The byte range is chosen by the caller.
pub struct ViewStream {
    session: u64,
    object_key: String,
    pub mime: String,
    pub bytes: u64,
    authorized: Instant,
    deadline: Instant,
    slot: StreamSlot,
}

/// The transfer was cut because access ended or could not be confirmed.
#[derive(Debug)]
pub struct StreamEnded;

impl std::fmt::Display for StreamEnded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Access ended")
    }
}
impl std::error::Error for StreamEnded {}

/// Counts the active streams of this process. The deployment runs a single API process.
#[derive(Default)]
pub(crate) struct StreamSlots(Mutex<HashMap<u64, u32>>);

struct StreamSlot {
    slots: Arc<StreamSlots>,
    session: u64,
}

impl StreamSlots {
    fn acquire(self: &Arc<Self>, session: u64, per_session: u32, total: u32) -> Option<StreamSlot> {
        let mut active = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let own = active.get(&session).copied().unwrap_or(0);
        if own >= per_session || active.values().sum::<u32>() >= total {
            return None;
        }
        active.insert(session, own + 1);
        Some(StreamSlot {
            slots: self.clone(),
            session,
        })
    }
}

impl Drop for StreamSlot {
    fn drop(&mut self) {
        let mut active = self.slots.0.lock().unwrap_or_else(PoisonError::into_inner);
        match active.get_mut(&self.session) {
            Some(count) if *count > 1 => *count -= 1,
            _ => {
                active.remove(&self.session);
            }
        }
    }
}

/// The newest answer of the database about the sessions that were streaming when it was asked.
pub(crate) struct Proof {
    asked: Instant,
    live: HashMap<u64, bool>,
}

/// Checks all active streams with one query on its own connection. A query per stream would
/// compete with the other requests for connections, and a busy service would cut its viewers.
/// Ends with the last owner of `streams`. Must be called inside a Tokio runtime.
pub(crate) fn watch_sessions(
    pool: MySqlPool,
    streams: &Arc<StreamSlots>,
    interval: Duration,
) -> watch::Receiver<Proof> {
    let (sender, receiver) = watch::channel(Proof {
        asked: Instant::now(),
        live: HashMap::new(),
    });
    let streams = Arc::downgrade(streams);
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(interval);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut connection = None;
        loop {
            ticker.tick().await;
            let Some(streams) = streams.upgrade() else {
                return;
            };
            let sessions: Vec<u64> = streams
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .keys()
                .copied()
                .collect();
            drop(streams);
            if sessions.is_empty() {
                connection = None;
                continue;
            }
            let asked = Instant::now();
            let check = check_sessions(&pool, connection.take(), &sessions);
            match tokio::time::timeout(MAX_PROOF_AGE, check).await {
                Ok(Ok((used, live))) => {
                    connection = Some(used);
                    sender.send_replace(Proof { asked, live });
                }
                // The streams end on their own when their last proof is too old.
                _ => tracing::error!(event = "stream_check_failed"),
            }
        }
    });
    receiver
}

async fn check_sessions(
    pool: &MySqlPool,
    connection: Option<PoolConnection<MySql>>,
    sessions: &[u64],
) -> Result<(PoolConnection<MySql>, HashMap<u64, bool>), sqlx::Error> {
    let mut connection = match connection {
        Some(connection) => connection,
        None => {
            let mut connection = pool.acquire().await?;
            // An interrupted check must not leave a half-read answer in the pool.
            connection.close_on_drop();
            connection
        }
    };
    let mut query = QueryBuilder::new(LIVE_SESSIONS);
    let mut list = query.separated(", ");
    for session in sessions {
        list.push_bind(session);
    }
    query.push(")");
    let found: Vec<u64> = query
        .build_query_scalar()
        .fetch_all(&mut *connection)
        .await?;
    let mut live: HashMap<u64, bool> = sessions.iter().map(|session| (*session, false)).collect();
    live.extend(found.into_iter().map(|session| (session, true)));
    Ok((connection, live))
}

// Conditions shared by all queries on `share_links l JOIN media_files m`.
macro_rules! link_is_live {
    () => {
        "l.status IN ('ready', 'viewing') AND l.expires_at > NOW(6) \
         AND (l.burn_at IS NULL OR l.burn_at > NOW(6)) \
         AND m.status = 'ready' AND m.moderation_status = 'eligible' \
         AND m.deletion_status = 'active' AND m.expires_at > NOW(6)"
    };
}
macro_rules! session_is_live {
    () => {
        concat!(
            "v.revoked_at IS NULL AND v.expires_at > NOW(6) \
             AND v.authorization_version = l.authorization_version AND ",
            link_is_live!()
        )
    };
}

const FIND_LINK: &str = concat!(
    "SELECT l.id, l.media_id, l.password_hash, l.authorization_version \
     FROM share_links l JOIN media_files m ON m.id = l.media_id WHERE l.short_code = ? \
     AND (l.max_views IS NULL OR l.view_count < l.max_views) AND ",
    link_is_live!()
);

const FIND_CLAIM: &str = concat!(
    "SELECT l.id, l.media_id, ((l.max_views IS NULL OR l.view_count < l.max_views) AND ",
    link_is_live!(),
    ") OR EXISTS (SELECT 1 FROM view_sessions v WHERE v.link_id = l.id AND v.anonymous_session_id = ?) AS claim \
     FROM share_links l JOIN media_files m ON m.id = l.media_id WHERE l.short_code = ?"
);

const CURRENT_SESSION: &str = concat!(
    "SELECT v.id FROM view_sessions v JOIN share_links l ON l.id = v.link_id \
     JOIN media_files m ON m.id = l.media_id \
     WHERE v.link_id = ? AND v.anonymous_session_id = ? AND ",
    session_is_live!(),
    " ORDER BY v.id DESC LIMIT 1"
);

const STATE: &str = concat!(
    "SELECT v.viewer_alias, l.download_assistance, CAST(m.kind AS CHAR) AS kind, \
     p.mime, p.width, p.height, ",
    rfc3339!("NOW(6)"),
    " AS server_now, ",
    rfc3339!("v.expires_at"),
    " AS expires_at, ",
    rfc3339!("l.burn_at"),
    " AS burn_at, ",
    session_is_live!(),
    " AS live FROM view_sessions v JOIN share_links l ON l.id = v.link_id \
     JOIN media_files m ON m.id = l.media_id \
     LEFT JOIN media_variants p ON p.media_id = m.id AND p.kind = 'processed' \
     WHERE v.id = ? ORDER BY p.generation DESC LIMIT 1"
);

const AUTHORIZE_STREAM: &str = concat!(
    "SELECT v.id, p.object_key, p.mime, p.bytes, \
     CAST(GREATEST(TIMESTAMPDIFF(MICROSECOND, NOW(6), v.expires_at), 0) AS UNSIGNED) AS remaining \
     FROM view_sessions v JOIN share_links l ON l.id = v.link_id \
     JOIN media_files m ON m.id = l.media_id \
     JOIN media_variants p ON p.media_id = m.id AND p.kind = 'processed' \
     WHERE v.token_hash = ? AND v.anonymous_session_id = ? AND l.short_code = ? AND ",
    session_is_live!(),
    " ORDER BY p.generation DESC LIMIT 1"
);

// Followed by the list of sessions and a closing parenthesis.
const LIVE_SESSIONS: &str = concat!(
    "SELECT v.id FROM view_sessions v JOIN share_links l ON l.id = v.link_id \
     JOIN media_files m ON m.id = l.media_id WHERE ",
    session_is_live!(),
    " AND v.id IN ("
);

impl Application {
    /// Tells whether the link can be used at all. Changes nothing, so previews cost no view.
    /// Unknown, ended and unpublished links look the same.
    pub async fn share_available(&self, client: &str, code: &str) -> Result<(), AppError> {
        self.limit("share", client, self.settings.viewing.requests_per_minute)
            .await?;
        self.find_link(code).await.map(|_| ())
    }

    async fn find_link(&self, code: &str) -> Result<sqlx::mysql::MySqlRow, AppError> {
        if !is_share_code(code) {
            return Err(AppError::NotFound);
        }
        sqlx::query(FIND_LINK)
            .bind(code)
            .fetch_optional(self.pool())
            .await?
            .ok_or(AppError::NotFound)
    }

    /// Distinguishes the cookies of several links in one browser without exposing the code.
    pub fn link_tag(&self, code: &str) -> String {
        encode(&self.tokens.hash(Purpose::LinkTag, &[code.as_bytes()])[..9])
    }

    /// Returns the token for the grant cookie, or `None` when no password is needed.
    pub async fn verify_share_password(
        &self,
        anonymous: Anonymous,
        client: &str,
        code: &str,
        password: &str,
    ) -> Result<Option<String>, AppError> {
        let settings = &self.settings.viewing;
        self.limit("share", client, settings.requests_per_minute)
            .await?;
        let link = self.find_link(code).await?;
        let Some(hash) = link.try_get::<Option<String>, _>("password_hash")? else {
            return Ok(None);
        };
        let id: u64 = link.try_get("id")?;
        let attempts = settings.password_attempts_per_minute;
        self.limit("password", &format!("{id}:{client}"), attempts)
            .await?;
        // Slows down distributed guessing while leaving room for many legitimate viewers.
        self.limit(
            "password-link",
            &id.to_string(),
            attempts.saturating_mul(LINK_ATTEMPT_FACTOR),
        )
        .await?;
        // Longer input can never match and would only cost time.
        if password.len() > 512 || !settings.passwords.verify(password.to_owned(), hash).await? {
            return Err(AppError::Forbidden("wrong_password"));
        }
        let token = new_token().map_err(|_| AppError::Unavailable)?;
        // The version is the one the password was checked against, so a concurrent change of
        // the password leaves a useless grant.
        sqlx::query(
            "INSERT INTO auth_sessions (token_hash, key_version, kind, link_id, anonymous_session_id, \
             authorization_version, expires_at) \
             VALUES (?, ?, 'password_grant', ?, ?, ?, NOW(6) + INTERVAL ? SECOND)",
        )
        .bind(self.grant_hash(&token))
        .bind(KEY_VERSION)
        .bind(id)
        .bind(anonymous.id)
        .bind(link.try_get::<u64, _>("authorization_version")?)
        .bind(settings.password_grant_seconds)
        .execute(self.pool())
        .await?;
        Ok(Some(token))
    }

    /// Spends one view and fixes all deadlines, or returns the viewer's running session.
    /// The returned token replaces an earlier one, which covers a lost response.
    pub async fn open_share(
        &self,
        anonymous: Anonymous,
        client: &str,
        code: &str,
        grant: Option<&str>,
        idempotency_key: &str,
    ) -> Result<(String, ViewState), AppError> {
        self.limit("share", client, self.settings.viewing.requests_per_minute)
            .await?;
        if !valid_idempotency_key(idempotency_key) {
            return Err(AppError::Invalid("invalid_idempotency_key"));
        }
        if !is_share_code(code) {
            return Err(AppError::NotFound);
        }
        // Waits here instead of in the database, where a rush on one link would occupy the
        // connections of everybody else.
        let _permit = self
            .opening
            .acquire()
            .await
            .map_err(|_| AppError::Unavailable)?;
        // Turns away latecomers without a lock. Whoever may still have a claim is decided
        // again after the locks are held.
        let ids = sqlx::query(FIND_CLAIM)
            .bind(anonymous.id)
            .bind(code)
            .fetch_optional(self.pool())
            .await?
            .ok_or(AppError::NotFound)?;
        if !ids.try_get::<bool, _>("claim")? {
            return Err(AppError::NotFound);
        }
        let link: u64 = ids.try_get("id")?;
        let token = new_token().map_err(|_| AppError::Unavailable)?;
        let token_hash = self.view_hash(&token);
        let idempotency_hash = self
            .tokens
            .hash(Purpose::Idempotency, &[idempotency_key.as_bytes()])
            .to_vec();

        let mut transaction = self.pool().begin().await?;
        // Media before link, like every other change. Shared, so links do not block each other.
        sqlx::query("SELECT id FROM media_files WHERE id = ? FOR SHARE")
            .bind(ids.try_get::<u64, _>("media_id")?)
            .fetch_one(&mut *transaction)
            .await?;
        sqlx::query("SELECT id FROM share_links WHERE id = ? FOR UPDATE")
            .bind(link)
            .fetch_one(&mut *transaction)
            .await?;

        let running: Option<u64> = sqlx::query_scalar(CURRENT_SESSION)
            .bind(link)
            .bind(anonymous.id)
            .fetch_optional(&mut *transaction)
            .await?;
        if let Some(session) = running {
            sqlx::query("UPDATE view_sessions SET token_hash = ?, key_version = ? WHERE id = ?")
                .bind(token_hash)
                .bind(KEY_VERSION)
                .bind(session)
                .execute(&mut *transaction)
                .await?;
            let state = view_state(&mut transaction, session).await?;
            transaction.commit().await?;
            return Ok((token, state));
        }
        let repeated: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM view_sessions \
             WHERE link_id = ? AND anonymous_session_id = ? AND idempotency_hash = ?)",
        )
        .bind(link)
        .bind(anonymous.id)
        .bind(&idempotency_hash)
        .fetch_one(&mut *transaction)
        .await?;
        if repeated {
            return Err(AppError::Gone("session_ended"));
        }
        let current = sqlx::query(FIND_LINK)
            .bind(code)
            .fetch_optional(&mut *transaction)
            .await?
            .ok_or(AppError::NotFound)?;
        if current
            .try_get::<Option<String>, _>("password_hash")?
            .is_some()
            && !self
                .grant_is_valid(&mut transaction, link, anonymous, grant)
                .await?
        {
            return Err(AppError::Forbidden("password_required"));
        }
        let opened = sqlx::query(
            "UPDATE share_links SET view_count = view_count + 1, status = 'viewing', \
             first_viewed_at = COALESCE(first_viewed_at, NOW(6)), \
             burn_at = NOW(6) + INTERVAL burn_after_seconds SECOND \
             WHERE id = ? AND status IN ('ready', 'viewing') AND expires_at > NOW(6) \
             AND burn_at IS NULL AND (max_views IS NULL OR view_count < max_views)",
        )
        .bind(link)
        .execute(&mut *transaction)
        .await?;
        if opened.rows_affected() != 1 {
            return Err(AppError::NotFound);
        }
        let mut alias = [0_u8; 4];
        getrandom::fill(&mut alias).map_err(|_| AppError::Unavailable)?;
        let session = sqlx::query(
            "INSERT INTO view_sessions (resource_id, link_id, anonymous_session_id, token_hash, key_version, \
             authorization_version, expires_at, idempotency_hash, request_hash, viewer_alias) \
             SELECT ?, l.id, ?, ?, ?, l.authorization_version, \
             LEAST(NOW(6) + INTERVAL ? SECOND, l.expires_at, m.expires_at, COALESCE(l.burn_at, l.expires_at)), \
             ?, ?, ? FROM share_links l JOIN media_files m ON m.id = l.media_id WHERE l.id = ?",
        )
        .bind(Uuid::new_v4().as_bytes().to_vec())
        .bind(anonymous.id)
        .bind(token_hash)
        .bind(KEY_VERSION)
        .bind(self.settings.viewing.session_seconds)
        .bind(idempotency_hash)
        .bind(
            self.tokens
                .hash(Purpose::Request, &[b"share-open", code.as_bytes()])
                .to_vec(),
        )
        .bind(format!("V-{:08X}", u32::from_be_bytes(alias)))
        .bind(link)
        .execute(&mut *transaction)
        .await?
        .last_insert_id();
        let state = view_state(&mut transaction, session).await?;
        transaction.commit().await?;
        Ok((token, state))
    }

    async fn grant_is_valid(
        &self,
        connection: &mut MySqlConnection,
        link: u64,
        anonymous: Anonymous,
        grant: Option<&str>,
    ) -> Result<bool, AppError> {
        let Some(grant) = grant.filter(|grant| is_well_formed(grant)) else {
            return Ok(false);
        };
        Ok(sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM auth_sessions a JOIN share_links l ON l.id = a.link_id \
             WHERE a.token_hash = ? AND a.kind = 'password_grant' AND a.link_id = ? \
             AND a.anonymous_session_id = ? AND a.revoked_at IS NULL AND a.expires_at > NOW(6) \
             AND a.authorization_version = l.authorization_version)",
        )
        .bind(self.grant_hash(grant))
        .bind(link)
        .bind(anonymous.id)
        .fetch_one(connection)
        .await?)
    }

    /// The viewer's latest session on this link. Asking never extends it.
    pub async fn share_session(
        &self,
        anonymous: Anonymous,
        client: &str,
        code: &str,
    ) -> Result<ViewState, AppError> {
        self.limit("share", client, self.settings.viewing.requests_per_minute)
            .await?;
        if !is_share_code(code) {
            return Err(AppError::NotFound);
        }
        let session: u64 = sqlx::query_scalar(
            "SELECT v.id FROM view_sessions v JOIN share_links l ON l.id = v.link_id \
             WHERE l.short_code = ? AND v.anonymous_session_id = ? ORDER BY v.id DESC LIMIT 1",
        )
        .bind(code)
        .bind(anonymous.id)
        .fetch_optional(self.pool())
        .await?
        .ok_or(AppError::NotFound)?;
        let mut connection = self.pool().acquire().await.map_err(AppError::from)?;
        view_state(&mut connection, session).await
    }

    /// Checks everything against the database again; nothing is remembered between requests.
    pub async fn authorize_stream(
        &self,
        anonymous: Anonymous,
        code: &str,
        token: &str,
    ) -> Result<ViewStream, AppError> {
        if !is_share_code(code) || !is_well_formed(token) {
            return Err(AppError::Unauthenticated);
        }
        // Taken before the query, so the local deadline is never later than the real one.
        let asked = Instant::now();
        let row = sqlx::query(AUTHORIZE_STREAM)
            .bind(self.view_hash(token))
            .bind(anonymous.id)
            .bind(code)
            .fetch_optional(self.pool())
            .await?
            .ok_or(AppError::Gone("session_ended"))?;
        let session = row.try_get("id")?;
        let settings = &self.settings.viewing;
        Ok(ViewStream {
            session,
            object_key: row.try_get("object_key")?,
            mime: row.try_get("mime")?,
            bytes: row.try_get("bytes")?,
            authorized: asked,
            deadline: asked + Duration::from_micros(row.try_get("remaining")?),
            slot: self
                .streams
                .acquire(
                    session,
                    settings.max_streams_per_session,
                    settings.max_streams,
                )
                .ok_or(AppError::RateLimited(1))?,
        })
    }

    /// Sends the inclusive range in small pieces. Nothing is read ahead of the consumer, and
    /// nothing is handed over after the deadline, a revocation or a failed check.
    pub async fn read_stream(
        &self,
        view: ViewStream,
        first: u64,
        last: u64,
    ) -> Result<impl Stream<Item = Result<Bytes, StreamEnded>> + Send + 'static, AppError> {
        let lifetime = view.deadline.saturating_duration_since(Instant::now());
        let reader = self
            .store
            .read_private(&view.object_key, first, last, lifetime)
            .await
            .map_err(|_| {
                if Instant::now() >= view.deadline {
                    AppError::Gone("session_ended")
                } else {
                    AppError::Unavailable
                }
            })?;
        let settings = &self.settings.viewing;
        let transfer = Transfer {
            proof: self.proof.clone(),
            reader,
            session: view.session,
            deadline: view.deadline,
            checked: view.authorized,
            max_age: MAX_PROOF_AGE.max(settings.recheck * 2),
            idle_timeout: settings.idle_timeout,
            chunk_bytes: settings.chunk_bytes as usize,
            pending: Bytes::new(),
            _slot: view.slot,
        };
        Ok(stream::unfold(Some(transfer), |transfer| async move {
            let mut transfer = transfer?;
            match transfer.next().await {
                Ok(Some(chunk)) => Some((Ok(chunk), Some(transfer))),
                Ok(None) => None,
                // Dropping the transfer also cancels the read from storage.
                Err(error) => Some((Err(error), None)),
            }
        }))
    }

    fn grant_hash(&self, token: &str) -> Vec<u8> {
        self.tokens
            .hash(Purpose::PasswordGrant, &[token.as_bytes()])
            .to_vec()
    }

    fn view_hash(&self, token: &str) -> Vec<u8> {
        self.tokens
            .hash(Purpose::ViewSession, &[token.as_bytes()])
            .to_vec()
    }
}

struct Transfer {
    proof: watch::Receiver<Proof>,
    reader: ObjectReader,
    session: u64,
    deadline: Instant,
    checked: Instant,
    max_age: Duration,
    idle_timeout: Duration,
    chunk_bytes: usize,
    pending: Bytes,
    _slot: StreamSlot,
}

impl Transfer {
    async fn next(&mut self) -> Result<Option<Bytes>, StreamEnded> {
        let idle = Instant::now() + self.idle_timeout;
        loop {
            // Runs before every piece, also when a slow consumer returns after a long pause.
            {
                let proof = self.proof.borrow_and_update();
                if proof.asked > self.checked {
                    match proof.live.get(&self.session) {
                        Some(true) => self.checked = proof.asked,
                        Some(false) => return Err(StreamEnded),
                        // Asked before this stream was registered.
                        None => {}
                    }
                }
            }
            if self.checked.elapsed() >= self.max_age {
                return Err(StreamEnded);
            }
            if Instant::now() >= self.deadline {
                return Err(StreamEnded);
            }
            if !self.pending.is_empty() {
                let size = self.pending.len().min(self.chunk_bytes);
                return Ok(Some(self.pending.split_to(size)));
            }
            let wake = self.deadline.min(self.checked + self.max_age).min(idle);
            tokio::select! {
                chunk = self.reader.chunk() => match chunk {
                    // Checked again above before it is handed over.
                    Ok(Some(chunk)) => self.pending = chunk,
                    Ok(None) => return Ok(None),
                    Err(_) => return Err(StreamEnded),
                },
                // Evaluated above. Without a checker the proof simply grows too old.
                Ok(()) = self.proof.changed() => {}
                () = tokio::time::sleep_until(wake) => {
                    if Instant::now() >= idle {
                        return Err(StreamEnded);
                    }
                }
            }
        }
    }
}

async fn view_state(connection: &mut MySqlConnection, session: u64) -> Result<ViewState, AppError> {
    let row = sqlx::query(STATE)
        .bind(session)
        .fetch_one(connection)
        .await?;
    if !row.try_get::<bool, _>("live")? {
        return Err(AppError::Gone("session_ended"));
    }
    Ok(ViewState {
        alias: row.try_get("viewer_alias")?,
        server_now: row.try_get("server_now")?,
        expires_at: row.try_get("expires_at")?,
        burn_at: row.try_get("burn_at")?,
        kind: row.try_get("kind")?,
        mime: row.try_get("mime")?,
        width: row.try_get("width")?,
        height: row.try_get("height")?,
        download_assistance: row.try_get("download_assistance")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_slots_are_limited_and_returned() {
        let slots = Arc::new(StreamSlots::default());
        let first = slots.acquire(1, 2, 3);
        let second = slots.acquire(1, 2, 3);
        assert!(first.is_some() && second.is_some());
        assert!(slots.acquire(1, 2, 3).is_none());
        let other = slots.acquire(2, 2, 3);
        assert!(other.is_some());
        assert!(slots.acquire(3, 2, 3).is_none());
        drop(first);
        assert!(slots.acquire(1, 2, 3).is_some());
        drop((second, other));
        assert!(
            slots
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_empty()
        );
    }

    #[test]
    fn codes_have_one_exact_form() {
        assert!(is_share_code("abcdefghijklmnopqr-_0Q"));
        for code in [
            "",
            "short",
            "abcdefghijklmnopqr/_09",
            "abcdefghijklmnopqr-_09",
            "../../../../../../../.",
        ] {
            assert!(!is_share_code(code));
        }
    }
}
