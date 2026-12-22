// SPDX-License-Identifier: AGPL-3.0-only

//! MP-08/MP-11: same-machine carrier for the paired web terminal.
//!
//! A relay-authenticated browser mints a short single-use grant over its
//! existing encrypted relay lane. It then upgrades a literal loopback WebSocket
//! that admits only the paired Cloud Origin, proves possession of the grant and
//! of the browser key bound into its relay identity, and from then on speaks the
//! same encrypted relay client frames. Requests and subscriptions reuse the
//! relay dispatch, command cache and event log, so the carrier adds no
//! authority. The kernel's CLI listener keeps refusing every browser Origin.

use std::collections::BTreeMap;

use base64::Engine;
use chariox_relay::auth::RelaySubjectKind;
use chariox_relay::protocol::RelayCallerIdentity;
use rand::RngCore;
use tokio::net::TcpListener;

use super::request_errors::relay_error;
use super::*;

mod admission;
pub(super) mod direct_renew;
mod leases;
pub(crate) mod local_ui;
pub(super) mod port_mapping;
pub(super) mod rtc;
mod session;
pub(super) mod signal;
#[cfg(test)]
mod tests;

pub(crate) const LOCAL_BROWSER_PATH: &str = "/v1/browser";
const LOCAL_BROWSER_PORT_ENV: &str = "CHARIOX_KERNEL_BROWSER_PORT";
const GRANT_TTL_MS: u64 = 30_000;
/// Cloud stamps identity expiry on its clock and this kernel reads it on the
/// user's clock. On a machine behind Cloud (VMs, WSL, no NTP) a fresh 30-second
/// identity looks longer; the allowance keeps it short without extending any
/// lease past the identity's expiry.
const CLOCK_SKEW_ALLOWANCE_MS: u64 = 10_000;
const MAX_OUTSTANDING_GRANTS: usize = 64;
const AUTHORITY_POLL_INTERVAL: Duration = Duration::from_millis(250);

/// What a direct session was admitted under. Any change closes the session.
#[derive(Debug, Clone, PartialEq, Eq)]
struct LocalBrowserAuthority {
    realm_id: String,
    account_id: String,
    user_id: String,
    origin: String,
    relay_public_key: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LocalDirectClient {
    Browser,
    Terminal,
}

#[derive(Debug, Clone)]
struct LocalBrowserGrant {
    lease_id: String,
    client: LocalDirectClient,
    identity: RelayCallerIdentity,
    thumbprint: String,
    authority: LocalBrowserAuthority,
    expires_at_ms: u64,
    /// Unified same-machine Mode A session admitted via local OS-user bootstrap cookie
    /// without Cloud relay tokens or 30 s Cloud lease expiry.
    local_ui: bool,
}

#[derive(Debug, Clone)]
struct LocalBrowserEndpoint {
    port: u16,
    epoch: String,
}

pub(crate) struct LocalBrowserDirect {
    router: Arc<CommandRouter>,
    command_sequence: Arc<AtomicU64>,
    event_runtime: Arc<RelayEventRuntime>,
    command_result_cache: RelayCommandResultCache,
    shutdown: watch::Receiver<bool>,
    port: Option<u16>,
    endpoint: Mutex<Option<LocalBrowserEndpoint>>,
    bound: mpsc::UnboundedSender<(TcpListener, LocalBrowserEndpoint)>,
    grants: std::sync::Mutex<BTreeMap<String, LocalBrowserGrant>>,
    leases: std::sync::Mutex<BTreeMap<String, leases::LocalBrowserLease>>,
    authority: watch::Sender<Option<LocalBrowserAuthority>>,
    authority_watch: std::sync::Once,
    pub(super) presence: std::sync::OnceLock<super::cloud_presence::DirectPresence>,
    /// Start gates of the requests every session has running; revocation cancels the ones that have not begun.
    start_gates: std::sync::Mutex<StartGateRegistry>,
    next_gate_session: std::sync::atomic::AtomicU64,
    #[cfg(test)]
    frame_pause: tokio::sync::Mutex<
        Option<(
            tokio::sync::oneshot::Sender<()>,
            tokio::sync::oneshot::Receiver<()>,
        )>,
    >,
    rtc: rtc::RtcEndpoint,
    ice_servers: std::sync::Mutex<Vec<chariox_relay::protocol::RelayIceServer>>,
    local_ui: std::sync::Mutex<Option<Arc<local_ui::LocalUiState>>>,
}

impl LocalBrowserDirect {
    pub(super) fn set_ice_servers(&self, servers: Vec<chariox_relay::protocol::RelayIceServer>) {
        if let Ok(mut guard) = self.ice_servers.lock() {
            *guard = servers;
        }
    }

    pub(super) fn ice_servers(&self) -> Vec<chariox_relay::protocol::RelayIceServer> {
        self.ice_servers
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }
    pub(super) fn warm_direct_endpoint(self: &Arc<Self>, relay_url: String) {
        let direct = Arc::clone(self);
        tokio::spawn(async move {
            direct
                .rtc
                .warm_reflexive(Arc::downgrade(&direct), relay_url)
                .await;
        });
    }

    pub(super) async fn wait_stopped(&self) {
        self.rtc.wait_stopped().await;
    }

    pub(super) fn new(
        router: Arc<CommandRouter>,
        command_sequence: Arc<AtomicU64>,
        event_runtime: Arc<RelayEventRuntime>,
        command_result_cache: RelayCommandResultCache,
        shutdown: watch::Receiver<bool>,
    ) -> Arc<Self> {
        Self::with_port(
            router,
            command_sequence,
            event_runtime,
            command_result_cache,
            shutdown,
            configured_port(std::env::var(LOCAL_BROWSER_PORT_ENV).ok().as_deref()),
            rtc::RtcEndpoint::new(
                configured_port(std::env::var(rtc::UDP_PORT_ENV).ok().as_deref()),
                Arc::new(rtc::host_addresses),
            ),
        )
    }

    fn with_port(
        router: Arc<CommandRouter>,
        command_sequence: Arc<AtomicU64>,
        event_runtime: Arc<RelayEventRuntime>,
        command_result_cache: RelayCommandResultCache,
        shutdown: watch::Receiver<bool>,
        port: Option<u16>,
        rtc: rtc::RtcEndpoint,
    ) -> Arc<Self> {
        let authority = current_authority(&router.relay_config_snapshot());
        let (bound, bound_rx) = mpsc::unbounded_channel();
        let direct = Arc::new(Self {
            router,
            command_sequence,
            event_runtime,
            command_result_cache,
            shutdown,
            port,
            endpoint: Mutex::new(None),
            bound,
            grants: std::sync::Mutex::new(BTreeMap::new()),
            leases: std::sync::Mutex::new(BTreeMap::new()),
            authority: watch::channel(authority.clone()).0,
            authority_watch: std::sync::Once::new(),
            presence: std::sync::OnceLock::new(),
            start_gates: std::sync::Mutex::new(StartGateRegistry {
                authority,
                gates: Vec::new(),
            }),
            next_gate_session: std::sync::atomic::AtomicU64::new(1),
            #[cfg(test)]
            frame_pause: tokio::sync::Mutex::new(None),
            rtc,
            ice_servers: std::sync::Mutex::new(Vec::new()),
            local_ui: std::sync::Mutex::new(None),
        });
        // A logout, re-pairing or key change cuts the queue before its own call returns; the poll below only backstops.
        let weak = Arc::downgrade(&direct);
        direct.router.observe_relay_config_updates(move |_| {
            if let Some(direct) = weak.upgrade() {
                direct.refresh_authority();
            }
        });
        // Spawned here rather than on bind: the accept loop dispatches requests
        // that can issue grants, so it must not be part of `ensure_endpoint`.
        tokio::spawn(admission::run_when_bound(Arc::downgrade(&direct), bound_rx));
        direct
    }

    pub(super) async fn start_local_ui_from_env(
        self: &Arc<Self>,
    ) -> Option<local_ui::LocalUiHandle> {
        let ui_dir = std::env::var(local_ui::LOCAL_UI_DIR_ENV).ok()?;
        let ui_dir = ui_dir.trim();
        if ui_dir.is_empty() {
            return None;
        }
        let endpoint_path = local_ui::default_endpoint_file_path();
        match self
            .enable_local_ui(std::path::PathBuf::from(ui_dir), endpoint_path)
            .await
        {
            Ok(handle) => {
                crate::logging::info_with_fields(
                    "daemon.local_ui",
                    "unified local ui carrier listening",
                    serde_json::json!({
                        "port": handle.port(),
                        "ui_dir": ui_dir,
                    }),
                );
                Some(handle)
            }
            Err(error) => {
                crate::logging::warn_with_fields(
                    "daemon.local_ui",
                    "local ui mode unavailable",
                    serde_json::json!({"ui_dir": ui_dir, "error": error}),
                );
                None
            }
        }
    }

    pub(super) async fn enable_local_ui(
        self: &Arc<Self>,
        ui_root: std::path::PathBuf,
        endpoint_path: std::path::PathBuf,
    ) -> Result<local_ui::LocalUiHandle, String> {
        let canonical = local_ui::validate_ui_root(&ui_root)?;
        let endpoint = self
            .ensure_endpoint()
            .await
            .map_err(|error| error.message)?;
        let state = Arc::new(local_ui::LocalUiState::new(
            canonical,
            endpoint.port,
            endpoint.epoch,
        ));
        let handle = local_ui::build_handle(self, &state, endpoint_path)?;
        *self.local_ui.lock().expect("local ui state poisoned") = Some(state);
        Ok(handle)
    }

    fn local_ui_state(&self) -> Option<Arc<local_ui::LocalUiState>> {
        self.local_ui
            .lock()
            .expect("local ui state poisoned")
            .clone()
    }

    fn clear_local_ui_if_matching(&self, state_ptr: usize) {
        let mut guard = self.local_ui.lock().expect("local ui state poisoned");
        if guard
            .as_ref()
            .is_some_and(|state| Arc::as_ptr(state) as usize == state_ptr)
        {
            *guard = None;
        }
    }

    /// Issues a grant for the relay-verified browser identity. The caller has
    /// already proven that the request was encrypted with the identity's key.
    pub(super) async fn issue_grant(
        self: &Arc<Self>,
        identity: &RelayCallerIdentity,
    ) -> Result<serde_json::Value, RelayError> {
        self.issue_client_grant(identity, LocalDirectClient::Browser)
            .await
    }

    pub(super) async fn issue_terminal_grant(
        self: &Arc<Self>,
        identity: &RelayCallerIdentity,
    ) -> Result<serde_json::Value, RelayError> {
        self.issue_client_grant(identity, LocalDirectClient::Terminal)
            .await
    }

    /// Direct WebRTC grant for CLI and native provider TUIs: shares the exact
    /// same `RtcEndpoint`, key-proof handshake, liveness, and relay lease renewal
    /// path as browser direct sessions.
    pub(super) async fn issue_terminal_rtc_grant(
        self: &Arc<Self>,
        identity: &RelayCallerIdentity,
        offer: &str,
    ) -> Result<serde_json::Value, RelayError> {
        self.watch_authority_once();
        let (grant, authority) = self.mint_grant(identity, LocalDirectClient::Terminal)?;
        let (answer, epoch) = self
            .rtc
            .accept(
                Arc::downgrade(self),
                offer,
                &grant.lease_id,
                rtc::IcePhase::Turn,
            )
            .await
            .inspect_err(|_| self.forget_grant(&grant.lease_id))?;
        Ok(serde_json::json!({"LocalTerminalConnectIssued": {
            "answer": answer,
            "grant": grant.lease_id,
            "kernel_id": self.router.relay_daemon_id(),
            "endpoint_epoch": epoch,
            "paired_origin": authority.origin,
            "expires_at_ms": grant.expires_at_ms,
            "expires_in_ms": grant.expires_at_ms.saturating_sub(crate::session::unix_epoch_ms()),
        }}))
    }

    async fn issue_client_grant(
        self: &Arc<Self>,
        identity: &RelayCallerIdentity,
        client: LocalDirectClient,
    ) -> Result<serde_json::Value, RelayError> {
        self.watch_authority_once();
        let (grant, authority) = self.mint_grant(identity, client)?;
        let endpoint = self
            .ensure_endpoint()
            .await
            .inspect_err(|_| self.forget_grant(&grant.lease_id))?;
        let mut issued = serde_json::json!({
            "endpoint": format!("ws://127.0.0.1:{}{LOCAL_BROWSER_PATH}", endpoint.port),
            "grant": grant.lease_id,
            "kernel_id": self.router.relay_daemon_id(),
            "endpoint_epoch": endpoint.epoch,
            "expires_at_ms": grant.expires_at_ms,
            // c#794 review (row 236): how long the grant lasts from now, independent of any clock but the kernel's own.
            "expires_in_ms": grant.expires_at_ms.saturating_sub(crate::session::unix_epoch_ms()),
        });
        let name = match client {
            LocalDirectClient::Browser => "LocalBrowserConnectIssued",
            LocalDirectClient::Terminal => {
                issued["paired_origin"] = serde_json::json!(authority.origin);
                "LocalTerminalConnectIssued"
            }
        };
        Ok(serde_json::json!({name: issued}))
    }

    /// Protocol 917: the browser's WebRTC offer, carried by the relay-verified
    /// identity, earns a grant redeemable only on the data channel it describes.
    pub(super) async fn issue_rtc_grant(
        self: &Arc<Self>,
        identity: &RelayCallerIdentity,
        offer: &str,
    ) -> Result<serde_json::Value, RelayError> {
        self.issue_screen_grant(identity, offer, rtc::IcePhase::Turn)
            .await
    }

    async fn issue_screen_grant(
        self: &Arc<Self>,
        identity: &RelayCallerIdentity,
        offer: &str,
        ice: rtc::IcePhase,
    ) -> Result<serde_json::Value, RelayError> {
        self.watch_authority_once();
        let (grant, _) = self.mint_grant(identity, LocalDirectClient::Browser)?;
        let (answer, epoch) = self
            .rtc
            .accept(Arc::downgrade(self), offer, &grant.lease_id, ice)
            .await
            .inspect_err(|_| self.forget_grant(&grant.lease_id))?;
        Ok(serde_json::json!({"LocalBrowserConnectIssued": {
            "answer": answer,
            "grant": grant.lease_id,
            "kernel_id": self.router.relay_daemon_id(),
            "endpoint_epoch": epoch,
            "expires_at_ms": grant.expires_at_ms,
            "expires_in_ms": grant.expires_at_ms.saturating_sub(crate::session::unix_epoch_ms()),
        }}))
    }

    /// Checks the caller and stores a fresh single-use grant for it.
    fn mint_grant(
        &self,
        identity: &RelayCallerIdentity,
        client: LocalDirectClient,
    ) -> Result<(LocalBrowserGrant, LocalBrowserAuthority), RelayError> {
        let authority = self
            .refresh_authority()
            .ok_or_else(|| unavailable("this kernel is not paired with a Cloud origin"))?;
        let now_ms = crate::session::unix_epoch_ms();
        let thumbprint = identity.public_key_thumbprint.clone().unwrap_or_default();
        if identity.subject_kind != RelaySubjectKind::Client
            || identity.user_id.is_none()
            || identity.realm_id != authority.realm_id
            || thumbprint.is_empty()
        {
            return Err(relay_error(
                "unauthorized",
                "local browser connect requires a live paired terminal identity",
                false,
            ));
        }
        let expires_at_ms = client_identity_deadline(identity, now_ms, client).ok_or_else(|| {
            relay_error(
                "unauthorized",
                "local browser connect requires a live 30-second relay identity; check that the system clock is synchronized",
                false,
            )
        })?;
        let lease_id = random_token();
        let grant = LocalBrowserGrant {
            lease_id: lease_id.clone(),
            client,
            identity: identity.clone(),
            thumbprint,
            authority: authority.clone(),
            expires_at_ms,
            local_ui: false,
        };
        let mut grants = self.grants.lock().expect("local browser grants poisoned");
        grants.retain(|_, grant| grant.expires_at_ms > now_ms);
        while grants.len() >= MAX_OUTSTANDING_GRANTS {
            let oldest = grants
                .iter()
                .min_by_key(|(_, grant)| grant.expires_at_ms)
                .map(|(id, _)| id.clone());
            match oldest {
                Some(id) => grants.remove(&id),
                None => break,
            };
        }
        grants.insert(lease_id, grant.clone());
        Ok((grant, authority))
    }

    fn forget_grant(&self, grant: &str) {
        self.grants
            .lock()
            .expect("local browser grants poisoned")
            .remove(grant);
    }

    /// Single-use redemption: a grant is removed before it is checked.
    fn redeem_grant(
        &self,
        grant: &str,
        thumbprint: &str,
    ) -> Result<LocalBrowserGrant, &'static str> {
        let redeemed = self
            .grants
            .lock()
            .expect("local browser grants poisoned")
            .remove(grant)
            .ok_or("local browser grant is unknown or already used")?;
        if redeemed.expires_at_ms <= crate::session::unix_epoch_ms() {
            return Err("local browser grant has expired");
        }
        if redeemed.thumbprint != thumbprint {
            return Err("local browser key does not match its grant");
        }
        if self.authority.borrow().as_ref() != Some(&redeemed.authority) {
            return Err("local browser authority changed after the grant was issued");
        }
        Ok(redeemed)
    }

    async fn ensure_endpoint(self: &Arc<Self>) -> Result<LocalBrowserEndpoint, RelayError> {
        let mut endpoint = self.endpoint.lock().await;
        if let Some(endpoint) = endpoint.as_ref() {
            return Ok(endpoint.clone());
        }
        let port = self
            .port
            .ok_or_else(|| unavailable("local browser connections are disabled on this kernel"))?;
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port))
            .await
            .map_err(|error| {
                crate::logging::warn_with_fields(
                    "daemon.local_browser",
                    "local browser endpoint unavailable",
                    serde_json::json!({"port": port, "error": error.to_string()}),
                );
                unavailable("local browser endpoint port is unavailable")
            })?;
        let bound = LocalBrowserEndpoint {
            port: listener
                .local_addr()
                .map_err(|_| unavailable("local browser endpoint port is unavailable"))?
                .port(),
            epoch: random_token(),
        };
        crate::logging::info_with_fields(
            "daemon.local_browser",
            "local browser endpoint listening",
            serde_json::json!({"port": bound.port}),
        );
        self.bound
            .send((listener, bound.clone()))
            .map_err(|_| unavailable("local browser endpoint is shutting down"))?;
        *endpoint = Some(bound.clone());
        Ok(bound)
    }

    /// Starts the revocation watch with the first grant of either carrier, so
    /// a kernel that is only reached over the data channel retires its
    /// sessions too, and a kernel nobody connects to polls nothing.
    fn watch_authority_once(self: &Arc<Self>) {
        self.authority_watch.call_once(|| {
            tokio::spawn(Self::watch_authority(Arc::downgrade(self)));
        });
    }

    /// Revocation: logout, re-pairing to another account or realm, Cloud
    /// origin change, or kernel key rotation retires every direct session.
    async fn watch_authority(direct: std::sync::Weak<Self>) {
        let Some(mut shutdown) = direct.upgrade().map(|direct| direct.shutdown.clone()) else {
            return;
        };
        loop {
            tokio::select! {
                _ = shutdown.changed() => return,
                _ = sleep(AUTHORITY_POLL_INTERVAL) => {}
            }
            if *shutdown.borrow() {
                return;
            }
            let Some(direct) = direct.upgrade() else {
                return;
            };
            direct.refresh_authority();
        }
    }

    /// A session's request is waiting for its command lane; revocation can cancel it until the lane takes it.
    fn next_gate_session(&self) -> u64 {
        self.next_gate_session
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    }

    #[cfg(test)]
    async fn pause_next_frame_for_test(
        &self,
    ) -> (
        tokio::sync::oneshot::Receiver<()>,
        tokio::sync::oneshot::Sender<()>,
    ) {
        let (entered, reached) = tokio::sync::oneshot::channel();
        let (release, resume) = tokio::sync::oneshot::channel();
        *self.frame_pause.lock().await = Some((entered, resume));
        (reached, release)
    }

    #[cfg(test)]
    async fn await_frame_for_test(&self) {
        let pause = self.frame_pause.lock().await.take();
        if let Some((entered, resume)) = pause {
            let _ = entered.send(());
            let _ = resume.await;
        }
    }

    /// A session's request is waiting for its command lane; revocation can cancel it until the lane takes it.
    /// `admitted` is the authority the session was admitted under. Registration and revocation share one lock and one
    /// authority, so a request that was admitted before a logout but registers after it is cancelled here, not left
    /// able to begin.
    fn register_start_gate(
        &self,
        session: u64,
        admitted: &LocalBrowserAuthority,
        gate: crate::runtime::start_gate::StartGate,
    ) {
        let mut registry = self.start_gates.lock().expect("start gates poisoned");
        if registry.authority.as_ref() != Some(admitted) {
            gate.cancel();
            return;
        }
        if registry.gates.len() >= 64 {
            registry
                .gates
                .retain(|(_, gate)| crate::runtime::start_gate::StartGate::is_waiting(gate));
        }
        registry.gates.push((session, gate));
    }

    /// One session ended on its own (its lease ran out): the mutations it queued that have not begun never will.
    /// Other sessions, whose authority did not change, keep theirs.
    fn cancel_session_start_gates(&self, session: u64) {
        let mut registry = self.start_gates.lock().expect("start gates poisoned");
        registry.gates.retain(|(owner, gate)| {
            if *owner == session {
                gate.cancel();
                false
            } else {
                true
            }
        });
    }

    /// Publishes the current pairing authority; a change retires every session and cancels every request that has not
    /// begun, before this returns. Held under the registry lock, so no registration slips in between the two.
    fn refresh_authority(&self) -> Option<LocalBrowserAuthority> {
        let mut registry = self.start_gates.lock().expect("start gates poisoned");
        let next = current_authority(&self.router.relay_config_snapshot());
        if registry.authority != next {
            registry.authority = next.clone();
            for (_, gate) in registry.gates.drain(..) {
                gate.cancel();
            }
        }
        self.authority.send_if_modified(|current| {
            if *current == next {
                return false;
            }
            *current = next.clone();
            true
        });
        next
    }
}

/// The start gates of the requests the direct sessions have running, under the authority they were admitted under.
struct StartGateRegistry {
    authority: Option<LocalBrowserAuthority>,
    gates: Vec<(u64, crate::runtime::start_gate::StartGate)>,
}

fn current_authority(config: &crate::config::DaemonConfig) -> Option<LocalBrowserAuthority> {
    let profile = config.cloud_relay.as_ref()?;
    if profile.kernel_unlinked || profile.kernel_removal_pending {
        return None;
    }
    Some(LocalBrowserAuthority {
        realm_id: profile.realm_id.clone(),
        account_id: profile.account_id.clone(),
        user_id: profile.user_id.clone(),
        origin: paired_cloud_origin(&profile.api_url)?,
        relay_public_key: config.relay_public_key.clone(),
    })
}

/// The exact web Origin of the paired Cloud: HTTPS, or HTTP on loopback for
/// local development. Anything else is not a browser origin we admit.
pub(crate) fn paired_cloud_origin(api_url: &str) -> Option<String> {
    let url = url::Url::parse(api_url).ok()?;
    let loopback = matches!(
        url.host(),
        Some(url::Host::Ipv4(ip)) if ip.is_loopback()
    ) || url.host_str() == Some("localhost");
    if url.scheme() != "https" && !(url.scheme() == "http" && loopback) {
        return None;
    }
    let origin = url.origin();
    origin.is_tuple().then(|| origin.ascii_serialization())
}

/// Ephemeral by default so every kernel on a machine gets its own endpoint;
/// the grant carries the bound URL.
fn configured_port(value: Option<&str>) -> Option<u16> {
    match value.map(str::trim) {
        None | Some("") => Some(0),
        Some("off") => None,
        Some(value) => value.parse::<u16>().ok(),
    }
}

/// The lease a short, live relay identity earns at `now_ms`: at most
/// `GRANT_TTL_MS` and never past the identity's expiry. `None` when the
/// identity is expired or long-lived even allowing for clock skew.
fn short_identity_deadline(identity: &RelayCallerIdentity, now_ms: u64) -> Option<u64> {
    let short =
        identity.expires_at_ms <= now_ms.saturating_add(GRANT_TTL_MS + CLOCK_SKEW_ALLOWANCE_MS);
    (identity.expires_at_ms > now_ms && short)
        .then(|| identity.expires_at_ms.min(now_ms + GRANT_TTL_MS))
}

fn random_token() -> String {
    let mut bytes = [0_u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn unavailable(message: &str) -> RelayError {
    relay_error("local_browser_unavailable", message, false)
}

// MP-08/MP-11 protocol 520: an explicit terminal lease is short even when
// the CLI's bound relay identity is long-lived. Every extension re-enters the
// authenticated relay dispatcher; the direct session cannot renew itself.
fn client_identity_deadline(
    identity: &RelayCallerIdentity,
    now: u64,
    client: LocalDirectClient,
) -> Option<u64> {
    match client {
        LocalDirectClient::Browser => short_identity_deadline(identity, now),
        LocalDirectClient::Terminal => (identity.expires_at_ms > now)
            .then(|| identity.expires_at_ms.min(now.saturating_add(GRANT_TTL_MS))),
    }
}
