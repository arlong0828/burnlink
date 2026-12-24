//! Processing against real MySQL, S3-compatible storage, ClamAV and FFmpeg. Needs Linux with
//! Landlock, so `scripts/test-integration.ps1` runs it inside the worker's tool image.
#![cfg(target_os = "linux")]

use image::{DynamicImage, ImageFormat, Rgb, RgbImage, Rgba, RgbaImage};
use rusty_s3::{Bucket, Credentials, S3Action, UrlStyle, actions::GetObject};
use securelink_infrastructure::{
    MySqlPool,
    jobs::{JobError, JobKind, JobQueue},
    migrate, mysql_pool,
    processing::{self, Variant, VariantKind},
    scanner::Scanner,
    storage::{ObjectStore, StorageConfig, StorageError},
};
use securelink_worker::{
    pipeline::{Processor, Settings, clean_temp_dir},
    sandbox::{self, Limits, ToolError},
    video::VideoLimits,
};
use sqlx::{AssertSqlSafe, Row};
use std::{
    io::Cursor,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};
use uuid::Uuid;

type Error = Box<dyn std::error::Error>;
type TestResult = Result<(), Error>;

const PROGRAM: &str = env!("CARGO_BIN_EXE_securelink-worker");
const SIGNATURE_AGE_LIMIT: Duration = Duration::from_secs(60 * 86_400);

struct Fixture {
    worker: Processor,
    admin: MySqlPool,
    name: String,
    temp: PathBuf,
}

impl Fixture {
    async fn new(change: impl FnOnce(&mut Processor)) -> Result<Self, Error> {
        let _ = tracing_subscriber::fmt().with_test_writer().try_init();
        let server = std::env::var("TEST_MYSQL_SERVER_URL")?;
        let admin = mysql_pool(&server, 1)?;
        let name = format!("securelink_test_{}", Uuid::new_v4().simple());
        sqlx::query(AssertSqlSafe(format!("CREATE DATABASE {name}")))
            .execute(&admin)
            .await?;
        let pool = mysql_pool(&format!("{server}/{name}"), 10)?;
        migrate(
            &pool,
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../migrations"),
        )
        .await?;
        let temp = std::env::temp_dir().join(&name);
        std::fs::create_dir(&temp)?;
        let endpoint = std::env::var("TEST_S3_ENDPOINT")?;
        let mut worker = Processor {
            queue: JobQueue::new(pool.clone(), "worker".into(), 60, 3),
            pool,
            store: ObjectStore::new(&StorageConfig {
                endpoint: &endpoint,
                public_endpoint: &endpoint,
                region: "us-east-1",
                path_style: true,
                access_key: &std::env::var("TEST_S3_ACCESS_KEY")?,
                secret_key: &std::env::var("TEST_S3_SECRET_KEY")?,
                quarantine_bucket: "securelink-quarantine",
                private_bucket: "securelink-private",
            })?,
            scanner: Scanner::new(
                std::env::var("TEST_CLAMAV_ADDRESS")?,
                SIGNATURE_AGE_LIMIT,
                Duration::from_secs(60),
            ),
            settings: Settings {
                temp_dir: temp.clone(),
                program: PROGRAM.into(),
                font: "/usr/share/fonts/dejavu/DejaVuSans.ttf".into(),
                watermark: "SecureLink".into(),
                image_max_side: 12_000,
                image_max_pixels: 40_000_000,
                image_output_max_bytes: 80_000_000,
                video: VideoLimits {
                    max_seconds: 600,
                    max_width: 3840,
                    max_height: 2160,
                    max_fps: 60,
                    output_max_bytes: 100_000_000,
                },
                job_timeout: Duration::from_secs(120),
                heartbeat: Duration::from_secs(5),
                personal: false,
            },
        };
        change(&mut worker);
        Ok(Self {
            worker,
            admin,
            name,
            temp,
        })
    }

    async fn drop(self) -> TestResult {
        // Every path must have removed its working directory.
        std::fs::remove_dir(&self.temp)?;
        self.worker.pool.close().await;
        sqlx::query(AssertSqlSafe(format!("DROP DATABASE {}", self.name)))
            .execute(&self.admin)
            .await?;
        Ok(())
    }

    /// Creates the state that a completed upload leaves behind.
    async fn upload(&self, mime: &str, body: Vec<u8>) -> Result<u64, Error> {
        let (pool, store) = (&self.worker.pool, &self.worker.store);
        let bytes = body.len() as u64;
        let key = format!("snapshots/{}", Uuid::new_v4().simple());
        let url = store.presign_upload(&key, mime, bytes, Duration::from_secs(60));
        reqwest::Client::new()
            .put(url)
            .header("content-type", mime)
            .header("if-none-match", "*")
            .body(body)
            .send()
            .await?
            .error_for_status()?;
        let etag = store.head_quarantine(&key).await?.etag;
        let id = || Uuid::new_v4().as_bytes().to_vec();
        let hash = || [id(), id()].concat();
        let media = sqlx::query(
            "INSERT INTO media_files (resource_id, kind, status, size, expires_at) \
             VALUES (?, ?, 'processing', ?, '2099-01-01')",
        )
        .bind(id())
        .bind(mime.split('/').next())
        .bind(bytes)
        .execute(pool)
        .await?
        .last_insert_id();
        let session = sqlx::query(
            "INSERT INTO anonymous_sessions (token_hash, key_version, expires_at) VALUES (?, 1, '2099-01-01')",
        )
        .bind(hash())
        .execute(pool)
        .await?
        .last_insert_id();
        let upload = sqlx::query(
            "INSERT INTO upload_sessions (resource_id, media_id, anonymous_session_id, status, expected_bytes, \
             declared_mime, quarantine_key, snapshot_key, etag, expires_at, idempotency_hash, request_hash) \
             VALUES (?, ?, ?, 'queued', ?, ?, ?, ?, ?, '2099-01-01', ?, ?)",
        )
        .bind(id())
        .bind(media)
        .bind(session)
        .bind(bytes)
        .bind(mime)
        .bind(format!("uploads/{}", Uuid::new_v4().simple()))
        .bind(key)
        .bind(etag)
        .bind(hash())
        .bind(hash())
        .execute(pool)
        .await?
        .last_insert_id();
        sqlx::query(
            "INSERT INTO quota_reservations (upload_id, bytes, status, day, subject_hash) \
             VALUES (?, ?, 'committed', UTC_DATE(), ?)",
        )
        .bind(upload)
        .bind(bytes)
        .bind(hash())
        .execute(pool)
        .await?;
        self.worker
            .queue
            .enqueue(media, JobKind::Process, &format!("process:{media}"))
            .await?;
        Ok(media)
    }

    async fn text(&self, query: &'static str, media: u64) -> Result<String, sqlx::Error> {
        sqlx::query_scalar(query)
            .bind(media)
            .fetch_one(&self.worker.pool)
            .await
    }

    async fn state(&self, media: u64) -> Result<String, sqlx::Error> {
        self.text(
            "SELECT CONCAT_WS('/', status, moderation_status, decision_reason) FROM media_files WHERE id = ?",
            media,
        )
        .await
    }

    async fn job(&self, media: u64) -> Result<String, sqlx::Error> {
        self.text(
            "SELECT CONCAT_WS('/', status, error_code) FROM media_jobs WHERE media_id = ? AND kind = 'process'",
            media,
        )
        .await
    }

    async fn variants(
        &self,
        media: u64,
    ) -> Result<Vec<(String, String, u32, u32, Vec<u8>)>, Error> {
        let rows = sqlx::query(
            "SELECT object_key, mime, width, height, bytes FROM media_variants WHERE media_id = ? ORDER BY kind",
        )
        .bind(media)
        .fetch_all(&self.worker.pool)
        .await?;
        let mut result = Vec::new();
        for row in rows {
            let key: String = row.try_get("object_key")?;
            let body = private_object(&key).await?.ok_or("object is missing")?;
            assert_eq!(body.len() as u64, row.try_get::<u64, _>("bytes")?);
            result.push((
                key,
                row.try_get("mime")?,
                row.try_get("width")?,
                row.try_get("height")?,
                body,
            ));
        }
        Ok(result)
    }

    async fn kinds(&self, media: u64) -> Result<String, sqlx::Error> {
        self.text(
            "SELECT GROUP_CONCAT(kind ORDER BY kind) FROM media_variants WHERE media_id = ?",
            media,
        )
        .await
    }

    async fn sql(&self, statement: &'static str) -> Result<(), sqlx::Error> {
        sqlx::query(statement)
            .execute(&self.worker.pool)
            .await
            .map(|_| ())
    }
}

async fn private_object(key: &str) -> Result<Option<Vec<u8>>, Error> {
    let bucket = Bucket::new(
        std::env::var("TEST_S3_ENDPOINT")?.parse()?,
        UrlStyle::Path,
        "securelink-private",
        "us-east-1",
    )?;
    let credentials = Credentials::new(
        std::env::var("TEST_S3_ACCESS_KEY")?,
        std::env::var("TEST_S3_SECRET_KEY")?,
    );
    let url = GetObject::new(&bucket, Some(&credentials), key).sign(Duration::from_secs(60));
    let response = reqwest::get(url).await?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    Ok(Some(response.error_for_status()?.bytes().await?.to_vec()))
}

fn encode(image: DynamicImage, format: ImageFormat) -> Result<Vec<u8>, Error> {
    let mut bytes = Cursor::new(Vec::new());
    image.write_to(&mut bytes, format)?;
    Ok(bytes.into_inner())
}

fn gradient(width: u32, height: u32) -> DynamicImage {
    RgbImage::from_fn(width, height, |x, y| {
        Rgb([(x * 255 / width) as u8, (y * 255 / height) as u8, 60])
    })
    .into()
}

/// Inserts a chunk after IHDR. The CRC of ancillary chunks is computed like the format demands.
fn with_png_chunk(png: &[u8], kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let crc = !kind.iter().chain(data).fold(u32::MAX, |crc, byte| {
        (0..8).fold(crc ^ u32::from(*byte), |crc, _| {
            if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            }
        })
    });
    let mut result = png[..33].to_vec();
    result.extend((data.len() as u32).to_be_bytes());
    result.extend(kind);
    result.extend(data);
    result.extend(crc.to_be_bytes());
    result.extend(&png[33..]);
    result
}

fn ffmpeg(args: &[&str]) -> Result<Vec<u8>, Error> {
    let path = std::env::temp_dir().join(Uuid::new_v4().to_string());
    let status = Command::new("ffmpeg")
        .args(["-v", "error", "-y"])
        .args(args)
        .arg(&path)
        .status()?;
    assert!(status.success());
    let bytes = std::fs::read(&path)?;
    std::fs::remove_file(path)?;
    Ok(bytes)
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

fn mp4(seconds: &str) -> Result<Vec<u8>, Error> {
    ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=320x240:rate=30",
        "-f",
        "lavfi",
        "-i",
        "sine",
        "-t",
        seconds,
        "-metadata",
        "title=PRIVATE-TITLE",
        "-metadata",
        "location=+25.0330+121.5654/",
        "-pix_fmt",
        "yuv420p",
        "-f",
        "mp4",
    ])
}

#[tokio::test]
#[ignore = "requires test servers"]
async fn image_is_cleaned_turned_and_waits_for_review() -> TestResult {
    let f = Fixture::new(|_| {}).await?;
    let jpeg = encode(gradient(640, 320), ImageFormat::Jpeg)?;
    // EXIF with orientation 6 (turn right) followed by data that must not survive.
    let mut exif =
        b"Exif\0\0MM\0\x2A\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0".to_vec();
    exif.extend(b"GPS-PRIVATE-DATA");
    let mut body = jpeg[..2].to_vec();
    body.extend([0xFF, 0xE1]);
    body.extend(((exif.len() + 2) as u16).to_be_bytes());
    body.extend(exif);
    body.extend(&jpeg[2..]);
    let media = f.upload("image/jpeg", body).await?;

    assert!(f.worker.process_next().await?);
    assert!(!f.worker.process_next().await?);
    assert_eq!(f.state(media).await?, "review/review_required");
    assert_eq!(f.job(media).await?, "done");
    assert_eq!(f.kinds(media).await?, "processed,thumbnail");
    let variants = f.variants(media).await?;
    let [
        (_, mime, width, height, processed),
        (_, _, tw, th, thumbnail),
    ] = &variants[..]
    else {
        return Err("expected two variants".into());
    };
    assert_eq!((mime.as_str(), *width, *height), ("image/jpeg", 320, 640));
    assert_eq!((*tw, *th), (240, 480));
    for file in [processed, thumbnail] {
        assert!(!contains(file, b"Exif") && !contains(file, b"GPS-PRIVATE"));
    }
    // The text adds bright pixels at the bottom right, where the gradient has little blue.
    let pixels = image::load_from_memory(processed)?.into_rgb8();
    let brightest = |left: u32| {
        (left..left + 150)
            .flat_map(|x| (610..638).map(move |y| (x, y)))
            .map(|(x, y)| pixels.get_pixel(x, y).0[2])
            .max()
    };
    assert!(brightest(165) > Some(140));
    assert!(brightest(5) < Some(110));

    // Originals stay until their upload URL has expired, and while a legal hold exists.
    let discard = async || processing::discard_sources(&f.worker.pool, &f.worker.store, 10).await;
    assert!(matches!(discard().await, Ok(0)));
    f.sql("UPDATE upload_sessions SET expires_at = NOW(6)")
        .await?;
    f.sql("INSERT INTO admin_users (issuer, subject, role) VALUES ('t', 't', 'administrator')")
        .await?;
    f.sql(
        "INSERT INTO legal_holds (resource_id, media_id, case_id, authority_reference, legal_basis, scope, \
         reason, starts_at, review_at, retain_until, created_by) \
         SELECT m.resource_id, m.id, 'c', 'a', 'l', 's', 'r', NOW(6), '2099-01-01', '2099-01-01', a.id \
         FROM media_files m JOIN admin_users a",
    )
    .await?;
    assert!(matches!(discard().await, Ok(0)));
    f.sql("DELETE FROM legal_holds").await?;
    let snapshot = f
        .text(
            "SELECT snapshot_key FROM upload_sessions WHERE media_id = ?",
            media,
        )
        .await?;
    assert!(f.worker.store.head_quarantine(&snapshot).await.is_ok());
    assert!(matches!(discard().await, Ok(1)));
    assert!(matches!(discard().await, Ok(0)));
    assert!(matches!(
        f.worker.store.head_quarantine(&snapshot).await,
        Err(StorageError::NotFound)
    ));
    let quota: u64 = sqlx::query_scalar("SELECT bytes FROM quota_reservations")
        .fetch_one(&f.worker.pool)
        .await?;
    assert_eq!(quota, (processed.len() + thumbnail.len()) as u64);

    f.drop().await
}

#[tokio::test]
#[ignore = "requires test servers"]
async fn transparent_and_webp_images_are_supported() -> TestResult {
    let f = Fixture::new(|w| w.settings.watermark = "x".repeat(100)).await?;
    let transparent = RgbaImage::from_pixel(50, 40, Rgba([10, 20, 30, 0])).into();
    for (mime, body, expected) in [
        (
            "image/png",
            encode(transparent, ImageFormat::Png)?,
            "image/png",
        ),
        (
            "image/webp",
            encode(gradient(5000, 100), ImageFormat::WebP)?,
            "image/jpeg",
        ),
        (
            "image/png",
            encode(gradient(1, 1), ImageFormat::Png)?,
            "image/jpeg",
        ),
    ] {
        let media = f.upload(mime, body).await?;
        f.worker.process_next().await?;
        assert_eq!(f.state(media).await?, "review/review_required");
        let (_, mime, width, _, _) = &f.variants(media).await?[0];
        assert_eq!(mime, expected);
        assert!(*width <= 4096);
    }
    f.drop().await
}

#[tokio::test]
#[ignore = "requires test servers"]
async fn unacceptable_files_are_rejected_for_good() -> TestResult {
    let f = Fixture::new(|_| {}).await?;
    let png = encode(gradient(64, 64), ImageFormat::Png)?;
    let mut bomb = png.clone();
    // Claims 12000 x 12000 pixels with a matching header checksum.
    bomb.truncate(8);
    let header = [0, 0, 0x2E, 0xE0, 0, 0, 0x2E, 0xE0, 8, 2, 0, 0, 0];
    let fake = with_png_chunk(
        &[&png[..8], &[0; 25], &png[33..]].concat(),
        b"IHDR",
        &header,
    );
    bomb.extend(&fake[33..]);
    // Assembled at run time, so antivirus software does not quarantine this source file.
    let eicar = [
        r"X5O!P%@AP[4\PZX54(P^)7CC)7}$",
        "EICAR-STANDARD-ANTIVIRUS-TEST-FILE!$H+H*",
    ]
    .concat();
    let playlist = b"#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXTINF:1,\nfile:///etc/passwd\n".to_vec();
    let broken_video = [
        b"\0\0\0\x18ftypisom\0\0\0\0isommp42".to_vec(),
        vec![7; 5000],
    ]
    .concat();
    for (mime, body, reason) in [
        ("image/png", eicar.into_bytes(), "malware"),
        (
            "image/png",
            b"<svg onload=alert(1)>".to_vec(),
            "type_mismatch",
        ),
        ("image/jpeg", png.clone(), "type_mismatch"),
        ("image/png", png[..png.len() / 2].to_vec(), "undecodable"),
        (
            "image/png",
            with_png_chunk(&png, b"acTL", &[0, 0, 0, 2, 0, 0, 0, 0]),
            "animated",
        ),
        ("image/png", bomb, "dimensions"),
        ("video/mp4", playlist, "type_mismatch"),
        ("video/mp4", broken_video, "undecodable"),
        ("video/webm", mp4("1")?, "type_mismatch"),
    ] {
        let media = f.upload(mime, body).await?;
        f.worker.process_next().await?;
        assert_eq!(f.state(media).await?, format!("rejected/rejected/{reason}"));
        assert_eq!(f.job(media).await?, "done");
        assert!(f.variants(media).await?.is_empty());
    }
    let events: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM security_events WHERE event_type = 'media_rejected' AND severity = 'warning'",
    )
    .fetch_one(&f.worker.pool)
    .await?;
    assert_eq!(events, 1);
    f.drop().await
}

#[tokio::test]
#[ignore = "requires test servers"]
async fn videos_are_reencoded_without_metadata() -> TestResult {
    // The text must be drawn literally: no expansion, filter option or shell command.
    let text = "%{pts}':x=0,[in];$(touch /tmp/pwned)`id`\\";
    let f = Fixture::new(|w| w.settings.watermark = text.into()).await?;
    let webm = ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=128x256:rate=15",
        "-t",
        "1",
        "-c:v",
        "libvpx",
        "-f",
        "webm",
    ])?;
    for (mime, body, size, streams) in [
        ("video/mp4", mp4("2")?, (320, 240), "h264\naac"),
        ("video/webm", webm, (128, 256), "h264"),
    ] {
        let media = f.upload(mime, body).await?;
        f.worker.process_next().await?;
        assert_eq!(f.state(media).await?, "review/review_required");
        let variants = f.variants(media).await?;
        // Approval requires exactly one file of each kind.
        assert_eq!(f.kinds(media).await?, "processed,thumbnail");
        let (_, mime, width, height, processed) = &variants[0];
        assert_eq!((mime.as_str(), (*width, *height)), ("video/mp4", size));
        assert!(!contains(processed, b"PRIVATE-TITLE") && !contains(processed, b"+25.0330"));
        assert_eq!(image::load_from_memory(&variants[1].4)?.width(), size.0);
        let path = std::env::temp_dir().join(Uuid::new_v4().to_string());
        std::fs::write(&path, processed)?;
        let probe = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-show_entries",
                "stream=codec_name",
                "-of",
                "csv=p=0",
            ])
            .arg(&path)
            .output()?;
        std::fs::remove_file(path)?;
        assert_eq!(String::from_utf8(probe.stdout)?.trim(), streams);
    }
    assert!(!Path::new("/tmp/pwned").exists());
    let duration: u64 = sqlx::query_scalar("SELECT MAX(duration_ms) FROM media_variants")
        .fetch_one(&f.worker.pool)
        .await?;
    assert!((1900..2200).contains(&duration));
    f.drop().await?;

    let f = Fixture::new(|w| w.settings.video.max_seconds = 1).await?;
    // The second one is a stream without a declared duration, like browser recordings.
    let live = ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=128x128:rate=15",
        "-t",
        "4",
        "-c:v",
        "libvpx",
        "-live",
        "1",
        "-f",
        "webm",
    ])?;
    for (mime, body) in [("video/mp4", mp4("3")?), ("video/webm", live)] {
        let media = f.upload(mime, body).await?;
        f.worker.process_next().await?;
        assert_eq!(f.state(media).await?, "rejected/rejected/duration");
    }
    f.drop().await
}

#[tokio::test]
#[ignore = "requires test servers"]
async fn nothing_passes_without_a_working_scanner() -> TestResult {
    let png = encode(gradient(8, 8), ImageFormat::Png)?;
    let second = Duration::from_secs(1);
    let address = std::env::var("TEST_CLAMAV_ADDRESS")?;
    for (scanner, code) in [
        (
            Scanner::new("127.0.0.1:1".into(), SIGNATURE_AGE_LIMIT, second),
            "scanner",
        ),
        (
            Scanner::new(address, Duration::ZERO, second * 10),
            "scanner_signatures",
        ),
    ] {
        let f = Fixture::new(|w| w.scanner = scanner).await?;
        // The worker asks this before it takes a job.
        assert!(f.worker.scanner.ready().await.is_err());
        let media = f.upload("image/png", png.clone()).await?;
        for attempt in 1..=3 {
            assert!(f.worker.process_next().await?);
            let status = if attempt < 3 { "retry" } else { "dead" };
            assert_eq!(f.job(media).await?, format!("{status}/{code}"));
            f.sql("UPDATE media_jobs SET available_at = NOW(6)").await?;
        }
        assert_eq!(f.state(media).await?, "processing/pending");
        assert_eq!(processing::flag_given_up(&f.worker.pool, 10).await?, 1);
        assert_eq!(processing::flag_given_up(&f.worker.pool, 10).await?, 0);
        assert_eq!(f.state(media).await?, "processing/error/processing_failed");
        assert!(f.variants(media).await?.is_empty());
        f.drop().await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires test servers"]
async fn crashed_and_replaced_attempts_leave_nothing_behind() -> TestResult {
    let f = Fixture::new(|_| {}).await?;
    let media = f
        .upload("image/png", encode(gradient(8, 8), ImageFormat::Png)?)
        .await?;
    let (pool, store) = (&f.worker.pool, &f.worker.store);
    // The first worker crashes after its upload, before publication.
    let crashed = JobQueue::new(pool.clone(), "crashed".into(), 60, 3);
    let job = crashed.claim(JobKind::Process).await?.ok_or("no job")?;
    let key = format!("media/{}", Uuid::new_v4().simple());
    let variant = Variant {
        kind: VariantKind::Processed,
        object_key: key.clone(),
        mime: "image/png",
        bytes: 5,
        width: 1,
        height: 1,
        duration_ms: None,
        checksum: [0; 32],
    };
    assert!(processing::stage_variants(pool, &crashed, &job, &[variant]).await?);
    let file = std::env::temp_dir().join(Uuid::new_v4().to_string());
    std::fs::write(&file, "hello")?;
    store.upload_private(&key, "image/png", 5, &file).await?;
    std::fs::remove_file(file)?;
    std::fs::create_dir_all(f.temp.join("securelink-job-crashed/sub"))?;
    clean_temp_dir(&f.temp)?;
    f.sql("UPDATE media_jobs SET lease_until = NOW(6)").await?;
    f.worker.queue.recover_expired(10).await?;
    f.sql("UPDATE media_jobs SET available_at = NOW(6)").await?;

    // The late worker can neither stage, publish nor reject any more.
    assert!(matches!(
        processing::stage_variants(pool, &crashed, &job, &[]).await,
        Err(JobError::StaleLease)
    ));
    assert!(matches!(
        processing::finish(pool, &crashed, &job, true).await,
        Err(JobError::StaleLease)
    ));
    assert!(matches!(
        processing::reject(pool, &crashed, &job, "malware").await,
        Err(JobError::StaleLease)
    ));
    assert_eq!(f.state(media).await?, "processing/pending");
    assert!(private_object(&key).await?.is_some());
    assert!(f.worker.process_next().await?);
    assert_eq!(f.state(media).await?, "review/review_required");
    assert_eq!(f.variants(media).await?.len(), 2);
    assert!(private_object(&key).await?.is_none());

    // Cancelled media is not processed.
    let media = f
        .upload("image/png", encode(gradient(8, 8), ImageFormat::Png)?)
        .await?;
    f.sql("UPDATE media_files SET deletion_status = 'delete_pending'")
        .await?;
    assert!(f.worker.process_next().await?);
    assert_eq!(f.job(media).await?, "done");
    assert!(f.variants(media).await?.is_empty());
    f.drop().await
}

#[tokio::test]
#[ignore = "requires test servers"]
async fn losing_the_lease_stops_a_running_transcode() -> TestResult {
    let f = Fixture::new(|w| w.settings.heartbeat = Duration::from_millis(200)).await?;
    let media = f.upload("video/mp4", mp4("300")?).await?;
    let started = Instant::now();
    let takeover = async {
        // Wait until FFmpeg has started writing its result.
        let writing = || {
            std::fs::read_dir(&f.temp)
                .is_ok_and(|jobs| jobs.flatten().any(|job| job.path().join("output").exists()))
        };
        while !writing() && started.elapsed() < Duration::from_secs(60) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(writing());
        f.sql("UPDATE media_jobs SET fence = fence + 1, owner = 'other'")
            .await?;
        Ok::<_, sqlx::Error>(Instant::now())
    };
    let (processed, taken) = tokio::join!(f.worker.process_next(), takeover);
    assert!(processed?);
    assert!(taken?.elapsed() < Duration::from_secs(3));
    assert_eq!(f.state(media).await?, "processing/pending");
    assert_eq!(f.job(media).await?, "running");
    assert!(f.variants(media).await?.is_empty());
    f.drop().await
}

#[tokio::test]
#[ignore = "requires Linux with Landlock"]
async fn sandboxed_programs_reach_nothing_but_their_directory() -> TestResult {
    let directory = std::env::temp_dir().join(Uuid::new_v4().to_string());
    std::fs::create_dir(&directory)?;
    let secret = std::env::temp_dir().join(Uuid::new_v4().to_string());
    std::fs::write(&secret, "secret")?;
    let secret_path = secret.to_string_lossy();
    let run = async |seconds, program: &str, args: &[&str]| {
        let limits = Limits {
            time: Duration::from_secs(seconds),
            memory_bytes: 256 * 1024 * 1024,
            file_bytes: 1_000_000,
        };
        sandbox::run(Path::new(PROGRAM), &directory, limits, program, args).await
    };
    let failed = Err(ToolError::Failed);
    assert_eq!(run(10, "/bin/echo", &["ok"]).await, Ok(b"ok\n".to_vec()));
    // Same program, different file: only the location makes the difference.
    std::fs::write(directory.join("own"), "own")?;
    assert_eq!(run(10, "/bin/cat", &["own"]).await, Ok(b"own".to_vec()));
    let parent = format!("/proc/{}/environ", std::process::id());
    for path in [&*secret_path, "/etc/passwd", &parent] {
        assert!(std::fs::read(path).is_ok());
        assert_eq!(run(10, "/bin/cat", &[path]).await, failed);
    }
    assert_eq!(run(10, "/usr/bin/env", &[]).await, Ok(Vec::new()));
    let address = std::env::var("TEST_CLAMAV_ADDRESS")?;
    let (host, port) = address.split_once(':').ok_or("invalid address")?;
    let ip = tokio::net::lookup_host(&address)
        .await?
        .next()
        .ok_or(host)?
        .ip()
        .to_string();
    assert!(
        Command::new("/usr/bin/nc")
            .args(["-z", "-w", "2", &ip, port])
            .status()?
            .success()
    );
    assert_eq!(
        run(10, "/usr/bin/nc", &["-z", "-w", "2", &ip, port]).await,
        failed
    );
    // Resource limits.
    assert_eq!(
        run(1, "/bin/sleep", &["30"]).await,
        Err(ToolError::TimedOut)
    );
    let large = ["if=/dev/urandom", "of=large", "bs=1M", "count=3"];
    assert_eq!(run(10, "/bin/dd", &large).await, failed);
    assert_eq!(run(10, "/usr/bin/yes", &[]).await, failed);
    assert_eq!(
        run(10, "/usr/bin/missing", &[]).await,
        Err(ToolError::Unavailable)
    );
    std::fs::remove_dir_all(&directory)?;
    std::fs::remove_file(&secret)?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires test servers"]
async fn personal_mode_publishes_only_files_that_passed_every_check() -> TestResult {
    let f = Fixture::new(|worker| worker.settings.personal = true).await?;
    assert_eq!(f.worker.scanner.ready().await, Ok(()));
    let good = f
        .upload("image/png", encode(gradient(64, 64), ImageFormat::Png)?)
        .await?;
    let bad = f.upload("image/png", b"not a picture".to_vec()).await?;
    while f.worker.process_next().await? {}
    assert_eq!(f.state(good).await?, "ready/eligible");
    assert_eq!(f.kinds(good).await?, "processed,thumbnail");
    assert!(f.state(bad).await?.starts_with("rejected/rejected/"));
    Ok(())
}
