use securelink_infrastructure::storage::StorageError;

/// Codes are part of the public API and never contain internal details.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppError {
    Invalid(&'static str),
    TooLarge,
    UnsupportedType,
    Unauthenticated,
    Forbidden(&'static str),
    NotFound,
    Conflict(&'static str),
    /// Access existed and has ended for good.
    Gone(&'static str),
    StaleVersion,
    /// Seconds until a retry can succeed.
    RateLimited(u32),
    Unavailable,
    UploadsDisabled,
}

impl std::fmt::Display for AppError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for AppError {}

impl From<sqlx::Error> for AppError {
    fn from(error: sqlx::Error) -> Self {
        // Messages can quote values, so only the numeric or symbolic code is logged.
        let code = match &error {
            sqlx::Error::Database(database) => database
                .try_downcast_ref::<sqlx::mysql::MySqlDatabaseError>()
                .map_or(0, |error| error.number())
                .to_string(),
            sqlx::Error::PoolTimedOut => "pool_timeout".to_owned(),
            sqlx::Error::Io(_) => "io".to_owned(),
            // Indicates a mismatch between query and code; the column name is not data.
            sqlx::Error::ColumnDecode { index, .. } => format!("decode:{index}"),
            _ => "other".to_owned(),
        };
        tracing::error!(event = "database_error", code);
        Self::Unavailable
    }
}

impl From<StorageError> for AppError {
    fn from(error: StorageError) -> Self {
        match error {
            StorageError::NotFound | StorageError::Changed => Self::Conflict("upload_incomplete"),
            StorageError::Unavailable => Self::Unavailable,
        }
    }
}
