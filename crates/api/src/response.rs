//! Uniform envelopes. Handlers attach a payload; the outer middleware renders it together
//! with the request ID, so no response can miss it.

use axum::{
    Json,
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use securelink_application::AppError;
use serde::Serialize;
use serde_json::{Value, json};

#[derive(Clone)]
enum Payload {
    Data(Value),
    Error(&'static str),
}

pub struct Data<T>(pub StatusCode, pub T);

impl<T: Serialize> IntoResponse for Data<T> {
    fn into_response(self) -> Response {
        match serde_json::to_value(self.1) {
            Ok(value) => with_payload(self.0, Payload::Data(value)),
            Err(_) => ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal").into_response(),
        }
    }
}

#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    code: &'static str,
    retry_after: Option<u32>,
}

impl ApiError {
    pub fn new(status: StatusCode, code: &'static str) -> Self {
        Self {
            status,
            code,
            retry_after: None,
        }
    }
}

impl From<AppError> for ApiError {
    fn from(error: AppError) -> Self {
        let (status, code) = match error {
            AppError::Invalid(code) => (StatusCode::UNPROCESSABLE_ENTITY, code),
            AppError::TooLarge => (StatusCode::PAYLOAD_TOO_LARGE, "too_large"),
            AppError::UnsupportedType => (StatusCode::UNSUPPORTED_MEDIA_TYPE, "unsupported_type"),
            AppError::Unauthenticated => (StatusCode::UNAUTHORIZED, "unauthenticated"),
            AppError::Forbidden(code) => (StatusCode::FORBIDDEN, code),
            AppError::NotFound => (StatusCode::NOT_FOUND, "not_found"),
            AppError::Conflict(code) => (StatusCode::CONFLICT, code),
            AppError::Gone(code) => (StatusCode::GONE, code),
            AppError::StaleVersion => (StatusCode::PRECONDITION_FAILED, "stale_version"),
            AppError::RateLimited(_) => (StatusCode::TOO_MANY_REQUESTS, "rate_limited"),
            AppError::Unavailable => (StatusCode::SERVICE_UNAVAILABLE, "unavailable"),
            AppError::UploadsDisabled => (StatusCode::SERVICE_UNAVAILABLE, "uploads_disabled"),
        };
        Self {
            status,
            code,
            retry_after: match error {
                AppError::RateLimited(seconds) => Some(seconds),
                _ => None,
            },
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut response = with_payload(self.status, Payload::Error(self.code));
        if let Some(seconds) = self.retry_after {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(seconds));
        }
        response
    }
}

fn with_payload(status: StatusCode, payload: Payload) -> Response {
    let mut response = status.into_response();
    response.extensions_mut().insert(payload);
    response
}

/// Called once by the outermost middleware.
pub fn render(response: Response, request_id: &str) -> Response {
    let payload = match response.extensions().get::<Payload>().cloned() {
        Some(Payload::Data(data)) => json!({ "data": data, "request_id": request_id }),
        Some(Payload::Error(code)) => json!({
            "error": { "code": code, "message": message(code) },
            "request_id": request_id
        }),
        None => return response,
    };
    let (mut parts, _) = response.into_parts();
    let (json_parts, body) = Json(payload).into_response().into_parts();
    for name in [header::CONTENT_TYPE, header::CONTENT_LENGTH] {
        parts.headers.remove(&name);
        if let Some(value) = json_parts.headers.get(&name) {
            parts.headers.insert(name, value.clone());
        }
    }
    Response::from_parts(parts, body)
}

/// Developer-facing text; the frontend translates by code.
fn message(code: &str) -> &'static str {
    match code {
        "invalid_json" => "The request body is not valid for this endpoint",
        "too_large" => "The request or file is too large",
        "unsupported_type" => "The media type or file extension is not supported",
        "unauthenticated" => "A valid session or credential is required",
        "forbidden_origin" => "The request did not come from this site",
        "invalid_csrf" => "The CSRF token is missing or invalid",
        "administrator_required" => "This action requires an administrator",
        "login_failed" => "The login was refused",
        "invalid_invite" => "The upload invite is not valid",
        "challenge_failed" => "The challenge was not passed",
        "password_required" => "This link needs a password",
        "wrong_password" => "The password is not correct",
        "session_ended" => "The viewing session has ended",
        "link_closed" => "The link was used up or has ended",
        "link_already_viewed" => "Burning cannot be enabled after the first view",
        "too_many_links" => "The media has too many links",
        "range_not_satisfiable" => "The requested range is not available",
        "not_found" => "The resource is not available",
        "method_not_allowed" => "The method is not supported here",
        "stale_version" => "The resource was changed; reload and try again",
        "rate_limited" => "Too many requests",
        "timeout" => "The request timed out",
        "uploads_disabled" => "Uploads are currently not available",
        "unavailable" => "The service is temporarily unavailable",
        "internal" => "An internal error occurred",
        _ => "The request cannot be processed",
    }
}
