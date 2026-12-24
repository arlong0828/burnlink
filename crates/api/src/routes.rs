use crate::{
    AppState,
    browser::{
        ANONYMOUS_COOKIE, Actor, Body, ClientAddress, MANAGEMENT_COOKIE, SameOrigin, Visitor,
        cookie, set_cookie,
    },
    middleware::RequestId,
    response::{ApiError, Data},
    share::LinkResponse,
};
use axum::{
    Extension,
    extract::{Path, State, rejection::PathRejection},
    http::{HeaderMap, StatusCode, header},
    response::{AppendHeaders, IntoResponse, Response},
};
use securelink_application::{AppError, InitUpload, MediaView, NewReport, UploadStatus};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use utoipa::ToSchema;
use uuid::Uuid;

type AppStateRef = State<Arc<AppState>>;

#[derive(Serialize, ToSchema)]
pub struct ErrorDetail {
    /// Stable identifier for programs and translations.
    code: String,
    message: String,
}

#[derive(Serialize, ToSchema)]
pub struct ErrorBody {
    error: ErrorDetail,
    request_id: String,
}

#[derive(Serialize, ToSchema)]
pub struct Envelope<T> {
    data: T,
    request_id: String,
}

#[derive(Serialize, ToSchema)]
pub struct SessionResponse {
    csrf_token: String,
    upload_enabled: bool,
    turnstile_site_key: String,
    image_max_bytes: u32,
    video_max_bytes: u32,
    max_retention_seconds: u32,
}

/// Starts or continues the anonymous browser session and returns its CSRF token.
#[utoipa::path(post, path = "/api/v1/session", tag = "session", responses(
    (status = 200, body = Envelope<SessionResponse>), (status = 403, body = ErrorBody), (status = 429, body = ErrorBody)))]
pub async fn start_session(
    State(state): AppStateRef,
    _: SameOrigin,
    ClientAddress(address): ClientAddress,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let application = &state.application;
    let existing = cookie(&headers, ANONYMOUS_COOKIE).unwrap_or_default();
    let (token, new_cookie) = match application.anonymous_session(existing).await {
        Ok(_) => (existing.to_owned(), None),
        Err(AppError::Unauthenticated) => {
            let token = application
                .create_anonymous_session(&state.client(address).1)
                .await?;
            let cookie = set_cookie(
                ANONYMOUS_COOKIE,
                &token,
                application.settings.anonymous_session_seconds,
            );
            (token, Some(cookie))
        }
        Err(error) => return Err(error.into()),
    };
    let limits = &application.settings.upload_limits;
    let body = Data(
        StatusCode::OK,
        SessionResponse {
            csrf_token: application.csrf_token(&token),
            upload_enabled: application.settings.upload_enabled,
            turnstile_site_key: state.turnstile_site_key.clone(),
            image_max_bytes: limits.image_max_bytes,
            video_max_bytes: limits.video_max_bytes,
            max_retention_seconds: limits.max_retention_seconds,
        },
    );
    Ok((
        AppendHeaders(new_cookie.map(|c| (header::SET_COOKIE, c))),
        body,
    )
        .into_response())
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct InitRequest {
    /// Only used to check that the extension fits the type. Never stored.
    #[schema(max_length = 255)]
    filename: String,
    #[schema(example = "image/png")]
    mime: String,
    bytes: u64,
    /// From 60 seconds to the configured retention.
    expires_in_seconds: u32,
    turnstile_token: String,
    /// Required while the service is in closed testing.
    invite: String,
}

#[derive(Serialize, ToSchema)]
pub struct InitResponse {
    upload_id: Uuid,
    media_id: Uuid,
    /// Accepts exactly one PUT of exactly the declared size. Secret; do not log.
    put_url: String,
    #[schema(value_type = Object)]
    put_headers: serde_json::Value,
    media_expires_at: String,
    /// Shown once and not recoverable.
    management_credential: String,
}

#[utoipa::path(post, path = "/api/v1/uploads/init", tag = "uploads", request_body = InitRequest,
    params(("X-CSRF-Token" = String, Header), ("Idempotency-Key" = String, Header, description = "16-128 printable ASCII characters")),
    responses((status = 201, body = Envelope<InitResponse>), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody),
    (status = 409, body = ErrorBody), (status = 413, body = ErrorBody), (status = 415, body = ErrorBody),
    (status = 422, body = ErrorBody), (status = 429, body = ErrorBody), (status = 503, body = ErrorBody)))]
pub async fn init_upload(
    State(state): AppStateRef,
    Actor(anonymous): Actor,
    ClientAddress(address): ClientAddress,
    headers: HeaderMap,
    Body(request): Body<InitRequest>,
) -> Result<Data<InitResponse>, ApiError> {
    if request.filename.len() > 255 {
        return Err(AppError::Invalid("invalid_filename").into());
    }
    let extension = request.filename.rsplit_once('.').map_or("", |(_, e)| e);
    let idempotency_key = headers
        .get("idempotency-key")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    let upload = state
        .application
        .init_upload(
            anonymous,
            &state.client(address).0,
            &InitUpload {
                mime: &request.mime,
                extension,
                bytes: request.bytes,
                expires_in_seconds: request.expires_in_seconds,
                challenge: &request.turnstile_token,
                invite: &request.invite,
                idempotency_key,
            },
        )
        .await?;
    Ok(Data(
        StatusCode::CREATED,
        InitResponse {
            upload_id: upload.upload_id,
            media_id: upload.media_id,
            put_url: upload.put_url,
            put_headers: serde_json::json!({ "Content-Type": request.mime, "If-None-Match": "*" }),
            media_expires_at: upload.media_expires_at,
            management_credential: upload.management_credential,
        },
    ))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CompleteRequest {
    upload_id: Uuid,
}

#[derive(Serialize, ToSchema)]
pub struct StatusResponse {
    /// awaiting_upload, processing, in_review, ready, rejected or cancelled
    status: &'static str,
}

impl From<UploadStatus> for StatusResponse {
    fn from(status: UploadStatus) -> Self {
        Self {
            status: match status {
                UploadStatus::AwaitingUpload => "awaiting_upload",
                UploadStatus::Processing => "processing",
                UploadStatus::InReview => "in_review",
                UploadStatus::Ready => "ready",
                UploadStatus::Rejected => "rejected",
                UploadStatus::Cancelled => "cancelled",
            },
        }
    }
}

#[utoipa::path(post, path = "/api/v1/uploads/complete", tag = "uploads", request_body = CompleteRequest,
    params(("X-CSRF-Token" = String, Header)),
    responses((status = 202, body = Envelope<StatusResponse>), (status = 404, body = ErrorBody), (status = 409, body = ErrorBody)))]
pub async fn complete_upload(
    State(state): AppStateRef,
    Actor(anonymous): Actor,
    Body(request): Body<CompleteRequest>,
) -> Result<Data<StatusResponse>, ApiError> {
    let status = state
        .application
        .complete_upload(anonymous, request.upload_id)
        .await?;
    Ok(Data(StatusCode::ACCEPTED, status.into()))
}

fn id(path: Result<Path<Uuid>, PathRejection>) -> Result<Uuid, ApiError> {
    path.map(|Path(id)| id)
        .map_err(|_| AppError::NotFound.into())
}

#[utoipa::path(get, path = "/api/v1/uploads/{id}/status", tag = "uploads", params(("id" = Uuid, Path)),
    responses((status = 200, body = Envelope<StatusResponse>), (status = 404, body = ErrorBody)))]
pub async fn upload_status(
    State(state): AppStateRef,
    Visitor(anonymous): Visitor,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<Data<StatusResponse>, ApiError> {
    let status = state
        .application
        .upload_status(anonymous, id(path)?)
        .await?;
    Ok(Data(StatusCode::OK, status.into()))
}

#[utoipa::path(delete, path = "/api/v1/uploads/{id}", tag = "uploads",
    params(("id" = Uuid, Path), ("X-CSRF-Token" = String, Header)),
    responses((status = 202, body = Envelope<StatusResponse>), (status = 404, body = ErrorBody)))]
pub async fn cancel_upload(
    State(state): AppStateRef,
    Actor(anonymous): Actor,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<Data<StatusResponse>, ApiError> {
    state
        .application
        .cancel_upload(anonymous, id(path)?)
        .await?;
    Ok(Data(StatusCode::ACCEPTED, UploadStatus::Cancelled.into()))
}

#[derive(Serialize, ToSchema)]
pub struct MediaResponse {
    media_id: Uuid,
    kind: String,
    status: String,
    bytes: u64,
    created_at: String,
    expires_at: String,
    /// Send as If-Match when changing the media.
    version: u64,
    links: Vec<LinkResponse>,
}

impl MediaResponse {
    fn new(origin: &str, view: MediaView) -> Self {
        Self {
            media_id: view.media_id,
            kind: view.kind,
            status: view.status,
            bytes: view.bytes,
            created_at: view.created_at,
            expires_at: view.expires_at,
            version: view.version,
            links: view
                .links
                .into_iter()
                .map(|link| LinkResponse::new(origin, link))
                .collect(),
        }
    }
}

/// Exchanges the management credential (Authorization: Bearer) for a cookie session.
#[utoipa::path(post, path = "/api/v1/management/session", tag = "management",
    params(("Authorization" = String, Header), ("X-CSRF-Token" = String, Header)),
    responses((status = 200, body = Envelope<MediaResponse>), (status = 401, body = ErrorBody), (status = 429, body = ErrorBody)))]
pub async fn start_management(
    State(state): AppStateRef,
    _: Actor,
    ClientAddress(address): ClientAddress,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let credential = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or_default();
    let (token, view) = state
        .application
        .create_management_session(&state.client(address).1, credential)
        .await?;
    let cookie = set_cookie(
        MANAGEMENT_COOKIE,
        &token,
        state.application.settings.management_session_seconds,
    );
    Ok((
        [(header::SET_COOKIE, cookie)],
        Data(
            StatusCode::OK,
            MediaResponse::new(&state.public_origin, view),
        ),
    )
        .into_response())
}

#[utoipa::path(delete, path = "/api/v1/management/session", tag = "management",
    params(("X-CSRF-Token" = String, Header)), responses((status = 204)))]
pub async fn end_management(
    State(state): AppStateRef,
    _: Actor,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    if let Some(token) = cookie(&headers, MANAGEMENT_COOKIE) {
        state.application.end_management_session(token).await?;
    }
    Ok((
        StatusCode::NO_CONTENT,
        [(header::SET_COOKIE, set_cookie(MANAGEMENT_COOKIE, "", 0))],
    )
        .into_response())
}

#[utoipa::path(get, path = "/api/v1/media/{id}", tag = "management", params(("id" = Uuid, Path)),
    responses((status = 200, body = Envelope<MediaResponse>), (status = 401, body = ErrorBody), (status = 404, body = ErrorBody)))]
pub async fn get_media(
    State(state): AppStateRef,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<Data<MediaResponse>, ApiError> {
    let token = cookie(&headers, MANAGEMENT_COOKIE).unwrap_or_default();
    let view = state.application.managed_media(token, id(path)?).await?;
    Ok(Data(
        StatusCode::OK,
        MediaResponse::new(&state.public_origin, view),
    ))
}

/// Ends all access immediately. Stored objects are removed afterwards.
#[utoipa::path(delete, path = "/api/v1/media/{id}", tag = "management",
    params(("id" = Uuid, Path), ("If-Match" = String, Header, description = "Quoted media version"), ("X-CSRF-Token" = String, Header)),
    responses((status = 202, body = Envelope<StatusResponse>), (status = 401, body = ErrorBody), (status = 404, body = ErrorBody),
    (status = 412, body = ErrorBody), (status = 428, body = ErrorBody)))]
pub async fn delete_media(
    State(state): AppStateRef,
    _: Actor,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<Data<StatusResponse>, ApiError> {
    let version = headers
        .get(header::IF_MATCH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim_matches('"').parse().ok())
        .ok_or_else(|| ApiError::new(StatusCode::PRECONDITION_REQUIRED, "version_required"))?;
    let token = cookie(&headers, MANAGEMENT_COOKIE).unwrap_or_default();
    state
        .application
        .delete_media(token, id(path)?, version)
        .await?;
    Ok(Data(StatusCode::ACCEPTED, UploadStatus::Cancelled.into()))
}

#[derive(Clone, Copy, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReportCategory {
    Illegal,
    Nonconsensual,
    ChildSafety,
    Malware,
    Copyright,
    Other,
}

impl ReportCategory {
    fn as_str(self) -> &'static str {
        match self {
            Self::Illegal => "illegal",
            Self::Nonconsensual => "nonconsensual",
            Self::ChildSafety => "child_safety",
            Self::Malware => "malware",
            Self::Copyright => "copyright",
            Self::Other => "other",
        }
    }
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ReportRequest {
    category: ReportCategory,
    #[schema(max_length = 2000)]
    description: String,
}

#[derive(Serialize, ToSchema)]
pub struct ReceiptResponse {
    receipt: Uuid,
}

/// Reports a share link. The answer does not reveal whether the link exists.
#[utoipa::path(post, path = "/api/v1/share/{code}/report", tag = "share", request_body = ReportRequest,
    params(("code" = String, Path), ("X-CSRF-Token" = String, Header)),
    responses((status = 202, body = Envelope<ReceiptResponse>), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody),
    (status = 422, body = ErrorBody), (status = 429, body = ErrorBody)))]
pub async fn report_share(
    State(state): AppStateRef,
    Actor(anonymous): Actor,
    ClientAddress(address): ClientAddress,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(code): Path<String>,
    Body(request): Body<ReportRequest>,
) -> Result<Data<ReceiptResponse>, ApiError> {
    let receipt = state
        .application
        .submit_report(
            anonymous,
            &state.client(address).1,
            &NewReport {
                code: &code,
                category: request.category.as_str(),
                description: &request.description,
            },
            &request_id,
        )
        .await?;
    Ok(Data(StatusCode::ACCEPTED, ReceiptResponse { receipt }))
}
