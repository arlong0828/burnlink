use super::*;
use axum::{
    body::Body,
    extract::ConnectInfo,
    http::{Request, header},
    response::Response,
};
use securelink_application::Settings;
use securelink_common::Secret;
use securelink_domain::upload::UploadLimits;
use securelink_infrastructure::{
    Dependencies,
    storage::{ObjectStore, StorageConfig},
    turnstile::Turnstile,
};
use std::time::Duration;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

// Port 1 on loopback refuses connections, standing in for unavailable dependencies.
fn unavailable() -> Result<Router, Box<dyn std::error::Error>> {
    let secret = |value: &str| Secret::from_sources("TEST", Some(value), None);
    let endpoint = "http://127.0.0.1:1";
    Ok(router(Arc::new(AppState {
        application: Application::new(
            Arc::new(Dependencies::new(
                "mysql://user:pass@127.0.0.1:1/db",
                "redis://127.0.0.1:1/",
                2,
            )?),
            ObjectStore::new(&StorageConfig {
                endpoint,
                public_endpoint: endpoint,
                region: "auto",
                path_style: true,
                access_key: "key",
                secret_key: "secret",
                quarantine_bucket: "quarantine",
                private_bucket: "private",
            })?,
            Turnstile::new("0x".into(), vec![], "upload".into())?,
            TokenKey::from_secret("TEST", &secret(&"a".repeat(64))?)?,
            Settings {
                upload_enabled: true,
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
                anonymous_session_seconds: 60,
                management_session_seconds: 60,
                upload_init_per_minute: 1,
                token_attempts_per_minute: 1,
                viewing: crate::share_tests::viewing(Duration::from_millis(250))?,
                reports_per_session_per_hour: 1,
            },
        ),
        client_key: TokenKey::from_secret("TEST", &secret(&"b".repeat(64))?)?,
        public_origin: "https://share.test".into(),
        trusted_proxies: vec!["10.0.0.0/8".parse()?],
        turnstile_site_key: "site".into(),
        admin: None,
    })))
}

async fn send(
    request: axum::http::request::Builder,
    body: &'static str,
) -> Result<Response, Box<dyn std::error::Error>> {
    let mut request: Request<Body> = request.body(Body::from(body))?;
    let peer: SocketAddr = "192.0.2.1:1".parse()?;
    request.extensions_mut().insert(ConnectInfo(peer));
    Ok(unavailable()?.oneshot(request).await?)
}

async fn json(response: Response) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    Ok(serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), 4096).await?,
    )?)
}

#[tokio::test]
async fn liveness_does_not_depend_on_dependencies() -> TestResult {
    let response = send(Request::get("/health"), "").await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["cache-control"], "private, no-store");
    Ok(())
}

#[tokio::test]
async fn readiness_fails_closed_without_naming_dependencies() -> TestResult {
    let response = send(Request::get("/ready"), "").await?;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        json(response).await?,
        serde_json::json!({"status": "not_ready"})
    );
    Ok(())
}

#[tokio::test]
async fn every_error_uses_the_envelope_with_the_header_request_id() -> TestResult {
    let origin = "https://share.test";
    for (request, status, code) in [
        (Request::get("/nope"), 404, "not_found"),
        (Request::get("/api/v1/nope"), 404, "not_found"),
        (Request::get("/api/v1/session"), 405, "method_not_allowed"),
        (Request::post("/api/v1/session"), 403, "forbidden_origin"),
        (
            Request::post("/api/v1/session").header("origin", "https://evil.test"),
            403,
            "forbidden_origin",
        ),
        (
            Request::post("/api/v1/session")
                .header("origin", origin)
                .header("sec-fetch-site", "cross-site"),
            403,
            "forbidden_origin",
        ),
        // Redis is down: limits refuse instead of letting requests through.
        (
            Request::post("/api/v1/session").header("origin", origin),
            503,
            "unavailable",
        ),
        (
            Request::post("/api/v1/uploads/init").header("origin", origin),
            401,
            "unauthenticated",
        ),
        (Request::get("/api/v1/media/not-a-uuid"), 404, "not_found"),
        // Administration does not exist unless it is configured.
        (Request::get("/api/v1/admin/media"), 404, "not_found"),
        (
            Request::post("/api/v1/admin/auth/login").header("origin", origin),
            404,
            "not_found",
        ),
    ] {
        let response = send(request, "{}").await?;
        assert_eq!(response.status().as_u16(), status, "{code}");
        assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
        let request_id = response.headers()["x-request-id"].to_str()?.to_owned();
        let body = json(response).await?;
        assert_eq!(body["error"]["code"], code);
        assert_eq!(body["request_id"], request_id.as_str());
    }
    Ok(())
}

#[tokio::test]
async fn request_ids_are_unique() -> TestResult {
    let first = send(Request::get("/health"), "").await?;
    let second = send(Request::get("/health"), "").await?;
    assert_ne!(
        first.headers()["x-request-id"],
        second.headers()["x-request-id"]
    );
    Ok(())
}

#[test]
fn committed_openapi_document_is_current() -> TestResult {
    let committed: serde_json::Value =
        serde_json::from_str(include_str!("../../../docs/openapi.json"))?;
    assert_eq!(
        committed,
        serde_json::to_value(ApiDoc::openapi())?,
        "run: cargo run -p securelink-api -- openapi > docs/openapi.json"
    );
    Ok(())
}
