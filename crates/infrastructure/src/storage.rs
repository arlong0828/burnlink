//! S3-compatible object storage. Presigned URLs are secrets and must never be logged.

use crate::{DependencyError, http};
use reqwest::{Method, StatusCode, header};
use rusty_s3::{
    Bucket, Credentials, S3Action, UrlStyle,
    actions::{DeleteObject, GetObject, HeadObject, PutObject},
};
use std::{path::Path, time::Duration};
use tokio::io::AsyncWriteExt;

const INTERNAL_URL_TTL: Duration = Duration::from_secs(60);
/// Only for file transfers of the worker; other calls use the short client timeout.
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(180);

#[derive(Debug)]
pub enum StorageError {
    NotFound,
    /// The object changed between inspection and copy.
    Changed,
    Unavailable,
}

impl std::fmt::Display for StorageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Object storage operation failed")
    }
}
impl std::error::Error for StorageError {}

#[derive(Debug, PartialEq, Eq)]
pub struct ObjectInfo {
    pub bytes: u64,
    pub etag: String,
}

pub struct StorageConfig<'a> {
    pub endpoint: &'a str,
    /// Endpoint the browser uses; the signature covers its host name.
    pub public_endpoint: &'a str,
    pub region: &'a str,
    pub path_style: bool,
    pub access_key: &'a str,
    pub secret_key: &'a str,
    pub quarantine_bucket: &'a str,
    pub private_bucket: &'a str,
}

pub struct ObjectStore {
    client: reqwest::Client,
    credentials: Credentials,
    quarantine: Bucket,
    quarantine_public: Bucket,
    private: Bucket,
}

impl ObjectStore {
    pub fn new(config: &StorageConfig<'_>) -> Result<Self, DependencyError> {
        let bucket = |endpoint: &str, name: &str| {
            let style = if config.path_style {
                UrlStyle::Path
            } else {
                UrlStyle::VirtualHost
            };
            Bucket::new(
                endpoint
                    .parse()
                    .map_err(|_| DependencyError("storage endpoint"))?,
                style,
                name.to_owned(),
                config.region.to_owned(),
            )
            .map_err(|_| DependencyError("storage bucket"))
        };
        Ok(Self {
            // Below the API request timeout, so failures surface as 503 instead of 408.
            client: http::client(Duration::from_secs(8))?,
            credentials: Credentials::new(config.access_key, config.secret_key),
            quarantine: bucket(config.endpoint, config.quarantine_bucket)?,
            quarantine_public: bucket(config.public_endpoint, config.quarantine_bucket)?,
            private: bucket(config.endpoint, config.private_bucket)?,
        })
    }

    /// The signature covers size, type and If-None-Match, so the URL can create exactly one
    /// object of exactly the reserved size and can never overwrite it.
    pub fn presign_upload(&self, key: &str, mime: &str, bytes: u64, valid: Duration) -> String {
        let mut action = PutObject::new(&self.quarantine_public, Some(&self.credentials), key);
        let headers = action.headers_mut();
        headers.insert("content-length", bytes.to_string());
        headers.insert("content-type", mime.to_owned());
        headers.insert("if-none-match", "*");
        action.sign(valid).into()
    }

    pub async fn head_quarantine(&self, key: &str) -> Result<ObjectInfo, StorageError> {
        let url =
            HeadObject::new(&self.quarantine, Some(&self.credentials), key).sign(INTERNAL_URL_TTL);
        let response = self
            .client
            .head(url)
            .send()
            .await
            .map_err(|_| StorageError::Unavailable)?;
        check(response.status())?;
        let text = |name| {
            response
                .headers()
                .get(name)
                .and_then(|value| value.to_str().ok())
        };
        Ok(ObjectInfo {
            // Not Response::content_length(), which reports the empty HEAD body.
            bytes: text(header::CONTENT_LENGTH)
                .and_then(|value| value.parse().ok())
                .ok_or(StorageError::Unavailable)?,
            etag: text(header::ETAG)
                .ok_or(StorageError::Unavailable)?
                .to_owned(),
        })
    }

    /// Server-side copy inside the quarantine bucket, only if the source still matches `etag`.
    pub async fn snapshot(
        &self,
        source: &str,
        target: &str,
        etag: &str,
    ) -> Result<(), StorageError> {
        let copy_source = format!("/{}/{source}", self.quarantine.name());
        let mut action = PutObject::new(&self.quarantine, Some(&self.credentials), target);
        action
            .headers_mut()
            .insert("x-amz-copy-source", copy_source.clone());
        action
            .headers_mut()
            .insert("x-amz-copy-source-if-match", etag.to_owned());
        let response = self
            .client
            .put(action.sign(INTERNAL_URL_TTL))
            .header("x-amz-copy-source", copy_source)
            .header("x-amz-copy-source-if-match", etag)
            .header(header::CONTENT_LENGTH, 0)
            .send()
            .await
            .map_err(|_| StorageError::Unavailable)?;
        check(response.status())?;
        // S3 may report a failed copy inside a 200 response.
        let body = response
            .text()
            .await
            .map_err(|_| StorageError::Unavailable)?;
        if body.contains("<Error>") {
            return Err(StorageError::Unavailable);
        }
        Ok(())
    }

    /// Reads the inclusive range of a published object. `lifetime` bounds the whole transfer,
    /// including the time a slow reader takes.
    pub async fn read_private(
        &self,
        key: &str,
        first: u64,
        last: u64,
        lifetime: Duration,
    ) -> Result<ObjectReader, StorageError> {
        let url =
            GetObject::new(&self.private, Some(&self.credentials), key).sign(INTERNAL_URL_TTL);
        let response = self
            .client
            .get(url)
            .header(header::RANGE, format!("bytes={first}-{last}"))
            .timeout(lifetime)
            .send()
            .await
            .map_err(|_| StorageError::Unavailable)?;
        check(response.status())?;
        let expected = last - first + 1;
        if response.status() != StatusCode::PARTIAL_CONTENT
            || response.content_length() != Some(expected)
        {
            return Err(StorageError::Changed);
        }
        Ok(ObjectReader { response })
    }

    /// Reads a small private object into memory. Larger objects are refused.
    pub async fn read_private_small(
        &self,
        key: &str,
        max_bytes: u64,
    ) -> Result<Vec<u8>, StorageError> {
        let url =
            GetObject::new(&self.private, Some(&self.credentials), key).sign(INTERNAL_URL_TTL);
        let response = self
            .client
            .get(url)
            .send()
            .await
            .map_err(|_| StorageError::Unavailable)?;
        check(response.status())?;
        // S3 always announces the length, and the HTTP client never reads beyond it.
        if response
            .content_length()
            .is_none_or(|length| length > max_bytes)
        {
            return Err(StorageError::Unavailable);
        }
        response
            .bytes()
            .await
            .map(Into::into)
            .map_err(|_| StorageError::Unavailable)
    }

    /// Streams a sealed object to `path`. It must match `etag` and have exactly `bytes`.
    pub async fn download_quarantine(
        &self,
        key: &str,
        etag: &str,
        bytes: u64,
        path: &Path,
    ) -> Result<(), StorageError> {
        let mut action = GetObject::new(&self.quarantine, Some(&self.credentials), key);
        action.headers_mut().insert("if-match", etag.to_owned());
        let mut response = self
            .client
            .get(action.sign(INTERNAL_URL_TTL))
            .header(header::IF_MATCH, etag)
            .timeout(TRANSFER_TIMEOUT)
            .send()
            .await
            .map_err(|_| StorageError::Unavailable)?;
        check(response.status())?;
        let mut file = tokio::fs::File::create_new(path).await.map_err(local)?;
        let mut received = 0;
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| StorageError::Unavailable)?
        {
            received += chunk.len() as u64;
            if received > bytes {
                return Err(StorageError::Changed);
            }
            file.write_all(&chunk).await.map_err(local)?;
        }
        file.flush().await.map_err(local)?;
        if received == bytes {
            Ok(())
        } else {
            Err(StorageError::Unavailable)
        }
    }

    /// Streams a processed file to the private bucket and never overwrites an object.
    pub async fn upload_private(
        &self,
        key: &str,
        mime: &'static str,
        bytes: u64,
        path: &Path,
    ) -> Result<(), StorageError> {
        let file = tokio::fs::File::open(path).await.map_err(local)?;
        let mut action = PutObject::new(&self.private, Some(&self.credentials), key);
        let headers = action.headers_mut();
        headers.insert("content-length", bytes.to_string());
        headers.insert("content-type", mime);
        headers.insert("if-none-match", "*");
        let response = self
            .client
            .put(action.sign(INTERNAL_URL_TTL))
            .header(header::CONTENT_LENGTH, bytes)
            .header(header::CONTENT_TYPE, mime)
            .header(header::IF_NONE_MATCH, "*")
            .timeout(TRANSFER_TIMEOUT)
            .body(file)
            .send()
            .await
            .map_err(|_| StorageError::Unavailable)?;
        check(response.status())
    }

    pub async fn delete_quarantine(&self, key: &str) -> Result<(), StorageError> {
        self.delete(&self.quarantine, key).await
    }

    pub async fn delete_private(&self, key: &str) -> Result<(), StorageError> {
        self.delete(&self.private, key).await
    }

    /// Idempotent: a missing object counts as deleted.
    async fn delete(&self, bucket: &Bucket, key: &str) -> Result<(), StorageError> {
        let url = DeleteObject::new(bucket, Some(&self.credentials), key).sign(INTERNAL_URL_TTL);
        let response = self
            .client
            .request(Method::DELETE, url)
            .send()
            .await
            .map_err(|_| StorageError::Unavailable)?;
        match check(response.status()) {
            Ok(()) | Err(StorageError::NotFound) => Ok(()),
            Err(error) => Err(error),
        }
    }
}

fn local(error: std::io::Error) -> StorageError {
    tracing::error!(event = "temporary_file_error", kind = %error.kind());
    StorageError::Unavailable
}

fn check(status: StatusCode) -> Result<(), StorageError> {
    match status {
        status if status.is_success() => Ok(()),
        StatusCode::NOT_FOUND => Err(StorageError::NotFound),
        StatusCode::PRECONDITION_FAILED => Err(StorageError::Changed),
        status => {
            tracing::error!(event = "storage_error", status = status.as_u16());
            Err(StorageError::Unavailable)
        }
    }
}

pub struct ObjectReader {
    response: reqwest::Response,
}

impl ObjectReader {
    /// The next piece of data, or `None` at the end. Safe to cancel and call again.
    pub async fn chunk(&mut self) -> Result<Option<bytes::Bytes>, StorageError> {
        self.response
            .chunk()
            .await
            .map_err(|_| StorageError::Unavailable)
    }
}
