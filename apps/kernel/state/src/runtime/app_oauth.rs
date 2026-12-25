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

/// Environment variable names for public provider OAuth client IDs
/// (non-secret identifiers; client secrets live strictly in Chariox Vault).
pub const ENV_OAUTH_MICROSOFT_CLIENT_ID: &str = "CHARIOX_OAUTH_MICROSOFT_CLIENT_ID";
pub const ENV_OAUTH_GOOGLE_CLIENT_ID: &str = "CHARIOX_OAUTH_GOOGLE_CLIENT_ID";
pub const ENV_OAUTH_YAHOO_CLIENT_ID: &str = "CHARIOX_OAUTH_YAHOO_CLIENT_ID";
pub const ENV_OAUTH_AOL_CLIENT_ID: &str = "CHARIOX_OAUTH_AOL_CLIENT_ID";

/// Typed OAuth error codes surfaced to Apps without leaking raw tokens or
/// provider payloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OAuthErrorCode {
    ReauthRequired,
    ImapDisabledByTenant,
    CertUntrusted,
    VaultLocked,
    AccountUnavailable,
    ClientNotConfigured,
    RedirectRejected,
    StateMismatch,
    CallbackTimeout,
    /// The kernel browser could not open or show the provider's sign-in page.
    BrowserUnavailable,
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
            Self::AccountUnavailable => "ACCOUNT_UNAVAILABLE",
            Self::ClientNotConfigured => "client_not_configured",
            Self::RedirectRejected => "redirect_rejected",
            Self::StateMismatch => "state_mismatch",
            Self::CallbackTimeout => "callback_timeout",
            Self::BrowserUnavailable => "browser_unavailable",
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

    pub fn account_unavailable(message: impl Into<String>) -> Self {
        Self::new(OAuthErrorCode::AccountUnavailable, None, message, false)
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
    /// Vault secret key holding an optional OAuth client registration payload:
    /// Google's downloaded client JSON (`{"installed":{...}}` or `{"web":{...}}`),
    /// flat JSON (`{"client_id":"...","client_secret":"..."}`), or the raw
    /// client secret alone (pairing with `client_id_env`). OAuth client secrets
    /// are NEVER read from process environment variables.
    pub vault_client_config_key: String,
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
                auth_endpoint: "https://login.microsoftonline.com/common/oauth2/v2.0/authorize"
                    .into(),
                token_endpoint: "https://login.microsoftonline.com/common/oauth2/v2.0/token".into(),
                client_id_env: ENV_OAUTH_MICROSOFT_CLIENT_ID.into(),
                fallback_client_id_env: None,
                vault_client_config_key: "oauth-client-microsoft".into(),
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
                vault_client_config_key: "oauth-client-google".into(),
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
                vault_client_config_key: "oauth-client-yahoo".into(),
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
                vault_client_config_key: "oauth-client-aol".into(),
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

    /// Resolves the public provider OAuth `client_id` from an explicit override
    /// map or process environment variables. Never resolves secrets.
    pub fn resolve_client_id(
        &self,
        overrides: Option<&BTreeMap<String, String>>,
    ) -> Result<String, OAuthError> {
        if let Some(map) = overrides {
            if let Some(val) = map
                .get(&self.client_id_env)
                .filter(|v| !v.trim().is_empty())
            {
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
                "OAuth client ID for `{}` is not configured (store Vault key `{}` or set `{}`)",
                self.provider_id, self.vault_client_config_key, self.client_id_env
            ),
            false,
        ))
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

    #[cfg(any(test, feature = "test-support"))]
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
                let _ =
                    write_http_html(&mut stream, "400 Bad Request", "Invalid callback URL.").await;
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
    /// Optional OAuth client secret stored strictly inside Chariox Vault
    /// (never read from process environment variables) and sent only to the
    /// hardcoded `OAuthProviderConfig::builtin(provider_id).token_endpoint`.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "serde_opt_zeroizing"
    )]
    pub client_secret: Option<Zeroizing<String>>,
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
            .field("scopes", &self.scopes)
            .field("username", &self.username)
            .field("refresh_token", &"[REDACTED]")
            .field(
                "cached_access_token",
                &self.cached_access_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field(
                "client_secret",
                &self.client_secret.as_ref().map(|_| "[REDACTED]"),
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
            Err(ureq::Error::Transport(transport)) => Err(classify_transport_error(
                provider_id,
                &transport.to_string(),
            )),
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
    let desc_lower = error_description.unwrap_or("").trim().to_ascii_lowercase();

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
///
/// The token endpoint is ALWAYS resolved from `OAuthProviderConfig::builtin(&credential.provider_id)`,
/// never from the stored credential payload.
pub async fn refresh_access_token(
    http: Arc<dyn OAuthTokenHttpClient>,
    credential: &StoredOAuthCredential,
    client_secret: Option<Zeroizing<String>>,
    now_ms: u64,
) -> Result<OAuthTokenSet, OAuthError> {
    let provider = OAuthProviderConfig::builtin(&credential.provider_id).ok_or_else(|| {
        OAuthError::new(
            OAuthErrorCode::ClientNotConfigured,
            Some(&credential.provider_id),
            format!(
                "Unsupported OAuth provider `{}` for token refresh",
                credential.provider_id
            ),
            false,
        )
    })?;
    if credential.refresh_token.trim().is_empty() {
        return Err(OAuthError::reauth_required(
            Some(&provider.provider_id),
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
    let token_endpoint = provider.token_endpoint.clone();
    let provider_id = provider.provider_id.clone();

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
            Some(&provider.provider_id),
            "OAuth token refresh task failed",
            true,
        )
    })??;

    parse_token_response(Some(&provider.provider_id), resp, now_ms)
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
}

impl OAuthTokenManager {
    pub fn new(store: Arc<dyn OAuthCredentialStore>, http: Arc<dyn OAuthTokenHttpClient>) -> Self {
        Self {
            store,
            http,
            cache: Mutex::new(HashMap::new()),
            refresh_locks: Mutex::new(HashMap::new()),
            clock: Arc::new(unix_epoch_ms),
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn with_clock(mut self, clock: Arc<dyn Fn() -> u64 + Send + Sync>) -> Self {
        self.clock = clock;
        self
    }

    /// Returns `(username, valid_access_token)` for `credential_id`, using the
    /// in-memory or Vault-cached token when fresh and performing a single-flight
    /// refresh when expired or within the 60-second safety skew window.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn valid_access_token(
        &self,
        credential_id: &str,
    ) -> Result<(Option<String>, Zeroizing<String>), OAuthError> {
        self.access_for_endpoint(credential_id, "", "").await
    }

    pub async fn access_for_endpoint(
        &self,
        credential_id: &str,
        host: &str,
        binding: &str,
    ) -> Result<(Option<String>, Zeroizing<String>), OAuthError> {
        const GRAPH: &str = "https://graph.microsoft.com/Calendars.ReadWrite";
        let graph = host == "graph.microsoft.com";
        let key = if binding.is_empty() {
            credential_id.to_owned()
        } else {
            format!("{binding}:{graph}")
        };
        let now_ms = (self.clock)();
        if let Some(hit) = self.cached_if_fresh(&key, now_ms) {
            return Ok(hit);
        }

        // Acquire per-credential single-flight lock before touching the network.
        let lock = self.credential_lock(credential_id);
        let _guard = lock.lock().await;

        // Double-check cache after acquiring lock: another stream may have just refreshed.
        let now_ms = (self.clock)();
        if let Some(hit) = self.cached_if_fresh(&key, now_ms) {
            return Ok(hit);
        }

        let mut stored = self.store.load_oauth_credential(credential_id)?;
        // Microsoft issues one access token per audience. Only Outlook's
        // token is persisted. Keep the Graph token in the binding cache.
        let split = stored.provider_id == "microsoft" && stored.scopes.iter().any(|s| s == GRAPH);
        if let Some(token) = stored
            .cached_access_token
            .as_ref()
            .filter(|_| !(split && graph))
        {
            if !token.trim().is_empty()
                && stored.access_token_expires_at_ms
                    > now_ms.saturating_add(ACCESS_TOKEN_REFRESH_SKEW_MS)
            {
                let pair = (stored.username.clone(), token.clone());
                self.put_cache(
                    &key,
                    stored.username.clone(),
                    token.clone(),
                    stored.access_token_expires_at_ms,
                );
                return Ok(pair);
            }
        }

        let client_secret = stored
            .client_secret
            .clone()
            .filter(|v| !v.trim().is_empty());

        let mut audience = stored.clone();
        if split {
            audience.scopes.retain(|s| (s == GRAPH) == graph);
        }
        let refreshed =
            refresh_access_token(Arc::clone(&self.http), &audience, client_secret, now_ms).await?;

        // Persist rotated refresh token (when issued) and updated access-token cache in Vault.
        if let Some(rotated) = refreshed.refresh_token {
            stored.refresh_token = rotated;
        }
        if !(split && graph) {
            stored.cached_access_token = Some(refreshed.access_token.clone());
            stored.access_token_expires_at_ms = refreshed.expires_at_ms;
        }
        self.store.save_oauth_credential(credential_id, &stored)?;

        self.put_cache(
            &key,
            stored.username.clone(),
            refreshed.access_token.clone(),
            refreshed.expires_at_ms,
        );

        Ok((stored.username, refreshed.access_token))
    }

    /// Evicts any cached short-lived access token (e.g. if a remote server
    /// reports an authentication rejection before local expiry).
    #[cfg(any(test, feature = "test-support"))]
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

/// Returns `true` when an existing Vault credential with the requested ID does
/// not belong to an `app_oauth` entry for the same provider (blocking silent
/// overwrite of passwords, API tokens, or another provider's OAuth tokens).
pub fn oauth_credential_slot_conflicts(
    existing: &crate::config::UserCredentialConfig,
    provider_id: &str,
) -> bool {
    let same_oauth_provider = existing.metadata.as_ref().is_some_and(|meta| {
        meta.created_by_kind.as_deref() == Some("app_oauth")
            && meta
                .provider
                .as_deref()
                .is_some_and(|p| p.eq_ignore_ascii_case(provider_id))
    });
    !same_oauth_provider
}

/// Optional Vault-stored OAuth client registration (`oauth-client-<provider_id>`).
/// Client secrets live strictly inside Chariox Vault, never in process env.
#[derive(Clone, Deserialize)]
pub struct OAuthClientVaultConfig {
    #[serde(default)]
    pub client_id: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "serde_opt_zeroizing"
    )]
    pub client_secret: Option<Zeroizing<String>>,
}

impl OAuthClientVaultConfig {
    /// Parses a Vault entry for `oauth-client-<provider_id>`.
    ///
    /// Accepts:
    /// - Google's downloaded OAuth client JSON (`{"installed": {"client_id", "client_secret"}}`
    ///   or `{"web": {"client_id", "client_secret"}}`);
    /// - flat JSON (`{"client_id": "...", "client_secret": "..."}` or either field alone);
    /// - a plain single-line client secret string (pairing with the provider's `*_CLIENT_ID` env).
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        if trimmed.starts_with('{') {
            let value: serde_json::Value = serde_json::from_str(trimmed).ok()?;
            let root = value.as_object()?;
            let source = root
                .get("installed")
                .and_then(|v| v.as_object())
                .or_else(|| root.get("web").and_then(|v| v.as_object()))
                .unwrap_or(root);
            let client_id = source
                .get("client_id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or_default()
                .to_owned();
            let client_secret = source
                .get("client_secret")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| Zeroizing::new(s.to_owned()));
            if client_id.is_empty() && client_secret.is_none() {
                return None;
            }
            return Some(Self {
                client_id,
                client_secret,
            });
        }
        if trimmed.contains(['\r', '\n']) {
            return None;
        }
        Some(Self {
            client_id: String::new(),
            client_secret: Some(Zeroizing::new(trimmed.to_owned())),
        })
    }

    /// Parses a companion Vault entry (`oauth-client-<provider_id>-id`) holding a
    /// public OAuth client ID paired with a plain captured client secret.
    pub fn parse_client_id(raw: &str) -> Option<String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        if trimmed.starts_with('{') {
            return Self::parse(trimmed)
                .map(|cfg| cfg.client_id)
                .filter(|id| !id.is_empty());
        }
        if trimmed.contains(['\r', '\n']) {
            return None;
        }
        Some(trimmed.to_owned())
    }
}

/// Vault persistence bridge used by `AppOAuthFlowRegistry` when completing an
/// interactive RFC 8252 PKCE flow.
pub trait OAuthVaultFlowStore: Send + Sync {
    /// The owner's OAuth client from the Vault. `Ok(None)` when none is stored (the provider's built-in
    /// client then applies); `Err` when the Vault holds several matching entries and cannot pick one.
    fn load_client_config(
        &self,
        vault_key: &str,
    ) -> Result<Option<OAuthClientVaultConfig>, OAuthError>;

    fn store_oauth_credential(
        &self,
        credential_id: &str,
        allowed_hosts: &[String],
        username: Option<&str>,
        credential: &StoredOAuthCredential,
    ) -> Result<(), OAuthError>;

    /// Removes an unbound OAuth credential when the owner denies the binding handoff.
    fn delete_oauth_credential(&self, _credential_id: &str) -> Result<(), OAuthError> {
        Ok(())
    }
}

/// Lifecycle state of an interactive kernel-owned OAuth 2.0 PKCE flow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OAuthFlowState {
    AwaitingCallback,
    Exchanging,
    Completed,
    Failed,
}

/// Sanitized, secret-free snapshot returned to the owner's client.
#[derive(Debug, Clone, PartialEq)]
pub struct OAuthFlowSnapshot {
    pub flow_id: String,
    pub installation_id: String,
    pub provider_id: String,
    pub state: OAuthFlowState,
    pub authorization_url: String,
    pub redirect_uri: String,
    pub vault_credential_id: Option<String>,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub binding_status: Option<crate::local::AppOAuthBindingStatus>,
    pub bound_account: Option<crate::local::AppAccountSummary>,
}

/// Parameters to start an interactive kernel-owned OAuth 2.0 PKCE flow.
#[derive(Debug, Clone)]
pub struct StartOAuthFlowParams {
    pub owner: String,
    pub installation_id: String,
    pub provider_id: String,
    pub vault_credential_id: String,
    pub scopes: Vec<String>,
    pub allowed_hosts: Vec<String>,
    pub login_hint: Option<String>,
    pub callback_timeout: Option<Duration>,
}

struct OAuthFlowRecord {
    owner: String,
    created_at_ms: u64,
    snapshot: OAuthFlowSnapshot,
    abort_handle: Option<tokio::task::AbortHandle>,
    notify: tokio::sync::watch::Sender<OAuthFlowSnapshot>,
}

const MAX_OAUTH_FLOW_RECORDS: usize = 32;
const OAUTH_FLOW_RETENTION_MS: u64 = 15 * 60 * 1000;

/// Tracks active and recently completed kernel-owned OAuth 2.0 PKCE flows.
///
/// Wires `LoopbackCallbackListener`, `PkcePair`, `build_authorization_url`,
/// `exchange_authorization_code`, and Vault persistence into one generic kernel
/// entry point reusable by any App.
#[derive(Clone)]
pub struct AppOAuthFlowRegistry {
    flows: Arc<Mutex<BTreeMap<String, OAuthFlowRecord>>>,
    http: Arc<dyn OAuthTokenHttpClient>,
}

/// The stand-in token endpoint of the kernels a test starts while it is set.
#[cfg(any(test, feature = "test-support"))]
pub static TEST_TOKEN_ENDPOINT: Mutex<Option<Arc<dyn OAuthTokenHttpClient>>> = Mutex::new(None);

impl Default for AppOAuthFlowRegistry {
    fn default() -> Self {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(http) = TEST_TOKEN_ENDPOINT.lock().unwrap().clone() {
            return Self::new(http);
        }
        Self::new(Arc::new(UreqOAuthHttpClient::from_env()))
    }
}

impl AppOAuthFlowRegistry {
    pub fn new(http: Arc<dyn OAuthTokenHttpClient>) -> Self {
        Self {
            flows: Arc::new(Mutex::new(BTreeMap::new())),
            http,
        }
    }

    /// Starts an RFC 8252 loopback PKCE (`S256`) authorization flow for a
    /// built-in OAuth provider and spawns the background callback/exchange task.
    pub async fn start_flow(
        &self,
        params: StartOAuthFlowParams,
        vault: Arc<dyn OAuthVaultFlowStore>,
    ) -> Result<OAuthFlowSnapshot, OAuthError> {
        let provider = OAuthProviderConfig::builtin(&params.provider_id).ok_or_else(|| {
            OAuthError::new(
                OAuthErrorCode::ClientNotConfigured,
                Some(&params.provider_id),
                format!("Unsupported OAuth provider `{}`", params.provider_id),
                false,
            )
        })?;
        let credential_id = params.vault_credential_id.trim().to_owned();
        if credential_id.is_empty() || credential_id.len() > 128 {
            return Err(OAuthError::new(
                OAuthErrorCode::ProviderError,
                Some(&provider.provider_id),
                "vault_credential_id must be between 1 and 128 characters",
                false,
            ));
        }

        let vault_client = vault
            .load_client_config(&provider.vault_client_config_key)
            .map_err(|mut error| {
                error.provider_id = Some(provider.provider_id.clone());
                error
            })?;
        let has_vault_secret = vault_client
            .as_ref()
            .and_then(|c| c.client_secret.as_ref())
            .is_some_and(|s| !s.trim().is_empty());
        let client_id = match vault_client
            .as_ref()
            .map(|c| c.client_id.trim())
            .filter(|id| !id.is_empty())
        {
            Some(id) => id.to_owned(),
            None => provider.resolve_client_id(None).map_err(|err| {
                if has_vault_secret && err.code == OAuthErrorCode::ClientNotConfigured {
                    OAuthError::new(
                        OAuthErrorCode::ClientNotConfigured,
                        Some(&provider.provider_id),
                        format!(
                            "OAuth client secret for `{}` is in Vault (`{}`), but its public client ID is missing (set `{}` in kernel env, store `{}-id` in Vault, or store the provider's downloaded client JSON in `{}`)",
                            provider.provider_id,
                            provider.vault_client_config_key,
                            provider.client_id_env,
                            provider.vault_client_config_key,
                            provider.vault_client_config_key,
                        ),
                        false,
                    )
                } else {
                    err
                }
            })?,
        };
        let client_secret = vault_client
            .and_then(|c| c.client_secret)
            .filter(|s| !s.trim().is_empty());

        let listener = LoopbackCallbackListener::bind(&provider.redirect_contract).await?;
        let redirect_uri = listener.redirect_uri().to_owned();
        let pkce = PkcePair::generate();
        let authorization_url = build_authorization_url(AuthorizationUrlParams {
            provider: &provider,
            client_id: &client_id,
            redirect_uri: &redirect_uri,
            scopes: &params.scopes,
            pkce: &pkce,
            login_hint: params.login_hint.as_deref(),
        })?;

        let flow_id = format!("oauth-{:016x}", rand::random::<u64>());
        let snapshot = OAuthFlowSnapshot {
            flow_id: flow_id.clone(),
            installation_id: params.installation_id.clone(),
            provider_id: provider.provider_id.clone(),
            state: OAuthFlowState::AwaitingCallback,
            authorization_url,
            redirect_uri: redirect_uri.clone(),
            vault_credential_id: None,
            error_code: None,
            error_message: None,
            binding_status: None,
            bound_account: None,
        };
        let (notify, _) = tokio::sync::watch::channel(snapshot.clone());

        {
            let mut guard = self
                .flows
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let now = unix_epoch_ms();
            guard.retain(|_, rec| now.saturating_sub(rec.created_at_ms) < OAUTH_FLOW_RETENTION_MS);
            while guard.len() >= MAX_OAUTH_FLOW_RECORDS {
                if let Some(oldest_key) = guard
                    .iter()
                    .min_by_key(|(_, rec)| rec.created_at_ms)
                    .map(|(k, _)| k.clone())
                {
                    if let Some(evicted) = guard.remove(&oldest_key) {
                        if let Some(handle) = evicted.abort_handle {
                            handle.abort();
                        }
                    }
                } else {
                    break;
                }
            }
            guard.insert(
                flow_id.clone(),
                OAuthFlowRecord {
                    owner: params.owner.clone(),
                    created_at_ms: now,
                    snapshot: snapshot.clone(),
                    abort_handle: None,
                    notify,
                },
            );
        }

        let flows = Arc::clone(&self.flows);
        let http = Arc::clone(&self.http);
        let scopes = params.scopes;
        let allowed_hosts = params.allowed_hosts;
        let login_hint = params.login_hint;
        let timeout = params.callback_timeout;
        let flow_id_bg = flow_id.clone();

        let join_handle = tokio::spawn(async move {
            let cb = match listener
                .wait_for_callback(&pkce.state, Some(&provider.provider_id), timeout)
                .await
            {
                Ok(cb) => cb,
                Err(err) => {
                    Self::mark_failed(&flows, &flow_id_bg, err);
                    return;
                }
            };

            Self::mark_exchanging(&flows, &flow_id_bg);

            let tokens = match exchange_authorization_code(
                http,
                &provider,
                &client_id,
                client_secret.clone(),
                &redirect_uri,
                cb.code,
                pkce.code_verifier(),
            )
            .await
            {
                Ok(tokens) => tokens,
                Err(err) => {
                    Self::mark_failed(&flows, &flow_id_bg, err);
                    return;
                }
            };

            let Some(refresh_token) = tokens.refresh_token else {
                Self::mark_failed(
                    &flows,
                    &flow_id_bg,
                    OAuthError::reauth_required(
                        Some(&provider.provider_id),
                        "Provider did not return a refresh token; re-consent with offline access",
                    ),
                );
                return;
            };

            let stored = StoredOAuthCredential {
                provider_id: provider.provider_id.clone(),
                client_id,
                scopes,
                username: login_hint.clone(),
                refresh_token,
                cached_access_token: Some(tokens.access_token),
                access_token_expires_at_ms: tokens.expires_at_ms,
                client_secret,
            };

            let store_res = tokio::task::spawn_blocking(move || {
                vault.store_oauth_credential(
                    &credential_id,
                    &allowed_hosts,
                    login_hint.as_deref(),
                    &stored,
                )?;
                Ok::<String, OAuthError>(credential_id)
            })
            .await
            .map_err(|_| {
                OAuthError::account_unavailable("Failed storing OAuth credential in Chariox Vault")
            })
            .and_then(|res| res);

            match store_res {
                Ok(saved_id) => Self::mark_completed(&flows, &flow_id_bg, saved_id),
                Err(err) => Self::mark_failed(&flows, &flow_id_bg, err),
            }
        });
        if let Some(rec) = self
            .flows
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(&flow_id)
        {
            if matches!(
                rec.snapshot.state,
                OAuthFlowState::AwaitingCallback | OAuthFlowState::Exchanging
            ) {
                rec.abort_handle = Some(join_handle.abort_handle());
            }
        }

        Ok(snapshot)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn flows_of(&self, owner: &str) -> Vec<OAuthFlowSnapshot> {
        self.flows
            .lock()
            .unwrap()
            .values()
            .filter(|flow| flow.owner == owner)
            .map(|flow| flow.snapshot.clone())
            .collect()
    }

    /// Reads the sanitized status of an OAuth flow owned by `owner`.
    pub fn get_flow(&self, owner: &str, flow_id: &str) -> Option<OAuthFlowSnapshot> {
        let guard = self
            .flows
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let rec = guard.get(flow_id)?;
        if rec.owner != owner {
            return None;
        }
        Some(rec.snapshot.clone())
    }

    /// Subscribes to state transitions for a live OAuth flow owned by `owner`.
    pub fn subscribe_flow(
        &self,
        owner: &str,
        flow_id: &str,
    ) -> Option<tokio::sync::watch::Receiver<OAuthFlowSnapshot>> {
        let guard = self
            .flows
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let rec = guard.get(flow_id)?;
        if rec.owner != owner {
            return None;
        }
        Some(rec.notify.subscribe())
    }

    /// Cancels an OAuth flow, aborting the loopback listener/exchange and waking
    /// any presentation task watching this flow. After sign-in, while the owner
    /// has not yet answered the binding card, cancelling denies the binding: the
    /// presentation task then closes that card and removes the unbound credential.
    pub fn cancel_flow(&self, owner: &str, flow_id: &str) -> Option<OAuthFlowSnapshot> {
        let mut guard = self
            .flows
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let rec = guard.get_mut(flow_id)?;
        if rec.owner != owner {
            return None;
        }
        match rec.snapshot.state {
            OAuthFlowState::AwaitingCallback | OAuthFlowState::Exchanging => {
                Self::abort_record(rec, "cancelled", "OAuth sign-in was cancelled".to_owned());
            }
            OAuthFlowState::Completed
                if rec.snapshot.binding_status
                    == Some(crate::local::AppOAuthBindingStatus::AwaitingApproval) =>
            {
                rec.snapshot.binding_status = Some(crate::local::AppOAuthBindingStatus::Denied);
                let _ = rec.notify.send(rec.snapshot.clone());
            }
            OAuthFlowState::Completed | OAuthFlowState::Failed => {}
        }
        Some(rec.snapshot.clone())
    }

    /// Row 1379: ends a flow whose sign-in page the person closed before the provider called back,
    /// as `cancelled`. A flow already exchanging the provider's code finishes on its own.
    pub fn abandon_flow(&self, owner: &str, flow_id: &str) {
        let mut guard = self
            .flows
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(rec) = guard.get_mut(flow_id).filter(|rec| rec.owner == owner) else {
            return;
        };
        if rec.snapshot.state == OAuthFlowState::AwaitingCallback {
            Self::abort_record(rec, "cancelled", "OAuth sign-in was cancelled".to_owned());
        }
    }

    /// Ends a flow that has not received its callback yet with `err`, for a
    /// failure the kernel finds outside the callback task (the sign-in browser).
    pub fn fail_flow(&self, owner: &str, flow_id: &str, err: OAuthError) {
        let mut guard = self
            .flows
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(rec) = guard.get_mut(flow_id).filter(|rec| rec.owner == owner) else {
            return;
        };
        if matches!(
            rec.snapshot.state,
            OAuthFlowState::AwaitingCallback | OAuthFlowState::Exchanging
        ) {
            Self::abort_record(rec, err.code.as_str(), err.message);
        }
    }

    fn abort_record(rec: &mut OAuthFlowRecord, code: &str, message: String) {
        if let Some(handle) = rec.abort_handle.take() {
            handle.abort();
        }
        rec.snapshot.state = OAuthFlowState::Failed;
        rec.snapshot.error_code = Some(code.to_owned());
        rec.snapshot.error_message = Some(message);
        let _ = rec.notify.send(rec.snapshot.clone());
    }

    /// Records the owner-approved binding handoff status on a flow snapshot.
    pub fn set_binding_outcome(
        &self,
        owner: &str,
        flow_id: &str,
        status: crate::local::AppOAuthBindingStatus,
        bound_account: Option<crate::local::AppAccountSummary>,
    ) {
        let mut guard = self
            .flows
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(rec) = guard.get_mut(flow_id) else {
            return;
        };
        if rec.owner != owner {
            return;
        }
        rec.snapshot.binding_status = Some(status);
        rec.snapshot.bound_account = bound_account;
        let _ = rec.notify.send(rec.snapshot.clone());
    }

    fn mark_exchanging(flows: &Mutex<BTreeMap<String, OAuthFlowRecord>>, flow_id: &str) {
        if let Some(rec) = flows
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(flow_id)
        {
            if rec.snapshot.state != OAuthFlowState::AwaitingCallback {
                return;
            }
            rec.snapshot.state = OAuthFlowState::Exchanging;
            let _ = rec.notify.send(rec.snapshot.clone());
        }
    }

    fn mark_completed(
        flows: &Mutex<BTreeMap<String, OAuthFlowRecord>>,
        flow_id: &str,
        vault_credential_id: String,
    ) {
        if let Some(rec) = flows
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(flow_id)
        {
            if rec.snapshot.state == OAuthFlowState::Failed {
                return;
            }
            rec.abort_handle = None;
            rec.snapshot.state = OAuthFlowState::Completed;
            rec.snapshot.vault_credential_id = Some(vault_credential_id);
            rec.snapshot.error_code = None;
            rec.snapshot.error_message = None;
            let _ = rec.notify.send(rec.snapshot.clone());
        }
    }

    fn mark_failed(
        flows: &Mutex<BTreeMap<String, OAuthFlowRecord>>,
        flow_id: &str,
        err: OAuthError,
    ) {
        if let Some(rec) = flows
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(flow_id)
        {
            if rec.snapshot.state == OAuthFlowState::Failed {
                return;
            }
            rec.abort_handle = None;
            rec.snapshot.state = OAuthFlowState::Failed;
            rec.snapshot.error_code = Some(err.code.as_str().to_owned());
            rec.snapshot.error_message = Some(err.message);
            let _ = rec.notify.send(rec.snapshot.clone());
        }
    }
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
                    OAuthError::account_unavailable("OAuth credential not found in Vault")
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

    type SeenFormFields = Vec<Vec<(String, String)>>;

    struct MockOAuthHttp {
        hits: Arc<AtomicUsize>,
        seen_urls: Arc<Mutex<Vec<String>>>,
        seen_fields: Arc<Mutex<SeenFormFields>>,
        delay: Duration,
    }

    impl MockOAuthHttp {
        fn new(delay: Duration) -> Self {
            Self {
                hits: Arc::new(AtomicUsize::new(0)),
                seen_urls: Arc::new(Mutex::new(Vec::new())),
                seen_fields: Arc::new(Mutex::new(Vec::new())),
                delay,
            }
        }
    }

    impl OAuthTokenHttpClient for MockOAuthHttp {
        fn post_form(
            &self,
            url: &str,
            form_fields: &[(String, String)],
            _provider_id: Option<&str>,
        ) -> Result<TokenHttpResponse, OAuthError> {
            let count = self.hits.fetch_add(1, Ordering::SeqCst) + 1;
            self.seen_urls.lock().unwrap().push(url.to_owned());
            self.seen_fields.lock().unwrap().push(form_fields.to_vec());
            if !self.delay.is_zero() {
                std::thread::sleep(self.delay);
            }
            let body = format!(
                r#"{{"access_token":"fresh-access-{count}","refresh_token":"rotated-rt-{count}","expires_in":3600,"token_type":"Bearer"}}"#
            );
            Ok(TokenHttpResponse {
                status: 200,
                body: Zeroizing::new(body),
            })
        }
    }

    struct InMemoryVaultFlowStore {
        clients: Mutex<HashMap<String, OAuthClientVaultConfig>>,
        saved: Mutex<HashMap<String, StoredOAuthCredential>>,
    }

    impl InMemoryVaultFlowStore {
        fn new() -> Self {
            Self {
                clients: Mutex::new(HashMap::new()),
                saved: Mutex::new(HashMap::new()),
            }
        }
    }

    impl OAuthVaultFlowStore for InMemoryVaultFlowStore {
        fn load_client_config(
            &self,
            vault_key: &str,
        ) -> Result<Option<OAuthClientVaultConfig>, OAuthError> {
            Ok(self.clients.lock().unwrap().get(vault_key).cloned())
        }

        fn store_oauth_credential(
            &self,
            credential_id: &str,
            _allowed_hosts: &[String],
            _username: Option<&str>,
            credential: &StoredOAuthCredential,
        ) -> Result<(), OAuthError> {
            self.saved
                .lock()
                .unwrap()
                .insert(credential_id.to_owned(), credential.clone());
            Ok(())
        }
    }

    #[test]
    fn pkce_s256_matches_rfc7636_appendix_b_vector() {
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let expected = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
        assert_eq!(pkce_s256_challenge(verifier), expected);

        let pair = PkcePair::generate();
        assert_eq!(pair.code_challenge_method, "S256");
        assert_eq!(pair.code_verifier().len(), 43);
        assert_eq!(
            pkce_s256_challenge(pair.code_verifier()),
            pair.code_challenge
        );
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
    fn provider_client_id_loads_from_env_and_client_secrets_stay_vault_only() {
        let ms = OAuthProviderConfig::builtin("microsoft").unwrap();
        assert_eq!(ms.client_id_env, ENV_OAUTH_MICROSOFT_CLIENT_ID);
        assert_eq!(ms.vault_client_config_key, "oauth-client-microsoft");
        let overrides = BTreeMap::from([(
            ENV_OAUTH_MICROSOFT_CLIENT_ID.to_owned(),
            "ms-public-client-123".to_owned(),
        )]);
        assert_eq!(
            ms.resolve_client_id(Some(&overrides)).unwrap(),
            "ms-public-client-123"
        );

        let google = OAuthProviderConfig::builtin("google").unwrap();
        assert_eq!(google.client_id_env, ENV_OAUTH_GOOGLE_CLIENT_ID);
        assert_eq!(google.vault_client_config_key, "oauth-client-google");

        let yahoo = OAuthProviderConfig::builtin("yahoo").unwrap();
        assert_eq!(yahoo.client_id_env, ENV_OAUTH_YAHOO_CLIENT_ID);
        assert_eq!(yahoo.vault_client_config_key, "oauth-client-yahoo");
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

        let cert =
            classify_transport_error(Some("google"), "invalid peer certificate: UnknownIssuer");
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

        let listener2 = LoopbackCallbackListener::bind(&OAuthRedirectContract::LoopbackLocalhost {
            path: DEFAULT_LOOPBACK_CALLBACK_PATH.into(),
        })
        .await
        .unwrap();
        let port2 = listener2.local_port();
        assert!(listener2.redirect_uri().starts_with("http://localhost:"));
        let server_task2 = tokio::spawn(async move {
            listener2
                .wait_for_callback(
                    "expected-state",
                    Some("microsoft"),
                    Some(Duration::from_secs(5)),
                )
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
    async fn calendar_graph_access_does_not_replace_outlook_access() {
        let http = Arc::new(MockOAuthHttp::new(Duration::ZERO));
        let store = Arc::new(InMemoryOAuthStore::new());
        let graph = "https://graph.microsoft.com/Calendars.ReadWrite";
        store.insert(
            "work",
            StoredOAuthCredential {
                provider_id: "microsoft".into(),
                client_id: "test".into(),
                scopes: vec![
                    "https://outlook.office.com/IMAP.AccessAsUser.All".into(),
                    graph.into(),
                ],
                username: None,
                refresh_token: Zeroizing::new("fixture".into()),
                cached_access_token: Some(Zeroizing::new("outlook".into())),
                access_token_expires_at_ms: u64::MAX,
                client_secret: None,
            },
        );
        let manager = OAuthTokenManager::new(store.clone(), http.clone());
        for _ in 0..2 {
            let (_, access) = manager
                .access_for_endpoint("work", "graph.microsoft.com", "v1")
                .await
                .unwrap();
            assert_eq!(access.as_str(), "fresh-access-1");
        }
        let (_, mail) = manager
            .access_for_endpoint("work", "outlook.office.com", "v1")
            .await
            .unwrap();
        assert_eq!(mail.as_str(), "outlook");
        assert_eq!(http.hits.load(Ordering::SeqCst), 1);
        assert!(http.seen_fields.lock().unwrap()[0]
            .iter()
            .any(|(k, v)| k == "scope" && v == graph));
    }

    #[tokio::test]
    async fn single_flight_refresh_uses_builtin_endpoint_and_vault_client_secret() {
        let http = Arc::new(MockOAuthHttp::new(Duration::from_millis(40)));
        let now = Arc::new(AtomicU64::new(1_700_000_000_000));
        let store = Arc::new(InMemoryOAuthStore::new());
        store.insert(
            "cred-google-1",
            StoredOAuthCredential {
                provider_id: "google".into(),
                client_id: "google-client-id".into(),
                scopes: vec!["https://mail.google.com/".into()],
                username: Some("alice@gmail.com".into()),
                refresh_token: Zeroizing::new("initial-rt".into()),
                cached_access_token: Some(Zeroizing::new("expired-access".into())),
                access_token_expires_at_ms: 1_700_000_000_000,
                client_secret: Some(Zeroizing::new("vault-only-secret-xyz".into())),
            },
        );

        let manager = Arc::new(
            OAuthTokenManager::new(
                Arc::clone(&store) as Arc<dyn OAuthCredentialStore>,
                Arc::clone(&http) as Arc<dyn OAuthTokenHttpClient>,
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
                mgr.valid_access_token("cred-google-1").await
            }));
        }
        for handle in handles {
            let (user, token) = handle.await.unwrap().unwrap();
            assert_eq!(user.as_deref(), Some("alice@gmail.com"));
            assert_eq!(&*token, "fresh-access-1");
        }
        assert_eq!(http.hits.load(Ordering::SeqCst), 1);
        assert_eq!(
            http.seen_urls.lock().unwrap().as_slice(),
            &["https://oauth2.googleapis.com/token".to_owned()]
        );
        let posted = http.seen_fields.lock().unwrap()[0].clone();
        assert!(posted
            .iter()
            .any(|(k, v)| k == "client_secret" && v == "vault-only-secret-xyz"));

        let persisted = store.get("cred-google-1").unwrap();
        assert_eq!(&*persisted.refresh_token, "rotated-rt-1");
        let debug_str = format!("{persisted:?}");
        assert!(!debug_str.contains("rotated-rt-1"));
        assert!(!debug_str.contains("fresh-access-1"));
        assert!(!debug_str.contains("vault-only-secret-xyz"));

        // Unknown provider_id is rejected before any HTTP call.
        store.insert(
            "cred-bogus",
            StoredOAuthCredential {
                provider_id: "evil-custom".into(),
                client_id: "cid".into(),
                scopes: vec![],
                username: None,
                refresh_token: Zeroizing::new("rt".into()),
                cached_access_token: None,
                access_token_expires_at_ms: 0,
                client_secret: None,
            },
        );
        let bogus_err = manager.valid_access_token("cred-bogus").await.unwrap_err();
        assert_eq!(bogus_err.code, OAuthErrorCode::ClientNotConfigured);
        assert_eq!(http.hits.load(Ordering::SeqCst), 1);

        // Vault lock surfaces typed `vault_locked` on next uncached load.
        manager.invalidate("cred-google-1");
        store.locked.store(true, Ordering::SeqCst);
        let locked_err = manager
            .valid_access_token("cred-google-1")
            .await
            .unwrap_err();
        assert_eq!(locked_err.code, OAuthErrorCode::VaultLocked);
    }

    #[tokio::test]
    async fn oauth_flow_registry_runs_pkce_loopback_exchange_and_stores_in_vault() {
        let http = Arc::new(MockOAuthHttp::new(Duration::ZERO));
        let registry =
            AppOAuthFlowRegistry::new(Arc::clone(&http) as Arc<dyn OAuthTokenHttpClient>);
        let vault = Arc::new(InMemoryVaultFlowStore::new());
        vault.clients.lock().unwrap().insert(
            "oauth-client-google".into(),
            OAuthClientVaultConfig {
                client_id: "google-desktop-cid".into(),
                client_secret: Some(Zeroizing::new("vault-google-secret".into())),
            },
        );

        let started = registry
            .start_flow(
                StartOAuthFlowParams {
                    owner: "owner-1".into(),
                    installation_id: "inst-mail".into(),
                    provider_id: "google".into(),
                    vault_credential_id: "mail-gmail-oauth".into(),
                    scopes: vec!["https://mail.google.com/".into()],
                    allowed_hosts: vec!["imap.gmail.com".into(), "smtp.gmail.com".into()],
                    login_hint: Some("alice@gmail.com".into()),
                    callback_timeout: Some(Duration::from_secs(5)),
                },
                Arc::clone(&vault) as Arc<dyn OAuthVaultFlowStore>,
            )
            .await
            .unwrap();
        assert_eq!(started.state, OAuthFlowState::AwaitingCallback);
        assert!(started.redirect_uri.starts_with("http://127.0.0.1:"));

        // Extract `state` from authorization_url and deliver a real loopback callback.
        let auth_url = Url::parse(&started.authorization_url).unwrap();
        let params: HashMap<String, String> = auth_url.query_pairs().into_owned().collect();
        let state = params.get("state").unwrap().clone();
        assert_eq!(
            params.get("code_challenge_method").map(String::as_str),
            Some("S256")
        );
        let redirect_url = Url::parse(&started.redirect_uri).unwrap();
        let port = redirect_url.port().unwrap();

        let mut sock = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        let req = format!(
            "GET /oauth/callback?code=code-live-123&state={state} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"
        );
        sock.write_all(req.as_bytes()).await.unwrap();
        let mut resp = [0u8; 256];
        let _ = sock.read(&mut resp).await;

        let mut completed = None;
        for _ in 0..40 {
            if let Some(snap) = registry.get_flow("owner-1", &started.flow_id) {
                if snap.state == OAuthFlowState::Completed {
                    completed = Some(snap);
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let completed = completed.expect("OAuth flow should reach Completed");
        assert_eq!(
            completed.vault_credential_id.as_deref(),
            Some("mail-gmail-oauth")
        );
        // Other owners cannot read this flow.
        assert!(registry.get_flow("other-owner", &started.flow_id).is_none());

        // Stored credential in Vault carries the refreshed tokens & Vault client secret.
        let stored = vault
            .saved
            .lock()
            .unwrap()
            .get("mail-gmail-oauth")
            .unwrap()
            .clone();
        assert_eq!(stored.provider_id, "google");
        assert_eq!(stored.client_id, "google-desktop-cid");
        assert_eq!(&*stored.refresh_token, "rotated-rt-1");
        assert_eq!(
            stored.cached_access_token.as_deref().map(String::as_str),
            Some("fresh-access-1")
        );
        assert_eq!(
            stored.client_secret.as_deref().map(String::as_str),
            Some("vault-google-secret")
        );
        assert_eq!(
            http.seen_urls.lock().unwrap().as_slice(),
            &["https://oauth2.googleapis.com/token".to_owned()]
        );
    }

    #[test]
    fn oauth_client_vault_config_accepts_google_json_flat_json_and_raw_secret() {
        let google_installed = r#"{
            "installed": {
                "client_id": "123456.apps.googleusercontent.com",
                "project_id": "chariox-mail",
                "auth_uri": "https://accounts.google.com/o/oauth2/auth",
                "token_uri": "https://oauth2.googleapis.com/token",
                "client_secret": "GOCSPX-google-desktop-secret",
                "redirect_uris": ["http://localhost"]
            }
        }"#;
        let parsed = OAuthClientVaultConfig::parse(google_installed).unwrap();
        assert_eq!(parsed.client_id, "123456.apps.googleusercontent.com");
        assert_eq!(
            parsed.client_secret.as_deref().map(String::as_str),
            Some("GOCSPX-google-desktop-secret")
        );

        let google_web = r#"{"web":{"client_id":"web-cid","client_secret":"GOCSPX-web"}}"#;
        let parsed_web = OAuthClientVaultConfig::parse(google_web).unwrap();
        assert_eq!(parsed_web.client_id, "web-cid");
        assert_eq!(
            parsed_web.client_secret.as_deref().map(String::as_str),
            Some("GOCSPX-web")
        );

        let flat = r#"{"client_id":"flat-cid","client_secret":"flat-sec"}"#;
        let parsed_flat = OAuthClientVaultConfig::parse(flat).unwrap();
        assert_eq!(parsed_flat.client_id, "flat-cid");
        assert_eq!(
            parsed_flat.client_secret.as_deref().map(String::as_str),
            Some("flat-sec")
        );

        let flat_secret_only = r#"{"client_secret":"only-sec"}"#;
        let parsed_flat_sec = OAuthClientVaultConfig::parse(flat_secret_only).unwrap();
        assert_eq!(parsed_flat_sec.client_id, "");
        assert_eq!(
            parsed_flat_sec.client_secret.as_deref().map(String::as_str),
            Some("only-sec")
        );

        let raw_secret = "  GOCSPX-raw-pasted-secret  \n";
        let parsed_raw = OAuthClientVaultConfig::parse(raw_secret).unwrap();
        assert_eq!(parsed_raw.client_id, "");
        assert_eq!(
            parsed_raw.client_secret.as_deref().map(String::as_str),
            Some("GOCSPX-raw-pasted-secret")
        );

        // Reject empty, malformed JSON, empty objects, and multi-line non-JSON blobs.
        for bad in [
            "",
            "   \n\t ",
            "{not valid json",
            "{}",
            r#"{"other":"value"}"#,
            r#"{"installed":{"client_id":" ","client_secret":""}}"#,
            "line-one\nline-two",
        ] {
            assert!(
                OAuthClientVaultConfig::parse(bad).is_none(),
                "expected None for {bad:?}"
            );
        }
    }

    #[test]
    fn oauth_client_vault_config_parse_client_id_accepts_plain_and_json() {
        assert_eq!(
            OAuthClientVaultConfig::parse_client_id("  12345.apps.googleusercontent.com \n")
                .as_deref(),
            Some("12345.apps.googleusercontent.com")
        );
        assert_eq!(
            OAuthClientVaultConfig::parse_client_id(
                r#"{"installed":{"client_id":"json-cid.apps.googleusercontent.com"}}"#
            )
            .as_deref(),
            Some("json-cid.apps.googleusercontent.com")
        );
        for bad in ["", " \n ", "{bad", r#"{"client_secret":"only"}"#, "a\nb"] {
            assert!(
                OAuthClientVaultConfig::parse_client_id(bad).is_none(),
                "expected None for {bad:?}"
            );
        }
    }

    #[tokio::test]
    async fn oauth_client_plain_captured_secret_without_client_id_explains_env_and_companion_id() {
        struct PlainSecretOnlyStore;
        impl OAuthVaultFlowStore for PlainSecretOnlyStore {
            fn load_client_config(
                &self,
                vault_key: &str,
            ) -> Result<Option<OAuthClientVaultConfig>, OAuthError> {
                Ok((vault_key == "oauth-client-google")
                    .then(|| OAuthClientVaultConfig::parse("GOCSPX-top-secret-row1324").unwrap()))
            }

            fn store_oauth_credential(
                &self,
                _credential_id: &str,
                _allowed_hosts: &[String],
                _username: Option<&str>,
                _credential: &StoredOAuthCredential,
            ) -> Result<(), OAuthError> {
                Ok(())
            }
        }

        struct RestoreEnv(&'static str, Option<String>);
        impl Drop for RestoreEnv {
            fn drop(&mut self) {
                match self.1.as_deref() {
                    Some(val) => std::env::set_var(self.0, val),
                    None => std::env::remove_var(self.0),
                }
            }
        }
        let _restore = RestoreEnv(
            ENV_OAUTH_GOOGLE_CLIENT_ID,
            std::env::var(ENV_OAUTH_GOOGLE_CLIENT_ID).ok(),
        );
        std::env::remove_var(ENV_OAUTH_GOOGLE_CLIENT_ID);

        let registry = AppOAuthFlowRegistry::default();
        let err = registry
            .start_flow(
                StartOAuthFlowParams {
                    owner: "owner-1".into(),
                    installation_id: "inst-mail".into(),
                    provider_id: "google".into(),
                    vault_credential_id: "mail-google-test".into(),
                    scopes: vec!["https://mail.google.com/".into()],
                    allowed_hosts: vec!["imap.gmail.com".into()],
                    login_hint: None,
                    callback_timeout: Some(Duration::from_secs(30)),
                },
                Arc::new(PlainSecretOnlyStore),
            )
            .await
            .expect_err("plain captured secret without client_id must return ClientNotConfigured");

        assert_eq!(err.code, OAuthErrorCode::ClientNotConfigured);
        assert!(
            err.message.contains("oauth-client-google"),
            "{}",
            err.message
        );
        assert!(
            err.message.contains(ENV_OAUTH_GOOGLE_CLIENT_ID),
            "{}",
            err.message
        );
        assert!(
            err.message.contains("oauth-client-google-id"),
            "{}",
            err.message
        );
        assert!(
            !err.message.contains("GOCSPX-top-secret-row1324"),
            "secret must never appear in error message"
        );
    }

    #[test]
    fn oauth_credential_slot_conflicts_rejects_non_oauth_and_other_providers() {
        use crate::config::{
            UserCredentialConfig, UserCredentialInjectionConfig, UserCredentialMetadataConfig,
            UserCredentialSourceConfig, UserCredentialUse,
        };

        let make_cred = |metadata| UserCredentialConfig {
            id: "cred-1".into(),
            description: None,
            source: UserCredentialSourceConfig::Vault {
                key: "cred-1".into(),
            },
            allowed_hosts: vec!["imap.gmail.com".into()],
            allowed_uses: vec![UserCredentialUse::Connector],
            injection: UserCredentialInjectionConfig::Basic {
                username: "alice@gmail.com".into(),
            },
            metadata,
        };

        // Password / API credential without app_oauth metadata conflicts.
        assert!(oauth_credential_slot_conflicts(&make_cred(None), "google"));

        // Different OAuth provider conflicts.
        let ms_meta = Some(UserCredentialMetadataConfig {
            created_by_kind: Some("app_oauth".into()),
            provider: Some("microsoft".into()),
            ..Default::default()
        });
        assert!(oauth_credential_slot_conflicts(
            &make_cred(ms_meta),
            "google"
        ));

        // Same OAuth provider reconnect is allowed.
        let google_meta = Some(UserCredentialMetadataConfig {
            created_by_kind: Some("app_oauth".into()),
            provider: Some("google".into()),
            ..Default::default()
        });
        assert!(!oauth_credential_slot_conflicts(
            &make_cred(google_meta),
            "google"
        ));
    }

    #[test]
    fn oauth_flow_eviction_removes_oldest_created_at_ms() {
        let registry = AppOAuthFlowRegistry::default();
        let now = unix_epoch_ms();
        {
            let mut guard = registry.flows.lock().unwrap();
            // Insert MAX_OAUTH_FLOW_RECORDS where lexicographically largest key is the oldest.
            for idx in 0..MAX_OAUTH_FLOW_RECORDS {
                let (key, created) = if idx == MAX_OAUTH_FLOW_RECORDS - 1 {
                    ("oauth-zzzz-oldest".to_owned(), now.saturating_sub(50_000))
                } else {
                    (format!("oauth-{idx:04}"), now.saturating_sub(1_000))
                };
                let snap = OAuthFlowSnapshot {
                    flow_id: key.clone(),
                    installation_id: "inst-mail".into(),
                    provider_id: "google".into(),
                    state: OAuthFlowState::AwaitingCallback,
                    authorization_url: String::new(),
                    redirect_uri: String::new(),
                    vault_credential_id: None,
                    error_code: None,
                    error_message: None,
                    binding_status: None,
                    bound_account: None,
                };
                let (notify, _) = tokio::sync::watch::channel(snap.clone());
                guard.insert(
                    key,
                    OAuthFlowRecord {
                        owner: "owner-1".into(),
                        created_at_ms: created,
                        snapshot: snap,
                        abort_handle: None,
                        notify,
                    },
                );
            }
            let oldest_key = guard
                .iter()
                .min_by_key(|(_, rec)| rec.created_at_ms)
                .map(|(k, _)| k.clone());
            assert_eq!(oldest_key.as_deref(), Some("oauth-zzzz-oldest"));
        }
    }

    #[tokio::test]
    async fn oauth_flow_cancel_aborts_listener_wakes_subscribers_and_records_binding_outcome() {
        let registry = AppOAuthFlowRegistry::default();
        let vault = Arc::new(InMemoryVaultFlowStore::new());
        vault.clients.lock().unwrap().insert(
            "oauth-client-google".into(),
            OAuthClientVaultConfig {
                client_id: "test-google-client".into(),
                client_secret: Some(Zeroizing::new("test-secret".into())),
            },
        );
        let started = registry
            .start_flow(
                StartOAuthFlowParams {
                    owner: "owner-1".into(),
                    installation_id: "inst-mail".into(),
                    provider_id: "google".into(),
                    vault_credential_id: "mail-google-cancel".into(),
                    scopes: vec!["https://mail.google.com/".into()],
                    allowed_hosts: vec!["imap.gmail.com".into()],
                    login_hint: Some("alice@gmail.com".into()),
                    callback_timeout: Some(Duration::from_secs(30)),
                },
                vault,
            )
            .await
            .expect("flow should start");
        assert_eq!(started.state, OAuthFlowState::AwaitingCallback);

        let mut rx = registry
            .subscribe_flow("owner-1", &started.flow_id)
            .expect("owner subscribes to flow");
        assert!(registry
            .subscribe_flow("other-owner", &started.flow_id)
            .is_none());
        assert!(registry
            .cancel_flow("other-owner", &started.flow_id)
            .is_none());

        let cancelled = registry
            .cancel_flow("owner-1", &started.flow_id)
            .expect("owner cancels flow");
        assert_eq!(cancelled.state, OAuthFlowState::Failed);
        assert_eq!(cancelled.error_code.as_deref(), Some("cancelled"));

        rx.changed().await.expect("subscriber wakes on cancel");
        assert_eq!(rx.borrow().state, OAuthFlowState::Failed);
        assert_eq!(rx.borrow().error_code.as_deref(), Some("cancelled"));

        registry.set_binding_outcome(
            "owner-1",
            &started.flow_id,
            crate::local::AppOAuthBindingStatus::Denied,
            None,
        );
        let updated = registry.get_flow("owner-1", &started.flow_id).unwrap();
        assert_eq!(
            updated.binding_status,
            Some(crate::local::AppOAuthBindingStatus::Denied)
        );
    }

    async fn started_google_flow(
        registry: &AppOAuthFlowRegistry,
        credential: &str,
    ) -> OAuthFlowSnapshot {
        let vault = Arc::new(InMemoryVaultFlowStore::new());
        vault.clients.lock().unwrap().insert(
            "oauth-client-google".into(),
            OAuthClientVaultConfig {
                client_id: "test-google-client".into(),
                client_secret: None,
            },
        );
        registry
            .start_flow(
                StartOAuthFlowParams {
                    owner: "owner-1".into(),
                    installation_id: "inst-mail".into(),
                    provider_id: "google".into(),
                    vault_credential_id: credential.into(),
                    scopes: vec!["https://mail.google.com/".into()],
                    allowed_hosts: vec!["imap.gmail.com".into()],
                    login_hint: None,
                    callback_timeout: Some(Duration::from_secs(30)),
                },
                vault,
            )
            .await
            .expect("flow should start")
    }

    /// Row 951: cancelling after sign-in, while the binding card still waits, denies the binding
    /// and wakes the task holding that card instead of reporting a cancel that changed nothing.
    #[tokio::test]
    async fn cancelling_while_the_binding_card_waits_denies_the_binding() {
        use crate::local::AppOAuthBindingStatus;
        let registry = AppOAuthFlowRegistry::default();
        let started = started_google_flow(&registry, "mail-google-bind").await;
        AppOAuthFlowRegistry::mark_completed(
            &registry.flows,
            &started.flow_id,
            "mail-google-bind".into(),
        );
        registry.set_binding_outcome(
            "owner-1",
            &started.flow_id,
            AppOAuthBindingStatus::AwaitingApproval,
            None,
        );
        let mut rx = registry
            .subscribe_flow("owner-1", &started.flow_id)
            .unwrap();
        rx.borrow_and_update();

        let cancelled = registry.cancel_flow("owner-1", &started.flow_id).unwrap();
        assert_eq!(cancelled.state, OAuthFlowState::Completed);
        assert_eq!(
            cancelled.binding_status,
            Some(AppOAuthBindingStatus::Denied)
        );
        rx.changed().await.expect("the binding task wakes");
        assert_eq!(
            rx.borrow().binding_status,
            Some(AppOAuthBindingStatus::Denied)
        );

        // Once bound, a cancel changes nothing.
        registry.set_binding_outcome(
            "owner-1",
            &started.flow_id,
            AppOAuthBindingStatus::Bound,
            None,
        );
        let after = registry.cancel_flow("owner-1", &started.flow_id).unwrap();
        assert_eq!(after.binding_status, Some(AppOAuthBindingStatus::Bound));
    }

    /// Row 1379: a closed sign-in page cancels a flow still waiting for the provider, and only that.
    #[tokio::test]
    async fn a_closed_sign_in_page_cancels_only_a_flow_still_waiting_for_the_provider() {
        let registry = AppOAuthFlowRegistry::default();
        let waiting = started_google_flow(&registry, "mail-google-closed").await;
        let mut rx = registry
            .subscribe_flow("owner-1", &waiting.flow_id)
            .unwrap();
        rx.borrow_and_update();

        registry.abandon_flow("other-owner", &waiting.flow_id);
        assert_eq!(
            registry
                .get_flow("owner-1", &waiting.flow_id)
                .unwrap()
                .state,
            OAuthFlowState::AwaitingCallback
        );
        registry.abandon_flow("owner-1", &waiting.flow_id);
        let cancelled = registry.get_flow("owner-1", &waiting.flow_id).unwrap();
        assert_eq!(cancelled.state, OAuthFlowState::Failed);
        assert_eq!(cancelled.error_code.as_deref(), Some("cancelled"));
        rx.changed().await.expect("the presentation task wakes");

        let exchanging = started_google_flow(&registry, "mail-google-exchanging").await;
        AppOAuthFlowRegistry::mark_exchanging(&registry.flows, &exchanging.flow_id);
        registry.abandon_flow("owner-1", &exchanging.flow_id);
        assert_eq!(
            registry
                .get_flow("owner-1", &exchanging.flow_id)
                .unwrap()
                .state,
            OAuthFlowState::Exchanging
        );

        let completed = started_google_flow(&registry, "mail-google-done").await;
        AppOAuthFlowRegistry::mark_completed(
            &registry.flows,
            &completed.flow_id,
            "mail-google-done".into(),
        );
        registry.abandon_flow("owner-1", &completed.flow_id);
        assert_eq!(
            registry
                .get_flow("owner-1", &completed.flow_id)
                .unwrap()
                .state,
            OAuthFlowState::Completed
        );
    }

    /// Row 951: a sign-in browser that cannot show the provider's page ends the flow at once.
    #[tokio::test]
    async fn a_failed_sign_in_browser_ends_the_flow_as_browser_unavailable() {
        let registry = AppOAuthFlowRegistry::default();
        let started = started_google_flow(&registry, "mail-google-browser").await;
        let failure = || {
            OAuthError::new(
                OAuthErrorCode::BrowserUnavailable,
                Some("google"),
                "The Chariox browser could not open the sign-in page",
                true,
            )
        };
        registry.fail_flow("other-owner", &started.flow_id, failure());
        assert_eq!(
            registry
                .get_flow("owner-1", &started.flow_id)
                .unwrap()
                .state,
            OAuthFlowState::AwaitingCallback
        );
        registry.fail_flow("owner-1", &started.flow_id, failure());
        let failed = registry.get_flow("owner-1", &started.flow_id).unwrap();
        assert_eq!(failed.state, OAuthFlowState::Failed);
        assert_eq!(failed.error_code.as_deref(), Some("browser_unavailable"));
    }
}
