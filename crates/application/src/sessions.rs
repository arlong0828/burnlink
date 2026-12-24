use crate::{
    AppError, Application,
    tokens::{KEY_VERSION, Purpose, encode, equal, is_well_formed, new_token},
};

/// A browser that holds a valid anonymous session cookie. It identifies nobody.
#[derive(Debug, Clone, Copy)]
pub struct Anonymous {
    pub(crate) id: u64,
}

impl Application {
    /// Returns the token for the cookie.
    pub async fn create_anonymous_session(&self, client: &str) -> Result<String, AppError> {
        self.limit("session", client, 30).await?;
        let token = new_token().map_err(|_| AppError::Unavailable)?;
        sqlx::query(
            "INSERT INTO anonymous_sessions (token_hash, key_version, expires_at) \
             VALUES (?, ?, NOW(6) + INTERVAL ? SECOND)",
        )
        .bind(self.anonymous_hash(&token))
        .bind(KEY_VERSION)
        .bind(self.settings.anonymous_session_seconds)
        .execute(self.pool())
        .await?;
        Ok(token)
    }

    pub async fn anonymous_session(&self, token: &str) -> Result<Anonymous, AppError> {
        if !is_well_formed(token) {
            return Err(AppError::Unauthenticated);
        }
        sqlx::query_scalar(
            "SELECT id FROM anonymous_sessions WHERE token_hash = ? AND expires_at > NOW(6)",
        )
        .bind(self.anonymous_hash(token))
        .fetch_optional(self.pool())
        .await?
        .map(|id| Anonymous { id })
        .ok_or(AppError::Unauthenticated)
    }

    /// Bound to the anonymous session, so it needs no storage.
    pub fn csrf_token(&self, session_token: &str) -> String {
        encode(&self.tokens.hash(Purpose::Csrf, &[session_token.as_bytes()]))
    }

    pub fn csrf_matches(&self, session_token: &str, presented: &str) -> bool {
        equal(
            self.csrf_token(session_token).as_bytes(),
            presented.as_bytes(),
        )
    }

    fn anonymous_hash(&self, token: &str) -> Vec<u8> {
        self.tokens
            .hash(Purpose::AnonymousSession, &[token.as_bytes()])
            .to_vec()
    }
}
