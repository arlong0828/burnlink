//! Rules for share link settings.

pub const MAX_VIEWS_LIMIT: u64 = 1_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkRejection {
    InvalidMaxViews,
    InvalidBurn,
    InvalidPassword,
}

/// Burning is only defined for a single viewer, so it always implies one view.
pub fn view_limit(
    max_views: Option<u64>,
    burn_after_seconds: Option<u8>,
) -> Result<Option<u64>, LinkRejection> {
    if max_views.is_some_and(|views| !(1..=MAX_VIEWS_LIMIT).contains(&views)) {
        return Err(LinkRejection::InvalidMaxViews);
    }
    match burn_after_seconds {
        None => Ok(max_views),
        Some(3 | 5 | 10 | 15) if max_views.unwrap_or(1) == 1 => Ok(Some(1)),
        Some(3 | 5 | 10 | 15) => Err(LinkRejection::InvalidMaxViews),
        Some(_) => Err(LinkRejection::InvalidBurn),
    }
}

/// Passwords are used exactly as typed, including surrounding spaces.
pub fn check_password(password: &str) -> Result<(), LinkRejection> {
    if password.len() <= 512 && (8..=128).contains(&password.chars().count()) {
        Ok(())
    } else {
        Err(LinkRejection::InvalidPassword)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn burning_forces_a_single_view() {
        for seconds in [3, 5, 10, 15] {
            assert_eq!(view_limit(None, Some(seconds)), Ok(Some(1)));
            assert_eq!(view_limit(Some(1), Some(seconds)), Ok(Some(1)));
            assert_eq!(
                view_limit(Some(2), Some(seconds)),
                Err(LinkRejection::InvalidMaxViews)
            );
        }
        for seconds in [0, 4, 16, 255] {
            assert_eq!(
                view_limit(None, Some(seconds)),
                Err(LinkRejection::InvalidBurn)
            );
        }
    }

    #[test]
    fn view_limits_are_bounded() {
        assert_eq!(view_limit(None, None), Ok(None));
        assert_eq!(view_limit(Some(1_000_000), None), Ok(Some(1_000_000)));
        for views in [0, 1_000_001] {
            assert_eq!(
                view_limit(Some(views), None),
                Err(LinkRejection::InvalidMaxViews)
            );
        }
    }

    #[test]
    fn password_length_counts_characters_and_bytes() {
        assert!(check_password("密碼密碼密碼密碼").is_ok());
        assert!(check_password("        ").is_ok());
        assert!(check_password("1234567").is_err());
        assert!(check_password(&"a".repeat(129)).is_err());
        assert!(check_password(&"𠮷".repeat(128)).is_ok());
    }
}
