//! Single byte ranges (RFC 9110, section 14).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Selection {
    Full,
    /// Inclusive positions.
    Partial {
        first: u64,
        last: u64,
    },
    Unsatisfiable,
}

/// Malformed headers and unknown units are ignored as the standard demands. Several ranges
/// are refused, because answering them multiplies work. At most `limit` bytes are selected;
/// clients continue with the next range.
pub fn select(header: &str, length: u64, limit: u64) -> Selection {
    let Some(value) = header.trim().strip_prefix("bytes=") else {
        return Selection::Full;
    };
    if value.contains(',') {
        return Selection::Unsatisfiable;
    }
    let Some((first, last)) = value.trim().split_once('-') else {
        return Selection::Full;
    };
    let number = |text: &str| -> Option<Option<u64>> {
        if text.is_empty() {
            Some(None)
        } else if text.bytes().all(|byte| byte.is_ascii_digit()) {
            // Longer than any object; saturating keeps the comparison correct.
            Some(Some(text.parse().unwrap_or(u64::MAX)))
        } else {
            None
        }
    };
    let (Some(first), Some(last)) = (number(first), number(last)) else {
        return Selection::Full;
    };
    let (first, last) = match (first, last) {
        (None, None) => return Selection::Full,
        (None, Some(0)) => return Selection::Unsatisfiable,
        (None, Some(suffix)) => (length.saturating_sub(suffix), u64::MAX),
        (Some(first), Some(last)) if last < first => return Selection::Full,
        (Some(first), last) => (first, last.unwrap_or(u64::MAX)),
    };
    if first >= length || limit == 0 {
        return Selection::Unsatisfiable;
    }
    Selection::Partial {
        first,
        last: last.min(length - 1).min(first.saturating_add(limit - 1)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_single_ranges() {
        let partial = |first, last| Selection::Partial { first, last };
        for (header, expected) in [
            ("bytes=0-0", partial(0, 0)),
            ("bytes=2-5", partial(2, 5)),
            ("bytes=90-", partial(90, 99)),
            ("bytes=95-500", partial(95, 99)),
            ("bytes=-5", partial(95, 99)),
            ("bytes=-500", partial(0, 49)),
            // Capped at the limit.
            ("bytes=0-", partial(0, 49)),
            ("bytes=100-", Selection::Unsatisfiable),
            ("bytes=99999999999999999999999-", Selection::Unsatisfiable),
            ("bytes=-0", Selection::Unsatisfiable),
            ("bytes=0-1,5-6", Selection::Unsatisfiable),
            ("bytes=5-2", Selection::Full),
            ("bytes=-", Selection::Full),
            ("bytes=a-b", Selection::Full),
            ("bytes=+1-2", Selection::Full),
            ("items=0-1", Selection::Full),
            ("", Selection::Full),
        ] {
            assert_eq!(select(header, 100, 50), expected, "{header}");
        }
        assert_eq!(select("bytes=0-", 0, 50), Selection::Unsatisfiable);
    }
}
