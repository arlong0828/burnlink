use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, State},
    http::StatusCode,
    routing::{delete, get, post},
};
use ipnet::IpNet;
use response::ApiError;
use securelink_application::{Application, TokenKey, client_subject};
use securelink_common::ServerConfig;
use serde::Serialize;
use std::{
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use utoipa::OpenApi;

mod browser;
mod config;
mod healthcheck;
mod middleware;
mod response;
mod routes;

const JSON_MAX_BYTES: usize = 16 * 1024;

pub struct AppState {
    application: Application,
    client_key: TokenKey,
    public_origin: String,
    trusted_proxies: Vec<IpNet>,
    turnstile_site_key: String,
}

impl AppState {
    /// Daily pseudonym of a client address, raw and as text for rate limit keys.
    fn client(&self, address: IpAddr) -> ([u8; 32], String) {
        let days = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs() / 86_400);
        let subject = client_subject(&self.client_key, address, &days.to_string());
        let text = subject.iter().map(|byte| format!("{byte:02x}")).collect();
        (subject, text)
    }
}

#[derive(OpenApi)]
#[openapi(
    info(
        title = "SecureLink API",
        description = "Errors use {error:{code,message},request_id}."
    ),
    paths(
        routes::start_session,
        routes::init_upload,
        routes::complete_upload,
        routes::upload_status,
        routes::cancel_upload,
        routes::start_management,
        routes::end_management,
        routes::get_media,
        routes::delete_media,
    )
)]
struct ApiDoc;

#[derive(Serialize)]
struct Health {
    status: &'static str,
}

async fn health() -> Json<Health> {
    Json(Health { status: "ok" })
}

// The body never names the failing dependency.
async fn ready(State(state): State<Arc<AppState>>) -> (StatusCode, Json<Health>) {
    if state.application.ready().await {
        (StatusCode::OK, Json(Health { status: "ready" }))
    } else {
        tracing::warn!(event = "dependencies_not_ready");
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(Health {
                status: "not_ready",
            }),
        )
    }
}

fn router(state: Arc<AppState>) -> Router {
    let api = Router::new()
        .route("/session", post(routes::start_session))
        .route("/uploads/init", post(routes::init_upload))
        .route("/uploads/complete", post(routes::complete_upload))
        .route("/uploads/{id}/status", get(routes::upload_status))
        .route("/uploads/{id}", delete(routes::cancel_upload))
        .route(
            "/management/session",
            post(routes::start_management).delete(routes::end_management),
        )
        .route(
            "/media/{id}",
            get(routes::get_media).delete(routes::delete_media),
        );
    Router::new()
        .route("/health", get(health))
        .route("/ready", get(ready))
        .nest("/api/v1", api)
        .fallback(async || ApiError::new(StatusCode::NOT_FOUND, "not_found"))
        .method_not_allowed_fallback(async || {
            ApiError::new(StatusCode::METHOD_NOT_ALLOWED, "method_not_allowed")
        })
        .layer(DefaultBodyLimit::max(JSON_MAX_BYTES))
        .with_state(state)
        .layer(axum::middleware::from_fn(middleware::protect))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    match std::env::args().nth(1).as_deref() {
        // Container images have no shell or curl, so the binary probes itself.
        Some("healthcheck") => {
            return healthcheck::run(ServerConfig::from_env()?.port).map_err(Into::into);
        }
        Some("openapi") => {
            println!("{}", ApiDoc::openapi().to_pretty_json()?);
            return Ok(());
        }
        _ => {}
    }
    let config = ServerConfig::from_env()?;
    tracing_subscriber::fmt().json().with_target(false).init();
    let state = config::state_from_env()?;
    let listener = tokio::net::TcpListener::bind((config.bind_address, config.port)).await?;
    tracing::info!(event = "api_started");
    axum::serve(
        listener,
        router(Arc::new(state)).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(securelink_infrastructure::shutdown_signal())
    .await?;
    tracing::info!(event = "api_stopped");
    Ok(())
}

#[cfg(test)]
mod tests;
