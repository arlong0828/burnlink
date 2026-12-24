//! Request authentication shared by all browser endpoints.

use crate::{AppState, response::ApiError};
use axum::{
    Json,
    extract::{ConnectInfo, FromRequest, FromRequestParts, Request, rejection::JsonRejection},
    http::{HeaderMap, StatusCode, header, request::Parts},
};
use securelink_application::Anonymous;
use std::{
    net::{IpAddr, SocketAddr},
    sync::Arc,
};

// __Host- forbids a Domain attribute and requires Secure and Path=/.
pub const ANONYMOUS_COOKIE: &str = "__Host-sl_session";
pub const MANAGEMENT_COOKIE: &str = "__Host-sl_manage";

pub fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find_map(|(key, value)| (key == name).then_some(value))
}

pub fn set_cookie(name: &str, value: &str, max_age_seconds: u32) -> String {
    format!("{name}={value}; Path=/; Max-Age={max_age_seconds}; Secure; HttpOnly; SameSite=Strict")
}

/// The forwarded address counts only when the direct peer is a configured proxy.
/// That proxy overwrites the header, so it holds exactly one address.
pub struct ClientAddress(pub IpAddr);

impl FromRequestParts<Arc<AppState>> for ClientAddress {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, ApiError> {
        let ConnectInfo(peer) = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .ok_or_else(|| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal"))?;
        let peer = peer.ip().to_canonical();
        if !state.trusted_proxies.iter().any(|net| net.contains(&peer)) {
            return Ok(Self(peer));
        }
        parts
            .headers
            .get("x-forwarded-for")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.trim().parse().ok())
            .map(Self)
            .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "invalid_proxy"))
    }
}

/// Rejects cross-site state changes. SameSite cookies are only a second line of defence.
pub struct SameOrigin;

pub fn same_origin(headers: &HeaderMap, expected: &str) -> bool {
    let text = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    // Sec-Fetch-Site is absent in old browsers; when present it must agree.
    text("origin") == Some(expected)
        && text("sec-fetch-site").is_none_or(|site| site == "same-origin")
}

impl FromRequestParts<Arc<AppState>> for SameOrigin {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, ApiError> {
        if same_origin(&parts.headers, &state.public_origin) {
            Ok(Self)
        } else {
            Err(ApiError::new(StatusCode::FORBIDDEN, "forbidden_origin"))
        }
    }
}

/// Read access with the anonymous session cookie.
pub struct Visitor(pub Anonymous);

impl FromRequestParts<Arc<AppState>> for Visitor {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, ApiError> {
        let token = cookie(&parts.headers, ANONYMOUS_COOKIE).unwrap_or_default();
        Ok(Self(state.application.anonymous_session(token).await?))
    }
}

/// State changes additionally need the same origin and the session's CSRF token.
pub struct Actor(pub Anonymous);

impl FromRequestParts<Arc<AppState>> for Actor {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, ApiError> {
        SameOrigin::from_request_parts(parts, state).await?;
        let Visitor(anonymous) = Visitor::from_request_parts(parts, state).await?;
        let token = cookie(&parts.headers, ANONYMOUS_COOKIE).unwrap_or_default();
        let presented = parts
            .headers
            .get("x-csrf-token")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        if state.application.csrf_matches(token, presented) {
            Ok(Self(anonymous))
        } else {
            Err(ApiError::new(StatusCode::FORBIDDEN, "invalid_csrf"))
        }
    }
}

/// JSON body whose failures use the common error format.
pub struct Body<T>(pub T);

impl<S, T> FromRequest<S> for Body<T>
where
    Json<T>: FromRequest<S, Rejection = JsonRejection>,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Self, ApiError> {
        match Json::<T>::from_request(request, state).await {
            Ok(Json(value)) => Ok(Self(value)),
            Err(rejection) => Err(match rejection.status() {
                StatusCode::PAYLOAD_TOO_LARGE => {
                    ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "too_large")
                }
                StatusCode::UNSUPPORTED_MEDIA_TYPE => {
                    ApiError::new(StatusCode::UNSUPPORTED_MEDIA_TYPE, "invalid_json")
                }
                _ => ApiError::new(StatusCode::BAD_REQUEST, "invalid_json"),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn cookies_are_matched_by_exact_name() {
        let mut headers = HeaderMap::new();
        headers.append(
            header::COOKIE,
            HeaderValue::from_static("a=1; x__Host-sl_session=bad"),
        );
        headers.append(
            header::COOKIE,
            HeaderValue::from_static("__Host-sl_session=good"),
        );
        assert_eq!(cookie(&headers, ANONYMOUS_COOKIE), Some("good"));
        assert_eq!(cookie(&headers, MANAGEMENT_COOKIE), None);
    }
}
