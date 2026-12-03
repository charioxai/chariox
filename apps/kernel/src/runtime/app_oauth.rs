//! Generic kernel OAuth 2.0 PKCE (RFC 7636 / RFC 8252) and token-refresh service
//! for Vault-backed App accounts.
//!
//! Protocol-agnostic: contains zero mail-specific (IMAP/SMTP/MIME) logic. Any
//! App declaring Vault-backed OAuth2 accounts may reuse this module for:
//! - RFC 8252 ephemeral loopback authorization capture (`127.0.0.1` / `localhost`)
//!   with mandatory PKCE (`S256`) and CSRF `state` verification;
//! - authorization-code exchange and `refresh_token` renewal via kernel-owned
//!   outbound HTTP (Chariox Cloud NEVER hosts an OAuth callback endpoint);
//! - cached short-lived access-token delivery with per-credential single-flight
//!   async locking so concurrent App streams never race token refreshes;
//! - typed error classification (`reauth_required`, `imap_disabled_by_tenant`,
//!   `cert_untrusted`, `vault_locked`) with strict secret redaction.

use base64::Engine as _;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use url::Url;
use zeroize::Zeroizing;

/// Refresh an access token proactively when fewer than 60 seconds remain.
const ACCESS_TOKEN_REFRESH_SKEW_MS: u64 = 60_000;
/// Default token lifetime when a provider omits `expires_in`.
const DEFAULT_TOKEN_TTL_SECS: u64 = 3_600;
/// Default HTTP timeout for token-endpoint exchanges and refreshes.
const TOKEN_HTTP_TIMEOUT: Duration = Duration::from_secs(20);
/// Default wait budget for an interactive loopback callback.
const DEFAULT_CALLBACK_TIMEOUT: Duration = Duration::from_secs(300);
/// Maximum callback HTTP request header buffer read on the loopback listener.
const MAX_CALLBACK_REQUEST_BYTES: usize = 16_384;
/// Standard callback path for RFC 8252 loopback redirects.
pub const DEFAULT_LOOPBACK_CALLBACK_PATH: &str = "/oauth/callback";

/// Environment variable names for provider OAuth client IDs (never hardcoded).
pub const ENV_OAUTH_MICROSOFT_CLIENT_ID: &str = "CHARIOX_OAUTH_MICROSOFT_CLIENT_ID";
pub const ENV_OAUTH_GOOGLE_CLIENT_ID: &str = "CHARIOX_OAUTH_GOOGLE_CLIENT_ID";
pub const ENV_OAUTH_YAHOO_CLIENT_ID: &str = "CHARIOX_OAUTH_YAHOO_CLIENT_ID";
pub const ENV_OAUTH_AOL_CLIENT_ID: &str = "CHARIOX_OAUTH_AOL_CLIENT_ID";

/// Optional client-secret environment variables for providers whose desktop
/// registration issues a client secret alongside PKCE. Loaded lazily into
/// `Zeroizing<String>` and never logged or returned.
pub const ENV_OAUTH_GOOGLE_CLIENT_SECRET: &str = "CHARIOX_OAUTH_GOOGLE_CLIENT_SECRET";
pub const ENV_OAUTH_YAHOO_CLIENT_SECRET: &str = "CHARIOX_OAUTH_YAHOO_CLIENT_SECRET";

/// Typed OAuth error codes surfaced to Apps without leaking raw tokens or
/// provider payloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OAuthErrorCode {
    ReauthRequired,
    ImapDisabledByTenant,
    CertUntrusted,
    VaultLocked,
    ClientNotConfigured,
    RedirectRejected,
    StateMismatch,
    CallbackTimeout,
    AccessDenied,
    NetworkError,
    ProviderError,
}

impl OAuthErrorCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReauthRequired => "reauth_required",
            Self::ImapDisabledByTenant => "imap_disabled_by_tenant",
            Self::CertUntrusted => "cert_untrusted",
            Self::VaultLocked => "vault_locked",
            Self::ClientNotConfigured => "client_not_configured",
            Self::RedirectRejected => "redirect_rejected",
            Self::StateMismatch => "state_mismatch",
            Self::CallbackTimeout => "callback_timeout",
            Self::AccessDenied => "access_denied",
            Self::NetworkError => "network_error",
            Self::ProviderError => "provider_error",
        }
    }
}

/// Sanitized, secret-free OAuth error returned to callers and Apps.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthError {
    pub code: OAuthErrorCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    /// Safe human/operator summary (never raw tokens, secrets, or unredacted bodies).
    pub message: String,
    pub retryable: bool,
}

impl OAuthError {
    pub fn new(
        code: OAuthErrorCode,
        provider_id: Option<&str>,
        message: impl Into<String>,
        retryable: bool,
    ) -> Self {
        Self {
            code,
            provider_id: provider_id.map(ToOwned::to_owned),
            message: message.into(),
            retryable,
        }
    }

    pub fn reauth_required(provider_id: Option<&str>, message: impl Into<String>) -> Self {
        Self::new(OAuthErrorCode::ReauthRequired, provider_id, message, false)
    }

    pub fn imap_disabled_by_tenant(provider_id: Option<&str>, message: impl Into<String>) -> Self {
        Self::new(
            OAuthErrorCode::ImapDisabledByTenant,
            provider_id,
            message,
            false,
        )
    }

    pub fn cert_untrusted(provider_id: Option<&str>, message: impl Into<String>) -> Self {
        Self::new(OAuthErrorCode::CertUntrusted, provider_id, message, false)
    }

    pub fn vault_locked(message: impl Into<String>) -> Self {
        Self::new(OAuthErrorCode::VaultLocked, None, message, true)
    }

    pub fn to_tcp_vault_error(&self) -> (&'static str, String) {
        (self.code.as_str(), self.message.clone())
    }
}

impl fmt::Debug for OAuthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthError")
            .field("code", &self.code)
            .field("provider_id", &self.provider_id)
            .field("message", &self.message)
            .field("retryable", &self.retryable)
            .finish()
    }
}

impl fmt::Display for OAuthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code.as_str(), self.message)
    }
}

impl std::error::Error for OAuthError {}

/// Kernel-owned redirect contract (RFC 8252).
///
/// Chariox Cloud NEVER hosts an OAuth callback endpoint. Every redirect MUST
/// terminate on local loopback (`127.0.0.1` / `localhost`) or a kernel-browser
/// intercepted custom URI scheme.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum OAuthRedirectContract {
    /// Bind `127.0.0.1:0` and send `http://127.0.0.1:<port>/oauth/callback`.
    LoopbackIp {
        #[serde(default = "default_callback_path")]
        path: String,
    },
    /// Bind `127.0.0.1:0` and send `http://localhost:<port>/oauth/callback`
    /// (required for Entra ID Mobile & Desktop public clients).
    LoopbackLocalhost {
        #[serde(default = "default_callback_path")]
        path: String,
    },
    /// Bind `127.0.0.1:<fixed_port>` and send `http://127.0.0.1:<fixed_port>/oauth/callback`.
    FixedLoopback {
        port: u16,
        #[serde(default = "default_callback_path")]
        path: String,
    },
    /// Kernel-browser intercepted custom scheme URI (e.g. `com.chariox.mail://oauth2redirect`).
    CustomScheme { uri: String },
}

fn default_callback_path() -> String {
    DEFAULT_LOOPBACK_CALLBACK_PATH.to_owned()
}

/// Generic OAuth 2.0 provider configuration descriptor.
///
/// Scopes are supplied per flow request by the calling App so this table stays
/// reusable across any App without hardcoding application-specific scopes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthProviderConfig {
    pub provider_id: String,
    pub display_name: String,
    pub auth_endpoint: String,
    pub token_endpoint: String,
    pub client_id_env: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_client_id_env: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret_env: Option<String>,
    pub redirect_contract: OAuthRedirectContract,
    pub pkce_required: bool,
    #[serde(default)]
    pub extra_auth_params: BTreeMap<String, String>,
}

impl OAuthProviderConfig {
    /// Look up a built-in OAuth 2.0 provider descriptor by provider ID.
    pub fn builtin(provider_id: &str) -> Option<Self> {
        match provider_id.trim().to_ascii_lowercase().as_str() {
            "microsoft" | "outlook" | "office365" | "m365" => Some(Self {
                provider_id: "microsoft".into(),
                display_name: "Microsoft".into(),
                auth_endpoint:
                    "https://login.microsoftonline.com/common/oauth2/v2.0/authorize".into(),
                token_endpoint:
                    "https://login.microsoftonline.com/common/oauth2/v2.0/token".into(),
                client_id_env: ENV_OAUTH_MICROSOFT_CLIENT_ID.into(),
                fallback_client_id_env: None,
                client_secret_env: None,
                redirect_contract: OAuthRedirectContract::LoopbackLocalhost {
                    path: DEFAULT_LOOPBACK_CALLBACK_PATH.into(),
                },
                pkce_required: true,
                extra_auth_params: BTreeMap::from([(
                    "prompt".to_owned(),
                    "select_account".to_owned(),
                )]),
            }),
            "google" | "gmail" => Some(Self {
                provider_id: "google".into(),
                display_name: "Google".into(),
                auth_endpoint: "https://accounts.google.com/o/oauth2/v2/auth".into(),
                token_endpoint: "https://oauth2.googleapis.com/token".into(),
                client_id_env: ENV_OAUTH_GOOGLE_CLIENT_ID.into(),
                fallback_client_id_env: None,
                client_secret_env: Some(ENV_OAUTH_GOOGLE_CLIENT_SECRET.into()),
                redirect_contract: OAuthRedirectContract::LoopbackIp {
                    path: DEFAULT_LOOPBACK_CALLBACK_PATH.into(),
                },
                pkce_required: true,
                extra_auth_params: BTreeMap::from([
                    ("access_type".to_owned(), "offline".to_owned()),
                    ("prompt".to_owned(), "consent".to_owned()),
                ]),
            }),
            "yahoo" => Some(Self {
                provider_id: "yahoo".into(),
                display_name: "Yahoo".into(),
                auth_endpoint: "https://api.login.yahoo.com/oauth2/request_auth".into(),
                token_endpoint: "https://api.login.yahoo.com/oauth2/get_token".into(),
                client_id_env: ENV_OAUTH_YAHOO_CLIENT_ID.into(),
                fallback_client_id_env: None,
                client_secret_env: Some(ENV_OAUTH_YAHOO_CLIENT_SECRET.into()),
                redirect_contract: OAuthRedirectContract::FixedLoopback {
                    port: 43188,
                    path: DEFAULT_LOOPBACK_CALLBACK_PATH.into(),
                },
                pkce_required: true,
                extra_auth_params: BTreeMap::new(),
            }),
            "aol" => Some(Self {
                provider_id: "aol".into(),
                display_name: "AOL".into(),
                auth_endpoint: "https://api.login.aol.com/oauth2/request_auth".into(),
                token_endpoint: "https://api.login.aol.com/oauth2/get_token".into(),
                client_id_env: ENV_OAUTH_AOL_CLIENT_ID.into(),
                fallback_client_id_env: Some(ENV_OAUTH_YAHOO_CLIENT_ID.into()),
                client_secret_env: Some(ENV_OAUTH_YAHOO_CLIENT_SECRET.into()),
                redirect_contract: OAuthRedirectContract::FixedLoopback {
                    port: 43188,
                    path: DEFAULT_LOOPBACK_CALLBACK_PATH.into(),
                },
                pkce_required: true,
                extra_auth_params: BTreeMap::new(),
            }),
            _ => None,
        }
    }

    /// Resolves the provider OAuth `client_id` from an explicit override map or
    /// process environment variables. Never uses hardcoded secrets.
    pub fn resolve_client_id(
        &self,
        overrides: Option<&BTreeMap<String, String>>,
    ) -> Result<String, OAuthError> {
        if let Some(map) = overrides {
            if let Some(val) = map.get(&self.client_id_env).filter(|v| !v.trim().is_empty()) {
                return Ok(val.trim().to_owned());
            }
            if let Some(fb) = &self.fallback_client_id_env {
                if let Some(val) = map.get(fb).filter(|v| !v.trim().is_empty()) {
                    return Ok(val.trim().to_owned());
                }
            }
        }
        if let Ok(val) = std::env::var(&self.client_id_env) {
            if !val.trim().is_empty() {
                return Ok(val.trim().to_owned());
            }
        }
        if let Some(fb) = &self.fallback_client_id_env {
            if let Ok(val) = std::env::var(fb) {
                if !val.trim().is_empty() {
                    return Ok(val.trim().to_owned());
                }
            }
        }
        Err(OAuthError::new(
            OAuthErrorCode::ClientNotConfigured,
            Some(&self.provider_id),
            format!(
                "OAuth client ID for `{}` is not configured (set `{}`)",
                self.provider_id, self.client_id_env
            ),
            false,
        ))
    }

    /// Optionally resolves a provider `client_secret` from env into zeroized
    /// memory if configured. Returns `None` for public PKCE clients.
    pub fn resolve_optional_client_secret(
        &self,
        overrides: Option<&BTreeMap<String, String>>,
    ) -> Option<Zeroizing<String>> {
        let env_name = self.client_secret_env.as_deref()?;
        if let Some(map) = overrides {
            if let Some(val) = map.get(env_name).filter(|v| !v.trim().is_empty()) {
                return Some(Zeroizing::new(val.trim().to_owned()));
            }
        }
        std::env::var(env_name)
            .ok()
            .filter(|v| !v.trim().is_empty())
            .map(|v| Zeroizing::new(v.trim().to_owned()))
    }
}

/// Validates that a redirect URI honors the kernel-owned RFC 8252 contract.
/// Rejects any remote HTTP/HTTPS host (including Chariox Cloud URLs).
pub fn validate_kernel_redirect_uri(uri: &str) -> Result<Url, OAuthError> {
    let parsed = Url::parse(uri).map_err(|_| {
        OAuthError::new(
            OAuthErrorCode::RedirectRejected,
            None,
            "Invalid OAuth redirect URI",
            false,
        )
    })?;

    match parsed.scheme() {
        "http" => {
            let Some(host) = parsed.host_str() else {
                return Err(OAuthError::new(
                    OAuthErrorCode::RedirectRejected,
                    None,
                    "Loopback OAuth redirect URI must include a host",
                    false,
                ));
            };
            let is_loopback = host.eq_ignore_ascii_case("localhost")
                || host
                    .trim_matches(|c| c == '[' || c == ']')
                    .parse::<IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback());
            if !is_loopback {
                return Err(OAuthError::new(
                    OAuthErrorCode::RedirectRejected,
                    None,
                    "OAuth HTTP redirect URI must target local loopback (127.0.0.1, ::1, or localhost)",
                    false,
                ));
            }
            if !parsed.username().is_empty() || parsed.password().is_some() {
                return Err(OAuthError::new(
                    OAuthErrorCode::RedirectRejected,
                    None,
                    "OAuth redirect URI must not carry embedded credentials",
                    false,
                ));
            }
            Ok(parsed)
        }
        "https" => Err(OAuthError::new(
            OAuthErrorCode::RedirectRejected,
            None,
            "Remote HTTPS OAuth redirect URIs are forbidden; callbacks must stay kernel-local",
            false,
        )),
        scheme if scheme.contains('.') && scheme.starts_with("com.chariox.") => Ok(parsed),
        _ => Err(OAuthError::new(
            OAuthErrorCode::RedirectRejected,
            None,
            "OAuth redirect URI must be local loopback or a kernel-owned custom scheme",
            false,
        )),
    }
}

/// RFC 7636 PKCE (`S256`) verifier + challenge + CSRF `state`.
pub struct PkcePair {
    code_verifier: Zeroizing<String>,
    pub code_challenge: String,
    pub code_challenge_method: &'static str,
    pub state: String,
}

impl PkcePair {
    /// Generates a cryptographically random 32-byte PKCE verifier (43 chars
    /// base64url no-pad), its `S256` challenge, and a random 24-byte `state`.
    pub fn generate() -> Self {
        let mut verifier_bytes = [0u8; 32];
        let mut state_bytes = [0u8; 24];
        rand::thread_rng().fill_bytes(&mut verifier_bytes);
        rand::thread_rng().fill_bytes(&mut state_bytes);
        let verifier = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(verifier_bytes);
        let state = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(state_bytes);
        Self::from_verifier_and_state(verifier, state)
    }

    pub fn from_verifier_and_state(verifier: String, state: String) -> Self {
        let code_challenge = pkce_s256_challenge(&verifier);
        Self {
            code_verifier: Zeroizing::new(verifier),
            code_challenge,
            code_challenge_method: "S256",
            state,
        }
    }

    pub fn code_verifier(&self) -> &str {
        &self.code_verifier
    }
}

impl fmt::Debug for PkcePair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PkcePair")
            .field("code_verifier", &"[REDACTED]")
            .field("code_challenge", &self.code_challenge)
            .field("code_challenge_method", &self.code_challenge_method)
            .field("state", &"[REDACTED]")
            .finish()
    }
}

/// Computes RFC 7636 `S256`: `BASE64URL-ENCODE(SHA256(ASCII(code_verifier)))`
/// without `=` padding.
pub fn pkce_s256_challenge(code_verifier: &str) -> String {
    let digest = Sha256::digest(code_verifier.as_bytes());
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest)
}

/// Constant-time string comparison for OAuth `state` verification.
fn constant_time_eq(a: &str, b: &str) -> bool {
    let a = a.as_bytes();
    let b = b.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Parameters for building a provider OAuth 2.0 PKCE authorization URL.
#[derive(Debug, Clone)]
pub struct AuthorizationUrlParams<'a> {
    pub provider: &'a OAuthProviderConfig,
    pub client_id: &'a str,
    pub redirect_uri: &'a str,
    pub scopes: &'a [String],
    pub pkce: &'a PkcePair,
    pub login_hint: Option<&'a str>,
}

/// Builds a validated OAuth 2.0 PKCE (`S256`) authorization URL.
pub fn build_authorization_url(params: AuthorizationUrlParams<'_>) -> Result<String, OAuthError> {
    validate_kernel_redirect_uri(params.redirect_uri)?;
    let mut url = Url::parse(&params.provider.auth_endpoint).map_err(|_| {
        OAuthError::new(
            OAuthErrorCode::ProviderError,
            Some(&params.provider.provider_id),
            "Invalid OAuth authorization endpoint URL",
            false,
        )
    })?;
    if url.scheme() != "https" {
        return Err(OAuthError::new(
            OAuthErrorCode::CertUntrusted,
            Some(&params.provider.provider_id),
            "OAuth authorization endpoint must use HTTPS",
            false,
        ));
    }
    let scope_joined = params.scopes.join(" ");
    {
        let mut query = url.query_pairs_mut();
        query.append_pair("response_type", "code");
        query.append_pair("client_id", params.client_id);
        query.append_pair("redirect_uri", params.redirect_uri);
        if !scope_joined.is_empty() {
            query.append_pair("scope", &scope_joined);
        }
        query.append_pair("state", &params.pkce.state);
        query.append_pair("code_challenge", &params.pkce.code_challenge);
        query.append_pair("code_challenge_method", params.pkce.code_challenge_method);
        if let Some(hint) = params.login_hint.filter(|h| !h.trim().is_empty()) {
            query.append_pair("login_hint", hint.trim());
        }
        for (k, v) in &params.provider.extra_auth_params {
            query.append_pair(k, v);
        }
    }
    Ok(url.to_string())
}

/// Result captured by the RFC 8252 local loopback callback listener.
pub struct LoopbackCallbackResult {
    pub code: Zeroizing<String>,
}

impl fmt::Debug for LoopbackCallbackResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoopbackCallbackResult")
            .field("code", &"[REDACTED]")
            .finish()
    }
}

/// Ephemeral (or fixed-port) RFC 8252 local loopback HTTP callback listener.
///
/// Binds strictly to `127.0.0.1` so no external network interface is exposed.
pub struct LoopbackCallbackListener {
    listener: TcpListener,
    redirect_uri: String,
    expected_path: String,
}

impl LoopbackCallbackListener {
    /// Binds `127.0.0.1:<port>` (pass `0` for an OS-assigned ephemeral port)
    /// and constructs the exact kernel-local `redirect_uri`.
    pub async fn bind(contract: &OAuthRedirectContract) -> Result<Self, OAuthError> {
        let (host_label, port, raw_path) = match contract {
            OAuthRedirectContract::LoopbackIp { path } => ("127.0.0.1", 0u16, path.as_str()),
            OAuthRedirectContract::LoopbackLocalhost { path } => ("localhost", 0u16, path.as_str()),
            OAuthRedirectContract::FixedLoopback { port, path } => {
                ("127.0.0.1", *port, path.as_str())
            }
            OAuthRedirectContract::CustomScheme { .. } => {
                return Err(OAuthError::new(
                    OAuthErrorCode::RedirectRejected,
                    None,
                    "Custom-scheme redirect is handled by the kernel browser, not a loopback listener",
                    false,
                ));
            }
        };
        let normalized_path = if raw_path.starts_with('/') {
            raw_path.to_owned()
        } else {
            format!("/{raw_path}")
        };
        let bind_addr: SocketAddr = ([127, 0, 0, 1], port).into();
        let listener = TcpListener::bind(bind_addr).await.map_err(|_| {
            OAuthError::new(
                OAuthErrorCode::NetworkError,
                None,
                "Failed to bind local OAuth loopback callback listener",
                true,
            )
        })?;
        let local_port = listener
            .local_addr()
            .map_err(|_| {
                OAuthError::new(
                    OAuthErrorCode::NetworkError,
                    None,
                    "Failed to determine local OAuth callback port",
                    true,
                )
            })?
            .port();
        let redirect_uri = format!("http://{host_label}:{local_port}{normalized_path}");
        validate_kernel_redirect_uri(&redirect_uri)?;
        Ok(Self {
            listener,
            redirect_uri,
            expected_path: normalized_path,
        })
    }

    pub fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }

    pub fn local_port(&self) -> u16 {
        self.listener.local_addr().map(|a| a.port()).unwrap_or(0)
    }

    /// Waits for a single OAuth redirect callback matching `expected_path` and
    /// `expected_state`, returning the authorization code in zeroized memory.
    pub async fn wait_for_callback(
        self,
        expected_state: &str,
        provider_id: Option<&str>,
        timeout: Option<Duration>,
    ) -> Result<LoopbackCallbackResult, OAuthError> {
        let budget = timeout.unwrap_or(DEFAULT_CALLBACK_TIMEOUT);
        let deadline = tokio::time::Instant::now() + budget;

        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(OAuthError::new(
                    OAuthErrorCode::CallbackTimeout,
                    provider_id,
                    "Timed out waiting for OAuth sign-in callback",
                    true,
                ));
            }
            let accepted = tokio::time::timeout(remaining, self.listener.accept())
                .await
                .map_err(|_| {
                    OAuthError::new(
                        OAuthErrorCode::CallbackTimeout,
                        provider_id,
                        "Timed out waiting for OAuth sign-in callback",
                        true,
                    )
                })?
                .map_err(|_| {
                    OAuthError::new(
                        OAuthErrorCode::NetworkError,
                        provider_id,
                        "Failed reading OAuth loopback callback connection",
                        true,
                    )
                })?;

            let (mut stream, _) = accepted;
            let mut buf = vec![0u8; MAX_CALLBACK_REQUEST_BYTES];
            let read_len = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut buf))
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or(0);
            if read_len == 0 {
                continue;
            }
            let head = String::from_utf8_lossy(&buf[..read_len]);
            let first_line = head.lines().next().unwrap_or("");
            let mut parts = first_line.split_whitespace();
            let method = parts.next().unwrap_or("");
            let target = parts.next().unwrap_or("");

            if method != "GET" {
                let _ = write_http_html(
                    &mut stream,
                    "405 Method Not Allowed",
                    "Only GET callbacks are accepted.",
                )
                .await;
                continue;
            }

            let parsed = Url::parse(&format!("http://127.0.0.1{target}")).ok();
            let Some(url) = parsed else {
                let _ = write_http_html(&mut stream, "400 Bad Request", "Invalid callback URL.").await;
                continue;
            };
            if url.path() != self.expected_path {
                // Ignore browser favicon or probe requests without aborting the flow.
                let _ = write_http_html(&mut stream, "404 Not Found", "Not found.").await;
                continue;
            }

            let query: HashMap<String, String> = url.query_pairs().into_owned().collect();
            if let Some(err_code) = query.get("error") {
                let desc = query.get("error_description").map(String::as_str);
                let classified = classify_oauth_error(provider_id, None, err_code, desc);
                let _ = write_http_html(
                    &mut stream,
                    "200 OK",
                    "Sign-in was not completed. You may close this window and return to Chariox.",
                )
                .await;
                return Err(classified);
            }

            let state = query.get("state").map(String::as_str).unwrap_or("");
            if !constant_time_eq(state, expected_state) {
                let _ = write_http_html(
                    &mut stream,
                    "400 Bad Request",
                    "Sign-in state mismatch. Please restart sign-in from Chariox.",
                )
                .await;
                return Err(OAuthError::new(
                    OAuthErrorCode::StateMismatch,
                    provider_id,
                    "OAuth callback state did not match the pending authorization request",
                    false,
                ));
            }

            let Some(code) = query.get("code").filter(|c| !c.trim().is_empty()) else {
                let _ = write_http_html(
                    &mut stream,
                    "400 Bad Request",
                    "Missing authorization code. Please retry sign-in from Chariox.",
                )
                .await;
                return Err(OAuthError::new(
                    OAuthErrorCode::ProviderError,
                    provider_id,
                    "OAuth callback omitted the authorization code",
                    false,
                ));
            };

            let _ = write_http_html(
                &mut stream,
                "200 OK",
                "Sign-in complete. You can close this window and return to Chariox.",
            )
            .await;
            return Ok(LoopbackCallbackResult {
                code: Zeroizing::new(code.clone()),
            });
        }
    }
}

async fn write_http_html(
    stream: &mut tokio::net::TcpStream,
    status: &str,
    body_text: &str,
) -> std::io::Result<()> {
    let html = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>Chariox Sign-in</title></head>\
         <body style=\"font-family:system-ui,sans-serif;padding:32px;color:#111\">\
         <p>{body_text}</p></body></html>"
    );
    let response = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: text/html; charset=utf-8\r\n\
         Cache-Control: no-store\r\n\
         Pragma: no-cache\r\n\
         Connection: close\r\n\
         Content-Length: {}\r\n\r\n{html}",
        html.len()
    );
    stream.write_all(response.as_bytes()).await?;
    stream.shutdown().await
}

/// Vault-persisted OAuth2 credential record.
///
/// Stored exclusively inside Chariox Encrypted Vault; never written to App
/// SQLite, Room transcripts, or logs.
///
/// Integration note for `apps/kernel/src/runtime/app_tcp/mod.rs`:
/// Inside `handle_bind_account` (after TLS, `expected_binding_id`, and
/// `matches_tcp_endpoint` pass), dispatch `AccountAuthKind::Oauth2` bindings to
/// `oauth_manager.valid_access_token(&binding.vault_credential_id).await` and
/// map `OAuthError` via `err.to_tcp_vault_error()`.
#[derive(Clone, Serialize, Deserialize)]
pub struct StoredOAuthCredential {
    pub provider_id: String,
    pub client_id: String,
    pub token_endpoint: String,
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(with = "serde_zeroizing")]
    pub refresh_token: Zeroizing<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "serde_opt_zeroizing"
    )]
    pub cached_access_token: Option<Zeroizing<String>>,
    #[serde(default)]
    pub access_token_expires_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret_env: Option<String>,
}

mod serde_zeroizing {
    use serde::{Deserialize, Deserializer, Serializer};
    use zeroize::Zeroizing;

    pub fn serialize<S: Serializer>(val: &Zeroizing<String>, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(val.as_str())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Zeroizing<String>, D::Error> {
        String::deserialize(d).map(Zeroizing::new)
    }
}

mod serde_opt_zeroizing {
    use serde::{Deserialize, Deserializer, Serializer};
    use zeroize::Zeroizing;

    pub fn serialize<S: Serializer>(
        val: &Option<Zeroizing<String>>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        match val {
            Some(inner) => s.serialize_some(inner.as_str()),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<Option<Zeroizing<String>>, D::Error> {
        Option::<String>::deserialize(d).map(|opt| opt.map(Zeroizing::new))
    }
}

impl fmt::Debug for StoredOAuthCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredOAuthCredential")
            .field("provider_id", &self.provider_id)
            .field("client_id", &self.client_id)
            .field("token_endpoint", &self.token_endpoint)
            .field("scopes", &self.scopes)
            .field("username", &self.username)
            .field("refresh_token", &"[REDACTED]")
            .field(
                "cached_access_token",
                &self.cached_access_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field(
                "access_token_expires_at_ms",
                &self.access_token_expires_at_ms,
            )
            .finish()
    }
}

/// Token set returned by an authorization-code exchange or refresh grant.
#[derive(Clone)]
pub struct OAuthTokenSet {
    pub access_token: Zeroizing<String>,
    pub refresh_token: Option<Zeroizing<String>>,
    pub token_type: String,
    pub expires_at_ms: u64,
    pub scope: Option<String>,
}

impl fmt::Debug for OAuthTokenSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthTokenSet")
            .field("access_token", &"[REDACTED]")
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("token_type", &self.token_type)
            .field("expires_at_ms", &self.expires_at_ms)
            .field("scope", &self.scope)
            .finish()
    }
}

/// Vault persistence interface implemented by the kernel's Vault store.
pub trait OAuthCredentialStore: Send + Sync {
    fn load_oauth_credential(
        &self,
        credential_id: &str,
    ) -> Result<StoredOAuthCredential, OAuthError>;

    fn save_oauth_credential(
        &self,
        credential_id: &str,
        credential: &StoredOAuthCredential,
    ) -> Result<(), OAuthError>;
}

/// Raw HTTP response returned from an OAuth token endpoint.
pub struct TokenHttpResponse {
    pub status: u16,
    pub body: Zeroizing<String>,
}

/// Pluggable HTTP client for OAuth token exchanges (defaults to `ureq` with
/// redirects disabled and strict TLS verification).
pub trait OAuthTokenHttpClient: Send + Sync {
    fn post_form(
        &self,
        url: &str,
        form_fields: &[(String, String)],
        provider_id: Option<&str>,
    ) -> Result<TokenHttpResponse, OAuthError>;
}

/// Production `ureq`-based token endpoint client.
pub struct UreqOAuthHttpClient {
    timeout: Duration,
    allow_insecure_loopback_http: bool,
}

impl Default for UreqOAuthHttpClient {
    fn default() -> Self {
        Self {
            timeout: TOKEN_HTTP_TIMEOUT,
            allow_insecure_loopback_http: false,
        }
    }
}

impl UreqOAuthHttpClient {
    pub fn from_env() -> Self {
        let allow_insecure_loopback_http = std::env::var("CHARIOX_APP_TCP_ALLOW_LOOPBACK")
            .ok()
            .as_deref()
            == Some("1");
        Self {
            timeout: TOKEN_HTTP_TIMEOUT,
            allow_insecure_loopback_http,
        }
    }

    #[cfg(test)]
    pub fn for_local_tests() -> Self {
        Self {
            timeout: Duration::from_secs(5),
            allow_insecure_loopback_http: true,
        }
    }
}

impl OAuthTokenHttpClient for UreqOAuthHttpClient {
    fn post_form(
        &self,
        url: &str,
        form_fields: &[(String, String)],
        provider_id: Option<&str>,
    ) -> Result<TokenHttpResponse, OAuthError> {
        let parsed = Url::parse(url).map_err(|_| {
            OAuthError::new(
                OAuthErrorCode::ProviderError,
                provider_id,
                "Invalid OAuth token endpoint URL",
                false,
            )
        })?;
        let is_https = parsed.scheme() == "https";
        let is_test_loopback = self.allow_insecure_loopback_http
            && parsed.scheme() == "http"
            && parsed.host_str().is_some_and(|h| {
                h.eq_ignore_ascii_case("localhost")
                    || h.trim_matches(|c| c == '[' || c == ']')
                        .parse::<IpAddr>()
                        .is_ok_and(|ip| ip.is_loopback())
            });
        if !is_https && !is_test_loopback {
            return Err(OAuthError::cert_untrusted(
                provider_id,
                "OAuth token endpoint must use HTTPS",
            ));
        }

        let form_body = Zeroizing::new(encode_form_urlencoded(form_fields));
        let agent = ureq::AgentBuilder::new()
            .timeout(self.timeout)
            .redirects(0)
            .build();
        let response = agent
            .post(parsed.as_str())
            .set("Content-Type", "application/x-www-form-urlencoded")
            .set("Accept", "application/json")
            .send_string(&form_body);

        match response {
            Ok(resp) => {
                let status = resp.status();
                let body = resp.into_string().map_err(|_| {
                    OAuthError::new(
                        OAuthErrorCode::NetworkError,
                        provider_id,
                        "Failed to read OAuth token response",
                        true,
                    )
                })?;
                Ok(TokenHttpResponse {
                    status,
                    body: Zeroizing::new(body),
                })
            }
            Err(ureq::Error::Status(status, resp)) => {
                let body = resp.into_string().unwrap_or_default();
                Ok(TokenHttpResponse {
                    status,
                    body: Zeroizing::new(body),
                })
            }
            Err(ureq::Error::Transport(transport)) => {
                Err(classify_transport_error(provider_id, &transport.to_string()))
            }
        }
    }
}

fn encode_form_urlencoded(fields: &[(String, String)]) -> String {
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in fields {
        serializer.append_pair(k, v);
    }
    serializer.finish()
}

/// Classifies TLS / network transport failures without leaking secrets.
pub fn classify_transport_error(provider_id: Option<&str>, raw_error: &str) -> OAuthError {
    let lower = raw_error.to_ascii_lowercase();
    if lower.contains("cert")
        || lower.contains("tls")
        || lower.contains("ssl")
        || lower.contains("unknown issuer")
        || lower.contains("self signed")
        || lower.contains("self-signed")
        || lower.contains("invalid peer")
        || lower.contains("hostname mismatch")
        || lower.contains("webpki")
    {
        return OAuthError::cert_untrusted(
            provider_id,
            "OAuth endpoint TLS certificate could not be verified",
        );
    }
    OAuthError::new(
        OAuthErrorCode::NetworkError,
        provider_id,
        "Unable to reach OAuth token endpoint",
        true,
    )
}

/// Classifies standard OAuth 2.0 / Entra ID / Google / Yahoo error responses
/// into typed, secret-free `OAuthError` codes.
pub fn classify_oauth_error(
    provider_id: Option<&str>,
    http_status: Option<u16>,
    error_code: &str,
    error_description: Option<&str>,
) -> OAuthError {
    let code_lower = error_code.trim().to_ascii_lowercase();
    let desc_lower = error_description
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();

    // M365 / Entra ID tenant policy or admin-consent blocks.
    if desc_lower.contains("aadsts65001")
        || desc_lower.contains("aadsts53003")
        || desc_lower.contains("aadsts50076")
        || desc_lower.contains("aadsts50105")
        || desc_lower.contains("admin_consent")
        || desc_lower.contains("admin approval")
        || desc_lower.contains("imap is disabled")
        || desc_lower.contains("smtpclientauthentication is disabled")
        || desc_lower.contains("authenticated but not connected")
        || code_lower == "imap_disabled_by_tenant"
        || code_lower == "admin_consent_required"
    {
        return OAuthError::imap_disabled_by_tenant(
            provider_id,
            "Your organization's administrator has restricted client access or requires admin consent",
        );
    }

    // Revoked, expired, or invalidated grants requiring owner re-authentication.
    if matches!(
        code_lower.as_str(),
        "invalid_grant"
            | "interaction_required"
            | "login_required"
            | "consent_required"
            | "reauth_required"
            | "invalid_token"
    ) || desc_lower.contains("aadsts50173")
        || desc_lower.contains("aadsts700082")
        || desc_lower.contains("aadsts70000")
        || desc_lower.contains("expired or revoked")
        || desc_lower.contains("refresh token")
    {
        return OAuthError::reauth_required(
            provider_id,
            "Sign-in session expired or was revoked; reconnect account",
        );
    }

    if code_lower == "access_denied" {
        return OAuthError::new(
            OAuthErrorCode::AccessDenied,
            provider_id,
            "Sign-in authorization was declined",
            false,
        );
    }

    if code_lower == "vault_locked" {
        return OAuthError::vault_locked("Vault is locked; unlock Vault to access credentials");
    }

    let retryable = http_status.is_some_and(|s| s == 429 || s >= 500);
    OAuthError::new(
        OAuthErrorCode::ProviderError,
        provider_id,
        "OAuth provider rejected the token request",
        retryable,
    )
}

#[derive(Deserialize)]
struct RawTokenSuccess {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_in: Option<u64>,
    #[serde(default)]
    token_type: Option<String>,
    #[serde(default)]
    scope: Option<String>,
}

#[derive(Deserialize)]
struct RawTokenError {
    #[serde(default)]
    error: String,
    #[serde(default)]
    error_description: Option<String>,
}

fn parse_token_response(
    provider_id: Option<&str>,
    resp: TokenHttpResponse,
    now_ms: u64,
) -> Result<OAuthTokenSet, OAuthError> {
    if !(200..300).contains(&resp.status) {
        if let Ok(err_body) = serde_json::from_str::<RawTokenError>(&resp.body) {
            return Err(classify_oauth_error(
                provider_id,
                Some(resp.status),
                &err_body.error,
                err_body.error_description.as_deref(),
            ));
        }
        return Err(classify_oauth_error(
            provider_id,
            Some(resp.status),
            "provider_error",
            None,
        ));
    }

    let parsed: RawTokenSuccess = serde_json::from_str(&resp.body).map_err(|_| {
        OAuthError::new(
            OAuthErrorCode::ProviderError,
            provider_id,
            "OAuth token endpoint returned an invalid payload",
            false,
        )
    })?;
    if parsed.access_token.trim().is_empty() {
        return Err(OAuthError::new(
            OAuthErrorCode::ProviderError,
            provider_id,
            "OAuth token endpoint returned an empty access token",
            false,
        ));
    }

    let ttl_secs = parsed.expires_in.unwrap_or(DEFAULT_TOKEN_TTL_SECS);
    let expires_at_ms = now_ms.saturating_add(ttl_secs.saturating_mul(1_000));
    Ok(OAuthTokenSet {
        access_token: Zeroizing::new(parsed.access_token),
        refresh_token: parsed
            .refresh_token
            .filter(|t| !t.trim().is_empty())
            .map(Zeroizing::new),
        token_type: parsed.token_type.unwrap_or_else(|| "Bearer".into()),
        expires_at_ms,
        scope: parsed.scope,
    })
}

/// Exchanges an authorization code + PKCE `code_verifier` directly with the
/// provider's `token_endpoint`.
pub async fn exchange_authorization_code(
    http: Arc<dyn OAuthTokenHttpClient>,
    provider: &OAuthProviderConfig,
    client_id: &str,
    client_secret: Option<Zeroizing<String>>,
    redirect_uri: &str,
    code: Zeroizing<String>,
    code_verifier: &str,
) -> Result<OAuthTokenSet, OAuthError> {
    validate_kernel_redirect_uri(redirect_uri)?;
    let mut fields = vec![
        ("grant_type".to_owned(), "authorization_code".to_owned()),
        ("code".to_owned(), (*code).clone()),
        ("redirect_uri".to_owned(), redirect_uri.to_owned()),
        ("client_id".to_owned(), client_id.to_owned()),
        ("code_verifier".to_owned(), code_verifier.to_owned()),
    ];
    if let Some(secret) = client_secret {
        fields.push(("client_secret".to_owned(), (*secret).clone()));
    }
    let token_endpoint = provider.token_endpoint.clone();
    let provider_id = provider.provider_id.clone();

    let resp = tokio::task::spawn_blocking(move || {
        let res = http.post_form(&token_endpoint, &fields, Some(&provider_id));
        // Explicitly scrub sensitive form values before returning.
        for (_, value) in &mut fields {
            zeroize::Zeroize::zeroize(value);
        }
        res
    })
    .await
    .map_err(|_| {
        OAuthError::new(
            OAuthErrorCode::NetworkError,
            Some(&provider.provider_id),
            "OAuth token exchange task failed",
            true,
        )
    })??;

    parse_token_response(Some(&provider.provider_id), resp, unix_epoch_ms())
}

/// Refreshes an OAuth 2.0 access token using a Vault-held `refresh_token`.
pub async fn refresh_access_token(
    http: Arc<dyn OAuthTokenHttpClient>,
    credential: &StoredOAuthCredential,
    client_secret: Option<Zeroizing<String>>,
    now_ms: u64,
) -> Result<OAuthTokenSet, OAuthError> {
    if credential.refresh_token.trim().is_empty() {
        return Err(OAuthError::reauth_required(
            Some(&credential.provider_id),
            "No refresh token is stored for this account; reconnect account",
        ));
    }
    let mut fields = vec![
        ("grant_type".to_owned(), "refresh_token".to_owned()),
        (
            "refresh_token".to_owned(),
            (*credential.refresh_token).clone(),
        ),
        ("client_id".to_owned(), credential.client_id.clone()),
    ];
    if !credential.scopes.is_empty() {
        fields.push(("scope".to_owned(), credential.scopes.join(" ")));
    }
    if let Some(secret) = client_secret {
        fields.push(("client_secret".to_owned(), (*secret).clone()));
    }
    let token_endpoint = credential.token_endpoint.clone();
    let provider_id = credential.provider_id.clone();

    let resp = tokio::task::spawn_blocking(move || {
        let res = http.post_form(&token_endpoint, &fields, Some(&provider_id));
        for (_, value) in &mut fields {
            zeroize::Zeroize::zeroize(value);
        }
        res
    })
    .await
    .map_err(|_| {
        OAuthError::new(
            OAuthErrorCode::NetworkError,
            Some(&credential.provider_id),
            "OAuth token refresh task failed",
            true,
        )
    })??;

    parse_token_response(Some(&credential.provider_id), resp, now_ms)
}

#[derive(Clone)]
struct CachedAccessToken {
    username: Option<String>,
    access_token: Zeroizing<String>,
    expires_at_ms: u64,
}

/// Manages short-lived OAuth 2.0 access tokens for Vault-backed App accounts
/// with cached expiry and a per-credential single-flight async lock so
/// concurrent App streams (e.g. parallel IMAP/SMTP connections) never race
/// refresh requests against the provider.
pub struct OAuthTokenManager {
    store: Arc<dyn OAuthCredentialStore>,
    http: Arc<dyn OAuthTokenHttpClient>,
    cache: Mutex<HashMap<String, CachedAccessToken>>,
    /// Per-credential async mutex guaranteeing single-flight token refresh.
    refresh_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    clock: Arc<dyn Fn() -> u64 + Send + Sync>,
    env_overrides: Option<BTreeMap<String, String>>,
}

impl OAuthTokenManager {
    pub fn new(
        store: Arc<dyn OAuthCredentialStore>,
        http: Arc<dyn OAuthTokenHttpClient>,
    ) -> Self {
        Self {
            store,
            http,
            cache: Mutex::new(HashMap::new()),
            refresh_locks: Mutex::new(HashMap::new()),
            clock: Arc::new(unix_epoch_ms),
            env_overrides: None,
        }
    }

    pub fn with_clock(mut self, clock: Arc<dyn Fn() -> u64 + Send + Sync>) -> Self {
        self.clock = clock;
        self
    }

    pub fn with_env_overrides(mut self, overrides: BTreeMap<String, String>) -> Self {
        self.env_overrides = Some(overrides);
        self
    }

    /// Returns `(username, valid_access_token)` for `credential_id`, using the
    /// in-memory or Vault-cached token when fresh and performing a single-flight
    /// refresh when expired or within the 60-second safety skew window.
    pub async fn valid_access_token(
        &self,
        credential_id: &str,
    ) -> Result<(Option<String>, Zeroizing<String>), OAuthError> {
        let now_ms = (self.clock)();
        if let Some(hit) = self.cached_if_fresh(credential_id, now_ms) {
            return Ok(hit);
        }

        // Acquire per-credential single-flight lock before touching the network.
        let lock = self.credential_lock(credential_id);
        let _guard = lock.lock().await;

        // Double-check cache after acquiring lock: another stream may have just refreshed.
        let now_ms = (self.clock)();
        if let Some(hit) = self.cached_if_fresh(credential_id, now_ms) {
            return Ok(hit);
        }

        let mut stored = self.store.load_oauth_credential(credential_id)?;
        if let Some(ref token) = stored.cached_access_token {
            if !token.trim().is_empty()
                && stored.access_token_expires_at_ms
                    > now_ms.saturating_add(ACCESS_TOKEN_REFRESH_SKEW_MS)
            {
                let pair = (stored.username.clone(), token.clone());
                self.put_cache(
                    credential_id,
                    stored.username.clone(),
                    token.clone(),
                    stored.access_token_expires_at_ms,
                );
                return Ok(pair);
            }
        }

        let client_secret = stored.client_secret_env.as_deref().and_then(|env_name| {
            self.env_overrides
                .as_ref()
                .and_then(|map| map.get(env_name))
                .filter(|v| !v.trim().is_empty())
                .map(|v| Zeroizing::new(v.trim().to_owned()))
                .or_else(|| {
                    std::env::var(env_name)
                        .ok()
                        .filter(|v| !v.trim().is_empty())
                        .map(|v| Zeroizing::new(v.trim().to_owned()))
                })
        });

        let refreshed =
            refresh_access_token(Arc::clone(&self.http), &stored, client_secret, now_ms).await?;

        // Persist rotated refresh token (when issued) and updated access-token cache in Vault.
        if let Some(rotated) = refreshed.refresh_token {
            stored.refresh_token = rotated;
        }
        stored.cached_access_token = Some(refreshed.access_token.clone());
        stored.access_token_expires_at_ms = refreshed.expires_at_ms;
        self.store.save_oauth_credential(credential_id, &stored)?;

        self.put_cache(
            credential_id,
            stored.username.clone(),
            refreshed.access_token.clone(),
            refreshed.expires_at_ms,
        );

        Ok((stored.username, refreshed.access_token))
    }

    /// Evicts any cached short-lived access token (e.g. if a remote server
    /// reports an authentication rejection before local expiry).
    pub fn invalidate(&self, credential_id: &str) {
        self.cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(credential_id);
    }

    fn cached_if_fresh(
        &self,
        credential_id: &str,
        now_ms: u64,
    ) -> Option<(Option<String>, Zeroizing<String>)> {
        let guard = self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = guard.get(credential_id)?;
        if entry.expires_at_ms > now_ms.saturating_add(ACCESS_TOKEN_REFRESH_SKEW_MS) {
            Some((entry.username.clone(), entry.access_token.clone()))
        } else {
            None
        }
    }

    fn put_cache(
        &self,
        credential_id: &str,
        username: Option<String>,
        access_token: Zeroizing<String>,
        expires_at_ms: u64,
    ) {
        self.cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                credential_id.to_owned(),
                CachedAccessToken {
                    username,
                    access_token,
                    expires_at_ms,
                },
            );
    }

    fn credential_lock(&self, credential_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self
            .refresh_locks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Arc::clone(
            locks
                .entry(credential_id.to_owned())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
        )
    }
}

fn unix_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    struct InMemoryOAuthStore {
        entries: Mutex<HashMap<String, StoredOAuthCredential>>,
        locked: std::sync::atomic::AtomicBool,
    }

    impl InMemoryOAuthStore {
        fn new() -> Self {
            Self {
                entries: Mutex::new(HashMap::new()),
                locked: std::sync::atomic::AtomicBool::new(false),
            }
        }

        fn insert(&self, id: &str, cred: StoredOAuthCredential) {
            self.entries.lock().unwrap().insert(id.to_owned(), cred);
        }

        fn get(&self, id: &str) -> Option<StoredOAuthCredential> {
            self.entries.lock().unwrap().get(id).cloned()
        }
    }

    impl OAuthCredentialStore for InMemoryOAuthStore {
        fn load_oauth_credential(
            &self,
            credential_id: &str,
        ) -> Result<StoredOAuthCredential, OAuthError> {
            if self.locked.load(Ordering::SeqCst) {
                return Err(OAuthError::vault_locked("Vault is locked"));
            }
            self.entries
                .lock()
                .unwrap()
                .get(credential_id)
                .cloned()
                .ok_or_else(|| {
                    OAuthError::reauth_required(None, "OAuth credential not found in Vault")
                })
        }

        fn save_oauth_credential(
            &self,
            credential_id: &str,
            credential: &StoredOAuthCredential,
        ) -> Result<(), OAuthError> {
            if self.locked.load(Ordering::SeqCst) {
                return Err(OAuthError::vault_locked("Vault is locked"));
            }
            self.entries
                .lock()
                .unwrap()
                .insert(credential_id.to_owned(), credential.clone());
            Ok(())
        }
    }

    #[test]
    fn pkce_s256_matches_rfc7636_appendix_b_vector() {
        // RFC 7636 Appendix B test vector.
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let expected = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
        assert_eq!(pkce_s256_challenge(verifier), expected);

        let pair = PkcePair::generate();
        assert_eq!(pair.code_challenge_method, "S256");
        assert_eq!(pair.code_verifier().len(), 43);
        assert_eq!(pkce_s256_challenge(pair.code_verifier()), pair.code_challenge);
        // Debug formatting must never leak code_verifier or state.
        let debug_str = format!("{pair:?}");
        assert!(!debug_str.contains(pair.code_verifier()));
        assert!(!debug_str.contains(&pair.state));
    }

    #[test]
    fn redirect_validation_allows_loopback_and_rejects_cloud_urls() {
        assert!(validate_kernel_redirect_uri("http://127.0.0.1:43199/oauth/callback").is_ok());
        assert!(validate_kernel_redirect_uri("http://localhost:43199/oauth/callback").is_ok());
        assert!(validate_kernel_redirect_uri("com.chariox.mail://oauth2redirect").is_ok());

        for forbidden in [
            "https://staging.chariox.com/oauth/callback",
            "https://cloud.chariox.com/api/oauth/callback",
            "http://example.com/oauth/callback",
            "http://user:pass@127.0.0.1:43199/oauth/callback",
        ] {
            let err = validate_kernel_redirect_uri(forbidden).unwrap_err();
            assert_eq!(err.code, OAuthErrorCode::RedirectRejected);
        }
    }

    #[test]
    fn provider_client_id_loads_from_env_and_never_hardcodes_secrets() {
        let ms = OAuthProviderConfig::builtin("microsoft").unwrap();
        assert_eq!(ms.client_id_env, ENV_OAUTH_MICROSOFT_CLIENT_ID);
        let overrides = BTreeMap::from([(
            ENV_OAUTH_MICROSOFT_CLIENT_ID.to_owned(),
            "ms-public-client-123".to_owned(),
        )]);
        assert_eq!(
            ms.resolve_client_id(Some(&overrides)).unwrap(),
            "ms-public-client-123"
        );
        assert!(ms.resolve_optional_client_secret(Some(&overrides)).is_none());

        let google = OAuthProviderConfig::builtin("google").unwrap();
        assert_eq!(google.client_id_env, ENV_OAUTH_GOOGLE_CLIENT_ID);

        let yahoo = OAuthProviderConfig::builtin("yahoo").unwrap();
        assert_eq!(yahoo.client_id_env, ENV_OAUTH_YAHOO_CLIENT_ID);
    }

    #[test]
    fn error_classification_maps_typed_codes_without_leaking_secrets() {
        let revoked = classify_oauth_error(
            Some("microsoft"),
            Some(400),
            "invalid_grant",
            Some("AADSTS700082: refresh_token=super-secret-rt expired"),
        );
        assert_eq!(revoked.code, OAuthErrorCode::ReauthRequired);
        assert!(!revoked.message.contains("super-secret-rt"));

        let tenant_blocked = classify_oauth_error(
            Some("microsoft"),
            Some(400),
            "interaction_required",
            Some("AADSTS65001: Admin approval required / IMAP is disabled by tenant"),
        );
        assert_eq!(tenant_blocked.code, OAuthErrorCode::ImapDisabledByTenant);
        assert!(!tenant_blocked.message.contains("AADSTS65001"));

        let cert = classify_transport_error(
            Some("google"),
            "invalid peer certificate: UnknownIssuer",
        );
        assert_eq!(cert.code, OAuthErrorCode::CertUntrusted);
    }

    #[tokio::test]
    async fn loopback_listener_captures_code_and_rejects_state_mismatch() {
        let listener = LoopbackCallbackListener::bind(&OAuthRedirectContract::LoopbackIp {
            path: DEFAULT_LOOPBACK_CALLBACK_PATH.into(),
        })
        .await
        .unwrap();
        let port = listener.local_port();
        assert!(listener.redirect_uri().starts_with("http://127.0.0.1:"));

        let expected_state = "state-xyz-123";
        let server_task = tokio::spawn(async move {
            listener
                .wait_for_callback(expected_state, Some("google"), Some(Duration::from_secs(5)))
                .await
        });

        let mut client = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        let req = format!(
            "GET /oauth/callback?code=auth-code-999&state={expected_state} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"
        );
        client.write_all(req.as_bytes()).await.unwrap();
        let mut resp_buf = [0u8; 512];
        let n = client.read(&mut resp_buf).await.unwrap();
        assert!(String::from_utf8_lossy(&resp_buf[..n]).contains("200 OK"));

        let captured = server_task.await.unwrap().unwrap();
        assert_eq!(&*captured.code, "auth-code-999");
        assert!(!format!("{captured:?}").contains("auth-code-999"));

        // Second listener verifying CSRF state mismatch rejection.
        let listener2 = LoopbackCallbackListener::bind(&OAuthRedirectContract::LoopbackLocalhost {
            path: DEFAULT_LOOPBACK_CALLBACK_PATH.into(),
        })
        .await
        .unwrap();
        let port2 = listener2.local_port();
        assert!(listener2.redirect_uri().starts_with("http://localhost:"));
        let server_task2 = tokio::spawn(async move {
            listener2
                .wait_for_callback("expected-state", Some("microsoft"), Some(Duration::from_secs(5)))
                .await
        });
        let mut client2 = tokio::net::TcpStream::connect(("127.0.0.1", port2))
            .await
            .unwrap();
        client2
            .write_all(
                b"GET /oauth/callback?code=auth-code-bad&state=wrong-state HTTP/1.1\r\nHost: localhost\r\n\r\n",
            )
            .await
            .unwrap();
        let mismatch_err = server_task2.await.unwrap().unwrap_err();
        assert_eq!(mismatch_err.code, OAuthErrorCode::StateMismatch);
    }

    #[tokio::test]
    async fn single_flight_refresh_deduplicates_concurrent_callers_and_rotates_token() {
        let mock_listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let mock_port = mock_listener.local_addr().unwrap().port();
        let refresh_hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&refresh_hits);

        let server = tokio::spawn(async move {
            while let Ok((mut sock, _)) = mock_listener.accept().await {
                let count = hits_clone.fetch_add(1, Ordering::SeqCst) + 1;
                let mut buf = [0u8; 4096];
                let _ = sock.read(&mut buf).await;
                // Small delay so concurrent callers pile up on the single-flight lock.
                tokio::time::sleep(Duration::from_millis(40)).await;
                let body = format!(
                    r#"{{"access_token":"fresh-access-{count}","refresh_token":"rotated-rt-{count}","expires_in":3600,"token_type":"Bearer"}}"#
                );
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
                let _ = sock.shutdown().await;
            }
        });

        let now = Arc::new(AtomicU64::new(1_700_000_000_000));
        let store = Arc::new(InMemoryOAuthStore::new());
        store.insert(
            "cred-ms-1",
            StoredOAuthCredential {
                provider_id: "microsoft".into(),
                client_id: "ms-client-id".into(),
                token_endpoint: format!("http://127.0.0.1:{mock_port}/token"),
                scopes: vec!["offline_access".into()],
                username: Some("alice@contoso.com".into()),
                refresh_token: Zeroizing::new("initial-rt".into()),
                cached_access_token: Some(Zeroizing::new("expired-access".into())),
                access_token_expires_at_ms: 1_700_000_000_000, // already expired
                client_secret_env: None,
            },
        );

        let manager = Arc::new(
            OAuthTokenManager::new(
                Arc::clone(&store) as Arc<dyn OAuthCredentialStore>,
                Arc::new(UreqOAuthHttpClient::for_local_tests()),
            )
            .with_clock({
                let clock_now = Arc::clone(&now);
                Arc::new(move || clock_now.load(Ordering::SeqCst))
            }),
        );

        let mut handles = Vec::new();
        for _ in 0..8 {
            let mgr = Arc::clone(&manager);
            handles.push(tokio::spawn(async move {
                mgr.valid_access_token("cred-ms-1").await
            }));
        }
        for handle in handles {
            let (user, token) = handle.await.unwrap().unwrap();
            assert_eq!(user.as_deref(), Some("alice@contoso.com"));
            assert_eq!(&*token, "fresh-access-1");
        }
        // Exactly ONE refresh request hit the token endpoint despite 8 concurrent streams!
        assert_eq!(refresh_hits.load(Ordering::SeqCst), 1);

        // Rotated refresh token persisted back to Vault store; Debug redacts it.
        let persisted = store.get("cred-ms-1").unwrap();
        assert_eq!(&*persisted.refresh_token, "rotated-rt-1");
        let debug_str = format!("{persisted:?}");
        assert!(!debug_str.contains("rotated-rt-1"));
        assert!(!debug_str.contains("fresh-access-1"));

        // Vault lock surfaces typed `vault_locked` on next uncached load.
        manager.invalidate("cred-ms-1");
        store.locked.store(true, Ordering::SeqCst);
        let locked_err = manager.valid_access_token("cred-ms-1").await.unwrap_err();
        assert_eq!(locked_err.code, OAuthErrorCode::VaultLocked);

        server.abort();
    }
}
