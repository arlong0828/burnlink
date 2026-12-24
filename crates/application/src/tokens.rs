//! Random capability tokens and domain-separated keyed hashes.

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, KeyInit, Mac};
use securelink_common::{ConfigError, Secret};
use sha2::Sha256;
use std::net::IpAddr;
use subtle::ConstantTimeEq;

/// Stored next to each hash so a future key rotation can tell old hashes apart.
pub(crate) const KEY_VERSION: u32 = 1;

#[derive(Clone, Copy)]
pub(crate) enum Purpose {
    AnonymousSession,
    ManagementCredential,
    ManagementSession,
    Csrf,
    Idempotency,
    Request,
    Challenge,
    PasswordGrant,
    ViewSession,
    LinkTag,
    AdminSession,
    AdminCsrf,
    LoginState,
    LoginNonce,
    LoginVerifier,
}

impl Purpose {
    fn label(self) -> &'static [u8] {
        match self {
            Self::AnonymousSession => b"securelink/anonymous-session/v1",
            Self::ManagementCredential => b"securelink/management-credential/v1",
            Self::ManagementSession => b"securelink/management-session/v1",
            Self::Csrf => b"securelink/csrf/v1",
            Self::Idempotency => b"securelink/idempotency/v1",
            Self::Request => b"securelink/request/v1",
            Self::Challenge => b"securelink/challenge/v1",
            Self::PasswordGrant => b"securelink/password-grant/v1",
            Self::ViewSession => b"securelink/view-session/v1",
            Self::LinkTag => b"securelink/link-tag/v1",
            Self::AdminSession => b"securelink/admin-session/v1",
            Self::AdminCsrf => b"securelink/admin-csrf/v1",
            Self::LoginState => b"securelink/login-state/v1",
            Self::LoginNonce => b"securelink/login-nonce/v1",
            Self::LoginVerifier => b"securelink/login-verifier/v1",
        }
    }
}

pub struct TokenKey([u8; 32]);

impl TokenKey {
    /// Expects 32 random bytes as 64 hexadecimal characters.
    pub fn from_secret(key: &str, secret: &Secret) -> Result<Self, ConfigError> {
        let text = secret.expose().as_bytes();
        let mut bytes = [0_u8; 32];
        let valid = text.len() == 64
            && text.chunks_exact(2).zip(&mut bytes).all(|(pair, byte)| {
                match std::str::from_utf8(pair) {
                    Ok(pair) if pair.bytes().all(|c| c.is_ascii_hexdigit()) => {
                        u8::from_str_radix(pair, 16)
                            .map(|value| *byte = value)
                            .is_ok()
                    }
                    _ => false,
                }
            });
        if valid {
            Ok(Self(bytes))
        } else {
            Err(ConfigError::new(format!(
                "{key} must be 64 hexadecimal characters"
            )))
        }
    }

    pub(crate) fn hash(&self, purpose: Purpose, parts: &[&[u8]]) -> [u8; 32] {
        self.mac(purpose.label(), parts)
    }

    fn mac(&self, label: &[u8], parts: &[&[u8]]) -> [u8; 32] {
        // HMAC accepts keys of any length, so this constructor cannot fail for 32 bytes.
        let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(&self.0) else {
            unreachable!("HMAC accepts any key length")
        };
        // Length prefixes keep ("ab", "c") and ("a", "bc") apart.
        for part in std::iter::once(label).chain(parts.iter().copied()) {
            mac.update(&(part.len() as u64).to_be_bytes());
            mac.update(part);
        }
        mac.finalize().into_bytes().into()
    }
}

/// Pseudonym of a client address that changes daily. IPv6 clients control a whole /64.
pub fn client_subject(key: &TokenKey, address: IpAddr, day: &str) -> [u8; 32] {
    let network = match address.to_canonical() {
        IpAddr::V4(address) => address.octets().to_vec(),
        IpAddr::V6(address) => address.octets()[..8].to_vec(),
    };
    key.mac(b"securelink/client/v1", &[day.as_bytes(), &network])
}

pub(crate) fn encode(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

pub(crate) fn new_token() -> Result<String, getrandom::Error> {
    let mut bytes = [0_u8; 32];
    getrandom::fill(&mut bytes)?;
    Ok(encode(&bytes))
}

pub(crate) fn is_well_formed(token: &str) -> bool {
    token.len() == 43 && URL_SAFE_NO_PAD.decode(token).is_ok_and(|b| b.len() == 32)
}

/// 16 random bytes.
pub(crate) fn is_share_code(code: &str) -> bool {
    code.len() == 22 && URL_SAFE_NO_PAD.decode(code).is_ok_and(|b| b.len() == 16)
}

pub(crate) fn equal(left: &[u8], right: &[u8]) -> bool {
    left.ct_eq(right).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(digit: &str) -> Result<TokenKey, ConfigError> {
        TokenKey::from_secret(
            "KEY",
            &Secret::from_sources("KEY", Some(&digit.repeat(64)), None)?,
        )
    }

    #[test]
    fn hashes_are_separated_by_key_purpose_and_boundaries() -> Result<(), ConfigError> {
        let base = key("a")?.hash(Purpose::Csrf, &[b"ab", b"c"]);
        assert_eq!(base, key("a")?.hash(Purpose::Csrf, &[b"ab", b"c"]));
        assert_ne!(base, key("b")?.hash(Purpose::Csrf, &[b"ab", b"c"]));
        assert_ne!(base, key("a")?.hash(Purpose::Request, &[b"ab", b"c"]));
        assert_ne!(base, key("a")?.hash(Purpose::Csrf, &[b"a", b"bc"]));
        Ok(())
    }

    #[test]
    fn keys_must_be_exactly_32_bytes_of_hex() {
        for value in ["ab", &"g".repeat(64), &"a".repeat(63), &"+a".repeat(32)] {
            let secret = Secret::from_sources("KEY", Some(value), None);
            assert!(secret.is_ok_and(|s| TokenKey::from_secret("KEY", &s).is_err()));
        }
    }

    #[test]
    fn tokens_are_unique_and_validated() -> Result<(), getrandom::Error> {
        let token = new_token()?;
        assert!(is_well_formed(&token));
        assert_ne!(token, new_token()?);
        for value in ["", "short", &"!".repeat(43), &format!("{token}A")] {
            assert!(!is_well_formed(value));
        }
        Ok(())
    }

    #[test]
    fn client_subject_groups_ipv6_networks_and_rotates_daily()
    -> Result<(), Box<dyn std::error::Error>> {
        let key = key("a")?;
        let subject = |ip: &str, day| {
            Ok::<_, std::net::AddrParseError>(client_subject(&key, ip.parse()?, day))
        };
        assert_eq!(subject("2001:db8::1", "d")?, subject("2001:db8::2", "d")?);
        assert_ne!(
            subject("2001:db8::1", "d")?,
            subject("2001:db8:0:1::1", "d")?
        );
        assert_eq!(
            subject("::ffff:192.0.2.1", "d")?,
            subject("192.0.2.1", "d")?
        );
        assert_ne!(subject("192.0.2.1", "d")?, subject("192.0.2.1", "e")?);
        Ok(())
    }
}
