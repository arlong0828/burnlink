//! OpenID Connect authorization code flow with PKCE for administrators.
//!
//! Provider metadata and keys are fetched for every login. Logins are rare and rate limited,
//! and a rotated or withdrawn key takes effect at once.

use crate::{DependencyError, http};
use jsonwebtoken::{
    Algorithm, DecodingKey, Validation, decode, decode_header,
    jwk::{JwkSet, PublicKeyUse},
};
use reqwest::Url;
use serde::{
    Deserialize,
    de::{DeserializeOwned, IgnoredAny},
};
use std::time::Duration;

/// Tolerated clock difference to the provider.
const LEEWAY_SECONDS: u64 = 60;
/// The person must have authenticated for this login, not hours ago.
const MAX_AUTHENTICATION_AGE_SECONDS: u64 = 300;
const ALGORITHMS: [Algorithm; 3] = [Algorithm::RS256, Algorithm::PS256, Algorithm::ES256];

/// The ID token claim that proves a second factor. Providers differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MfaClaim {
    Amr,
    Acr,
}

pub struct OidcConfig {
    pub issuer: String,
    pub client_id: String,
    pub client_secret: String,
    pub redirect_uri: String,
    pub mfa_claim: MfaClaim,
    /// Any one of these values is sufficient.
    pub mfa_values: Vec<String>,
    /// Development and tests only.
    pub allow_loopback_http: bool,
}

pub struct OidcClient {
    http: reqwest::Client,
    config: OidcConfig,
}

/// Values that bind one login attempt to one browser.
pub struct LoginBinding<'a> {
    pub state: &'a str,
    pub nonce: &'a str,
    pub code_verifier: &'a str,
    pub code_challenge: &'a str,
}

#[derive(Debug, PartialEq, Eq)]
pub struct VerifiedIdentity {
    pub issuer: String,
    pub subject: String,
}

/// Safe to log; contains nothing from the token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OidcError {
    Unavailable,
    InvalidMetadata,
    CodeRejected,
    InvalidToken,
    NonceMismatch,
    StaleAuthentication,
    MfaMissing,
}

impl OidcError {
    pub fn code(self) -> &'static str {
        match self {
            Self::Unavailable => "provider_unavailable",
            Self::InvalidMetadata => "invalid_metadata",
            Self::CodeRejected => "code_rejected",
            Self::InvalidToken => "invalid_token",
            Self::NonceMismatch => "nonce_mismatch",
            Self::StaleAuthentication => "stale_authentication",
            Self::MfaMissing => "mfa_missing",
        }
    }
}

#[derive(Deserialize)]
struct Metadata {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    jwks_uri: String,
    #[serde(default)]
    token_endpoint_auth_methods_supported: Vec<String>,
}

#[derive(Deserialize)]
struct TokenResponse {
    id_token: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Audience {
    Many(Vec<String>),
    // The value was already compared by the JWT validation.
    One(IgnoredAny),
}

#[derive(Deserialize)]
struct Claims {
    sub: String,
    aud: Audience,
    iat: u64,
    azp: Option<String>,
    nonce: Option<String>,
    auth_time: Option<u64>,
    #[serde(default)]
    amr: Vec<String>,
    acr: Option<String>,
}

fn is_loopback_http(url: &Url) -> bool {
    url.scheme() == "http" && matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
}

impl OidcClient {
    pub fn new(config: OidcConfig) -> Result<Self, DependencyError> {
        let client = Self {
            http: http::client(Duration::from_secs(5))?,
            config,
        };
        if client.endpoint(&client.config.issuer).is_err() || client.config.mfa_values.is_empty() {
            return Err(DependencyError("oidc"));
        }
        Ok(client)
    }

    fn endpoint(&self, url: &str) -> Result<Url, OidcError> {
        let url = Url::parse(url).map_err(|_| OidcError::InvalidMetadata)?;
        let trusted =
            url.scheme() == "https" || (self.config.allow_loopback_http && is_loopback_http(&url));
        trusted.then_some(url).ok_or(OidcError::InvalidMetadata)
    }

    async fn get<T: DeserializeOwned>(&self, url: Url) -> Result<T, OidcError> {
        self.http
            .get(url)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|_| OidcError::Unavailable)?
            .json()
            .await
            .map_err(|_| OidcError::InvalidMetadata)
    }

    async fn metadata(&self) -> Result<Metadata, OidcError> {
        let issuer = self.config.issuer.trim_end_matches('/');
        let url = self.endpoint(&format!("{issuer}/.well-known/openid-configuration"))?;
        let metadata: Metadata = self.get(url).await?;
        // Prevents mix-up with another provider behind the same discovery host.
        if metadata.issuer != self.config.issuer {
            return Err(OidcError::InvalidMetadata);
        }
        Ok(metadata)
    }

    pub async fn authorization_url(&self, binding: &LoginBinding<'_>) -> Result<String, OidcError> {
        let metadata = self.metadata().await?;
        let mut url = self.endpoint(&metadata.authorization_endpoint)?;
        url.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", &self.config.client_id)
            .append_pair("redirect_uri", &self.config.redirect_uri)
            .append_pair("scope", "openid")
            .append_pair("state", binding.state)
            .append_pair("nonce", binding.nonce)
            .append_pair("code_challenge", binding.code_challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("max_age", &MAX_AUTHENTICATION_AGE_SECONDS.to_string());
        if self.config.mfa_claim == MfaClaim::Acr {
            url.query_pairs_mut()
                .append_pair("acr_values", &self.config.mfa_values.join(" "));
        }
        Ok(url.into())
    }

    /// Exchanges the code and validates the ID token completely.
    pub async fn verify_code(
        &self,
        code: &str,
        binding: &LoginBinding<'_>,
        now: u64,
    ) -> Result<VerifiedIdentity, OidcError> {
        let metadata = self.metadata().await?;
        let mut form = vec![
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", &self.config.redirect_uri),
            ("code_verifier", binding.code_verifier),
        ];
        let methods = &metadata.token_endpoint_auth_methods_supported;
        let supports = |name: &str| methods.iter().any(|method| method == name);
        let mut request = self.http.post(self.endpoint(&metadata.token_endpoint)?);
        // The specification's default is HTTP Basic when nothing is announced.
        if !supports("client_secret_basic") && supports("client_secret_post") {
            form.push(("client_id", &self.config.client_id));
            form.push(("client_secret", &self.config.client_secret));
        } else {
            let encode = |value: &str| {
                let mut buffer = Url::parse("https://unused.invalid").ok()?;
                buffer.query_pairs_mut().append_key_only(value);
                buffer.query().map(str::to_owned)
            };
            let user = encode(&self.config.client_id).ok_or(OidcError::InvalidMetadata)?;
            request = request.basic_auth(user, encode(&self.config.client_secret));
        }
        let response = request
            .form(&form)
            .send()
            .await
            .map_err(|_| OidcError::Unavailable)?;
        if response.status().is_server_error() {
            return Err(OidcError::Unavailable);
        }
        let token: TokenResponse = response
            .error_for_status()
            .map_err(|_| OidcError::CodeRejected)?
            .json()
            .await
            .map_err(|_| OidcError::CodeRejected)?;
        let keys: JwkSet = self.get(self.endpoint(&metadata.jwks_uri)?).await?;
        self.validate(&token.id_token, &keys, binding.nonce, now)
    }

    fn validate(
        &self,
        token: &str,
        keys: &JwkSet,
        nonce: &str,
        now: u64,
    ) -> Result<VerifiedIdentity, OidcError> {
        let header = decode_header(token).map_err(|_| OidcError::InvalidToken)?;
        // The token chooses among asymmetric algorithms only; "none" and HMAC never match.
        if !ALGORITHMS.contains(&header.alg) {
            return Err(OidcError::InvalidToken);
        }
        let key = match (&header.kid, keys.keys.as_slice()) {
            (Some(kid), _) => keys.find(kid),
            (None, [only]) => Some(only),
            (None, _) => None,
        }
        .filter(|key| {
            !matches!(
                key.common.public_key_use,
                Some(PublicKeyUse::Encryption | PublicKeyUse::Other(_))
            )
        })
        .ok_or(OidcError::InvalidToken)?;
        let key = DecodingKey::from_jwk(key).map_err(|_| OidcError::InvalidToken)?;

        let mut validation = Validation::new(header.alg);
        validation.leeway = LEEWAY_SECONDS;
        validation.validate_nbf = true;
        validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
        validation.set_issuer(&[&self.config.issuer]);
        validation.set_audience(&[&self.config.client_id]);
        let claims = decode::<Claims>(token, &key, &validation)
            .map_err(|_| OidcError::InvalidToken)?
            .claims;

        let shared = matches!(&claims.aud, Audience::Many(all) if all.len() > 1);
        let for_us = match &claims.azp {
            Some(party) => *party == self.config.client_id,
            None => !shared,
        };
        if !for_us
            || claims.sub.is_empty()
            || claims.sub.len() > 255
            || !claims.sub.is_ascii()
            || claims.iat > now + LEEWAY_SECONDS
        {
            return Err(OidcError::InvalidToken);
        }
        if claims.nonce.as_deref() != Some(nonce) {
            return Err(OidcError::NonceMismatch);
        }
        // Requested with max_age, which obliges the provider to report the time.
        if claims.auth_time.is_none_or(|time| {
            time > now + LEEWAY_SECONDS
                || time + MAX_AUTHENTICATION_AGE_SECONDS + LEEWAY_SECONDS < now
        }) {
            return Err(OidcError::StaleAuthentication);
        }
        let accepted = |value: &String| self.config.mfa_values.contains(value);
        let second_factor = match self.config.mfa_claim {
            MfaClaim::Amr => claims.amr.iter().any(accepted),
            MfaClaim::Acr => claims.acr.as_ref().is_some_and(accepted),
        };
        if !second_factor {
            return Err(OidcError::MfaMissing);
        }
        Ok(VerifiedIdentity {
            issuer: self.config.issuer.clone(),
            subject: claims.sub,
        })
    }
}
