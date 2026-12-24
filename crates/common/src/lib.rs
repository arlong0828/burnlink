//! Shared configuration without secret-bearing debug output.

use std::{borrow::Cow, io::Read, net::IpAddr, net::Ipv4Addr, ops::RangeInclusive, path::Path};

const MAX_SECRET_BYTES: u64 = 8192;

pub struct ServerConfig {
    pub bind_address: IpAddr,
    pub port: u16,
    pub app_name: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ConfigError(pub Cow<'static, str>);

impl ConfigError {
    pub fn new(message: impl Into<Cow<'static, str>>) -> Self {
        Self(message.into())
    }
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for ConfigError {}

/// Secret value whose `Debug` output never contains the content.
pub struct Secret(String);

impl Secret {
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Exactly one source must be configured; error messages name the key, never the value.
    pub fn from_sources(
        key: &str,
        inline: Option<&str>,
        file: Option<&str>,
    ) -> Result<Self, ConfigError> {
        let value = match (
            inline.filter(|v| !v.is_empty()),
            file.filter(|v| !v.is_empty()),
        ) {
            (Some(_), Some(_)) => {
                return Err(ConfigError::new(format!(
                    "{key} and {key}_FILE must not both be set"
                )));
            }
            (None, None) => {
                return Err(ConfigError::new(format!("{key} or {key}_FILE is required")));
            }
            (Some(value), None) => value.to_owned(),
            (None, Some(path)) => read_secret_file(key, Path::new(path))?,
        };
        let value = value.trim_end_matches(['\r', '\n']);
        if value.trim().is_empty() || value.chars().any(char::is_control) {
            return Err(ConfigError::new(format!(
                "{key} must be a nonempty single-line value"
            )));
        }
        Ok(Self(value.to_owned()))
    }

    pub fn from_env(key: &str) -> Result<Self, ConfigError> {
        let inline = read_env(key)?;
        let file = read_env(&format!("{key}_FILE"))?;
        Self::from_sources(key, inline.as_deref(), file.as_deref())
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Secret([redacted])")
    }
}

fn read_secret_file(key: &str, path: &Path) -> Result<String, ConfigError> {
    let unreadable = || ConfigError::new(format!("{key}_FILE could not be read"));
    let file = std::fs::File::open(path).map_err(|_| unreadable())?;
    let mut value = String::new();
    file.take(MAX_SECRET_BYTES + 1)
        .read_to_string(&mut value)
        .map_err(|_| unreadable())?;
    if value.len() as u64 > MAX_SECRET_BYTES {
        return Err(ConfigError::new(format!("{key}_FILE is too large")));
    }
    Ok(value)
}

pub fn read_env(key: &str) -> Result<Option<String>, ConfigError> {
    match std::env::var(key) {
        Ok(value) => Ok(Some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(_) => Err(ConfigError::new(format!("{key} contains invalid Unicode"))),
    }
}

pub fn flag_from_env(key: &str) -> Result<bool, ConfigError> {
    match read_env(key)?.as_deref() {
        None | Some("false") => Ok(false),
        Some("true") => Ok(true),
        Some(_) => Err(ConfigError::new(format!("{key} must be true or false"))),
    }
}

pub fn required_env(key: &str) -> Result<String, ConfigError> {
    read_env(key)?
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| ConfigError::new(format!("{key} is required")))
}

pub fn parse_bounded(
    key: &str,
    value: Option<&str>,
    default: u32,
    range: RangeInclusive<u32>,
) -> Result<u32, ConfigError> {
    let Some(value) = value else {
        return Ok(default);
    };
    value
        .parse::<u32>()
        .ok()
        .filter(|parsed| range.contains(parsed))
        .ok_or_else(|| {
            ConfigError::new(format!(
                "{key} must be between {} and {}",
                range.start(),
                range.end()
            ))
        })
}

pub fn bounded_from_env(
    key: &str,
    default: u32,
    range: RangeInclusive<u32>,
) -> Result<u32, ConfigError> {
    parse_bounded(key, read_env(key)?.as_deref(), default, range)
}

impl ServerConfig {
    pub fn from_values(
        bind_address: Option<&str>,
        port: Option<&str>,
        name: Option<&str>,
    ) -> Result<Self, ConfigError> {
        // Loopback unless a container or proxy setup opts in explicitly.
        let bind_address = match bind_address {
            None => IpAddr::V4(Ipv4Addr::LOCALHOST),
            Some(value) => value
                .parse::<IpAddr>()
                .map_err(|_| ConfigError::new("SECURELINK_BIND_ADDRESS must be an IP address"))?,
        };
        let port = port
            .unwrap_or("3000")
            .parse::<u16>()
            .map_err(|_| ConfigError::new("SECURELINK_PORT must be a valid port"))?;
        if port == 0 {
            return Err(ConfigError::new("SECURELINK_PORT must be nonzero"));
        }
        let app_name = name.unwrap_or("SecureLink");
        if app_name.trim().is_empty()
            || app_name.len() > 128
            || app_name.chars().any(char::is_control)
        {
            return Err(ConfigError::new(
                "APP_NAME must contain 1 to 128 bytes without control characters",
            ));
        }
        Ok(Self {
            bind_address,
            port,
            app_name: app_name.to_owned(),
        })
    }

    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_values(
            read_env("SECURELINK_BIND_ADDRESS")?.as_deref(),
            read_env("SECURELINK_PORT")?.as_deref(),
            read_env("APP_NAME")?.as_deref(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_ports() {
        for value in ["0", "65536", "-1", "", "abc"] {
            assert!(ServerConfig::from_values(None, Some(value), None).is_err());
        }
    }

    #[test]
    fn rejects_blank_and_control_character_names() {
        for value in ["", " ", "name\nvalue", "name\0value"] {
            assert!(ServerConfig::from_values(None, None, Some(value)).is_err());
        }
    }

    #[test]
    fn accepts_unicode_brand() -> Result<(), ConfigError> {
        let config = ServerConfig::from_values(None, Some("49187"), Some("安全分享"))?;
        assert_eq!(config.port, 49187);
        assert_eq!(config.app_name, "安全分享");
        Ok(())
    }

    #[test]
    fn binds_loopback_unless_configured() -> Result<(), ConfigError> {
        assert!(
            ServerConfig::from_values(None, None, None)?
                .bind_address
                .is_loopback()
        );
        assert!(
            ServerConfig::from_values(Some("0.0.0.0"), None, None)?
                .bind_address
                .is_unspecified()
        );
        assert!(ServerConfig::from_values(Some("localhost"), None, None).is_err());
        Ok(())
    }

    #[test]
    fn secret_requires_exactly_one_nonempty_source() {
        for (inline, file) in [
            (None, None),
            (Some(""), None),
            (Some(" "), None),
            (Some("a\nb"), None),
            (Some("a"), Some("/some/file")),
            (None, Some("/nonexistent/securelink-secret")),
        ] {
            assert!(Secret::from_sources("KEY", inline, file).is_err());
        }
    }

    #[test]
    fn secret_file_is_trimmed_and_never_debug_printed() -> Result<(), Box<dyn std::error::Error>> {
        let path =
            std::env::temp_dir().join(format!("securelink-secret-test-{}", std::process::id()));
        std::fs::write(&path, "canary-value\r\n")?;
        let secret = Secret::from_sources("KEY", None, path.to_str());
        std::fs::remove_file(&path)?;
        let secret = secret?;
        assert_eq!(secret.expose(), "canary-value");
        assert!(!format!("{secret:?}").contains("canary"));
        Ok(())
    }

    #[test]
    fn bounded_values_reject_out_of_range() {
        assert_eq!(parse_bounded("K", None, 5, 1..=10), Ok(5));
        assert_eq!(parse_bounded("K", Some("10"), 5, 1..=10), Ok(10));
        for value in ["0", "11", "", "-1", "x"] {
            assert!(parse_bounded("K", Some(value), 5, 1..=10).is_err());
        }
    }
}
