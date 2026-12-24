//! Share link management and the viewing gateway.

use crate::{
    AppState,
    browser::{Actor, Body, ClientAddress, MANAGEMENT_COOKIE, Visitor, cookie, set_cookie},
    response::{ApiError, Data},
    routes::{Envelope, ErrorBody},
};
use axum::{
    body::Body as ResponseBody,
    extract::{Path, State, rejection::PathRejection},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{AppendHeaders, IntoResponse, Response},
};
use securelink_application::{AppError, LinkChange, LinkView, NewLink, ViewState};
use securelink_domain::range::{self, Selection};
use serde::{Deserialize, Deserializer, Serialize};
use std::sync::Arc;
use utoipa::ToSchema;
use uuid::Uuid;

type AppStateRef = State<Arc<AppState>>;

fn id(path: Result<Path<Uuid>, PathRejection>) -> Result<Uuid, ApiError> {
    path.map(|Path(id)| id)
        .map_err(|_| AppError::NotFound.into())
}

/// The code is a capability and must not appear in errors or logs.
pub struct Code(String);

impl<S: Send + Sync> axum::extract::FromRequestParts<S> for Code {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &S,
    ) -> Result<Self, ApiError> {
        Path::<String>::from_request_parts(parts, state)
            .await
            .map(|Path(code)| Self(code))
            .map_err(|_| AppError::NotFound.into())
    }
}

fn if_match(headers: &HeaderMap) -> Result<u64, ApiError> {
    headers
        .get(header::IF_MATCH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim_matches('"').parse().ok())
        .ok_or_else(|| ApiError::new(StatusCode::PRECONDITION_REQUIRED, "version_required"))
}

fn idempotency_key(headers: &HeaderMap) -> &str {
    headers
        .get("idempotency-key")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
}

/// Keeps "absent" (unchanged) and "null" (remove) apart.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<Option<T>>, D::Error> {
    Option::deserialize(deserializer).map(Some)
}

#[derive(Serialize, ToSchema)]
pub struct LinkResponse {
    link_id: Uuid,
    share_url: String,
    /// ready, viewing, burned, expired or revoked
    status: String,
    has_password: bool,
    expires_at: String,
    max_views: Option<u64>,
    view_count: u64,
    burn_after_seconds: Option<u8>,
    download_assistance: bool,
    /// Send as If-Match when changing the link.
    version: u64,
}

impl LinkResponse {
    pub fn new(origin: &str, link: LinkView) -> Self {
        Self {
            link_id: link.link_id,
            share_url: format!("{origin}/s/{}", link.code),
            status: link.status,
            has_password: link.has_password,
            expires_at: link.expires_at,
            max_views: link.max_views,
            view_count: link.view_count,
            burn_after_seconds: link.burn_after_seconds,
            download_assistance: link.download_assistance,
            version: link.version,
        }
    }
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateLinkRequest {
    /// 8-128 characters, used exactly as typed.
    password: Option<String>,
    /// At least 60. Capped by, and by default equal to, the expiry of the media.
    expires_in_seconds: Option<u32>,
    #[schema(minimum = 1, maximum = 1_000_000)]
    max_views: Option<u64>,
    /// 3, 5, 10 or 15. Implies a single view.
    burn_after_seconds: Option<u8>,
    #[serde(default)]
    download_assistance: bool,
}

#[utoipa::path(post, path = "/api/v1/media/{id}/links", tag = "links", request_body = CreateLinkRequest,
    params(("id" = Uuid, Path), ("X-CSRF-Token" = String, Header), ("Idempotency-Key" = String, Header)),
    responses((status = 201, body = Envelope<LinkResponse>), (status = 401, body = ErrorBody), (status = 404, body = ErrorBody),
    (status = 409, body = ErrorBody), (status = 422, body = ErrorBody)))]
pub async fn create_link(
    State(state): AppStateRef,
    _: Actor,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
    Body(request): Body<CreateLinkRequest>,
) -> Result<Data<LinkResponse>, ApiError> {
    let link = state
        .application
        .create_link(
            cookie(&headers, MANAGEMENT_COOKIE).unwrap_or_default(),
            id(path)?,
            idempotency_key(&headers),
            &NewLink {
                password: request.password.as_deref(),
                expires_in_seconds: request.expires_in_seconds,
                max_views: request.max_views,
                burn_after_seconds: request.burn_after_seconds,
                download_assistance: request.download_assistance,
            },
        )
        .await?;
    Ok(Data(
        StatusCode::CREATED,
        LinkResponse::new(&state.public_origin, link),
    ))
}

/// Absent fields stay unchanged; null removes a value.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ChangeLinkRequest {
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<String>)]
    password: Option<Option<String>>,
    expires_in_seconds: Option<u32>,
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<u64>)]
    max_views: Option<Option<u64>>,
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<u8>)]
    burn_after_seconds: Option<Option<u8>>,
    download_assistance: Option<bool>,
}

/// Ends all running viewing sessions of the link.
#[utoipa::path(patch, path = "/api/v1/links/{id}", tag = "links", request_body = ChangeLinkRequest,
    params(("id" = Uuid, Path), ("If-Match" = String, Header, description = "Quoted link version"), ("X-CSRF-Token" = String, Header)),
    responses((status = 200, body = Envelope<LinkResponse>), (status = 401, body = ErrorBody), (status = 404, body = ErrorBody),
    (status = 409, body = ErrorBody), (status = 412, body = ErrorBody), (status = 422, body = ErrorBody), (status = 428, body = ErrorBody)))]
pub async fn change_link(
    State(state): AppStateRef,
    _: Actor,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
    Body(request): Body<ChangeLinkRequest>,
) -> Result<Data<LinkResponse>, ApiError> {
    let link = state
        .application
        .change_link(
            cookie(&headers, MANAGEMENT_COOKIE).unwrap_or_default(),
            id(path)?,
            if_match(&headers)?,
            &LinkChange {
                password: request.password.as_ref().map(Option::as_deref),
                expires_in_seconds: request.expires_in_seconds,
                max_views: request.max_views,
                burn_after_seconds: request.burn_after_seconds,
                download_assistance: request.download_assistance,
            },
        )
        .await?;
    Ok(Data(
        StatusCode::OK,
        LinkResponse::new(&state.public_origin, link),
    ))
}

#[utoipa::path(delete, path = "/api/v1/links/{id}", tag = "links",
    params(("id" = Uuid, Path), ("X-CSRF-Token" = String, Header)),
    responses((status = 204), (status = 401, body = ErrorBody), (status = 404, body = ErrorBody)))]
pub async fn revoke_link(
    State(state): AppStateRef,
    _: Actor,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<StatusCode, ApiError> {
    let token = cookie(&headers, MANAGEMENT_COOKIE).unwrap_or_default();
    state.application.revoke_link(token, id(path)?).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize, ToSchema)]
pub struct PromptResponse {
    available: bool,
}

/// Safe for link previews: it spends no view and reveals nothing about the content.
#[utoipa::path(get, path = "/api/v1/share/{code}", tag = "share", params(("code" = String, Path)),
    responses((status = 200, body = Envelope<PromptResponse>), (status = 404, body = ErrorBody), (status = 429, body = ErrorBody)))]
pub async fn prompt(
    State(state): AppStateRef,
    ClientAddress(address): ClientAddress,
    Code(code): Code,
) -> Result<Data<PromptResponse>, ApiError> {
    state
        .application
        .share_available(&state.client(address).1, &code)
        .await?;
    Ok(Data(StatusCode::OK, PromptResponse { available: true }))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PasswordRequest {
    password: String,
}

#[derive(Serialize, ToSchema)]
pub struct VerifiedResponse {
    verified: bool,
}

/// A correct password is remembered for a short time in a cookie.
#[utoipa::path(post, path = "/api/v1/share/{code}/verify", tag = "share", request_body = PasswordRequest,
    params(("code" = String, Path), ("X-CSRF-Token" = String, Header)),
    responses((status = 200, body = Envelope<VerifiedResponse>), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody), (status = 429, body = ErrorBody)))]
pub async fn verify(
    State(state): AppStateRef,
    Actor(anonymous): Actor,
    ClientAddress(address): ClientAddress,
    Code(code): Code,
    Body(request): Body<PasswordRequest>,
) -> Result<Response, ApiError> {
    let application = &state.application;
    let grant = application
        .verify_share_password(
            anonymous,
            &state.client(address).1,
            &code,
            &request.password,
        )
        .await?;
    let cookie = grant.map(|token| {
        set_cookie(
            &grant_cookie(&state, &code),
            &token,
            application.settings.viewing.password_grant_seconds,
        )
    });
    Ok((
        AppendHeaders(cookie.map(|cookie| (header::SET_COOKIE, cookie))),
        Data(StatusCode::OK, VerifiedResponse { verified: true }),
    )
        .into_response())
}

fn grant_cookie(state: &AppState, code: &str) -> String {
    format!("__Host-sl_grant_{}", state.application.link_tag(code))
}
fn view_cookie(state: &AppState, code: &str) -> String {
    format!("__Host-sl_view_{}", state.application.link_tag(code))
}

#[derive(Serialize, ToSchema)]
pub struct ViewResponse {
    /// Random name of this viewing session for the on-screen watermark. Not a credential.
    viewer_alias: String,
    server_now: String,
    expires_at: String,
    burn_at: Option<String>,
    kind: String,
    mime: String,
    width: u32,
    height: u32,
    download_assistance: bool,
}

impl From<ViewState> for ViewResponse {
    fn from(view: ViewState) -> Self {
        Self {
            viewer_alias: view.alias,
            server_now: view.server_now,
            expires_at: view.expires_at,
            burn_at: view.burn_at,
            kind: view.kind,
            mime: view.mime,
            width: view.width,
            height: view.height,
            download_assistance: view.download_assistance,
        }
    }
}

/// Spends one view and starts the fixed countdown. While a session of the same browser is
/// running it is returned again without spending another view.
#[utoipa::path(post, path = "/api/v1/share/{code}/open", tag = "share",
    params(("code" = String, Path), ("X-CSRF-Token" = String, Header), ("Idempotency-Key" = String, Header)),
    responses((status = 201, body = Envelope<ViewResponse>), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody),
    (status = 410, body = ErrorBody), (status = 429, body = ErrorBody)))]
pub async fn open(
    State(state): AppStateRef,
    Actor(anonymous): Actor,
    ClientAddress(address): ClientAddress,
    Code(code): Code,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let application = &state.application;
    let (token, view) = application
        .open_share(
            anonymous,
            &state.client(address).1,
            &code,
            cookie(&headers, &grant_cookie(&state, &code)),
            idempotency_key(&headers),
        )
        .await?;
    let cookie = set_cookie(
        &view_cookie(&state, &code),
        &token,
        application.settings.viewing.session_seconds,
    );
    Ok((
        [(header::SET_COOKIE, cookie)],
        Data(StatusCode::CREATED, ViewResponse::from(view)),
    )
        .into_response())
}

/// The state of this browser's viewing session. Asking never extends it.
#[utoipa::path(get, path = "/api/v1/share/{code}/session", tag = "share", params(("code" = String, Path)),
    responses((status = 200, body = Envelope<ViewResponse>), (status = 401, body = ErrorBody), (status = 404, body = ErrorBody), (status = 410, body = ErrorBody)))]
pub async fn session(
    State(state): AppStateRef,
    Visitor(anonymous): Visitor,
    ClientAddress(address): ClientAddress,
    Code(code): Code,
) -> Result<Data<ViewResponse>, ApiError> {
    let view = state
        .application
        .share_session(anonymous, &state.client(address).1, &code)
        .await?;
    Ok(Data(StatusCode::OK, view.into()))
}

/// Sends the media. The connection is cut when access ends.
#[utoipa::path(get, path = "/api/v1/share/{code}/stream", tag = "share",
    params(("code" = String, Path), ("Range" = Option<String>, Header, description = "One byte range; answers may be shorter than requested")),
    responses((status = 200, content_type = "application/octet-stream"), (status = 206, content_type = "application/octet-stream"),
    (status = 401, body = ErrorBody), (status = 410, body = ErrorBody), (status = 416, body = ErrorBody), (status = 429, body = ErrorBody)))]
pub async fn stream(
    State(state): AppStateRef,
    Visitor(anonymous): Visitor,
    Code(code): Code,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let application = &state.application;
    let token = cookie(&headers, &view_cookie(&state, &code)).unwrap_or_default();
    let view = application
        .authorize_stream(anonymous, &code, token)
        .await?;
    let length = view.bytes;
    let selection = match headers.get(header::RANGE).map(HeaderValue::to_str) {
        // No validators are sent, so a conditional range can never match.
        Some(Ok(value)) if !headers.contains_key(header::IF_RANGE) => range::select(
            value,
            length,
            application.settings.viewing.range_max_bytes.into(),
        ),
        _ => Selection::Full,
    };
    let (status, first, last) = match selection {
        Selection::Full if length > 0 => (StatusCode::OK, 0, length - 1),
        Selection::Partial { first, last } => (StatusCode::PARTIAL_CONTENT, first, last),
        Selection::Full | Selection::Unsatisfiable => {
            return Ok((
                [(header::CONTENT_RANGE, format!("bytes */{length}"))],
                ApiError::new(StatusCode::RANGE_NOT_SATISFIABLE, "range_not_satisfiable"),
            )
                .into_response());
        }
    };
    let mime = HeaderValue::from_str(&view.mime).map_err(|_| AppError::Unavailable)?;
    let body = application.read_stream(view, first, last).await?;
    let mut response = (status, ResponseBody::from_stream(body)).into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, mime);
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(last - first + 1));
    headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("inline"),
    );
    if status == StatusCode::PARTIAL_CONTENT {
        let value = HeaderValue::from_str(&format!("bytes {first}-{last}/{length}"))
            .map_err(|_| AppError::Unavailable)?;
        headers.insert(header::CONTENT_RANGE, value);
    }
    Ok(response)
}
