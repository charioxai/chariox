// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Generic permissioned outbound TCP/TLS connections, DNS lookups (MX/SRV/TXT),
//! and Vault-backed App account secret injection for v2 Node Apps
//! (`brokerContract: "1.2.0"`, `capabilities.tcp`).
//!
//! Protocol-agnostic: no IMAP, SMTP, MIME, or other application protocol logic
//! lives here. Apps speak their own protocols over the brokered socket.
pub mod calendar;
pub mod dns;
pub mod fence;
pub mod policy;
pub mod stream;
#[cfg(test)]
mod tests;

use crate::durable_state::app_accounts::{AccountAuthKind, AccountBinding};
use crate::durable_state::DurableKernelStateStore;
use crate::runtime::app_lifecycle::EventConfig;
use crate::runtime::app_oauth::{
    OAuthCredentialStore, OAuthError, OAuthErrorCode, OAuthTokenManager, StoredOAuthCredential,
    UreqOAuthHttpClient,
};
use base64::Engine;
use chariox_app_package::VerifiedApp;
use chariox_app_runtime::wire::RemoteError;
use chariox_app_runtime::worker_peer::{BrokerCancellation, BrokerRequest};
use chariox_app_runtime::worker_process::PrivateData;
use policy::AppTcpPolicy;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;
use stream::{ManagedStream, ReadOutcome, StreamTransport, TlsTransport};
use tokio::net::TcpStream;
use zeroize::Zeroizing;

type AccountStreamKey = (String, String, String);
type AccountStreamMap = BTreeMap<AccountStreamKey, Vec<Weak<ManagedStream>>>;
type SecretLookupResult = Result<(Option<String>, Zeroizing<String>), (&'static str, String)>;

/// Process-wide registry mapping `(owner, installation, account_label)` to live
/// bound `ManagedStream` instances so revoking or replacing an account binding
/// immediately clears secret substitutions and aborts live streams.
fn account_stream_registry() -> &'static Mutex<AccountStreamMap> {
    static REGISTRY: OnceLock<Mutex<AccountStreamMap>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(BTreeMap::new()))
}

pub fn register_account_stream(
    owner: &str,
    installation: &str,
    account: &str,
    stream: &Arc<ManagedStream>,
) {
    let mut guard = account_stream_registry()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let entry = guard
        .entry((
            owner.to_owned(),
            installation.to_owned(),
            account.to_owned(),
        ))
        .or_default();
    entry.retain(|weak| weak.strong_count() > 0);
    entry.push(Arc::downgrade(stream));
}

pub fn fence_account_streams(owner: &str, installation: &str, account: &str) {
    let streams = {
        let mut guard = account_stream_registry()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.remove(&(
            owner.to_owned(),
            installation.to_owned(),
            account.to_owned(),
        ))
    };
    if let Some(list) = streams {
        for weak in list {
            if let Some(stream) = weak.upgrade() {
                stream.fence_account_revocation();
            }
        }
    }
}

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const READ_DEFAULT_TIMEOUT_MS: u64 = 30_000;
const READ_MAX_TIMEOUT_MS: u64 = 120_000;
const MAX_STREAMS_PER_WORKER: usize = 32;

/// Vault secret provider for `tcp.bind_account`.
pub trait TcpAccountVault: Send + Sync {
    fn secret(&self, credential_id: &str, host: &str, port: u16) -> SecretLookupResult;

    fn update_secret(
        &self,
        _credential_id: &str,
        _host: &str,
        _port: u16,
        _new_secret: &str,
    ) -> Result<(), (&'static str, String)> {
        Ok(())
    }
}

pub struct KernelTcpAccountVault(pub EventConfig);

impl KernelTcpAccountVault {
    fn open_service(&self) -> Result<crate::secret::RuntimeSecretService, (&'static str, String)> {
        let config = self.0.get().ok_or((
            "ACCOUNT_UNAVAILABLE",
            "Kernel secret service unavailable".into(),
        ))?;
        crate::secret::RuntimeSecretService::with_vault_config(
            crate::credential::load_user_credentials().map_err(|_| {
                (
                    "ACCOUNT_UNAVAILABLE",
                    "Failed to load user credentials".into(),
                )
            })?,
            &config.snapshot().user_config.credential_vault,
        )
        .map_err(|_| {
            (
                "ACCOUNT_UNAVAILABLE",
                "Failed to initialize Vault service".into(),
            )
        })
    }
}

impl TcpAccountVault for KernelTcpAccountVault {
    fn secret(
        &self,
        credential_id: &str,
        host: &str,
        port: u16,
    ) -> Result<(Option<String>, Zeroizing<String>), (&'static str, String)> {
        self.open_service()?
            .app_tcp_account_secret(credential_id, host, port)
            .map_err(|error| ("ACCOUNT_UNAVAILABLE", error.to_string()))
    }

    fn update_secret(
        &self,
        credential_id: &str,
        host: &str,
        port: u16,
        new_secret: &str,
    ) -> Result<(), (&'static str, String)> {
        self.open_service()?
            .update_app_tcp_account_secret(credential_id, host, port, new_secret)
            .map_err(|error| ("ACCOUNT_UNAVAILABLE", error.to_string()))
    }
}

/// Bridges `TcpAccountVault` to `app_oauth::OAuthCredentialStore` using the
/// peer `(host, port)` validated by `tcp.bind_account`.
struct TcpVaultOAuthStore {
    vault: Arc<dyn TcpAccountVault>,
    endpoints: Mutex<BTreeMap<String, (String, u16)>>,
}

impl TcpVaultOAuthStore {
    fn new(vault: Arc<dyn TcpAccountVault>) -> Self {
        Self {
            vault,
            endpoints: Mutex::new(BTreeMap::new()),
        }
    }

    fn record_endpoint(&self, credential_id: &str, host: &str, port: u16) {
        self.endpoints
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(credential_id.to_owned(), (host.to_owned(), port));
    }

    fn endpoint_for(&self, credential_id: &str) -> Result<(String, u16), OAuthError> {
        self.endpoints
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(credential_id)
            .cloned()
            .ok_or_else(|| {
                OAuthError::new(
                    OAuthErrorCode::ClientNotConfigured,
                    None,
                    "OAuth endpoint context missing for credential",
                    false,
                )
            })
    }
}

impl OAuthCredentialStore for TcpVaultOAuthStore {
    fn load_oauth_credential(
        &self,
        credential_id: &str,
    ) -> Result<StoredOAuthCredential, OAuthError> {
        let (host, port) = self.endpoint_for(credential_id)?;
        let (vault_username, raw) =
            self.vault
                .secret(credential_id, &host, port)
                .map_err(|(_, msg)| {
                    if msg.to_ascii_lowercase().contains("lock") {
                        OAuthError::vault_locked(
                            "Chariox Vault is locked; unlock Vault to refresh OAuth token",
                        )
                    } else {
                        OAuthError::account_unavailable(msg)
                    }
                })?;
        let mut parsed: StoredOAuthCredential =
            serde_json::from_str(raw.as_str()).map_err(|_| {
                OAuthError::reauth_required(
                    None,
                    "Stored OAuth credential payload is malformed; re-authentication required",
                )
            })?;
        if parsed.username.is_none() {
            parsed.username = vault_username;
        }
        Ok(parsed)
    }

    fn save_oauth_credential(
        &self,
        credential_id: &str,
        credential: &StoredOAuthCredential,
    ) -> Result<(), OAuthError> {
        let (host, port) = self.endpoint_for(credential_id)?;
        let serialized = Zeroizing::new(serde_json::to_string(credential).map_err(|_| {
            OAuthError::new(
                OAuthErrorCode::ProviderError,
                Some(&credential.provider_id),
                "Failed to serialize refreshed OAuth credential",
                false,
            )
        })?);
        self.vault
            .update_secret(credential_id, &host, port, serialized.as_str())
            .map_err(|(_, msg)| {
                if msg.to_ascii_lowercase().contains("lock") {
                    OAuthError::vault_locked(
                        "Chariox Vault is locked; unlock Vault to save refreshed OAuth token",
                    )
                } else {
                    OAuthError::account_unavailable(msg)
                }
            })
    }
}

#[derive(Clone)]
pub struct TcpContext {
    pub runtime: tokio::runtime::Handle,
    pub vault: Arc<dyn TcpAccountVault>,
}

#[derive(Clone)]
pub struct AppTcpBroker {
    inner: Arc<AppTcpBrokerInner>,
}

struct AppTcpBrokerInner {
    store: DurableKernelStateStore,
    owner: String,
    installation: String,
    runtime: tokio::runtime::Handle,
    policy: Option<Arc<AppTcpPolicy>>,
    vault: Arc<dyn TcpAccountVault>,
    oauth_store: Arc<TcpVaultOAuthStore>,
    oauth: Arc<OAuthTokenManager>,
    streams: Mutex<BTreeMap<String, Arc<ManagedStream>>>,
    inflight_connects: std::sync::atomic::AtomicUsize,
    draining: std::sync::atomic::AtomicBool,
}

struct InflightConnectGuard(Arc<AppTcpBrokerInner>);

impl Drop for InflightConnectGuard {
    fn drop(&mut self) {
        self.0
            .inflight_connects
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

impl AppTcpBroker {
    pub fn new(
        store: DurableKernelStateStore,
        owner: String,
        installation: String,
        package: &impl VerifiedApp,
        _data: PrivateData,
        context: TcpContext,
    ) -> Result<Self, String> {
        let policy = match &package.manifest().capabilities.tcp {
            Some(access) => Some(Arc::new(AppTcpPolicy::compile(access.clone())?)),
            None => None,
        };
        let oauth_store = Arc::new(TcpVaultOAuthStore::new(Arc::clone(&context.vault)));
        let oauth = Arc::new(OAuthTokenManager::new(
            Arc::clone(&oauth_store) as Arc<dyn OAuthCredentialStore>,
            Arc::new(UreqOAuthHttpClient::from_env()),
        ));
        let inner = Arc::new(AppTcpBrokerInner {
            store,
            owner,
            installation,
            runtime: context.runtime,
            policy,
            vault: context.vault,
            oauth_store,
            oauth,
            streams: Mutex::new(BTreeMap::new()),
            inflight_connects: std::sync::atomic::AtomicUsize::new(0),
            draining: std::sync::atomic::AtomicBool::new(false),
        });
        Ok(Self { inner })
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn for_test(
        store: DurableKernelStateStore,
        owner: String,
        installation: String,
        policy: AppTcpPolicy,
        vault: Arc<dyn TcpAccountVault>,
        oauth_http: Arc<dyn crate::runtime::app_oauth::OAuthTokenHttpClient>,
    ) -> Self {
        let oauth_store = Arc::new(TcpVaultOAuthStore::new(Arc::clone(&vault)));
        let oauth = Arc::new(OAuthTokenManager::new(
            Arc::clone(&oauth_store) as Arc<dyn OAuthCredentialStore>,
            oauth_http,
        ));
        let inner = Arc::new(AppTcpBrokerInner {
            store,
            owner,
            installation,
            runtime: tokio::runtime::Handle::current(),
            policy: Some(Arc::new(policy)),
            vault,
            oauth_store,
            oauth,
            streams: Mutex::new(BTreeMap::new()),
            inflight_connects: std::sync::atomic::AtomicUsize::new(0),
            draining: std::sync::atomic::AtomicBool::new(false),
        });
        Self { inner }
    }

    pub fn begin_draining(&self) {
        self.inner
            .draining
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let streams: Vec<Arc<ManagedStream>> = self
            .inner
            .streams
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .cloned()
            .collect();
        for stream in streams {
            stream.trigger_abort();
        }
    }

    pub async fn drain(&self) {
        let streams: Vec<Arc<ManagedStream>> = {
            let mut guard = self
                .inner
                .streams
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            std::mem::take(&mut *guard).into_values().collect()
        };
        for stream in streams {
            stream.trigger_abort();
            stream.close().await;
        }
    }

    pub async fn dispatch(&self, request: BrokerRequest) -> Result<Value, RemoteError> {
        let Some(policy) = self.inner.policy.clone() else {
            return Err(remote(
                "CAPABILITY_DENIED",
                "App manifest does not declare capabilities.tcp",
            ));
        };
        if self
            .inner
            .draining
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(remote("WORKER_DRAINING", "App worker is shutting down"));
        }
        match request.method.as_str() {
            "dns.resolve_srv" => self.handle_dns_srv(&policy, request.params).await,
            "dns.resolve_mx" => self.handle_dns_mx(&policy, request.params).await,
            "dns.resolve_txt" => self.handle_dns_txt(&policy, request.params).await,
            "tcp.connect" => self.handle_connect(&policy, request.params).await,
            "tcp.upgrade_tls" => self.handle_upgrade_tls(&policy, request.params).await,
            "tcp.calendar_accounts" => Ok(json!(self.calendar_accounts().await?)),
            "tcp.disconnect_calendar" => self.disconnect_calendar(request.params).await,
            "tcp.revoke_account" => self.revoke_account(request.params).await,
            "tcp.bind_account" => self.handle_bind_account(request.params).await,
            "tcp.write" => self.handle_write(request.params).await,
            "tcp.read" => self.handle_read(request.params, request.cancellation).await,
            "tcp.close" => self.handle_close(request.params).await,
            _ => Err(remote(
                "METHOD_UNAVAILABLE",
                "TCP/DNS method is unavailable",
            )),
        }
    }

    async fn handle_dns_srv(
        &self,
        policy: &AppTcpPolicy,
        params: Value,
    ) -> Result<Value, RemoteError> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Params {
            name: String,
        }
        let params: Params = parse_params(params)?;
        let records = dns::resolve_srv(policy, &params.name)
            .await
            .map_err(|(c, m)| remote(c, m))?;
        Ok(json!({ "records": records }))
    }

    async fn handle_dns_mx(
        &self,
        policy: &AppTcpPolicy,
        params: Value,
    ) -> Result<Value, RemoteError> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Params {
            domain: String,
        }
        let params: Params = parse_params(params)?;
        let records = dns::resolve_mx(policy, &params.domain)
            .await
            .map_err(|(c, m)| remote(c, m))?;
        Ok(json!({ "records": records }))
    }

    async fn handle_dns_txt(
        &self,
        policy: &AppTcpPolicy,
        params: Value,
    ) -> Result<Value, RemoteError> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Params {
            name: String,
        }
        let params: Params = parse_params(params)?;
        let records = dns::resolve_txt(policy, &params.name)
            .await
            .map_err(|(c, m)| remote(c, m))?;
        Ok(json!({ "records": records }))
    }

    async fn handle_connect(
        &self,
        policy: &AppTcpPolicy,
        params: Value,
    ) -> Result<Value, RemoteError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Params {
            host: String,
            port: u16,
            #[serde(default = "default_true")]
            tls: bool,
            #[serde(default)]
            sni: Option<String>,
            #[serde(default)]
            timeout_ms: Option<u64>,
        }
        let params: Params = parse_params(params)?;
        policy
            .check_tls_mode(params.tls)
            .map_err(|(c, m)| remote(c, m))?;
        let _connect_guard = {
            let streams = self
                .inner
                .streams
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let inflight = self
                .inner
                .inflight_connects
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let guard = InflightConnectGuard(Arc::clone(&self.inner));
            if streams.len() + inflight + 1 > MAX_STREAMS_PER_WORKER {
                return Err(remote(
                    "STREAM_LIMIT_EXCEEDED",
                    "Too many concurrent TCP streams",
                ));
            }
            guard
        };
        let connect_timeout = params
            .timeout_ms
            .map(|ms| Duration::from_millis(ms.clamp(500, 60_000)))
            .unwrap_or(CONNECT_TIMEOUT);
        let (normalized_host, addrs) = policy
            .resolve_and_validate(&params.host, params.port)
            .await
            .map_err(|(c, m)| remote(c, m))?;
        let mut last_err = None;
        let mut connected = None;
        for addr in addrs {
            match tokio::time::timeout(connect_timeout, TcpStream::connect(addr)).await {
                Ok(Ok(io)) => {
                    let _ = io.set_nodelay(true);
                    connected = Some(io);
                    break;
                }
                Ok(Err(err)) => last_err = Some(err.to_string()),
                Err(_) => last_err = Some("connection timed out".into()),
            }
        }
        let io = connected.ok_or_else(|| {
            remote(
                "CONNECT_FAILED",
                format!(
                    "Failed to connect to {normalized_host}:{}: {}",
                    params.port,
                    last_err.unwrap_or_else(|| "unreachable".into())
                ),
            )
        })?;
        let remote_ip = io
            .peer_addr()
            .map(|a| a.ip().to_string())
            .unwrap_or_else(|_| normalized_host.clone());
        let sni_host = params
            .sni
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&normalized_host);
        let transport = if params.tls {
            let server_name = AppTcpPolicy::server_name(sni_host).map_err(|(c, m)| remote(c, m))?;
            let tls = tokio::time::timeout(
                connect_timeout,
                TlsTransport::handshake(io, Arc::clone(&policy.tls_config), server_name),
            )
            .await
            .map_err(|_| remote("TLS_HANDSHAKE_TIMEOUT", "TLS handshake timed out"))?
            .map_err(|error| {
                remote(
                    "TLS_HANDSHAKE_FAILED",
                    format!("TLS handshake failed: {error}"),
                )
            })?;
            StreamTransport::Tls(Box::new(tls))
        } else {
            StreamTransport::Plain(io)
        };
        let stream_id = format!("tcp-{:016x}", rand::random::<u64>());
        let managed = ManagedStream::spawn(
            &self.inner.runtime,
            normalized_host.clone(),
            params.port,
            transport,
        );
        self.inner
            .streams
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(stream_id.clone(), managed);
        Ok(json!({
            "streamId": stream_id,
            "tls": params.tls,
            "remoteAddress": remote_ip,
            "remotePort": params.port,
            "servername": sni_host,
        }))
    }

    async fn handle_upgrade_tls(
        &self,
        policy: &AppTcpPolicy,
        params: Value,
    ) -> Result<Value, RemoteError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Params {
            stream_id: String,
            #[serde(default)]
            server_name: Option<String>,
        }
        let params: Params = parse_params(params)?;
        if !policy.access.allow_start_tls {
            return Err(remote(
                "STARTTLS_FORBIDDEN",
                "capabilities.tcp.allowStartTls is false",
            ));
        }
        let stream = self.get_stream(&params.stream_id)?;
        let host = params
            .server_name
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&stream.peer_host);
        let server_name = AppTcpPolicy::server_name(host).map_err(|(c, m)| remote(c, m))?;
        stream
            .upgrade_tls(Arc::clone(&policy.tls_config), server_name, CONNECT_TIMEOUT)
            .await
            .map_err(|(c, m)| remote(c, m))?;
        Ok(json!({ "tls": true, "servername": host }))
    }

    /// Binds an owner-granted Vault App account to an active TLS stream and
    /// returns an ephemeral per-stream opaque placeholder. Any subsequent
    /// `tcp.write` containing the placeholder (raw or base64/SASL-encoded) has
    /// the real secret substituted inside the kernel, and `tcp.read` scrubs it.
    async fn handle_bind_account(&self, params: Value) -> Result<Value, RemoteError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Params {
            stream_id: String,
            account_label: String,
            #[serde(default)]
            username: Option<String>,
            #[serde(default)]
            expected_binding_id: Option<String>,
            #[serde(default)]
            calendar: bool,
        }
        let params: Params = parse_params(params)?;
        let stream = self.get_stream(&params.stream_id)?;

        // Must be active TLS before binding any Vault secret.
        if !stream.is_tls() {
            return Err(remote(
                "TLS_REQUIRED",
                "tcp.bind_account requires an active TLS connection",
            ));
        }

        let source = if params.calendar {
            self.calendar_source(
                &params.account_label,
                params.expected_binding_id.as_deref(),
                &stream.peer_host,
                stream.peer_port,
            )
            .await?
        } else {
            self.inner.installation.clone()
        };

        // Register the live stream BEFORE reading the binding or Vault so any
        // concurrent RevokeAppAccount / GrantAppAccount fences this stream
        // instead of racing past between lookup and registration.
        register_account_stream(&self.inner.owner, &source, &params.account_label, &stream);

        // Verify exact (peer_host, peer_port) match and optional expected_binding_id
        // against active GrantAppAccount BEFORE reading Vault.
        let store = self.inner.store.clone();
        let owner = self.inner.owner.clone();
        let installation = source.clone();
        let label = params.account_label.clone();
        let binding: AccountBinding =
            tokio::task::spawn_blocking(move || store.app_account(&owner, &installation, &label))
                .await
                .map_err(|_| remote("STORAGE_UNAVAILABLE", "Account lookup failed"))?
                .map_err(|_| remote("STORAGE_UNAVAILABLE", "Account lookup failed"))?
                .ok_or_else(|| {
                    remote(
                        "ACCOUNT_UNKNOWN",
                        "Account is not bound to this installation",
                    )
                })?;

        if let Some(expected) = params
            .expected_binding_id
            .as_deref()
            .filter(|value| !value.is_empty())
        {
            if binding.vault_binding_id != expected {
                return Err(remote(
                    "BINDING_MISMATCH",
                    format!(
                        "Active binding `{}` for account `{}` does not match expected binding `{expected}`",
                        binding.vault_binding_id, binding.account
                    ),
                ));
            }
        }

        if !binding.matches_tcp_endpoint(&stream.peer_host, stream.peer_port)
            || (params.calendar
                && !calendar::allowed_for_source(
                    &binding,
                    &source,
                    &self.inner.installation,
                    &stream.peer_host,
                    stream.peer_port,
                ))
        {
            return Err(remote(
                "ENDPOINT_NOT_BOUND",
                format!(
                    "Peer {}:{} is not bound for account `{}`",
                    stream.peer_host, stream.peer_port, binding.account
                ),
            ));
        }

        let (vault_username, secret) = if binding.auth_kind == AccountAuthKind::Oauth2 {
            self.inner.oauth_store.record_endpoint(
                &binding.vault_credential_id,
                &stream.peer_host,
                stream.peer_port,
            );
            self.inner
                .oauth
                .access_for_endpoint(
                    &binding.vault_credential_id,
                    &stream.peer_host,
                    &binding.vault_binding_id,
                )
                .await
                .map_err(|err| {
                    let (code, message) = err.to_tcp_vault_error();
                    remote(code, message)
                })?
        } else {
            self.inner
                .vault
                .secret(
                    &binding.vault_credential_id,
                    &stream.peer_host,
                    stream.peer_port,
                )
                .map_err(|(c, m)| remote(c, m))?
        };
        let effective_user = params.username.filter(|u| !u.is_empty()).or(vault_username);
        let placeholder = format!(
            "__CHARIOX_VAULT_SECRET_{:016x}{:016x}__",
            rand::random::<u64>(),
            rand::random::<u64>()
        );
        stream.bind_account_secret(&placeholder, &secret, effective_user.as_deref());
        // If a revocation raced while we were reading the Vault, clear the
        // substitution immediately and reject the bind.
        let recheck_store = self.inner.store.clone();
        let recheck_owner = self.inner.owner.clone();
        let recheck_inst = source;
        let recheck_label = binding.account.clone();
        let still_active = tokio::task::spawn_blocking(move || {
            recheck_store.app_account(&recheck_owner, &recheck_inst, &recheck_label)
        })
        .await
        .ok()
        .and_then(Result::ok)
        .flatten();
        if still_active.as_ref().map(|b| b.vault_binding_id.as_str())
            != Some(binding.vault_binding_id.as_str())
            || (params.calendar && still_active.as_ref() != Some(&binding))
        {
            stream.fence_account_revocation();
            return Err(remote(
                "BINDING_MISMATCH",
                format!(
                    "Account `{}` was revoked or rebound during bind",
                    binding.account
                ),
            ));
        }
        Ok(json!({
            "placeholder": placeholder,
            "username": effective_user,
            "bindingId": binding.vault_binding_id,
            "authKind": binding.auth_kind.as_str(),
        }))
    }

    async fn handle_write(&self, params: Value) -> Result<Value, RemoteError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Params {
            stream_id: String,
            data_base64: String,
        }
        let params: Params = parse_params(params)?;
        let raw_bytes = base64::engine::general_purpose::STANDARD
            .decode(params.data_base64.as_bytes())
            .map_err(|_| remote("INVALID_INPUT", "Invalid base64 in tcp.write"))?;
        let stream = self.get_stream(&params.stream_id)?;
        stream
            .write_all(&raw_bytes)
            .await
            .map_err(|error| remote("IO_ERROR", format!("tcp.write failed: {error}")))?;
        Ok(json!({ "written": raw_bytes.len() }))
    }

    async fn handle_read(
        &self,
        params: Value,
        mut cancellation: BrokerCancellation,
    ) -> Result<Value, RemoteError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Params {
            stream_id: String,
            #[serde(default = "default_read_max")]
            max_bytes: usize,
            #[serde(default = "default_read_timeout")]
            timeout_ms: u64,
        }
        let params: Params = parse_params(params)?;
        if cancellation.is_cancelled() {
            return Err(remote("CANCELLED", "tcp.read cancelled"));
        }
        let stream = self.get_stream(&params.stream_id)?;
        let timeout = Duration::from_millis(params.timeout_ms.clamp(50, READ_MAX_TIMEOUT_MS));
        match stream
            .read_some_cancellable(
                params.max_bytes.clamp(1, 65_536),
                timeout,
                cancellation.cancelled(),
            )
            .await
            .map_err(|(c, m)| remote(c, m))?
        {
            ReadOutcome::Data(scrubbed) => {
                let data_base64 = base64::engine::general_purpose::STANDARD.encode(&scrubbed);
                Ok(json!({ "dataBase64": data_base64, "eof": false }))
            }
            ReadOutcome::Eof => Ok(json!({ "dataBase64": "", "eof": true })),
            ReadOutcome::TimedOut => {
                Ok(json!({ "dataBase64": "", "eof": false, "timedOut": true }))
            }
        }
    }

    async fn handle_close(&self, params: Value) -> Result<Value, RemoteError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Params {
            stream_id: String,
        }
        let params: Params = parse_params(params)?;
        let stream = self.get_stream(&params.stream_id)?;
        stream.close().await;
        self.inner
            .streams
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&params.stream_id);
        Ok(json!({ "closed": true }))
    }

    fn get_stream(&self, id: &str) -> Result<Arc<ManagedStream>, RemoteError> {
        self.inner
            .streams
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .cloned()
            .ok_or_else(|| remote("STREAM_NOT_FOUND", format!("Unknown TCP stream `{id}`")))
    }
}

fn default_true() -> bool {
    true
}

fn default_read_max() -> usize {
    16_384
}

fn default_read_timeout() -> u64 {
    READ_DEFAULT_TIMEOUT_MS
}

fn parse_params<T: serde::de::DeserializeOwned>(params: Value) -> Result<T, RemoteError> {
    serde_json::from_value(params)
        .map_err(|error| remote("INVALID_INPUT", format!("Invalid parameters: {error}")))
}

fn remote(code: &str, message: impl Into<String>) -> RemoteError {
    RemoteError {
        code: code.into(),
        message: message.into(),
        retryable: Some(false),
    }
}
