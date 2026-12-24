//! Rules for what may be uploaded. Declared values are only a first filter; the worker
//! verifies the real content.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    Image,
    Video,
}

impl MediaKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Video => "video",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UploadRejection {
    UnsupportedType,
    Empty,
    TooLarge,
    InvalidExpiry,
}

#[derive(Debug, Clone, Copy)]
pub struct UploadLimits {
    pub image_max_bytes: u32,
    pub video_max_bytes: u32,
    pub max_retention_seconds: u32,
}

pub const MIN_RETENTION_SECONDS: u32 = 60;

impl UploadLimits {
    pub fn check(
        &self,
        mime: &str,
        extension: &str,
        bytes: u64,
        expires_in_seconds: u32,
    ) -> Result<MediaKind, UploadRejection> {
        let (kind, extensions): (_, &[&str]) = match mime {
            "image/jpeg" => (MediaKind::Image, &["jpg", "jpeg"]),
            "image/png" => (MediaKind::Image, &["png"]),
            "image/webp" => (MediaKind::Image, &["webp"]),
            "video/mp4" => (MediaKind::Video, &["mp4"]),
            "video/quicktime" => (MediaKind::Video, &["mov"]),
            "video/webm" => (MediaKind::Video, &["webm"]),
            _ => return Err(UploadRejection::UnsupportedType),
        };
        if !extensions.contains(&extension.to_ascii_lowercase().as_str()) {
            return Err(UploadRejection::UnsupportedType);
        }
        let limit = match kind {
            MediaKind::Image => self.image_max_bytes,
            MediaKind::Video => self.video_max_bytes,
        };
        if bytes == 0 {
            return Err(UploadRejection::Empty);
        }
        if bytes > u64::from(limit) {
            return Err(UploadRejection::TooLarge);
        }
        if !(MIN_RETENTION_SECONDS..=self.max_retention_seconds).contains(&expires_in_seconds) {
            return Err(UploadRejection::InvalidExpiry);
        }
        Ok(kind)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: UploadLimits = UploadLimits {
        image_max_bytes: 20,
        video_max_bytes: 100,
        max_retention_seconds: 600,
    };

    #[test]
    fn accepts_matching_types_up_to_the_limit() {
        assert_eq!(
            LIMITS.check("image/jpeg", "JPG", 20, 60),
            Ok(MediaKind::Image)
        );
        assert_eq!(
            LIMITS.check("video/webm", "webm", 100, 600),
            Ok(MediaKind::Video)
        );
    }

    #[test]
    fn rejects_everything_outside_the_policy() {
        use UploadRejection::*;
        for (mime, extension, bytes, expiry, expected) in [
            ("image/svg+xml", "svg", 1, 60, UnsupportedType),
            ("image/gif", "gif", 1, 60, UnsupportedType),
            ("text/html", "html", 1, 60, UnsupportedType),
            ("image/png", "exe", 1, 60, UnsupportedType),
            ("image/png", "jpg", 1, 60, UnsupportedType),
            ("image/png", "png", 0, 60, Empty),
            ("image/png", "png", 21, 60, TooLarge),
            ("video/mp4", "mp4", 101, 60, TooLarge),
            ("video/mp4", "mp4", 1, 59, InvalidExpiry),
            ("video/mp4", "mp4", 1, 601, InvalidExpiry),
        ] {
            assert_eq!(LIMITS.check(mime, extension, bytes, expiry), Err(expected));
        }
    }
}
