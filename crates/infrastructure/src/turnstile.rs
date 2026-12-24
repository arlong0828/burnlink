use crate::{DependencyError, http};
use serde::Deserialize;
use std::time::Duration;

const VERIFY_URL: &str = "https://challenges.cloudflare.com/turnstile/v0/siteverify";

pub struct Turnstile {
    client: reqwest::Client,
    secret: String,
    hostnames: Vec<String>,
    action: String,
    testing: bool,
}

#[derive(Deserialize)]
struct Verification {
    success: bool,
    #[serde(default)]
    hostname: String,
    #[serde(default)]
    action: String,
}

/// Cloudflare's public always-pass/always-fail secrets.
pub fn is_testing_secret(secret: &str) -> bool {
    secret
        .get(1..)
        .is_some_and(|rest| rest.starts_with("x000000000000000"))
}

impl Turnstile {
    pub fn new(
        secret: String,
        hostnames: Vec<String>,
        action: String,
    ) -> Result<Self, DependencyError> {
        Ok(Self {
            client: http::client(Duration::from_secs(5))?,
            testing: is_testing_secret(&secret),
            secret,
            hostnames,
            action,
        })
    }

    pub fn is_testing(&self) -> bool {
        self.testing
    }

    /// `Err` means the service could not answer; callers must refuse in that case too.
    pub async fn verify(&self, response: &str) -> Result<bool, DependencyError> {
        let verification: Verification = self
            .client
            .post(VERIFY_URL)
            .form(&[("secret", self.secret.as_str()), ("response", response)])
            .send()
            .await
            .map_err(|_| DependencyError("turnstile"))?
            .json()
            .await
            .map_err(|_| DependencyError("turnstile"))?;
        Ok(self.accepts(&verification))
    }

    fn accepts(&self, verification: &Verification) -> bool {
        // Testing keys report a fixed hostname and no action. Configuration only
        // permits them in the development environment.
        verification.success
            && (self.testing
                || (self.hostnames.contains(&verification.hostname)
                    && self.action == verification.action))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn real_keys_require_expected_hostname_and_action() -> Result<(), DependencyError> {
        let turnstile = Turnstile::new("0xreal".into(), vec!["a.test".into()], "upload".into())?;
        for (success, hostname, action, expected) in [
            (true, "a.test", "upload", true),
            (false, "a.test", "upload", false),
            (true, "evil.test", "upload", false),
            (true, "a.test", "login", false),
            (true, "", "", false),
        ] {
            let verification = Verification {
                success,
                hostname: hostname.into(),
                action: action.into(),
            };
            assert_eq!(turnstile.accepts(&verification), expected);
        }
        assert!(is_testing_secret("1x0000000000000000000000000000000AA"));
        assert!(!is_testing_secret("0x4AAAAAAA"));
        Ok(())
    }
}
