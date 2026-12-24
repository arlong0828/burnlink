//! Administration over HTTP against real MySQL, Redis and object storage. The identity
//! provider is a local test issuer with real keys, signatures and PKCE checks; no commercial
//! provider is involved. Run `scripts/test-integration.ps1`.

use crate::{AppState, admin::AdminSite, router};
use aws_lc_rs::{encoding::AsDer, rsa, signature};
use axum::{
    Form, Json, Router,
    body::Body,
    extract::{ConnectInfo, State},
    http::{HeaderMap, Request, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use jsonwebtoken::{
    Algorithm, EncodingKey, Header, encode, get_current_timestamp,
    jwk::{Jwk, JwkSet},
};
use securelink_application::{Admin, Application, Settings, TokenKey};
use securelink_common::Secret;
use securelink_domain::upload::UploadLimits;
use securelink_infrastructure::{
    Dependencies, MySqlPool, media, migrate, mysql_pool,
    oidc::{MfaClaim, OidcClient, OidcConfig},
    storage::{ObjectStore, StorageConfig},
    turnstile::Turnstile,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::AssertSqlSafe;
use std::{
    collections::HashMap,
    io::Write,
    net::SocketAddr,
    path::Path,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};
use tower::ServiceExt;
use uuid::Uuid;

type TestError = Box<dyn std::error::Error>;
type TestResult = Result<(), TestError>;

const PUBLIC: &str = "https://share.test";
const ADMIN: &str = "https://admin.share.test";
const CLIENT_ID: &str = "securelink admin";
const CLIENT_SECRET: &str = "canary-client-secret+/&";

fn guard<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

// Everything the process logs, at the level used in production.
static LOG: Mutex<Vec<u8>> = Mutex::new(Vec::new());
struct Captured;
impl Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        guard(&LOG).extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

// --- Test issuer

struct SigningKey {
    algorithm: Algorithm,
    key: EncodingKey,
    jwk: Jwk,
}

impl SigningKey {
    fn rsa(kid: &str) -> Result<Self, TestError> {
        let pair = rsa::KeyPair::generate(rsa::KeySize::Rsa2048)?;
        let pkcs8: aws_lc_rs::encoding::Pkcs8V1Der = pair.as_der()?;
        // PKCS#8 wraps a 2048 bit PKCS#1 key in a header of fixed size.
        let key = EncodingKey::from_rsa_der(&pkcs8.as_ref()[26..]);
        Self::new(Algorithm::RS256, key, kid)
    }

    fn ec(kid: &str) -> Result<Self, TestError> {
        let pkcs8 = signature::EcdsaKeyPair::generate_pkcs8(
            &signature::ECDSA_P256_SHA256_FIXED_SIGNING,
            &aws_lc_rs::rand::SystemRandom::new(),
        )?;
        Self::new(
            Algorithm::ES256,
            EncodingKey::from_ec_der(pkcs8.as_ref()),
            kid,
        )
    }

    fn new(algorithm: Algorithm, key: EncodingKey, kid: &str) -> Result<Self, TestError> {
        let mut jwk = Jwk::from_encoding_key(&key, algorithm)?;
        jwk.common.key_id = Some(kid.into());
        Ok(Self {
            algorithm,
            key,
            jwk,
        })
    }

    fn sign(&self, claims: &Value) -> Result<String, TestError> {
        let mut header = Header::new(self.algorithm);
        header.kid = self.jwk.common.key_id.clone();
        Ok(encode(&header, claims, &self.key)?)
    }
}

#[derive(Default)]
struct Issued {
    /// Code to PKCE challenge and ID token. Codes work once.
    codes: HashMap<String, (String, String)>,
}

struct Issuer {
    url: String,
    rsa: SigningKey,
    ec: SigningKey,
    /// Same key ID as `rsa`, but not published.
    forged: SigningKey,
    issued: Arc<Mutex<Issued>>,
}

impl Issuer {
    async fn start() -> Result<Self, TestError> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        let (rsa, ec, forged) = (
            SigningKey::rsa("rsa")?,
            SigningKey::ec("ec")?,
            SigningKey::rsa("rsa")?,
        );
        let issued = Arc::new(Mutex::new(Issued::default()));
        let metadata = json!({
            "issuer": url,
            "authorization_endpoint": format!("{url}/authorize"),
            "token_endpoint": format!("{url}/token"),
            "jwks_uri": format!("{url}/keys"),
        });
        let keys = serde_json::to_value(JwkSet {
            keys: vec![rsa.jwk.clone(), ec.jwk.clone()],
        })?;
        let app = Router::new()
            .route(
                "/.well-known/openid-configuration",
                get(async move || Json(metadata)),
            )
            .route("/keys", get(async move || Json(keys)))
            .route("/token", post(Self::token))
            .with_state(issued.clone());
        tokio::spawn(async move { axum::serve(listener, app).await });
        Ok(Self {
            url,
            rsa,
            ec,
            forged,
            issued,
        })
    }

    async fn token(
        State(issued): State<Arc<Mutex<Issued>>>,
        headers: HeaderMap,
        Form(form): Form<HashMap<String, String>>,
    ) -> Response {
        let field = |name: &str| form.get(name).cloned().unwrap_or_default();
        let expected = base64::engine::general_purpose::STANDARD
            .encode("securelink+admin:canary-client-secret%2B%2F%26");
        let authorized = headers
            .get(header::AUTHORIZATION)
            .is_some_and(|value| *value == format!("Basic {expected}"));
        let entry = guard(&issued).codes.remove(&field("code"));
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(field("code_verifier").as_bytes()));
        match entry {
            Some((expected, token))
                if authorized
                    && expected == challenge
                    && field("redirect_uri") == format!("{ADMIN}/api/v1/admin/auth/callback") =>
            {
                Json(json!({ "id_token": token, "access_token": "unused", "token_type": "Bearer" }))
                    .into_response()
            }
            _ => (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "invalid_grant" })),
            )
                .into_response(),
        }
    }
}

// --- Fixture

struct Login {
    browser: String,
    state: String,
    nonce: String,
    challenge: String,
}

struct Reply {
    status: u16,
    headers: HeaderMap,
    bytes: Vec<u8>,
}
impl Reply {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.bytes).unwrap_or_default()
    }
    fn code(&self) -> String {
        self.json()["error"]["code"]
            .as_str()
            .unwrap_or_default()
            .into()
    }
    fn cookie(&self, name: &str) -> Option<String> {
        self.headers
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .find(|value| value.starts_with(&format!("{name}=")) && !value.contains("Max-Age=0"))
            .map(str::to_owned)
    }
}

/// A signed-in browser.
#[derive(Clone)]
struct Session {
    cookie: String,
    csrf: String,
    origin: &'static str,
}

struct Fixture {
    router: Router,
    issuer: Issuer,
    pool: MySqlPool,
    admin: MySqlPool,
    store: ObjectStore,
    name: String,
    peer: Mutex<SocketAddr>,
}

fn pair(cookie: &str) -> String {
    cookie.split(';').next().unwrap_or_default().to_owned()
}

fn random_address() -> SocketAddr {
    let [a, b, c, ..] = *Uuid::new_v4().as_bytes();
    SocketAddr::from(([10, a, b, c], 1))
}

impl Fixture {
    fn change_address(&self) {
        *guard(&self.peer) = random_address();
    }

    async fn new() -> Result<Self, TestError> {
        let _ = tracing_subscriber::fmt()
            .json()
            .with_writer(|| Captured)
            .try_init();
        let secret = |value: &str| Secret::from_sources("TEST", Some(value), None);
        let key = |digit: &str| TokenKey::from_secret("TEST", &secret(&digit.repeat(64))?);
        let server = std::env::var("TEST_MYSQL_SERVER_URL")?;
        let admin = mysql_pool(&server, 1)?;
        let name = format!("securelink_test_{}", Uuid::new_v4().simple());
        sqlx::query(AssertSqlSafe(format!("CREATE DATABASE {name}")))
            .execute(&admin)
            .await?;
        let url = format!("{server}/{name}");
        let pool = mysql_pool(&url, 10)?;
        migrate(
            &pool,
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../migrations"),
        )
        .await?;
        let dependencies = Arc::new(Dependencies::new(
            &url,
            &std::env::var("TEST_REDIS_URL")?,
            20,
        )?);
        let (endpoint, access_key, secret_key) = (
            std::env::var("TEST_S3_ENDPOINT")?,
            std::env::var("TEST_S3_ACCESS_KEY")?,
            std::env::var("TEST_S3_SECRET_KEY")?,
        );
        let store = || {
            ObjectStore::new(&StorageConfig {
                endpoint: &endpoint,
                public_endpoint: &endpoint,
                region: "us-east-1",
                path_style: true,
                access_key: &access_key,
                secret_key: &secret_key,
                quarantine_bucket: "securelink-quarantine",
                private_bucket: "securelink-private",
            })
        };
        let issuer = Issuer::start().await?;
        let oidc = OidcClient::new(OidcConfig {
            issuer: issuer.url.clone(),
            client_id: CLIENT_ID.into(),
            client_secret: CLIENT_SECRET.into(),
            redirect_uri: format!("{ADMIN}/api/v1/admin/auth/callback"),
            mfa_claim: MfaClaim::Amr,
            mfa_values: vec!["mfa".into()],
            allow_loopback_http: true,
        })?;
        let service = Admin::new(dependencies.clone(), store()?, oidc, key("c")?, 900);
        let router = router(Arc::new(AppState {
            application: Application::new(
                dependencies,
                store()?,
                Turnstile::new("0x".into(), vec![], "upload".into())?,
                key("a")?,
                Settings {
                    upload_enabled: false,
                    upload_invite: secret("invite")?,
                    upload_limits: UploadLimits {
                        image_max_bytes: 1,
                        video_max_bytes: 1,
                        max_retention_seconds: 60,
                    },
                    daily_upload_limit: 1,
                    storage_limit_bytes: 1,
                    queue_limit: 1,
                    presign_seconds: 60,
                    upload_session_seconds: 60,
                    anonymous_session_seconds: 3600,
                    management_session_seconds: 60,
                    upload_init_per_minute: 1,
                    token_attempts_per_minute: 1,
                    reports_per_session_per_hour: 5,
                    viewing: crate::share_tests::viewing(Duration::from_millis(250))?,
                },
            ),
            client_key: key("b")?,
            public_origin: PUBLIC.into(),
            trusted_proxies: vec![],
            turnstile_site_key: "site".into(),
            admin: AdminSite::new(service, ADMIN.into()),
        }));
        let fixture = Self {
            router,
            issuer,
            pool,
            admin,
            store: store()?,
            name,
            // Own address per test, because the login limit is shared through Redis.
            peer: Mutex::new(random_address()),
        };
        // Rate limits count by session ID, which would repeat in every test database.
        sqlx::query(AssertSqlSafe(format!(
            "ALTER TABLE anonymous_sessions AUTO_INCREMENT = {}",
            Uuid::new_v4().as_u64_pair().0 >> 24
        )))
        .execute(&fixture.pool)
        .await?;
        for (subject, role, disabled) in [
            ("alice", "administrator", "NULL"),
            ("rita", "reviewer", "NULL"),
            ("dora", "administrator", "NOW(6)"),
        ] {
            sqlx::query(AssertSqlSafe(format!(
                "INSERT INTO admin_users (issuer, subject, role, disabled_at) VALUES (?, ?, ?, {disabled})"
            )))
            .bind(&fixture.issuer.url)
            .bind(subject)
            .bind(role)
            .execute(&fixture.pool)
            .await?;
        }
        Ok(fixture)
    }

    async fn drop(self) -> TestResult {
        self.pool.close().await;
        sqlx::query(AssertSqlSafe(format!("DROP DATABASE {}", self.name)))
            .execute(&self.admin)
            .await?;
        Ok(())
    }

    async fn send(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> Result<Reply, TestError> {
        let mut request = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .header(header::CONTENT_TYPE, "application/json");
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let mut request =
            request.body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))?;
        request
            .extensions_mut()
            .insert(ConnectInfo(*guard(&self.peer)));
        let response = self.router.clone().oneshot(request).await?;
        Ok(Reply {
            status: response.status().as_u16(),
            headers: response.headers().clone(),
            bytes: axum::body::to_bytes(response.into_body(), 1_000_000)
                .await?
                .into(),
        })
    }

    async fn call(
        &self,
        session: &Session,
        method: &str,
        path: &str,
        version: Option<u64>,
        body: Option<Value>,
    ) -> Result<Reply, TestError> {
        let version = version.map(|version| format!("\"{version}\""));
        let mut headers = vec![
            ("host", session.origin.trim_start_matches("https://")),
            ("origin", session.origin),
            ("cookie", &session.cookie),
            ("x-csrf-token", &session.csrf),
        ];
        if let Some(version) = &version {
            headers.push(("if-match", version));
        }
        self.send(method, path, &headers, body).await
    }

    async fn start_login(&self) -> Result<Login, TestError> {
        let host = ("host", "admin.share.test");
        let reply = self
            .send(
                "POST",
                "/admin/auth/login",
                &[host, ("origin", ADMIN)],
                None,
            )
            .await?;
        assert_eq!(reply.status, 200);
        let cookie = reply
            .cookie("__Host-sl_admin_login")
            .ok_or("no login cookie")?;
        assert!(cookie.contains("HttpOnly") && cookie.contains("Secure"));
        let json = reply.json();
        let url: url::Url = json["data"]["authorization_url"]
            .as_str()
            .ok_or("no URL")?
            .parse()?;
        let query: HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(query["response_type"], "code");
        assert_eq!(query["code_challenge_method"], "S256");
        assert_eq!(query["client_id"], CLIENT_ID);
        Ok(Login {
            browser: pair(&cookie),
            state: query["state"].clone(),
            nonce: query["nonce"].clone(),
            challenge: query["code_challenge"].clone(),
        })
    }

    fn claims(&self, subject: &str, nonce: &str) -> Value {
        let now = get_current_timestamp();
        json!({
            "iss": self.issuer.url, "aud": CLIENT_ID, "sub": subject, "nonce": nonce,
            "iat": now, "exp": now + 300, "auth_time": now, "amr": ["pwd", "mfa"],
        })
    }

    fn issue(&self, login: &Login, token: String) -> String {
        let code = Uuid::new_v4().to_string();
        guard(&self.issuer.issued)
            .codes
            .insert(code.clone(), (login.challenge.clone(), token));
        code
    }

    async fn callback(&self, browser: &str, state: &str, code: &str) -> Result<Reply, TestError> {
        let path = format!("/admin/auth/callback?state={state}&code={code}");
        let headers = [("host", "admin.share.test"), ("cookie", browser)];
        let reply = self.send("GET", &path, &headers, None).await?;
        assert_eq!(reply.status, 303);
        Ok(reply)
    }

    async fn sign_in(&self, subject: &str) -> Result<Session, TestError> {
        let login = self.start_login().await?;
        let token = self.issuer.rsa.sign(&self.claims(subject, &login.nonce))?;
        let code = self.issue(&login, token);
        let reply = self.callback(&login.browser, &login.state, &code).await?;
        assert_eq!(reply.headers[header::LOCATION], "/");
        let cookie = reply.cookie("__Host-sl_admin").ok_or("no session cookie")?;
        assert!(cookie.contains("HttpOnly") && cookie.contains("Secure"));
        assert!(cookie.contains("SameSite=Strict") && cookie.contains("Max-Age=900"));
        let mut session = Session {
            cookie: pair(&cookie),
            csrf: String::new(),
            origin: ADMIN,
        };
        let reply = self
            .call(&session, "GET", "/admin/auth/session", None, None)
            .await?;
        session.csrf = reply.json()["data"]["csrf_token"]
            .as_str()
            .ok_or("no CSRF token")?
            .into();
        Ok(session)
    }

    async fn visitor(&self) -> Result<Session, TestError> {
        let reply = self
            .send("POST", "/session", &[("origin", PUBLIC)], None)
            .await?;
        Ok(Session {
            cookie: pair(&reply.cookie("__Host-sl_session").ok_or("no cookie")?),
            csrf: reply.json()["data"]["csrf_token"]
                .as_str()
                .ok_or("no token")?
                .into(),
            origin: PUBLIC,
        })
    }

    async fn report(&self, by: &Session, code: &str, category: &str) -> Result<Reply, TestError> {
        let body = json!({ "category": category, "description": "canary-description\n第二行" });
        self.call(
            by,
            "POST",
            &format!("/share/{code}/report"),
            None,
            Some(body),
        )
        .await
    }

    /// Media with a link and a running view session.
    async fn media(&self, status: &str) -> Result<Media, TestError> {
        let id = Uuid::new_v4();
        let moderation = match status {
            "ready" => "eligible",
            "review" => "review_required",
            _ => "pending",
        };
        let row = sqlx::query(
            "INSERT INTO media_files (resource_id, kind, status, moderation_status, size, expires_at) \
             VALUES (?, 'image', ?, ?, 1, '2099-01-01')",
        )
        .bind(id.as_bytes().to_vec())
        .bind(status)
        .bind(moderation)
        .execute(&self.pool)
        .await?
        .last_insert_id();
        let code = URL_SAFE_NO_PAD.encode(Uuid::new_v4().as_bytes());
        let link = sqlx::query(
            "INSERT INTO share_links (resource_id, media_id, short_code, status, expires_at) \
             VALUES (?, ?, ?, 'ready', '2099-01-01')",
        )
        .bind(Uuid::new_v4().as_bytes().to_vec())
        .bind(row)
        .bind(&code)
        .execute(&self.pool)
        .await?
        .last_insert_id();
        let anonymous = sqlx::query(
            "INSERT INTO anonymous_sessions (token_hash, key_version, expires_at) VALUES (RANDOM_BYTES(32), 1, '2099-01-01')",
        )
        .execute(&self.pool)
        .await?
        .last_insert_id();
        sqlx::query(
            "INSERT INTO view_sessions (resource_id, link_id, anonymous_session_id, token_hash, key_version, \
             authorization_version, expires_at, idempotency_hash, request_hash, viewer_alias) \
             VALUES (RANDOM_BYTES(16), ?, ?, RANDOM_BYTES(32), 1, 1, '2099-01-01', RANDOM_BYTES(32), RANDOM_BYTES(32), 'v')",
        )
        .bind(link)
        .bind(anonymous)
        .execute(&self.pool)
        .await?;
        Ok(Media { id, row, code })
    }

    async fn add_variants(&self, media: &Media, key: &str) -> TestResult {
        for (kind, key) in [
            ("thumbnail", key.to_owned()),
            ("processed", format!("{key}-p")),
        ] {
            sqlx::query(
                "INSERT INTO media_variants (media_id, kind, object_key, mime, bytes, width, height, checksum, generation) \
                 VALUES (?, ?, ?, 'image/webp', 5, 1, 1, RANDOM_BYTES(32), 1)",
            )
            .bind(media.row)
            .bind(kind)
            .bind(key)
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    /// One string per media: status, moderation, deletion, running views.
    async fn state(&self, media: &Media) -> Result<String, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT CONCAT_WS(' ', m.status, m.moderation_status, m.deletion_status, \
             (SELECT COUNT(*) FROM view_sessions v JOIN share_links l ON l.id = v.link_id \
              WHERE l.media_id = m.id AND v.revoked_at IS NULL)) FROM media_files m WHERE m.id = ?",
        )
        .bind(media.row)
        .fetch_one(&self.pool)
        .await
    }

    async fn version(&self, media: &Media) -> Result<u64, sqlx::Error> {
        sqlx::query_scalar("SELECT version FROM media_files WHERE id = ?")
            .bind(media.row)
            .fetch_one(&self.pool)
            .await
    }

    async fn texts(&self, query: &'static str) -> Result<Vec<String>, sqlx::Error> {
        sqlx::query_scalar(query).fetch_all(&self.pool).await
    }

    async fn actions(&self) -> Result<Vec<String>, sqlx::Error> {
        self.texts("SELECT action FROM audit_logs ORDER BY id")
            .await
    }
}

struct Media {
    id: Uuid,
    row: u64,
    code: String,
}

fn reason() -> Option<Value> {
    Some(json!({ "reason": "canary-reason" }))
}

fn hold(case: &str) -> Option<Value> {
    Some(json!({
        "case_id": case, "authority_reference": "canary-authority", "legal_basis": "basis",
        "scope": "all", "reason": "canary-reason", "review_in_days": 30, "retain_days": 90,
    }))
}

async fn put_private(key: &str, body: &'static str) -> TestResult {
    let bucket = rusty_s3::Bucket::new(
        std::env::var("TEST_S3_ENDPOINT")?.parse()?,
        rusty_s3::UrlStyle::Path,
        "securelink-private",
        "us-east-1",
    )?;
    let credentials = rusty_s3::Credentials::new(
        std::env::var("TEST_S3_ACCESS_KEY")?,
        std::env::var("TEST_S3_SECRET_KEY")?,
    );
    let url = rusty_s3::S3Action::sign(
        &rusty_s3::actions::PutObject::new(&bucket, Some(&credentials), key),
        Duration::from_secs(60),
    );
    let client = reqwest::Client::new();
    client
        .put(url)
        .body(body)
        .send()
        .await?
        .error_for_status()?;
    Ok(())
}

// --- Tests

#[tokio::test]
#[ignore = "requires test servers"]
async fn login_accepts_only_complete_proof() -> TestResult {
    let f = Fixture::new().await?;
    f.sign_in("alice").await?;

    // The second supported algorithm.
    let login = f.start_login().await?;
    let token = f.issuer.ec.sign(&f.claims("rita", &login.nonce))?;
    let code = f.issue(&login, token);
    let reply = f.callback(&login.browser, &login.state, &code).await?;
    assert!(reply.cookie("__Host-sl_admin").is_some());
    // The same callback again, even with a fresh code, is a replay.
    let token = f.issuer.ec.sign(&f.claims("rita", &login.nonce))?;
    let code = f.issue(&login, token);
    let reply = f.callback(&login.browser, &login.state, &code).await?;
    assert_eq!(reply.headers[header::LOCATION], "/?login=refused");
    assert!(reply.cookie("__Host-sl_admin").is_none());

    let now = get_current_timestamp();
    let cases: Vec<(&str, Value, &str)> = vec![
        ("iss", json!("https://evil.test"), "invalid_token"),
        ("aud", json!("other-client"), "invalid_token"),
        ("aud", json!([CLIENT_ID, "other-client"]), "invalid_token"),
        ("azp", json!("other-client"), "invalid_token"),
        ("exp", json!(now - 120), "invalid_token"),
        ("exp", Value::Null, "invalid_token"),
        ("nbf", json!(now + 600), "invalid_token"),
        ("iat", json!(now + 600), "invalid_token"),
        ("nonce", json!("other"), "nonce_mismatch"),
        ("nonce", Value::Null, "nonce_mismatch"),
        ("auth_time", json!(now - 3600), "stale_authentication"),
        ("auth_time", Value::Null, "stale_authentication"),
        ("amr", json!(["pwd"]), "mfa_missing"),
        ("amr", json!([]), "mfa_missing"),
        ("sub", json!("nobody"), "account_unknown"),
        ("sub", json!("dora"), "account_disabled"),
    ];
    let mut expected = vec!["login_expired_or_replayed".to_owned()];
    let forgeries = ["forged", "hmac", "none", "pkce", "browser", "state"];
    for index in 0..cases.len() + forgeries.len() {
        // Stay below the login limit, which is tested separately.
        f.change_address();
        let login = f.start_login().await?;
        let mut claims = f.claims("alice", &login.nonce);
        let (mut browser, mut state) = (login.browser.clone(), login.state.clone());
        let code;
        if let Some((claim, value, reason)) = cases.get(index) {
            claims[*claim] = value.clone();
            if value.is_null() {
                claims.as_object_mut().map(|claims| claims.remove(*claim));
            }
            code = f.issue(&login, f.issuer.rsa.sign(&claims)?);
            expected.push((*reason).to_owned());
        } else {
            let valid = f.issuer.rsa.sign(&claims)?;
            let forgery = forgeries[index - cases.len()];
            let token = match forgery {
                "forged" => f.issuer.forged.sign(&claims)?,
                "hmac" => {
                    let mut header = Header::new(Algorithm::HS256);
                    header.kid = Some("rsa".into());
                    let public = serde_json::to_vec(&f.issuer.rsa.jwk)?;
                    encode(&header, &claims, &EncodingKey::from_secret(&public))?
                }
                "none" => {
                    let payload = valid.split('.').nth(1).unwrap_or_default();
                    format!(
                        "{}.{payload}.",
                        URL_SAFE_NO_PAD.encode(r#"{"alg":"none","kid":"rsa"}"#)
                    )
                }
                _ => valid,
            };
            code = f.issue(&login, token);
            expected.push(
                match forgery {
                    "pkce" => {
                        // A code issued for another login attempt.
                        if let Some(entry) = guard(&f.issuer.issued).codes.get_mut(&code) {
                            entry.0 = "another-challenge".into();
                        }
                        "code_rejected"
                    }
                    "browser" => {
                        browser = f.start_login().await?.browser;
                        "state_mismatch"
                    }
                    "state" => {
                        state = "A".repeat(43);
                        "state_mismatch"
                    }
                    _ => "invalid_token",
                }
                .to_owned(),
            );
        }
        let reply = f.callback(&browser, &state, &code).await?;
        assert_eq!(
            reply.headers[header::LOCATION],
            "/?login=refused",
            "case {index}"
        );
        assert!(reply.cookie("__Host-sl_admin").is_none());
    }
    let reasons = f
        .texts(
            "SELECT JSON_UNQUOTE(JSON_EXTRACT(safe_details, '$.reason')) FROM security_events \
             WHERE event_type = 'admin_login_refused' ORDER BY id",
        )
        .await?;
    assert_eq!(reasons, expected);
    f.drop().await
}

#[tokio::test]
#[ignore = "requires test servers"]
async fn logins_are_rate_limited() -> TestResult {
    let f = Fixture::new().await?;
    for _ in 0..10 {
        f.start_login().await?;
    }
    let headers = [("host", "admin.share.test"), ("origin", ADMIN)];
    let reply = f.send("POST", "/admin/auth/login", &headers, None).await?;
    assert_eq!((reply.status, reply.code().as_str()), (429, "rate_limited"));
    f.drop().await
}

#[tokio::test]
#[ignore = "requires test servers"]
async fn every_request_checks_host_origin_csrf_account_and_role() -> TestResult {
    let f = Fixture::new().await?;
    let (alice, rita) = (f.sign_in("alice").await?, f.sign_in("rita").await?);
    let media = f.media("ready").await?;
    let takedown = format!("/admin/media/{}/takedown", media.id);
    let holds = format!("/admin/media/{}/legal-holds", media.id);

    // The public host does not know these routes, even with a valid session.
    let public = Session {
        origin: PUBLIC,
        ..alice.clone()
    };
    assert_eq!(
        f.call(&public, "GET", "/admin/media", None, None)
            .await?
            .status,
        404
    );
    let foreign = [
        ("host", "admin.share.test"),
        ("origin", PUBLIC),
        ("cookie", &alice.cookie),
        ("x-csrf-token", &alice.csrf),
    ];
    let reply = f.send("POST", &takedown, &foreign, reason()).await?;
    assert_eq!(
        (reply.status, reply.code().as_str()),
        (403, "forbidden_origin")
    );
    let mixed = Session {
        csrf: rita.csrf.clone(),
        ..alice.clone()
    };
    let reply = f.call(&mixed, "POST", &takedown, None, reason()).await?;
    assert_eq!((reply.status, reply.code().as_str()), (403, "invalid_csrf"));
    let nobody = Session {
        cookie: format!("__Host-sl_admin={}", "A".repeat(43)),
        ..alice.clone()
    };
    assert_eq!(
        f.call(&nobody, "GET", "/admin/media", None, None)
            .await?
            .status,
        401
    );
    // An anonymous visitor's session is no admin session.
    let visitor = f.visitor().await?;
    let visitor = Session {
        cookie: visitor.cookie.replace("sl_session", "sl_admin"),
        origin: ADMIN,
        ..visitor
    };
    assert_eq!(
        f.call(&visitor, "GET", "/admin/reports", None, None)
            .await?
            .status,
        401
    );

    for (method, path, body) in [
        ("POST", takedown.as_str(), reason()),
        ("POST", holds.as_str(), hold("case")),
        ("GET", "/admin/legal-holds", None),
        ("GET", "/admin/security-events", None),
    ] {
        let reply = f.call(&rita, method, path, None, body).await?;
        assert_eq!(
            (reply.status, reply.code().as_str()),
            (403, "administrator_required"),
            "{path}"
        );
    }
    for path in ["/admin/media", "/admin/reports"] {
        assert_eq!(f.call(&rita, "GET", path, None, None).await?.status, 200);
    }
    assert_eq!(f.state(&media).await?, "ready eligible active 1");
    assert!(f.actions().await?.is_empty());

    // Changes to the account apply to the running session.
    sqlx::query("UPDATE admin_users SET role = 'reviewer' WHERE subject = 'alice'")
        .execute(&f.pool)
        .await?;
    assert_eq!(
        f.call(&alice, "POST", &takedown, None, reason())
            .await?
            .status,
        403
    );
    sqlx::query("UPDATE admin_users SET disabled_at = NOW(6) WHERE subject = 'alice'")
        .execute(&f.pool)
        .await?;
    assert_eq!(
        f.call(&alice, "GET", "/admin/media", None, None)
            .await?
            .status,
        401
    );

    let second = f.sign_in("rita").await?;
    assert_eq!(
        f.call(&rita, "POST", "/admin/auth/logout", None, None)
            .await?
            .status,
        204
    );
    assert_eq!(
        f.call(&rita, "GET", "/admin/media", None, None)
            .await?
            .status,
        401
    );
    assert_eq!(
        f.call(&second, "GET", "/admin/media", None, None)
            .await?
            .status,
        200
    );
    sqlx::query("UPDATE auth_sessions SET expires_at = NOW(6)")
        .execute(&f.pool)
        .await?;
    assert_eq!(
        f.call(&second, "GET", "/admin/media", None, None)
            .await?
            .status,
        401
    );
    f.drop().await
}

#[tokio::test]
#[ignore = "requires test servers"]
async fn reports_are_received_restricted_and_resolved() -> TestResult {
    let f = Fixture::new().await?;
    let (alice, rita, visitor) = (
        f.sign_in("alice").await?,
        f.sign_in("rita").await?,
        f.visitor().await?,
    );
    let (ordinary, urgent) = (f.media("ready").await?, f.media("ready").await?);

    // Known, unknown and malformed codes get the same kind of answer.
    for code in [ordinary.code.as_str(), &"A".repeat(22), "x"] {
        let reply = f.report(&visitor, code, "copyright").await?;
        assert_eq!(reply.status, 202);
        let json = reply.json();
        let data = json["data"].as_object().ok_or("no data")?;
        assert_eq!(data.len(), 1);
        assert!(
            data["receipt"]
                .as_str()
                .is_some_and(|id| Uuid::parse_str(id).is_ok())
        );
    }
    assert_eq!(f.state(&ordinary).await?, "ready eligible active 1");
    let forged = Session {
        csrf: "x".into(),
        ..visitor.clone()
    };
    assert_eq!(
        f.report(&forged, &ordinary.code, "other").await?.status,
        403
    );
    let empty = json!({ "category": "other", "description": " \n " });
    let path = format!("/share/{}/report", ordinary.code);
    assert_eq!(
        f.call(&visitor, "POST", &path, None, Some(empty))
            .await?
            .status,
        422
    );

    // Severe harm withdraws access before anyone has looked.
    assert_eq!(
        f.report(&visitor, &urgent.code, "nonconsensual")
            .await?
            .status,
        202
    );
    assert_eq!(f.state(&urgent).await?, "review review_required active 0");
    // T26: the sixth report of this session.
    let reply = f.report(&visitor, &ordinary.code, "other").await?;
    assert_eq!((reply.status, reply.code().as_str()), (429, "rate_limited"));
    assert!(reply.headers.contains_key(header::RETRY_AFTER));
    let severities = f.texts("SELECT CAST(severity AS CHAR) FROM security_events WHERE event_type = 'report_received' ORDER BY id").await?;
    assert_eq!(severities, ["info", "critical"]);

    // After a person approved it, further reports only queue up.
    f.add_variants(&urgent, &format!("t/{}", urgent.id)).await?;
    let review = format!("/admin/media/{}/review", urgent.id);
    let approve = Some(json!({ "decision": "approve", "reason": "checked" }));
    let version = f.version(&urgent).await?;
    assert_eq!(
        f.call(&rita, "POST", &review, Some(version), approve)
            .await?
            .status,
        200
    );
    let other = f.visitor().await?;
    assert_eq!(
        f.report(&other, &urgent.code, "nonconsensual")
            .await?
            .status,
        202
    );
    assert!(f.state(&urgent).await?.starts_with("ready eligible active"));

    // Pages, newest first.
    let first = f
        .call(&rita, "GET", "/admin/reports?limit=2", None, None)
        .await?
        .json();
    assert_eq!(first["data"]["items"].as_array().map(Vec::len), Some(2));
    let cursor = first["data"]["next_cursor"].as_u64().ok_or("no cursor")?;
    let rest = f
        .call(
            &rita,
            "GET",
            &format!("/admin/reports?status=new&limit=2&cursor={cursor}"),
            None,
            None,
        )
        .await?
        .json();
    let report = &rest["data"]["items"][0];
    assert_eq!(rest["data"]["next_cursor"], Value::Null);
    assert_eq!(report["media_id"], ordinary.id.to_string());
    assert_eq!(report["description"], "canary-description\n第二行");
    assert_eq!(
        f.call(&rita, "GET", "/admin/reports?status=x", None, None)
            .await?
            .status,
        400
    );

    let path = format!(
        "/admin/reports/{}",
        report["report_id"].as_str().ok_or("no ID")?
    );
    let step = |status: &str| Some(json!({ "status": status, "reason": "canary-reason" }));
    assert_eq!(
        f.call(&rita, "PATCH", &path, None, step("triaged"))
            .await?
            .status,
        428
    );
    assert_eq!(
        f.call(&rita, "PATCH", &path, Some(9), step("triaged"))
            .await?
            .status,
        412
    );
    assert_eq!(
        f.call(&rita, "PATCH", &path, Some(1), step("actioned"))
            .await?
            .code(),
        "invalid_transition"
    );
    // Two people at once: one of them wins.
    let (a, b) = tokio::join!(
        f.call(&rita, "PATCH", &path, Some(1), step("triaged")),
        f.call(&alice, "PATCH", &path, Some(1), step("triaged")),
    );
    let mut results = [a?.status, b?.status];
    results.sort_unstable();
    assert_eq!(results, [200, 412]);

    // T38: takedown ends all access at once.
    let takedown = format!("/admin/media/{}/takedown", ordinary.id);
    assert_eq!(
        f.call(
            &alice,
            "POST",
            &takedown,
            None,
            Some(json!({ "reason": " " }))
        )
        .await?
        .status,
        422
    );
    assert_eq!(f.state(&ordinary).await?, "ready eligible active 1");
    assert_eq!(
        f.call(&alice, "POST", &takedown, None, reason())
            .await?
            .status,
        202
    );
    assert_eq!(f.state(&ordinary).await?, "ready eligible delete_pending 0");
    assert_eq!(
        f.call(&alice, "POST", &takedown, None, reason())
            .await?
            .code(),
        "already_removed"
    );
    assert_eq!(
        f.call(&rita, "PATCH", &path, Some(2), step("actioned"))
            .await?
            .status,
        200
    );
    // Exactly one entry per successful change, none for refused ones.
    assert_eq!(
        f.actions().await?,
        [
            "media.approved",
            "report.updated",
            "media.taken_down",
            "report.updated"
        ]
    );
    let events = f
        .call(&alice, "GET", "/admin/security-events", None, None)
        .await?;
    assert_eq!(events.status, 200);
    assert!(!String::from_utf8_lossy(&events.bytes).contains("canary"));
    f.drop().await
}

#[tokio::test]
#[ignore = "requires test servers"]
async fn review_needs_processed_files_and_respects_restrictions() -> TestResult {
    let f = Fixture::new().await?;
    let (alice, rita) = (f.sign_in("alice").await?, f.sign_in("rita").await?);
    let decide = |decision: &str| Some(json!({ "decision": decision, "reason": "checked" }));
    let media = f.media("review").await?;
    let path = format!("/admin/media/{}/review", media.id);
    let preview = format!("/admin/media/{}/preview", media.id);

    // Nothing was scanned and re-encoded: neither approval nor a look at the original.
    assert_eq!(
        f.call(&alice, "POST", &path, Some(1), decide("approve"))
            .await?
            .code(),
        "not_processed"
    );
    assert_eq!(
        f.call(&alice, "GET", &preview, None, None).await?.status,
        404
    );

    let key = format!("test/{}", media.id);
    put_private(&key, "image").await?;
    f.add_variants(&media, &key).await?;
    let reply = f.call(&rita, "GET", &preview, None, None).await?;
    assert_eq!(
        (reply.status, reply.bytes.as_slice()),
        (200, b"image".as_slice())
    );
    assert_eq!(reply.headers[header::CONTENT_TYPE], "image/webp");
    assert_eq!(reply.headers["x-content-type-options"], "nosniff");
    assert_eq!(reply.headers[header::CACHE_CONTROL], "private, no-store");

    assert_eq!(
        f.call(&rita, "POST", &path, Some(9), decide("approve"))
            .await?
            .status,
        412
    );
    // A child safety report limits the case to administrators.
    let visitor = f.visitor().await?;
    assert_eq!(
        f.report(&visitor, &media.code, "child_safety")
            .await?
            .status,
        202
    );
    assert_eq!(
        f.call(&rita, "GET", &preview, None, None).await?.status,
        403
    );
    assert_eq!(
        f.call(&rita, "POST", &path, Some(1), decide("approve"))
            .await?
            .status,
        403
    );
    assert_eq!(
        f.call(&alice, "POST", &path, Some(1), decide("approve"))
            .await?
            .status,
        200
    );
    assert_eq!(f.state(&media).await?, "ready eligible active 1");
    assert_eq!(
        f.call(&alice, "POST", &path, Some(2), decide("reject"))
            .await?
            .code(),
        "not_in_review"
    );

    let refused = f.media("review").await?;
    let path = format!("/admin/media/{}/review", refused.id);
    assert_eq!(
        f.call(&rita, "POST", &path, Some(1), decide("reject"))
            .await?
            .status,
        200
    );
    assert!(f.state(&refused).await?.starts_with("rejected rejected"));
    assert_eq!(
        f.actions().await?,
        ["media.previewed", "media.approved", "media.rejected"]
    );

    let list = f
        .call(&rita, "GET", "/admin/media?status=rejected", None, None)
        .await?
        .json();
    assert_eq!(list["data"]["items"].as_array().map(Vec::len), Some(1));
    f.drop().await
}

#[tokio::test]
#[ignore = "requires test servers"]
async fn holds_isolate_and_preserve_without_restoring_access() -> TestResult {
    let f = Fixture::new().await?;
    let alice = f.sign_in("alice").await?;
    let media = f.media("ready").await?;
    let path = format!("/admin/media/{}/legal-holds", media.id);
    assert_eq!(
        f.call(&alice, "POST", &path, None, hold("case-1"))
            .await?
            .status,
        201
    );
    assert_eq!(f.state(&media).await?, "ready eligible delete_pending 0");
    assert_eq!(
        f.call(&alice, "POST", &path, None, hold("case-1"))
            .await?
            .code(),
        "hold_exists"
    );
    assert_eq!(
        f.call(&alice, "POST", &path, None, hold("case-2"))
            .await?
            .status,
        201
    );

    // Objects stay until the last hold is released.
    let list = f
        .call(&alice, "GET", "/admin/legal-holds", None, None)
        .await?
        .json();
    let holds: Vec<_> = list["data"]["items"]
        .as_array()
        .ok_or("no holds")?
        .iter()
        .filter_map(|h| h["hold_id"].as_str())
        .collect();
    for (index, id) in holds.iter().enumerate() {
        assert_eq!(media::enqueue_deletions(&f.pool, 10).await?, 0);
        assert!(matches!(
            media::delete_objects(&f.pool, &f.store, media.row).await,
            Ok(false)
        ));
        let release = format!("/admin/legal-holds/{id}/release");
        assert_eq!(
            f.call(&alice, "POST", &release, Some(9), reason())
                .await?
                .status,
            412
        );
        assert_eq!(
            f.call(&alice, "POST", &release, Some(1), reason())
                .await?
                .status,
            200,
            "{index}"
        );
        assert_eq!(
            f.call(&alice, "POST", &release, Some(2), reason())
                .await?
                .code(),
            "already_released"
        );
        assert_eq!(f.state(&media).await?, "ready eligible delete_pending 0");
    }
    assert_eq!(media::enqueue_deletions(&f.pool, 10).await?, 1);
    assert!(matches!(
        media::delete_objects(&f.pool, &f.store, media.row).await,
        Ok(true)
    ));
    assert_eq!(
        f.call(&alice, "POST", &path, None, hold("case-3"))
            .await?
            .code(),
        "deletion_started"
    );
    assert_eq!(
        f.actions().await?,
        [
            "hold.created",
            "hold.created",
            "hold.released",
            "hold.released"
        ]
    );

    // T42: hold and deletion race. Either the hold wins and everything is kept, or it is refused.
    let mut outcomes = [0, 0];
    for round in 0..20 {
        let media = f.media("ready").await?;
        sqlx::query("UPDATE media_files SET deletion_status = 'delete_pending' WHERE id = ?")
            .bind(media.row)
            .execute(&f.pool)
            .await?;
        let path = format!("/admin/media/{}/legal-holds", media.id);
        let (held, deleted) = tokio::join!(
            async {
                tokio::time::sleep(Duration::from_millis(round % 4)).await;
                f.call(&alice, "POST", &path, None, hold("race")).await
            },
            async {
                tokio::time::sleep(Duration::from_millis(4)).await;
                media::delete_objects(&f.pool, &f.store, media.row).await
            },
        );
        let (held, deleted) = (held?, deleted.map_err(|_| "deletion failed")?);
        assert_eq!(held.status == 201, !deleted);
        if deleted {
            assert_eq!(held.code(), "deletion_started");
        }
        outcomes[usize::from(deleted)] += 1;
    }
    println!("race outcomes, held and deleted: {outcomes:?}");
    f.drop().await
}

#[tokio::test]
#[ignore = "requires test servers"]
async fn secrets_and_report_text_never_reach_the_log() -> TestResult {
    let f = Fixture::new().await?;
    let login = f.start_login().await?;
    let token = f.issuer.rsa.sign(&f.claims("alice", &login.nonce))?;
    let code = f.issue(&login, token.clone());
    f.callback(&login.browser, &login.state, &code).await?;
    let alice = f.sign_in("alice").await?;
    let (visitor, media) = (f.visitor().await?, f.media("ready").await?);
    f.report(&visitor, &media.code, "nonconsensual").await?;
    f.call(
        &alice,
        "POST",
        &format!("/admin/media/{}/legal-holds", media.id),
        None,
        hold("canary-case"),
    )
    .await?;
    // Failure paths log more than success.
    f.callback(&login.browser, &login.state, "canary-code")
        .await?;
    let other = f.media("ready").await?;
    sqlx::query("DROP TABLE audit_logs")
        .execute(&f.pool)
        .await?;
    let failed = f
        .call(
            &alice,
            "POST",
            &format!("/admin/media/{}/takedown", other.id),
            None,
            reason(),
        )
        .await?;
    // Without its audit entry the takedown must not happen either.
    assert_eq!(failed.status, 503);
    assert_eq!(f.state(&other).await?, "ready eligible active 1");

    let log = String::from_utf8_lossy(&guard(&LOG)).into_owned();
    for event in ["urgent_report", "admin_login_refused", "database_error"] {
        assert!(log.contains(event), "{event}");
    }
    let value = |cookie: &str| {
        cookie
            .split_once('=')
            .map(|(_, value)| value.to_owned())
            .unwrap_or_default()
    };
    let secrets = [
        "canary".to_owned(),
        "第二行".to_owned(),
        token,
        code,
        login.state,
        login.nonce,
        value(&login.browser),
        value(&alice.cookie),
        alice.csrf,
        value(&visitor.cookie),
        visitor.csrf,
        media.code,
    ];
    for (index, secret) in secrets.iter().enumerate() {
        assert!(
            !secret.is_empty() && !log.contains(secret),
            "secret {index}"
        );
    }
    f.drop().await
}
