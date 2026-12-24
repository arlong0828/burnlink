//! Authorization rules independent of transport and persistence.

pub mod links;
pub mod range;
pub mod upload;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessError {
    Unavailable,
    Expired,
    Revoked,
}

/// Times must come from the authoritative database, never the client.
#[derive(Debug, Clone, Copy)]
pub struct AccessPolicy {
    pub published: bool,
    pub revoked: bool,
    pub media_expires_at: i64,
    pub link_expires_at: i64,
    pub session_expires_at: i64,
    pub burn_at: Option<i64>,
}

impl AccessPolicy {
    pub fn authorize(&self, database_now: i64) -> Result<(), AccessError> {
        if !self.published {
            return Err(AccessError::Unavailable);
        }
        if self.revoked {
            return Err(AccessError::Revoked);
        }
        let deadline = self
            .media_expires_at
            .min(self.link_expires_at)
            .min(self.session_expires_at);
        if database_now >= deadline || self.burn_at.is_some_and(|t| database_now >= t) {
            return Err(AccessError::Expired);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> AccessPolicy {
        AccessPolicy {
            published: true,
            revoked: false,
            media_expires_at: 100,
            link_expires_at: 90,
            session_expires_at: 80,
            burn_at: None,
        }
    }

    #[test]
    fn burn_boundary_is_exclusive_for_every_supported_duration() {
        for seconds in [3, 5, 10, 15] {
            let p = AccessPolicy {
                burn_at: Some(20 + seconds),
                ..policy()
            };
            assert_eq!(p.authorize(19 + seconds), Ok(()));
            assert_eq!(p.authorize(20 + seconds), Err(AccessError::Expired));
        }
    }

    #[test]
    fn every_deadline_is_enforced_independently() {
        for p in [
            AccessPolicy {
                media_expires_at: 30,
                ..policy()
            },
            AccessPolicy {
                link_expires_at: 30,
                ..policy()
            },
            AccessPolicy {
                session_expires_at: 30,
                ..policy()
            },
        ] {
            assert_eq!(p.authorize(30), Err(AccessError::Expired));
        }
    }

    #[test]
    fn unpublished_and_revoked_media_are_denied() {
        assert_eq!(
            AccessPolicy {
                published: false,
                ..policy()
            }
            .authorize(0),
            Err(AccessError::Unavailable)
        );
        assert_eq!(
            AccessPolicy {
                revoked: true,
                ..policy()
            }
            .authorize(0),
            Err(AccessError::Revoked)
        );
    }
}
