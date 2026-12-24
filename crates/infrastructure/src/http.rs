use crate::DependencyError;
use std::time::Duration;

/// Two providers are compiled in through dependencies, so rustls cannot pick one itself.
pub(crate) fn install_tls_provider() {
    // Fails only when one is already installed, which is fine.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

/// Outbound HTTPS client. Redirects are refused, so a response can never send
/// credentials or signed requests to another host.
pub fn client(timeout: Duration) -> Result<reqwest::Client, DependencyError> {
    install_tls_provider();
    reqwest::Client::builder()
        .timeout(timeout)
        .connect_timeout(Duration::from_secs(3))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| DependencyError("http client"))
}
