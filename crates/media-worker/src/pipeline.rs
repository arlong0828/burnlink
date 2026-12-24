//! Processes one sealed upload: download, malware scan, validation, re-encoding, upload and
//! fenced hand-over to the reviewers.

use crate::{
    image_tool,
    sandbox::{self, Limits, ToolError},
    video::{self, VideoLimits},
};
use securelink_infrastructure::{
    MySqlPool,
    jobs::{ClaimedJob, JobError, JobKind, JobQueue},
    media::DeletionError,
    processing::{self, Source, Variant, VariantKind},
    scanner::{ScanError, Scanner, Verdict},
    storage::{ObjectStore, StorageError},
};
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::io::AsyncReadExt;
use uuid::Uuid;

const WORKDIR_PREFIX: &str = "securelink-job-";
const FFMPEG: &str = "/usr/bin/ffmpeg";
const FFPROBE: &str = "/usr/bin/ffprobe";
const VIDEO_THUMBNAIL: &str = "thumbnail.jpg";

pub struct Settings {
    pub temp_dir: PathBuf,
    /// This binary; its `sandbox` and `process-image` subcommands run the decoders.
    pub program: PathBuf,
    pub font: String,
    pub watermark: String,
    pub image_max_side: u32,
    pub image_max_pixels: u32,
    pub image_output_max_bytes: u64,
    pub video: VideoLimits,
    pub job_timeout: Duration,
    pub heartbeat: Duration,
    /// Publishes scanned and re-encoded files without a reviewer.
    pub personal: bool,
}

pub struct Processor {
    pub pool: MySqlPool,
    pub queue: JobQueue,
    pub store: ObjectStore,
    pub scanner: Scanner,
    pub settings: Settings,
}

#[derive(Debug, PartialEq, Eq)]
enum Failure {
    /// A final statement about the file.
    Reject(&'static str),
    /// The environment failed; the file may still be fine.
    Retry(&'static str),
    /// Cancelled, deleted or taken over by another worker.
    Obsolete,
}

impl From<StorageError> for Failure {
    fn from(error: StorageError) -> Self {
        Self::Retry(match error {
            StorageError::NotFound => "source_missing",
            StorageError::Changed => "source_changed",
            StorageError::Unavailable => "storage",
        })
    }
}
impl From<std::io::Error> for Failure {
    fn from(_: std::io::Error) -> Self {
        Self::Retry("temporary_file")
    }
}
impl From<JobError> for Failure {
    fn from(error: JobError) -> Self {
        match error {
            JobError::StaleLease => Self::Obsolete,
            JobError::Database(_) => Self::Retry("database"),
        }
    }
}
impl From<sqlx::Error> for Failure {
    fn from(_: sqlx::Error) -> Self {
        Self::Retry("database")
    }
}
impl From<ToolError> for Failure {
    fn from(error: ToolError) -> Self {
        match error {
            ToolError::Unavailable => Self::Retry("sandbox"),
            // Decoding bombs must not be tried again and again.
            ToolError::TimedOut => Self::Reject("processing_timeout"),
            ToolError::Failed => Self::Reject("undecodable"),
        }
    }
}

/// Removes its directory in every case, including cancellation.
struct Workdir(PathBuf);

impl Drop for Workdir {
    fn drop(&mut self) {
        if std::fs::remove_dir_all(&self.0).is_err() {
            tracing::error!(event = "workdir_cleanup_failed");
        }
    }
}

/// Removes directories left by a crash. Only valid before the first job of this process,
/// because the temporary directory belongs to one worker.
pub fn clean_temp_dir(temp_dir: &Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(temp_dir)? {
        let entry = entry?;
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with(WORKDIR_PREFIX)
        {
            std::fs::remove_dir_all(entry.path())?;
        }
    }
    Ok(())
}

struct Encoded {
    mime: &'static str,
    width: u32,
    height: u32,
    duration_ms: Option<u64>,
    thumbnail_width: u32,
    thumbnail_height: u32,
}

impl Processor {
    /// Returns false when no job was waiting.
    pub async fn process_next(&self) -> Result<bool, JobError> {
        let Some(job) = self.queue.claim(JobKind::Process).await? else {
            return Ok(false);
        };
        let result = tokio::select! {
            result = tokio::time::timeout(self.settings.job_timeout, self.process(&job)) => {
                result.unwrap_or(Err(Failure::Reject("processing_timeout")))
            }
            () = self.keep_lease(&job) => Err(Failure::Obsolete),
        };
        let outcome = self.finish(&job, result).await;
        match outcome {
            Ok(()) | Err(JobError::StaleLease) => Ok(true),
            Err(error) => Err(error),
        }
    }

    /// Ends only when the lease is lost. Dropping the processing future stops its programs.
    async fn keep_lease(&self, job: &ClaimedJob) {
        loop {
            tokio::time::sleep(self.settings.heartbeat).await;
            match self.queue.heartbeat(job).await {
                Err(JobError::StaleLease) => return,
                // Publication verifies the lease again, so a short outage can be ignored.
                Err(JobError::Database(_)) => tracing::warn!(event = "heartbeat_failed"),
                Ok(()) => {}
            }
        }
    }

    async fn finish(&self, job: &ClaimedJob, result: Result<(), Failure>) -> Result<(), JobError> {
        match result {
            Ok(()) => {
                tracing::info!(event = "media_processed", job = job.id);
                // Results of crashed attempts. Failing here only delays their removal until
                // the media itself is deleted.
                self.discard(job, Some(job.fence)).await;
                Ok(())
            }
            Err(Failure::Reject(reason)) => {
                tracing::info!(event = "media_rejected", job = job.id, reason);
                self.discard(job, None).await;
                if processing::reject(&self.pool, &self.queue, job, reason).await? {
                    Ok(())
                } else {
                    self.queue.complete(job).await
                }
            }
            Err(Failure::Retry(code)) => {
                tracing::error!(
                    event = "processing_failed",
                    job = job.id,
                    code,
                    attempt = job.attempts
                );
                self.queue.fail(job, code, true).await
            }
            Err(Failure::Obsolete) => {
                tracing::info!(event = "processing_obsolete", job = job.id);
                self.queue.complete(job).await
            }
        }
    }

    async fn discard(&self, job: &ClaimedJob, keep: Option<u64>) {
        let result: Result<(), DeletionError> =
            processing::discard_variants(&self.pool, &self.store, job.media_id, keep).await;
        if result.is_err() {
            tracing::error!(event = "variant_cleanup_failed", job = job.id);
        }
    }

    async fn process(&self, job: &ClaimedJob) -> Result<(), Failure> {
        let source = processing::load_source(&self.pool, job.media_id)
            .await?
            .ok_or(Failure::Obsolete)?;
        let path = self
            .settings
            .temp_dir
            .join(format!("{WORKDIR_PREFIX}{}", Uuid::new_v4().simple()));
        tokio::fs::create_dir(&path).await?;
        let workdir = Workdir(path);
        let input = workdir.0.join(image_tool::INPUT);
        self.store
            .download_quarantine(&source.snapshot_key, &source.etag, source.bytes, &input)
            .await?;
        match self.scanner.scan(&input).await {
            Ok(Verdict::Clean) => {}
            Ok(Verdict::Infected) => return Err(Failure::Reject("malware")),
            Ok(Verdict::Incomplete) => return Err(Failure::Reject("scan_incomplete")),
            Err(ScanError::Unavailable) => return Err(Failure::Retry("scanner")),
            Err(ScanError::StaleSignatures) => return Err(Failure::Retry("scanner_signatures")),
        }
        let header = read_header(&input).await?;
        let (encoded, output, thumbnail) = if source.mime.starts_with("image/") {
            let encoded = self.image(&workdir.0, &source, &header).await?;
            (encoded, image_tool::OUTPUT, image_tool::THUMBNAIL)
        } else {
            let encoded = self.video(&workdir.0, &source, &header).await?;
            (encoded, image_tool::OUTPUT, VIDEO_THUMBNAIL)
        };
        let (output, thumbnail) = (workdir.0.join(output), workdir.0.join(thumbnail));
        let variant = async |kind, path: &Path, mime, width, height, duration_ms| {
            let (bytes, checksum) = digest(path).await?;
            Ok::<_, Failure>(Variant {
                kind,
                object_key: format!("media/{}", Uuid::new_v4().simple()),
                mime,
                bytes,
                width,
                height,
                duration_ms,
                checksum,
            })
        };
        let variants = [
            variant(
                VariantKind::Processed,
                &output,
                encoded.mime,
                encoded.width,
                encoded.height,
                encoded.duration_ms,
            )
            .await?,
            variant(
                VariantKind::Thumbnail,
                &thumbnail,
                "image/jpeg",
                encoded.thumbnail_width,
                encoded.thumbnail_height,
                None,
            )
            .await?,
        ];
        self.publish(job, &variants, [&output, &thumbnail]).await
    }

    async fn publish(
        &self,
        job: &ClaimedJob,
        variants: &[Variant; 2],
        files: [&Path; 2],
    ) -> Result<(), Failure> {
        if !processing::stage_variants(&self.pool, &self.queue, job, variants).await? {
            return Err(Failure::Obsolete);
        }
        for (variant, path) in variants.iter().zip(files) {
            self.store
                .upload_private(&variant.object_key, variant.mime, variant.bytes, path)
                .await?;
        }
        let published =
            processing::finish(&self.pool, &self.queue, job, self.settings.personal).await;
        if matches!(published, Ok(false) | Err(JobError::StaleLease)) {
            // The deletion or the next attempt may already have removed the rows, so nobody
            // else would find these objects.
            processing::remove_objects(&self.store, variants).await?;
            return Err(Failure::Obsolete);
        }
        published?;
        Ok(())
    }

    async fn image(
        &self,
        workdir: &Path,
        source: &Source,
        header: &[u8],
    ) -> Result<Encoded, Failure> {
        let matches = match source.mime.as_str() {
            "image/jpeg" => header.starts_with(&[0xFF, 0xD8, 0xFF]),
            "image/png" => header.starts_with(b"\x89PNG\r\n\x1a\n"),
            "image/webp" => header.starts_with(b"RIFF") && header.get(8..12) == Some(b"WEBP"),
            _ => false,
        };
        if !matches {
            return Err(Failure::Reject("type_mismatch"));
        }
        let program = self.settings.program.to_string_lossy();
        let output = sandbox::run(
            &self.settings.program,
            workdir,
            Limits {
                time: Duration::from_secs(60),
                memory_bytes: 1536 * 1024 * 1024,
                file_bytes: self.settings.image_output_max_bytes,
            },
            &program,
            &[
                "process-image",
                &source.mime,
                &self.settings.image_max_side.to_string(),
                &self.settings.image_max_pixels.to_string(),
                &self.settings.font,
                &self.settings.watermark,
            ],
        )
        .await?;
        parse_image_report(&output)
    }

    async fn video(
        &self,
        workdir: &Path,
        source: &Source,
        header: &[u8],
    ) -> Result<Encoded, Failure> {
        let limits = &self.settings.video;
        let demuxer =
            video::demuxer(&source.mime, header).ok_or(Failure::Reject("type_mismatch"))?;
        let probe = async |demuxer: &str, file: &str| {
            let json = self
                .tool(workdir, 30, FFPROBE, &video::probe_args(demuxer, file))
                .await?;
            video::check(&json, limits).map_err(Failure::Reject)
        };
        let info = probe(demuxer, image_tool::INPUT).await?;
        tokio::fs::write(
            workdir.join(video::WATERMARK_FILE),
            &self.settings.watermark,
        )
        .await?;
        let args = video::transcode_args(
            demuxer,
            image_tool::INPUT,
            image_tool::OUTPUT,
            &self.settings.font,
            &info,
            limits,
        );
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        self.tool(workdir, self.settings.job_timeout.as_secs(), FFMPEG, &args)
            .await?;
        // The result is checked like an upload, because the input's own claims can be wrong.
        let result = probe("mov", image_tool::OUTPUT).await?;
        let seconds = result.seconds.ok_or(Failure::Reject("undecodable"))?;
        self.tool(
            workdir,
            60,
            FFMPEG,
            &video::thumbnail_args(image_tool::OUTPUT, VIDEO_THUMBNAIL),
        )
        .await?;
        let (thumbnail_width, thumbnail_height) =
            thumbnail_size(&workdir.join(VIDEO_THUMBNAIL)).ok_or(Failure::Reject("undecodable"))?;
        Ok(Encoded {
            mime: video::OUTPUT_MIME,
            width: result.width,
            height: result.height,
            duration_ms: Some((seconds * 1000.0) as u64),
            thumbnail_width,
            thumbnail_height,
        })
    }

    async fn tool(
        &self,
        workdir: &Path,
        seconds: u64,
        program: &str,
        args: &[&str],
    ) -> Result<Vec<u8>, ToolError> {
        let limits = Limits {
            time: Duration::from_secs(seconds),
            memory_bytes: 3 * 1024 * 1024 * 1024,
            file_bytes: self.settings.video.output_max_bytes,
        };
        sandbox::run(&self.settings.program, workdir, limits, program, args).await
    }
}

/// The header of a file this pipeline's own encoder wrote; no pixels are decoded.
fn thumbnail_size(path: &Path) -> Option<(u32, u32)> {
    let file = std::fs::File::open(path).ok()?;
    image::ImageReader::with_format(std::io::BufReader::new(file), image::ImageFormat::Jpeg)
        .into_dimensions()
        .ok()
}

async fn read_header(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut header = Vec::new();
    tokio::fs::File::open(path)
        .await?
        .take(64)
        .read_to_end(&mut header)
        .await?;
    Ok(header)
}

async fn digest(path: &Path) -> std::io::Result<(u64, [u8; 32])> {
    let mut file = tokio::fs::File::open(path).await?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    let mut bytes = 0;
    loop {
        let read = file.read(&mut buffer).await?;
        if read == 0 {
            return Ok((bytes, hash.finalize().into()));
        }
        bytes += read as u64;
        hash.update(&buffer[..read]);
    }
}

/// The process handled untrusted data, so its answer is accepted only in the exact form.
fn parse_image_report(output: &[u8]) -> Result<Encoded, Failure> {
    let text = std::str::from_utf8(output).map_err(|_| Failure::Reject("undecodable"))?;
    let fields: Vec<&str> = text.split_ascii_whitespace().collect();
    match fields[..] {
        ["reject", "animated"] => Err(Failure::Reject("animated")),
        ["reject", "dimensions"] => Err(Failure::Reject("dimensions")),
        ["ok", mime, width, height, thumbnail_width, thumbnail_height] => {
            let size = |value: &str| {
                value
                    .parse::<u32>()
                    .ok()
                    .filter(|size| (1..=12_000).contains(size))
                    .ok_or(Failure::Reject("undecodable"))
            };
            Ok(Encoded {
                mime: match mime {
                    "image/jpeg" => "image/jpeg",
                    "image/png" => "image/png",
                    _ => return Err(Failure::Reject("undecodable")),
                },
                width: size(width)?,
                height: size(height)?,
                duration_ms: None,
                thumbnail_width: size(thumbnail_width)?,
                thumbnail_height: size(thumbnail_height)?,
            })
        }
        _ => Err(Failure::Reject("undecodable")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_reports_are_accepted_only_in_the_exact_form() {
        let report = parse_image_report(b"ok image/png 10 20 5 6\n");
        assert!(report.is_ok_and(|r| (r.mime, r.width, r.height) == ("image/png", 10, 20)));
        for (text, reason) in [
            ("reject animated\n", "animated"),
            ("reject dimensions\n", "dimensions"),
            ("reject <script>", "undecodable"),
            ("ok text/html 1 1 1 1", "undecodable"),
            ("ok image/png 0 1 1 1", "undecodable"),
            ("ok image/png 1 1 1 1 1", "undecodable"),
            ("", "undecodable"),
        ] {
            let result = parse_image_report(text.as_bytes());
            assert_eq!(result.err(), Some(Failure::Reject(reason)));
        }
    }
}
