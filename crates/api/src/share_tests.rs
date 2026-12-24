//! Links and viewing over real HTTP with real MySQL, Redis and S3-compatible storage. Needs
//! internet access for Cloudflare's testing keys. Run `scripts/test-integration.ps1`.

use super::*;
use futures_util::{StreamExt, future::join_all};
use reqwest::{Method, header};
use rusty_s3::{Bucket, Credentials, S3Action, UrlStyle, actions::PutObject};
use securelink_application::{InitUpload, Settings, ViewingSettings};
use securelink_common::Secret;
use securelink_domain::upload::UploadLimits;
use securelink_infrastructure::{
    Dependencies, MySqlPool, links, migrate, mysql_pool,
    password::PasswordHasher,
    storage::{ObjectStore, StorageConfig},
    turnstile::Turnstile,
};
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::{collections::HashMap, path::Path, time::Duration};
use tokio::time::Instant;
use uuid::Uuid;

type Failure = Box<dyn std::error::Error>;
type TestResult = Result<(), Failure>;

const ORIGIN: &str = "https://share.test";
const RECHECK: Duration = Duration::from_millis(100);
/// Slow checks end a stream, as they must. Tests of anything else use this,
/// because a busy test machine is sometimes that slow.
const PATIENT: Duration = Duration::from_secs(5);

/// Keeps the heaviest test away from those that measure time.
static QUIET: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub fn viewing(recheck: Duration) -> Result<ViewingSettings, Failure> {
    Ok(ViewingSettings {
        passwords: PasswordHasher::new(1024, 1, 1, 2)?,
        session_seconds: 60,
        password_grant_seconds: 60,
        password_attempts_per_minute: 5,
        requests_per_minute: 1000,
        max_streams: 100,
        max_streams_per_session: 2,
        range_max_bytes: 65_536,
        chunk_bytes: 65_536,
        recheck,
        idle_timeout: Duration::from_secs(5),
    })
}

fn state(database_url: &str, recheck: Duration) -> Result<AppState, Failure> {
    let secret = |value: &str| Secret::from_sources("TEST", Some(value), None);
    let endpoint = std::env::var("TEST_S3_ENDPOINT")?;
    Ok(AppState {
        application: Application::new(
            Arc::new(Dependencies::new(
                database_url,
                &std::env::var("TEST_REDIS_URL")?,
                20,
            )?),
            ObjectStore::new(&StorageConfig {
                endpoint: &endpoint,
                public_endpoint: &endpoint,
                region: "us-east-1",
                path_style: true,
                access_key: &std::env::var("TEST_S3_ACCESS_KEY")?,
                secret_key: &std::env::var("TEST_S3_SECRET_KEY")?,
                quarantine_bucket: "securelink-quarantine",
                private_bucket: "securelink-private",
            })?,
            Turnstile::new(
                "1x0000000000000000000000000000000AA".into(),
                vec![],
                "upload".into(),
            )?,
            TokenKey::from_secret("TEST", &secret(&"a".repeat(64))?)?,
            Settings {
                upload_enabled: true,
                upload_invite: secret("invite")?,
                upload_limits: UploadLimits {
                    image_max_bytes: 100,
                    video_max_bytes: 100,
                    max_retention_seconds: 3600,
                },
                daily_upload_limit: 100,
                storage_limit_bytes: 10_000,
                queue_limit: 100,
                presign_seconds: 60,
                upload_session_seconds: 60,
                anonymous_session_seconds: 3600,
                management_session_seconds: 600,
                upload_init_per_minute: 100,
                token_attempts_per_minute: 100,
                reports_per_session_per_hour: 100,
                viewing: viewing(recheck)?,
            },
        ),
        client_key: TokenKey::from_secret("TEST", &secret(&"b".repeat(64))?)?,
        public_origin: ORIGIN.into(),
        // Lets every test browser have its own address.
        trusted_proxies: vec!["127.0.0.0/8".parse()?],
        turnstile_site_key: "site".into(),
        admin: None,
    })
}

async fn serve(database_url: &str, recheck: Duration) -> Result<(Arc<AppState>, String), Failure> {
    let state = Arc::new(state(database_url, recheck)?);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/api/v1", listener.local_addr()?);
    let service = router(state.clone()).into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, service).await });
    Ok((state, base))
}

struct Fixture {
    state: Arc<AppState>,
    base: String,
    pool: MySqlPool,
    admin: MySqlPool,
    url: String,
    name: String,
}

/// A media item with its owner's browser.
struct Owned {
    owner: Browser,
    media: String,
}

impl Fixture {
    async fn new() -> Result<Self, Failure> {
        // Shown by the test runner for failed tests only.
        let _ = tracing_subscriber::fmt().with_test_writer().try_init();
        let server = std::env::var("TEST_MYSQL_SERVER_URL")?;
        let admin = mysql_pool(&server, 1)?;
        let name = format!("securelink_test_{}", Uuid::new_v4().simple());
        sqlx::query(AssertSqlSafe(format!("CREATE DATABASE {name}")))
            .execute(&admin)
            .await?;
        let url = format!("{server}/{name}");
        let pool = mysql_pool(&url, 5)?;
        let migrations = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../migrations");
        migrate(&pool, &migrations).await?;
        let (state, base) = serve(&url, RECHECK).await?;
        Ok(Self {
            state,
            base,
            pool,
            admin,
            url,
            name,
        })
    }

    async fn drop(self) -> TestResult {
        self.pool.close().await;
        sqlx::query(AssertSqlSafe(format!("DROP DATABASE {}", self.name)))
            .execute(&self.admin)
            .await?;
        Ok(())
    }

    /// Uploading is real; publishing stands in for the media worker.
    async fn publish(&self, mime: &str, content: Vec<u8>) -> Result<Owned, Failure> {
        let owner = Browser::new(&self.base).await?;
        let application = &self.state.application;
        let anonymous = application
            .anonymous_session(owner.cookies["__Host-sl_session"].as_str())
            .await?;
        let mut client = [0; 32];
        client[..16].copy_from_slice(Uuid::new_v4().as_bytes());
        let upload = application
            .init_upload(
                anonymous,
                &client,
                &InitUpload {
                    mime: "image/png",
                    extension: "png",
                    bytes: 5,
                    expires_in_seconds: 3600,
                    challenge: "XXXX.DUMMY.TOKEN.XXXX",
                    invite: "invite",
                    idempotency_key: &Uuid::new_v4().to_string(),
                },
            )
            .await?;
        let key = format!("processed/{}", Uuid::new_v4().simple());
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
        let bytes = content.len() as u64;
        let put = PutObject::new(&bucket, Some(&credentials), &key).sign(Duration::from_secs(60));
        reqwest::Client::new()
            .put(put)
            .body(content)
            .send()
            .await?
            .error_for_status()?;
        let id = upload.media_id.as_bytes().to_vec();
        sqlx::query(
            "UPDATE media_files SET status = 'ready', moderation_status = 'eligible' WHERE resource_id = ?",
        )
        .bind(id.clone())
        .execute(&self.pool)
        .await?;
        sqlx::query(
            "INSERT INTO media_variants (media_id, kind, object_key, mime, bytes, width, height, checksum, generation) \
             SELECT id, 'processed', ?, ?, ?, 640, 480, REPEAT('x', 32), 1 FROM media_files WHERE resource_id = ?",
        )
        .bind(key)
        .bind(mime)
        .bind(bytes)
        .bind(id)
        .execute(&self.pool)
        .await?;
        let mut owner = owner;
        let opened = owner
            .call_with(
                Method::POST,
                "/management/session",
                None,
                &[(
                    "authorization",
                    &format!("Bearer {}", upload.management_credential),
                )],
            )
            .await?;
        assert_eq!(opened.0, 200);
        Ok(Owned {
            owner,
            media: upload.media_id.to_string(),
        })
    }

    /// Whether a link has burned by the clock of the database, which alone decides. The clock of
    /// a container VM can drift from the host by most of a second, so a local stopwatch cannot
    /// judge a deadline.
    async fn burned(&self, code: &str, early_ms: u32) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar("SELECT burn_at <= NOW(6) + INTERVAL ? * 1000 MICROSECOND FROM share_links WHERE short_code = ?")
            .bind(early_ms)
            .bind(code)
            .fetch_one(&self.pool)
            .await
    }

    async fn number(&self, query: &'static str) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar(query).fetch_one(&self.pool).await
    }

    async fn sql(&self, statement: &'static str) -> Result<(), sqlx::Error> {
        sqlx::query(statement).execute(&self.pool).await.map(|_| ())
    }
}

impl Owned {
    async fn link(&mut self, settings: Value) -> Result<Link, Failure> {
        let (status, body) = self
            .owner
            .call(
                Method::POST,
                &format!("/media/{}/links", self.media),
                Some(settings),
            )
            .await?;
        assert_eq!(status, 201, "{body}");
        Link::from(&body["data"])
    }
}

struct Link {
    id: String,
    code: String,
}

impl Link {
    fn from(data: &Value) -> Result<Self, Failure> {
        let url = data["share_url"].as_str().ok_or("no URL")?;
        let code = url
            .strip_prefix("https://share.test/s/")
            .ok_or("unexpected URL")?;
        Ok(Self {
            id: data["link_id"].as_str().ok_or("no ID")?.into(),
            code: code.into(),
        })
    }
}

/// Keeps cookies like a browser. `Secure` cookies are sent by hand, because the test server
/// has no TLS.
struct Browser {
    client: reqwest::Client,
    base: String,
    address: String,
    cookies: HashMap<String, String>,
    csrf: String,
}

impl Browser {
    async fn new(base: &str) -> Result<Self, Failure> {
        let group = Uuid::new_v4().as_u128();
        let mut browser = Self {
            // Streams end by closing their connection, so an idle one must not be used again.
            client: reqwest::Client::builder()
                .pool_max_idle_per_host(0)
                .build()?,
            base: base.into(),
            address: format!("2001:db8:{:x}:{:x}::1", group as u16, (group >> 16) as u16),
            cookies: HashMap::new(),
            csrf: String::new(),
        };
        let (status, body) = browser.call(Method::POST, "/session", None).await?;
        assert_eq!(status, 200, "{body}");
        browser.csrf = body["data"]["csrf_token"]
            .as_str()
            .ok_or("no token")?
            .into();
        Ok(browser)
    }

    fn request(&self, method: Method, path: &str) -> reqwest::RequestBuilder {
        let cookies: Vec<_> = self
            .cookies
            .iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect();
        self.client
            .request(method, format!("{}{path}", self.base))
            .header("origin", ORIGIN)
            .header("x-forwarded-for", &self.address)
            .header("x-csrf-token", &self.csrf)
            .header("cookie", cookies.join("; "))
    }

    async fn call(
        &mut self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<(u16, Value), Failure> {
        let key = Uuid::new_v4().to_string();
        self.call_with(method, path, body, &[("idempotency-key", &key)])
            .await
    }

    async fn call_with(
        &mut self,
        method: Method,
        path: &str,
        body: Option<Value>,
        headers: &[(&str, &str)],
    ) -> Result<(u16, Value), Failure> {
        let mut request = self.request(method, path);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        if let Some(body) = body {
            request = request
                .header("content-type", "application/json")
                .body(body.to_string());
        }
        let response = request.send().await?;
        for cookie in response.headers().get_all(header::SET_COOKIE) {
            let cookie = cookie.to_str()?;
            assert!(cookie.contains("; Path=/;") && cookie.contains("; Secure; HttpOnly"));
            assert!(cookie.starts_with("__Host-") && cookie.ends_with("SameSite=Strict"));
            let (name, value) = cookie
                .split(';')
                .next()
                .and_then(|pair| pair.split_once('='))
                .ok_or("bad cookie")?;
            self.cookies.insert(name.into(), value.into());
        }
        let status = response.status().as_u16();
        let body = response.bytes().await?;
        Ok((status, serde_json::from_slice(&body).unwrap_or_default()))
    }

    async fn open(&mut self, code: &str) -> Result<(u16, Value), Failure> {
        self.call(Method::POST, &format!("/share/{code}/open"), None)
            .await
    }

    async fn session(&mut self, code: &str) -> Result<(u16, Value), Failure> {
        self.call(Method::GET, &format!("/share/{code}/session"), None)
            .await
    }

    async fn stream(
        &self,
        code: &str,
        range: Option<&str>,
    ) -> Result<reqwest::Response, reqwest::Error> {
        let mut request = self.request(Method::GET, &format!("/share/{code}/stream"));
        if let Some(range) = range {
            request = request.header("range", range);
        }
        request.send().await
    }
}

/// Seconds between two times of the API, less than a day apart.
fn seconds_between(from: &Value, to: &Value) -> Result<f64, Failure> {
    let seconds = |value: &Value| -> Result<f64, Failure> {
        let time = value
            .as_str()
            .and_then(|text| text.get(11..26))
            .ok_or("bad time")?;
        let mut total = 0.0;
        for part in time.split(':') {
            total = total * 60.0 + part.parse::<f64>()?;
        }
        Ok(total)
    };
    Ok((seconds(to)? - seconds(from)?).rem_euclid(86_400.0))
}

fn pattern(length: usize) -> Vec<u8> {
    (0..length).map(|index| (index % 251) as u8).collect()
}

const VIEWS: &str = "SELECT CAST(SUM(view_count) AS SIGNED) FROM share_links";
const SESSIONS: &str = "SELECT COUNT(*) FROM view_sessions";

// T11-12
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires test servers"]
async fn hundred_parallel_viewers_get_exactly_one_view() -> TestResult {
    let _quiet = QUIET.lock().await;
    let f = Fixture::new().await?;
    let mut owned = f.publish("image/png", pattern(10)).await?;
    for settings in [json!({"max_views": 1}), json!({"burn_after_seconds": 15})] {
        let link = owned.link(settings).await?;
        let browsers = join_all((0..100).map(|_| Browser::new(&f.base))).await;
        let barrier = tokio::sync::Barrier::new(100);
        let results = join_all(browsers.into_iter().map(async |browser| {
            let mut browser = browser?;
            barrier.wait().await;
            browser.open(&link.code).await
        }))
        .await;
        let mut statuses = HashMap::new();
        for result in results {
            *statuses.entry(result?.0).or_insert(0) += 1;
        }
        assert_eq!(statuses, HashMap::from([(201, 1), (404, 99)]));
    }
    assert_eq!(f.number(VIEWS).await?, 2);
    assert_eq!(f.number(SESSIONS).await?, 2);
    f.drop().await
}

// T13-16, T18: refreshing, repeating and another browser never move the deadline.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires test servers"]
async fn burning_ends_at_the_fixed_time_for_every_duration() -> TestResult {
    let f = Fixture::new().await?;
    let mut owned = f.publish("image/png", pattern(10)).await?;
    let mut cases = Vec::new();
    for seconds in [3_u64, 5, 10, 15] {
        let link = owned.link(json!({"burn_after_seconds": seconds})).await?;
        cases.push((seconds, link, Browser::new(&f.base).await?));
    }
    let results = join_all(cases.into_iter().map(async |(seconds, link, mut viewer)| {
        let key = Uuid::new_v4().to_string();
        let path = format!("/share/{}/open", link.code);
        let headers = [("idempotency-key", key.as_str())];
        let (status, first) = viewer
            .call_with(Method::POST, &path, None, &headers)
            .await?;
        assert_eq!(status, 201);
        let first = &first["data"];
        assert_eq!(first["burn_at"], first["expires_at"]);
        let length = seconds_between(&first["server_now"], &first["burn_at"])?;
        // A little time has passed between fixing the deadline and answering.
        assert!(
            length <= seconds as f64 && length > seconds as f64 - 2.0,
            "{length}"
        );

        tokio::time::sleep(Duration::from_millis(300)).await;
        // The lost cookie and response are recovered with the same key, or by a refresh.
        viewer.cookies.retain(|name, _| !name.contains("view"));
        assert_eq!(viewer.stream(&link.code, None).await?.status(), 401);
        let (_, repeated) = viewer
            .call_with(Method::POST, &path, None, &headers)
            .await?;
        let (_, refreshed) = viewer.open(&link.code).await?;
        let (_, session) = viewer.session(&link.code).await?;
        for later in [&repeated, &refreshed, &session] {
            assert_eq!(later["data"]["burn_at"], first["burn_at"]);
            assert_eq!(later["data"]["viewer_alias"], first["viewer_alias"]);
        }

        // Every answer until the end must agree with the clock of the database.
        loop {
            let burned_before = f.burned(&link.code, 0).await?;
            // A view that ends between its authorization and the first byte closes the
            // connection without an answer. That counts as refused, so only near the end.
            let status = viewer
                .stream(&link.code, None)
                .await
                .map_or(0, |response| response.status().as_u16());
            let nearly_burned = f.burned(&link.code, 300).await?;
            if burned_before {
                assert_eq!(status, 410);
                break;
            }
            // Shortly before the end the gateway may refuse already.
            if !nearly_burned {
                assert_eq!(status, 200);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(viewer.session(&link.code).await?.0, 410);
        assert_eq!(viewer.open(&link.code).await?.0, 404);
        let again = viewer
            .call_with(Method::POST, &path, None, &headers)
            .await?;
        assert_eq!(again.0, 410);
        Ok::<_, Failure>(())
    }))
    .await;
    results.into_iter().collect::<Result<Vec<_>, _>>()?;
    let inexact = "SELECT COUNT(*) FROM share_links \
         WHERE burn_at <> first_viewed_at + INTERVAL burn_after_seconds SECOND";
    assert_eq!(f.number(inexact).await?, 0);
    assert_eq!(f.number(VIEWS).await?, 4);
    f.drop().await
}

// T17
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires test servers"]
async fn previews_spend_nothing_and_reveal_nothing() -> TestResult {
    let f = Fixture::new().await?;
    let mut owned = f.publish("image/png", pattern(10)).await?;
    let link = owned
        .link(json!({"burn_after_seconds": 3, "password": "password123"}))
        .await?;
    let mut bot = Browser::new(&f.base).await?;
    let path = format!("/share/{}", link.code);
    for method in [Method::GET, Method::HEAD, Method::GET] {
        assert_eq!(bot.call(method, &path, None).await?.0, 200);
    }
    let (_, body) = bot.call(Method::GET, &path, None).await?;
    assert_eq!(body["data"], json!({"available": true}));
    assert_eq!(bot.session(&link.code).await?.0, 404);
    assert_eq!(bot.stream(&link.code, None).await?.status(), 401);
    // Opening is impossible without the CSRF token of the session.
    bot.csrf.clear();
    assert_eq!(bot.open(&link.code).await?.0, 403);
    assert_eq!(f.number(VIEWS).await?, 0);
    let unknown = format!("/share/{}", "A".repeat(22));
    assert_eq!(bot.call(Method::GET, &unknown, None).await?.0, 404);
    // Media that is not published looks like an unknown link.
    f.sql("UPDATE media_files SET status = 'review'").await?;
    assert_eq!(bot.call(Method::GET, &path, None).await?.0, 404);
    f.drop().await
}

// T10, T21
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires test servers"]
async fn passwords_are_limited_and_bound_to_browser_and_version() -> TestResult {
    let f = Fixture::new().await?;
    let mut owned = f.publish("image/png", pattern(10)).await?;
    let password = "  正確的密碼 1";
    let link = owned.link(json!({"password": password})).await?;
    let verify = format!("/share/{}/verify", link.code);
    let stored: String = sqlx::query_scalar("SELECT password_hash FROM share_links")
        .fetch_one(&f.pool)
        .await?;
    assert!(stored.starts_with("$argon2id$"));

    let mut viewer = Browser::new(&f.base).await?;
    let (status, body) = viewer.open(&link.code).await?;
    assert_eq!(
        (status, &body["error"]["code"]),
        (403, &json!("password_required"))
    );
    let wrong = Some(json!({"password": password.trim()}));
    let (status, body) = viewer.call(Method::POST, &verify, wrong.clone()).await?;
    assert_eq!(
        (status, &body["error"]["code"]),
        (403, &json!("wrong_password"))
    );
    let right = Some(json!({"password": password}));
    assert_eq!(
        viewer.call(Method::POST, &verify, right.clone()).await?.0,
        200
    );

    // Copying the grant cookie to another browser is useless.
    let mut thief = Browser::new(&f.base).await?;
    for (name, value) in &viewer.cookies {
        if name.contains("grant") {
            thief.cookies.insert(name.clone(), value.clone());
        }
    }
    assert_eq!(thief.open(&link.code).await?.0, 403);
    // A changed password invalidates earlier grants.
    let changed = owned
        .owner
        .call_with(
            Method::PATCH,
            &format!("/links/{}", link.id),
            Some(json!({"password": "another password"})),
            &[("if-match", "\"1\"")],
        )
        .await?;
    assert_eq!(changed.0, 200);
    assert_eq!(viewer.open(&link.code).await?.0, 403);
    assert_eq!(viewer.call(Method::POST, &verify, right).await?.0, 403);
    assert_eq!(f.number(VIEWS).await?, 0);

    let mut attacker = Browser::new(&f.base).await?;
    for _ in 0..5 {
        assert_eq!(
            attacker.call(Method::POST, &verify, wrong.clone()).await?.0,
            403
        );
    }
    let new = Some(json!({"password": "another password"}));
    assert_eq!(
        attacker.call(Method::POST, &verify, new.clone()).await?.0,
        429
    );
    // Other viewers are not locked out by the attacker.
    let mut friend = Browser::new(&f.base).await?;
    assert_eq!(friend.call(Method::POST, &verify, new).await?.0, 200);
    assert_eq!(friend.open(&link.code).await?.0, 201);
    f.drop().await
}

// T20-21, T32
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires test servers"]
async fn ranges_are_exact_uncached_and_bound_to_the_session() -> TestResult {
    let f = Fixture::new().await?;
    let content = pattern(200_000);
    let mut owned = f.publish("video/mp4", content.clone()).await?;
    let link = owned.link(json!({"max_views": 5})).await?;
    let other = owned.link(json!({})).await?;
    let mut viewer = Browser::new(&f.base).await?;
    assert_eq!(viewer.open(&link.code).await?.0, 201);

    for (range, status, first, last) in [
        (None, 200, 0, 199_999),
        (Some("bytes=0-0"), 206, 0, 0),
        (Some("bytes=100-299"), 206, 100, 299),
        (Some("bytes=199990-"), 206, 199_990, 199_999),
        (Some("bytes=-10"), 206, 199_990, 199_999),
        // Capped at the configured size.
        (Some("bytes=1000-"), 206, 1000, 66_535),
        (Some("nonsense"), 200, 0, 199_999),
    ] {
        let response = viewer.stream(&link.code, range).await?;
        assert_eq!(response.status().as_u16(), status, "{range:?}");
        let headers = response.headers().clone();
        assert_eq!(headers["content-type"], "video/mp4");
        assert_eq!(headers["accept-ranges"], "bytes");
        assert_eq!(
            headers["content-length"],
            (last - first + 1).to_string().as_str()
        );
        assert_eq!(headers["cache-control"], "private, no-store");
        assert_eq!(headers["x-content-type-options"], "nosniff");
        assert!(!headers.contains_key("etag") && !headers.contains_key("last-modified"));
        let expected = format!("bytes {first}-{last}/200000");
        assert_eq!(
            headers.get("content-range").map(|v| v.as_bytes()),
            (status == 206).then_some(expected.as_bytes())
        );
        assert!(response.bytes().await? == content[first..=last]);
    }
    for range in ["bytes=200000-", "bytes=0-1,5-6", "bytes=-0"] {
        let response = viewer.stream(&link.code, Some(range)).await?;
        assert_eq!(response.status(), 416);
        assert_eq!(response.headers()["content-range"], "bytes */200000");
    }
    // A validator never replaces authorization with "not modified".
    let conditional = viewer
        .request(Method::GET, &format!("/share/{}/stream", link.code))
        .header("if-none-match", "*")
        .send()
        .await?;
    assert_eq!(conditional.status(), 200);
    drop(conditional);
    assert_eq!(f.number(VIEWS).await?, 1);

    // The capability belongs to one link and one browser.
    let own = viewer
        .cookies
        .iter()
        .find(|(name, _)| name.contains("view"))
        .map(|(name, value)| (name.clone(), value.clone()))
        .ok_or("no view cookie")?;
    let mut thief = Browser::new(&f.base).await?;
    thief.cookies.insert(own.0, own.1.clone());
    assert_eq!(thief.stream(&link.code, None).await?.status(), 410);
    let tag = f.state.application.link_tag(&other.code);
    viewer
        .cookies
        .insert(format!("__Host-sl_view_{tag}"), own.1);
    assert_eq!(viewer.stream(&other.code, None).await?.status(), 410);
    f.drop().await
}

// T19, T30: no piece is handed over after burning, revocation or a database failure.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires test servers"]
async fn active_streams_are_cut() -> TestResult {
    let _quiet = QUIET.lock().await;
    let f = Fixture::new().await?;
    let size = 60_000_000;
    let mut owned = f.publish("video/mp4", pattern(size)).await?;

    // Over HTTP with a slow reader: the whole file would take twice as long as the view.
    let link = owned.link(json!({"burn_after_seconds": 3})).await?;
    let mut viewer = Browser::new(&f.base).await?;
    assert_eq!(viewer.open(&link.code).await?.0, 201);
    let opened = Instant::now();
    let mut response = viewer.stream(&link.code, None).await?;
    assert_eq!(response.status(), 200);
    let mut received = 0;
    let cut = loop {
        match response.chunk().await {
            Ok(Some(chunk)) => received += chunk.len(),
            Ok(None) => break false,
            Err(_) => break true,
        }
        tokio::time::sleep_until(opened + Duration::from_micros(received as u64 / 10)).await;
    };
    assert!(cut && received > 0 && received < size, "{received}");
    assert!(opened.elapsed() < Duration::from_millis(4500));

    // At the source, where nothing is buffered behind the measurement.
    // With rare checks, only the local deadline can end the burning stream in time.
    let (patient, _) = serve(&f.url, PATIENT).await?;
    for case in ["burn", "revoke", "database"] {
        let settings = match case {
            "burn" => json!({"burn_after_seconds": 3}),
            _ => json!({}),
        };
        let link = owned.link(settings).await?;
        let mut viewer = Browser::new(&f.base).await?;
        assert_eq!(viewer.open(&link.code).await?.0, 201);
        let opened = Instant::now();
        let application = match case {
            "burn" => &patient.application,
            _ => &f.state.application,
        };
        let anonymous = application
            .anonymous_session(viewer.cookies["__Host-sl_session"].as_str())
            .await?;
        let tag = application.link_tag(&link.code);
        let token = viewer.cookies[&format!("__Host-sl_view_{tag}")].clone();
        let view = application
            .authorize_stream(anonymous, &link.code, &token)
            .await?;
        let mut stream = Box::pin(application.read_stream(view, 0, size as u64 - 1).await?);
        let mut ended_from = opened + Duration::from_secs(3);
        let mut last_piece = opened;
        let mut triggered = case == "burn";
        loop {
            match stream.next().await {
                Some(Ok(piece)) => {
                    assert!(piece.len() <= 65_536);
                    last_piece = Instant::now();
                }
                Some(Err(_)) => break,
                None => return Err("the stream finished".into()),
            }
            if !triggered && opened.elapsed() > Duration::from_millis(600) {
                triggered = true;
                match case {
                    "revoke" => {
                        let path = format!("/links/{}", link.id);
                        assert_eq!(owned.owner.call(Method::DELETE, &path, None).await?.0, 204);
                    }
                    _ => {
                        sqlx::query(AssertSqlSafe(format!("DROP DATABASE {}", f.name)))
                            .execute(&f.admin)
                            .await?;
                    }
                }
                ended_from = Instant::now();
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(triggered, "{case}: ended before the event");
        let ended = Instant::now();
        let near_end: bool = case != "burn" || f.burned(&link.code, 200).await?;
        println!(
            "{case}: ended {:?} after the event",
            ended.saturating_duration_since(ended_from)
        );
        if case == "burn" {
            assert!(last_piece <= ended_from);
            // Not cut early either, apart from the drift between the two clocks.
            assert!(near_end, "cut too early");
            assert!(ended < ended_from + Duration::from_millis(100));
        } else {
            assert!(ended < ended_from + Duration::from_millis(500));
        }
        assert!(stream.next().await.is_none());
    }
    f.pool.close().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires test servers"]
async fn a_session_has_at_most_two_streams() -> TestResult {
    let f = Fixture::new().await?;
    let mut owned = f.publish("video/mp4", pattern(20_000_000)).await?;
    let link = owned.link(json!({})).await?;
    let (_state, base) = serve(&f.url, PATIENT).await?;
    let mut viewer = Browser::new(&base).await?;
    assert_eq!(viewer.open(&link.code).await?.0, 201);
    let first = viewer.stream(&link.code, None).await?;
    let second = viewer.stream(&link.code, None).await?;
    let third = viewer.stream(&link.code, None).await?;
    assert_eq!(third.status(), 429);
    assert_eq!(third.headers()["retry-after"], "1");
    drop(first);
    // The server notices the closed connection at its next write.
    let mut status = 429;
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        status = viewer.stream(&link.code, None).await?.status().as_u16();
        if status == 200 {
            break;
        }
    }
    assert_eq!(status, 200);
    drop(second);
    f.drop().await
}

// T09, T21 and the rules for changing links
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires test servers"]
async fn changed_expired_and_revoked_links_end_access() -> TestResult {
    let f = Fixture::new().await?;
    let mut owned = f.publish("image/png", pattern(10)).await?;
    let link = owned.link(json!({"max_views": 3})).await?;
    let path = format!("/links/{}", link.id);
    let mut viewer = Browser::new(&f.base).await?;
    assert_eq!(viewer.open(&link.code).await?.0, 201);

    let patch = async |owner: &mut Browser, path: &str, body: Value, version: &str| {
        let headers = [("if-match", version)];
        let result = owner
            .call_with(Method::PATCH, path, Some(body), &headers)
            .await;
        result.map(|(status, body)| (status, body["error"]["code"].clone(), body))
    };
    let owner = &mut owned.owner;
    assert_eq!(patch(owner, &path, json!({}), "").await?.0, 428);
    assert_eq!(patch(owner, &path, json!({}), "\"9\"").await?.0, 412);
    for (body, code) in [
        (json!({"max_views": 1}), "invalid_max_views"),
        (json!({"max_views": 0}), "invalid_max_views"),
        (json!({"burn_after_seconds": 4}), "invalid_burn"),
        (json!({"burn_after_seconds": 5}), "link_already_viewed"),
        (json!({"password": "short"}), "invalid_password"),
        (json!({"expires_in_seconds": 1}), "invalid_expiry"),
    ] {
        assert_eq!(patch(owner, &path, body, "\"1\"").await?.1, code);
    }
    let changed = patch(owner, &path, json!({"max_views": null}), "\"1\"").await?;
    assert_eq!(changed.0, 200);
    assert_eq!(changed.2["data"]["max_views"], Value::Null);
    assert_eq!(changed.2["data"]["version"], 2);
    assert_eq!(viewer.stream(&link.code, None).await?.status(), 410);
    assert_eq!(viewer.session(&link.code).await?.0, 410);
    assert_eq!(viewer.open(&link.code).await?.0, 201);

    // The owner of another media can neither see, change nor revoke it.
    let mut stranger = f.publish("image/png", pattern(10)).await?;
    let foreign = &mut stranger.owner;
    assert_eq!(patch(foreign, &path, json!({}), "\"2\"").await?.0, 404);
    assert_eq!(foreign.call(Method::DELETE, &path, None).await?.0, 404);
    let media = format!("/media/{}/links", owned.media);
    assert_eq!(
        foreign.call(Method::POST, &media, Some(json!({}))).await?.0,
        404
    );

    let owner = &mut owned.owner;
    for _ in 0..2 {
        assert_eq!(owner.call(Method::DELETE, &path, None).await?.0, 204);
    }
    assert_eq!(viewer.stream(&link.code, None).await?.status(), 410);
    assert_eq!(viewer.open(&link.code).await?.0, 404);
    assert_eq!(
        patch(owner, &path, json!({}), "\"3\"").await?.1,
        "link_closed"
    );
    let (_, view) = owner
        .call(Method::GET, &format!("/media/{}", owned.media), None)
        .await?;
    assert_eq!(view["data"]["links"][0]["view_count"], 2);
    assert_eq!(view["data"]["links"][0]["status"], "revoked");

    // Used-up links cannot be renewed.
    let single = owned.link(json!({"max_views": 1})).await?;
    assert_eq!(viewer.open(&single.code).await?.0, 201);
    let path = format!("/links/{}", single.id);
    let renewed = patch(&mut owned.owner, &path, json!({"max_views": 9}), "\"1\"").await?;
    assert_eq!(renewed.1, "link_closed");

    // The clock decides, before any background job ran.
    let expiring = owned.link(json!({})).await?;
    assert_eq!(viewer.open(&expiring.code).await?.0, 201);
    f.sql("UPDATE share_links SET expires_at = NOW(6)").await?;
    assert_eq!(viewer.stream(&expiring.code, None).await?.status(), 410);
    assert_eq!(viewer.open(&expiring.code).await?.0, 404);
    let expiring = owned.link(json!({})).await?;
    assert_eq!(viewer.open(&expiring.code).await?.0, 201);
    f.sql("UPDATE media_files SET expires_at = NOW(6)").await?;
    assert_eq!(viewer.stream(&expiring.code, None).await?.status(), 410);
    f.drop().await
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires test servers"]
async fn repeated_creation_returns_the_same_link() -> TestResult {
    let f = Fixture::new().await?;
    let mut owned = f.publish("image/png", pattern(10)).await?;
    let path = format!("/media/{}/links", owned.media);
    let headers = [("idempotency-key", "link-key-0123456789")];
    let settings = json!({"password": "password123", "max_views": 2});
    let mut create = async |body: &Value| {
        owned
            .owner
            .call_with(Method::POST, &path, Some(body.clone()), &headers)
            .await
    };
    let (_, first) = create(&settings).await?;
    let (status, second) = create(&settings).await?;
    assert_eq!((status, &first["data"]), (201, &second["data"]));
    for other in [
        json!({"password": "password124", "max_views": 2}),
        json!({"password": "password123", "max_views": 3}),
        json!({"max_views": 2}),
    ] {
        assert_eq!(create(&other).await?.0, 409);
    }
    assert_eq!(f.number("SELECT COUNT(*) FROM share_links").await?, 1);
    f.drop().await
}

// T31
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires test servers"]
async fn shared_media_is_deleted_only_after_its_last_link() -> TestResult {
    let f = Fixture::new().await?;
    let mut owned = f.publish("image/png", pattern(10)).await?;
    let single = owned.link(json!({"max_views": 1})).await?;
    let shared = owned.link(json!({})).await?;
    let (mut a, mut b) = (Browser::new(&f.base).await?, Browser::new(&f.base).await?);
    assert_eq!(a.open(&single.code).await?.0, 201);
    assert_eq!(b.open(&shared.code).await?.0, 201);
    // A used link stays while its viewer is still watching.
    assert_eq!(links::close_finished(&f.pool, 10).await?, 0);
    assert_eq!(a.stream(&single.code, None).await?.status(), 200);
    f.sql(
        "UPDATE view_sessions v JOIN share_links l ON l.id = v.link_id \
         SET v.expires_at = NOW(6) WHERE l.max_views = 1",
    )
    .await?;
    assert_eq!(links::close_finished(&f.pool, 10).await?, 0);
    assert_eq!(
        f.number("SELECT COUNT(*) FROM share_links WHERE status = 'expired'")
            .await?,
        1
    );
    assert_eq!(b.stream(&shared.code, None).await?.status(), 200);

    // Revoking everything keeps the media, so the owner can share it again.
    let mut kept = f.publish("image/png", pattern(10)).await?;
    let revoked = kept.link(json!({})).await?;
    let path = format!("/links/{}", revoked.id);
    assert_eq!(kept.owner.call(Method::DELETE, &path, None).await?.0, 204);

    f.sql("UPDATE share_links SET expires_at = NOW(6) WHERE status = 'viewing'")
        .await?;
    // Two workers at once schedule it once.
    let (first, second) = tokio::join!(
        links::close_finished(&f.pool, 10),
        links::close_finished(&f.pool, 10)
    );
    let third = links::close_finished(&f.pool, 10).await?;
    // The session of the expired link ran until its own end; ended or not, it has no access.
    f.sql("UPDATE view_sessions SET expires_at = NOW(6)")
        .await?;
    let last = links::close_finished(&f.pool, 10).await?;
    assert_eq!(first? + second? + third + last, 1);
    assert_eq!(
        f.number("SELECT COUNT(*) FROM media_files WHERE deletion_status = 'delete_pending'")
            .await?,
        1
    );
    assert_eq!(b.stream(&shared.code, None).await?.status(), 410);
    let path = format!("/media/{}/links", owned.media);
    let late = owned
        .owner
        .call(Method::POST, &path, Some(json!({})))
        .await?;
    assert_eq!(late.0, 401);
    kept.link(json!({})).await?;
    f.drop().await
}

// T30
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires test servers"]
async fn a_restart_keeps_the_session_and_its_deadline() -> TestResult {
    let f = Fixture::new().await?;
    let mut owned = f.publish("image/png", pattern(10)).await?;
    let link = owned.link(json!({"burn_after_seconds": 5})).await?;
    let mut viewer = Browser::new(&f.base).await?;
    let (_, first) = viewer.open(&link.code).await?;
    let (_state, base) = serve(&f.url, RECHECK).await?;
    viewer.base = base;
    let (status, after) = viewer.session(&link.code).await?;
    assert_eq!(status, 200);
    assert_eq!(after["data"]["burn_at"], first["data"]["burn_at"]);
    assert_eq!(viewer.stream(&link.code, None).await?.status(), 200);
    while !f.burned(&link.code, 0).await? {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(viewer.stream(&link.code, None).await?.status(), 410);
    f.drop().await
}

// T32: many viewers do not cut each other, and all of them lose access together.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires test servers"]
async fn fifty_streams_run_undisturbed_until_revoked() -> TestResult {
    let _quiet = QUIET.lock().await;
    let f = Fixture::new().await?;
    let size = 20_000_000;
    let mut owned = f.publish("video/mp4", pattern(size)).await?;
    let link = owned.link(json!({})).await?;
    let revoked = std::sync::Mutex::new(None);
    let begin = tokio::sync::Barrier::new(51);
    let watch = async || {
        let mut viewer = Browser::new(&f.base).await?;
        begin.wait().await;
        assert_eq!(viewer.open(&link.code).await?.0, 201);
        let application = &f.state.application;
        let anonymous = application
            .anonymous_session(viewer.cookies["__Host-sl_session"].as_str())
            .await?;
        let tag = application.link_tag(&link.code);
        let token = &viewer.cookies[&format!("__Host-sl_view_{tag}")];
        let view = application
            .authorize_stream(anonymous, &link.code, token)
            .await?;
        let mut stream = Box::pin(application.read_stream(view, 0, size as u64 - 1).await?);
        while let Some(Ok(_)) = stream.next().await {
            // About half a minute for the whole file.
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let at: Option<Instant> = *revoked.lock().map_err(|_| "poisoned")?;
        Ok::<_, Failure>(at.ok_or("cut before the revocation")?.elapsed())
    };
    let revoke = async {
        begin.wait().await;
        tokio::time::sleep(Duration::from_secs(5)).await;
        let path = format!("/links/{}", link.id);
        let status = owned.owner.call(Method::DELETE, &path, None).await?.0;
        *revoked.lock().map_err(|_| "poisoned")? = Some(Instant::now());
        assert_eq!(status, 204);
        Ok::<_, Failure>(())
    };
    let (ended, done) = tokio::join!(join_all((0..50).map(|_| watch())), revoke);
    done?;
    let mut slowest = Duration::ZERO;
    for result in ended {
        slowest = slowest.max(result?);
    }
    println!("last of 50 streams ended {slowest:?} after the revocation");
    assert!(slowest < Duration::from_millis(500));
    f.drop().await
}
