//! Administration endpoints. They exist only when configured and only on their own host.

use crate::{
    AppState,
    browser::{Body, ClientAddress, cookie, same_origin, set_cookie},
    middleware::RequestId,
    response::{ApiError, Data},
    routes::{Envelope, ErrorBody},
};
use axum::{
    Extension, Router,
    extract::{
        FromRequestParts, Path, Query, Request, State,
        rejection::{PathRejection, QueryRejection},
    },
    http::{HeaderMap, StatusCode, Uri, header, request::Parts},
    middleware::{Next, from_fn_with_state},
    response::{IntoResponse, Response},
    routing::{get, patch, post},
};
use securelink_application::{
    Admin, AdminIdentity, AppError, HoldRequest, HoldView, MediaItem, MediaReview, Page,
    ReportItem, ReportResolution, SecurityEvent,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

const ADMIN_COOKIE: &str = "__Host-sl_admin";
const LOGIN_COOKIE: &str = "__Host-sl_admin_login";

pub struct AdminSite {
    service: Admin,
    origin: String,
    host: String,
}

impl AdminSite {
    pub fn new(service: Admin, origin: String) -> Option<Self> {
        let host = origin.parse::<Uri>().ok()?.host()?.to_owned();
        Some(Self {
            service,
            origin,
            host,
        })
    }
}

type AppStateRef = State<Arc<AppState>>;

pub fn router(state: &Arc<AppState>) -> Router<Arc<AppState>> {
    Router::new()
        .route("/auth/login", post(start_login))
        .route("/auth/callback", get(finish_login))
        .route("/auth/logout", post(logout))
        .route("/auth/session", get(session))
        .route("/media", get(list_media))
        .route("/media/{id}/preview", get(preview))
        .route("/media/{id}/review", post(review))
        .route("/media/{id}/takedown", post(take_down))
        .route("/media/{id}/legal-holds", post(create_hold))
        .route("/reports", get(list_reports))
        .route("/reports/{id}", patch(resolve_report))
        .route("/legal-holds", get(list_holds))
        .route("/legal-holds/{id}/release", post(release_hold))
        .route("/security-events", get(security_events))
        .route_layer(from_fn_with_state(state.clone(), only_on_admin_host))
}

/// Indistinguishable from a missing route when disabled or asked for on another host.
async fn only_on_admin_host(State(state): AppStateRef, request: Request, next: Next) -> Response {
    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<Uri>().ok())
        .and_then(|value| value.host().map(str::to_owned));
    match &state.admin {
        Some(site) if host.is_some_and(|host| host.eq_ignore_ascii_case(&site.host)) => {
            next.run(request).await
        }
        _ => ApiError::from(AppError::NotFound).into_response(),
    }
}

fn site(state: &AppState) -> Result<&AdminSite, ApiError> {
    state.admin.as_ref().ok_or(AppError::NotFound.into())
}

/// A signed-in administrator or reviewer; account and role are checked for every request.
pub struct Operator(AdminIdentity);

impl FromRequestParts<Arc<AppState>> for Operator {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, ApiError> {
        let token = cookie(&parts.headers, ADMIN_COOKIE).unwrap_or_default();
        Ok(Self(site(state)?.service.identity(token).await?))
    }
}

/// Changes additionally need the admin origin and the session's CSRF token.
pub struct OperatorAction(AdminIdentity);

impl FromRequestParts<Arc<AppState>> for OperatorAction {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, ApiError> {
        let site = site(state)?;
        if !same_origin(&parts.headers, &site.origin) {
            return Err(ApiError::new(StatusCode::FORBIDDEN, "forbidden_origin"));
        }
        let Operator(identity) = Operator::from_request_parts(parts, state).await?;
        let token = cookie(&parts.headers, ADMIN_COOKIE).unwrap_or_default();
        let presented = parts
            .headers
            .get("x-csrf-token")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        if !site.service.csrf_matches(token, presented) {
            return Err(ApiError::new(StatusCode::FORBIDDEN, "invalid_csrf"));
        }
        Ok(Self(identity))
    }
}

fn id(path: Result<Path<Uuid>, PathRejection>) -> Result<Uuid, ApiError> {
    path.map(|Path(id)| id)
        .map_err(|_| AppError::NotFound.into())
}

fn query<T>(query: Result<Query<T>, QueryRejection>) -> Result<T, ApiError> {
    query
        .map(|Query(query)| query)
        .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "invalid_query"))
}

fn version(headers: &HeaderMap) -> Result<u64, ApiError> {
    headers
        .get(header::IF_MATCH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim_matches('"').parse().ok())
        .ok_or_else(|| ApiError::new(StatusCode::PRECONDITION_REQUIRED, "version_required"))
}

#[derive(Serialize, ToSchema)]
pub struct LoginResponse {
    authorization_url: String,
}

#[utoipa::path(post, path = "/api/v1/admin/auth/login", tag = "admin", responses(
    (status = 200, body = Envelope<LoginResponse>), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody), (status = 503, body = ErrorBody)))]
pub async fn start_login(
    State(state): AppStateRef,
    ClientAddress(address): ClientAddress,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let site = site(&state)?;
    if !same_origin(&headers, &site.origin) {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "forbidden_origin"));
    }
    let (browser, authorization_url) = site.service.start_login(&state.client(address).1).await?;
    // Lax, because the provider's redirect back is a cross-site navigation.
    let cookie = set_cookie(LOGIN_COOKIE, &browser, 300).replace("SameSite=Strict", "SameSite=Lax");
    Ok((
        [(header::SET_COOKIE, cookie)],
        Data(StatusCode::OK, LoginResponse { authorization_url }),
    )
        .into_response())
}

#[derive(Deserialize, IntoParams)]
pub struct CallbackQuery {
    #[serde(default)]
    state: String,
    /// Missing when the provider refused the login.
    #[serde(default)]
    code: String,
}

/// Always answers with a redirect to the admin page, because a person is looking at it.
#[utoipa::path(get, path = "/api/v1/admin/auth/callback", tag = "admin", params(CallbackQuery),
    responses((status = 303, description = "To the admin page, with a session cookie on success"), (status = 404, body = ErrorBody)))]
pub async fn finish_login(
    State(state): AppStateRef,
    ClientAddress(address): ClientAddress,
    Extension(RequestId(request_id)): Extension<RequestId>,
    headers: HeaderMap,
    callback: Result<Query<CallbackQuery>, QueryRejection>,
) -> Result<Response, ApiError> {
    let site = site(&state)?;
    let callback = query(callback)?;
    let browser = cookie(&headers, LOGIN_COOKIE).unwrap_or_default();
    let client = state.client(address).1;
    let result = site
        .service
        .finish_login(
            &client,
            browser,
            &callback.state,
            &callback.code,
            &request_id,
        )
        .await;
    let expired = set_cookie(LOGIN_COOKIE, "", 0);
    let (target, cookies) = match result {
        Ok(session) => {
            let session = set_cookie(ADMIN_COOKIE, &session.token, site.service.session_seconds);
            ("/", vec![expired, session])
        }
        Err(AppError::Forbidden(_)) => ("/?login=refused", vec![expired]),
        Err(_) => ("/?login=unavailable", vec![expired]),
    };
    let mut response = (StatusCode::SEE_OTHER, [(header::LOCATION, target)]).into_response();
    for cookie in cookies {
        let value = cookie
            .parse()
            .map_err(|_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal"))?;
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    Ok(response)
}

#[utoipa::path(post, path = "/api/v1/admin/auth/logout", tag = "admin",
    params(("X-CSRF-Token" = String, Header)), responses((status = 204), (status = 401, body = ErrorBody)))]
pub async fn logout(
    State(state): AppStateRef,
    _: OperatorAction,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let token = cookie(&headers, ADMIN_COOKIE).unwrap_or_default();
    site(&state)?.service.end_session(token).await?;
    Ok((
        StatusCode::NO_CONTENT,
        [(header::SET_COOKIE, set_cookie(ADMIN_COOKIE, "", 0))],
    )
        .into_response())
}

#[derive(Serialize, ToSchema)]
pub struct AdminSessionResponse {
    /// reviewer or administrator
    role: &'static str,
    csrf_token: String,
}

#[utoipa::path(get, path = "/api/v1/admin/auth/session", tag = "admin", responses(
    (status = 200, body = Envelope<AdminSessionResponse>), (status = 401, body = ErrorBody), (status = 404, body = ErrorBody)))]
pub async fn session(
    State(state): AppStateRef,
    Operator(identity): Operator,
    headers: HeaderMap,
) -> Result<Data<AdminSessionResponse>, ApiError> {
    let token = cookie(&headers, ADMIN_COOKIE).unwrap_or_default();
    Ok(Data(
        StatusCode::OK,
        AdminSessionResponse {
            role: identity.role(),
            csrf_token: site(&state)?.service.csrf_token(token),
        },
    ))
}

fn default_limit() -> u32 {
    50
}

#[derive(Clone, Copy, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MediaStatus {
    Pending,
    Processing,
    Review,
    Ready,
    Rejected,
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
pub struct MediaQuery {
    #[param(inline)]
    status: Option<MediaStatus>,
    media_id: Option<Uuid>,
    cursor: Option<u64>,
    /// At most 100.
    #[serde(default = "default_limit")]
    limit: u32,
}

#[utoipa::path(get, path = "/api/v1/admin/media", tag = "admin", params(MediaQuery),
    responses((status = 200, body = Envelope<Page<MediaItem>>), (status = 401, body = ErrorBody)))]
pub async fn list_media(
    State(state): AppStateRef,
    Operator(identity): Operator,
    parameters: Result<Query<MediaQuery>, QueryRejection>,
) -> Result<Data<Page<MediaItem>>, ApiError> {
    let parameters = query(parameters)?;
    let status = parameters.status.map(|status| match status {
        MediaStatus::Pending => "pending",
        MediaStatus::Processing => "processing",
        MediaStatus::Review => "review",
        MediaStatus::Ready => "ready",
        MediaStatus::Rejected => "rejected",
    });
    let page = site(&state)?
        .service
        .list_media(
            identity,
            status,
            parameters.media_id,
            parameters.cursor,
            parameters.limit,
        )
        .await?;
    Ok(Data(StatusCode::OK, page))
}

/// The re-encoded thumbnail of scanned media. Every call is audited.
#[utoipa::path(get, path = "/api/v1/admin/media/{id}/preview", tag = "admin", params(("id" = Uuid, Path)),
    responses((status = 200, description = "Image", content_type = "image/*"), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody)))]
pub async fn preview(
    State(state): AppStateRef,
    Operator(identity): Operator,
    Extension(RequestId(request_id)): Extension<RequestId>,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<Response, ApiError> {
    let (mime, bytes) = site(&state)?
        .service
        .preview(identity, id(path)?, &request_id)
        .await?;
    Ok(([(header::CONTENT_TYPE, mime)], bytes).into_response())
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReviewDecision {
    Approve,
    Reject,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewRequest {
    decision: ReviewDecision,
    #[schema(max_length = 500)]
    reason: String,
}

#[derive(Serialize, ToSchema)]
pub struct Done {
    done: bool,
}
const DONE: Data<Done> = Data(StatusCode::OK, Done { done: true });

#[utoipa::path(post, path = "/api/v1/admin/media/{id}/review", tag = "admin", request_body = ReviewRequest,
    params(("id" = Uuid, Path), ("If-Match" = String, Header), ("X-CSRF-Token" = String, Header)),
    responses((status = 200, body = Envelope<Done>), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody),
    (status = 409, body = ErrorBody), (status = 412, body = ErrorBody)))]
pub async fn review(
    State(state): AppStateRef,
    OperatorAction(identity): OperatorAction,
    Extension(RequestId(request_id)): Extension<RequestId>,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
    Body(request): Body<ReviewRequest>,
) -> Result<Data<Done>, ApiError> {
    let review = MediaReview {
        approve: matches!(request.decision, ReviewDecision::Approve),
        reason: &request.reason,
        expected_version: version(&headers)?,
    };
    site(&state)?
        .service
        .review_media(identity, id(path)?, &review, &request_id)
        .await?;
    Ok(DONE)
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ReasonRequest {
    #[schema(max_length = 500)]
    reason: String,
}

#[utoipa::path(post, path = "/api/v1/admin/media/{id}/takedown", tag = "admin", request_body = ReasonRequest,
    params(("id" = Uuid, Path), ("X-CSRF-Token" = String, Header)),
    responses((status = 202, body = Envelope<Done>), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody), (status = 409, body = ErrorBody)))]
pub async fn take_down(
    State(state): AppStateRef,
    OperatorAction(identity): OperatorAction,
    Extension(RequestId(request_id)): Extension<RequestId>,
    path: Result<Path<Uuid>, PathRejection>,
    Body(request): Body<ReasonRequest>,
) -> Result<Data<Done>, ApiError> {
    site(&state)?
        .service
        .take_down(identity, id(path)?, &request.reason, &request_id)
        .await?;
    Ok(Data(StatusCode::ACCEPTED, Done { done: true }))
}

#[derive(Clone, Copy, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReportStatus {
    New,
    Triaged,
    Actioned,
    Dismissed,
}

impl ReportStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::Triaged => "triaged",
            Self::Actioned => "actioned",
            Self::Dismissed => "dismissed",
        }
    }
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
pub struct ReportQuery {
    #[param(inline)]
    status: Option<ReportStatus>,
    cursor: Option<u64>,
    /// At most 100.
    #[serde(default = "default_limit")]
    limit: u32,
}

#[utoipa::path(get, path = "/api/v1/admin/reports", tag = "admin", params(ReportQuery),
    responses((status = 200, body = Envelope<Page<ReportItem>>), (status = 401, body = ErrorBody)))]
pub async fn list_reports(
    State(state): AppStateRef,
    Operator(identity): Operator,
    parameters: Result<Query<ReportQuery>, QueryRejection>,
) -> Result<Data<Page<ReportItem>>, ApiError> {
    let parameters = query(parameters)?;
    let status = parameters.status.map(ReportStatus::as_str);
    let page = site(&state)?
        .service
        .list_reports(identity, status, parameters.cursor, parameters.limit)
        .await?;
    Ok(Data(StatusCode::OK, page))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ResolveRequest {
    /// new → triaged → actioned or dismissed
    status: ReportStatus,
    #[schema(max_length = 500)]
    reason: String,
}

#[utoipa::path(patch, path = "/api/v1/admin/reports/{id}", tag = "admin", request_body = ResolveRequest,
    params(("id" = Uuid, Path), ("If-Match" = String, Header), ("X-CSRF-Token" = String, Header)),
    responses((status = 200, body = Envelope<Done>), (status = 404, body = ErrorBody), (status = 409, body = ErrorBody), (status = 412, body = ErrorBody)))]
pub async fn resolve_report(
    State(state): AppStateRef,
    OperatorAction(identity): OperatorAction,
    Extension(RequestId(request_id)): Extension<RequestId>,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
    Body(request): Body<ResolveRequest>,
) -> Result<Data<Done>, ApiError> {
    let resolution = ReportResolution {
        status: request.status.as_str(),
        reason: &request.reason,
        expected_version: version(&headers)?,
    };
    site(&state)?
        .service
        .resolve_report(identity, id(path)?, &resolution, &request_id)
        .await?;
    Ok(DONE)
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateHoldRequest {
    /// Unique per media, which makes a repeated request harmless.
    #[schema(max_length = 128)]
    case_id: String,
    #[schema(max_length = 255)]
    authority_reference: String,
    #[schema(max_length = 500)]
    legal_basis: String,
    #[schema(max_length = 500)]
    scope: String,
    #[schema(max_length = 500)]
    reason: String,
    review_in_days: u32,
    retain_days: u32,
}

#[derive(Serialize, ToSchema)]
pub struct HoldResponse {
    hold_id: Uuid,
}

/// Ends public access permanently and keeps the stored objects.
#[utoipa::path(post, path = "/api/v1/admin/media/{id}/legal-holds", tag = "admin", request_body = CreateHoldRequest,
    params(("id" = Uuid, Path), ("X-CSRF-Token" = String, Header)),
    responses((status = 201, body = Envelope<HoldResponse>), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody),
    (status = 409, description = "The case exists already, or deletion has started", body = ErrorBody)))]
pub async fn create_hold(
    State(state): AppStateRef,
    OperatorAction(identity): OperatorAction,
    Extension(RequestId(request_id)): Extension<RequestId>,
    path: Result<Path<Uuid>, PathRejection>,
    Body(request): Body<CreateHoldRequest>,
) -> Result<Data<HoldResponse>, ApiError> {
    let hold = HoldRequest {
        case_id: &request.case_id,
        authority_reference: &request.authority_reference,
        legal_basis: &request.legal_basis,
        scope: &request.scope,
        reason: &request.reason,
        review_in_days: request.review_in_days,
        retain_days: request.retain_days,
    };
    let hold_id = site(&state)?
        .service
        .create_hold(identity, id(path)?, &hold, &request_id)
        .await?;
    Ok(Data(StatusCode::CREATED, HoldResponse { hold_id }))
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
pub struct PageQuery {
    cursor: Option<u64>,
    /// At most 100.
    #[serde(default = "default_limit")]
    limit: u32,
}

#[utoipa::path(get, path = "/api/v1/admin/legal-holds", tag = "admin", params(PageQuery),
    responses((status = 200, body = Envelope<Page<HoldView>>), (status = 403, body = ErrorBody)))]
pub async fn list_holds(
    State(state): AppStateRef,
    Operator(identity): Operator,
    parameters: Result<Query<PageQuery>, QueryRejection>,
) -> Result<Data<Page<HoldView>>, ApiError> {
    let parameters = query(parameters)?;
    let page = site(&state)?
        .service
        .list_holds(identity, parameters.cursor, parameters.limit)
        .await?;
    Ok(Data(StatusCode::OK, page))
}

/// Lets the pending deletion continue. Public access does not return.
#[utoipa::path(post, path = "/api/v1/admin/legal-holds/{id}/release", tag = "admin", request_body = ReasonRequest,
    params(("id" = Uuid, Path), ("If-Match" = String, Header), ("X-CSRF-Token" = String, Header)),
    responses((status = 200, body = Envelope<Done>), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody), (status = 409, body = ErrorBody), (status = 412, body = ErrorBody)))]
pub async fn release_hold(
    State(state): AppStateRef,
    OperatorAction(identity): OperatorAction,
    Extension(RequestId(request_id)): Extension<RequestId>,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
    Body(request): Body<ReasonRequest>,
) -> Result<Data<Done>, ApiError> {
    site(&state)?
        .service
        .release_hold(
            identity,
            id(path)?,
            version(&headers)?,
            &request.reason,
            &request_id,
        )
        .await?;
    Ok(DONE)
}

#[utoipa::path(get, path = "/api/v1/admin/security-events", tag = "admin", params(PageQuery),
    responses((status = 200, body = Envelope<Page<SecurityEvent>>), (status = 403, body = ErrorBody)))]
pub async fn security_events(
    State(state): AppStateRef,
    Operator(identity): Operator,
    parameters: Result<Query<PageQuery>, QueryRejection>,
) -> Result<Data<Page<SecurityEvent>>, ApiError> {
    let parameters = query(parameters)?;
    let page = site(&state)?
        .service
        .list_security_events(identity, parameters.cursor, parameters.limit)
        .await?;
    Ok(Data(StatusCode::OK, page))
}
