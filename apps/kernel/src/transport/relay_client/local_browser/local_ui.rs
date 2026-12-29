// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Unified same-machine local UI HTTP & bootstrap layer (Mode A of `local_browser`).
//!
//! Serves locally installed static web UI assets from `CHARIOX_KERNEL_UI_DIR` on the same
//! `127.0.0.1:<port>` listener as `/v1/browser` (`CHARIOX_KERNEL_BROWSER_PORT`). Local OS-user
//! launchers (phone kiosk, `chariox ui`, Electron) mint a single-use 30 s boot ticket using the
//! owner-only `0600` endpoint descriptor, redeem it for an `HttpOnly; SameSite=Strict` session
//! cookie (`chariox_local_ui_session`), and upgrade `ws://127.0.0.1:<port>/v1/browser` with the
//! exact same `LocalChallenge`/`LocalConnect`/`LocalConnected` key-proof handshake — requiring
//! zero Cloud connectivity, zero relay tokens, and zero 30 s Cloud leases.
//!
//! A launcher that starts a browser never puts a secret on its command line
//! (`/proc/<pid>/cmdline` is world-readable): it arms one single-use 30 s launch with the owner
//! secret instead, and the page's first cookie-less `GET /v1/local-ui/session` from a loopback
//! socket owned by the kernel's own OS user claims it (Linux). A launch, like a boot ticket, is
//! used up once its session comes back with a request; until then a page whose answer was lost may
//! ask again.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use chariox_relay::auth::RelaySubjectKind;
use chariox_relay::protocol::RelayCallerIdentity;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::header::{CACHE_CONTROL, CONTENT_TYPE, COOKIE, ORIGIN, SET_COOKIE};
use hyper::{Method, Request, Response, StatusCode};
use serde::{Deserialize, Serialize};

use super::*;

#[path = "phone_timing.rs"]
mod phone_timing;

pub(crate) const LOCAL_UI_DIR_ENV: &str = "CHARIOX_KERNEL_UI_DIR";
pub(crate) const LOCAL_UI_ENDPOINT_FILE_ENV: &str = "CHARIOX_KERNEL_UI_ENDPOINT_FILE";

pub(crate) const LOCAL_UI_TICKET_PATH: &str = "/v1/local-ui/ticket";
pub(crate) const LOCAL_UI_LAUNCH_PATH: &str = "/v1/local-ui/launch";
pub(crate) const LOCAL_UI_SESSION_PATH: &str = "/v1/local-ui/session";
pub(crate) const LOCAL_UI_WS_NONCE_PATH: &str = "/v1/local-ui/ws-nonce";
pub(crate) const LOCAL_UI_CALL_SCREEN_PATH: &str = "/v1/local-ui/call-screen";
pub(crate) const LOCAL_UI_OWNER_HEADER: &str = "x-chariox-local-ui-owner";
pub(crate) const LOCAL_UI_COOKIE_NAME: &str = "chariox_local_ui_session";

const TICKET_TTL_MS: u64 = 30_000;
const WS_NONCE_TTL_MS: u64 = 30_000;
const MAX_TICKETS: usize = 16;
const MAX_SESSIONS: usize = 16;
const MAX_WS_NONCES: usize = 32;
const MAX_JSON_BODY_BYTES: usize = 4096;
/// The longest a page's first answer waits for the card of a call that has just begun to ring.
const CARDS_RAISED_WAIT: Duration = Duration::from_millis(500);
const STATIC_ASSET_PREFIXES: [&str; 6] = [
    "/assets/", "/kernel/", "/react/", "/styles/", "/vendor/", "/ui/",
];

#[derive(Debug, Serialize, Deserialize)]
struct EndpointFileRecord {
    port: u16,
    url: String,
    secret: String,
    kernel_id: String,
    daemon_public_key: String,
}

/// The page has drawn the ringing screen of this card, so many milliseconds ago.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CallScreenDrawn {
    card: String,
    ago_ms: u32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RedeemTicketRequest {
    ticket: String,
}

/// One sign-in the kernel offers: the armed browser launch, or a boot ticket.
struct ArmedLaunch {
    expires_at_ms: u64,
    /// The session this launch opened while no request has carried it yet: its answer may be lost.
    unconfirmed_session: Option<String>,
}

impl ArmedLaunch {
    fn until(expires_at_ms: u64) -> Self {
        Self {
            expires_at_ms,
            unconfirmed_session: None,
        }
    }

    fn opened(&self, cookie: &str) -> bool {
        self.unconfirmed_session.as_deref() == Some(cookie)
    }
}

pub(super) struct LocalUiState {
    phone_timing: bool,
    ui_root: PathBuf,
    port: u16,
    endpoint_epoch: String,
    owner_secret: String,
    /// Boot tickets, each with one live session. Locked after `launch` and before `sessions`.
    tickets: Mutex<BTreeMap<String, ArmedLaunch>>,
    /// The one armed browser launch (one live session, replaced by a newer launch).
    /// Locked before `sessions` wherever both are needed.
    launch: Mutex<Option<ArmedLaunch>>,
    sessions: Mutex<BTreeMap<String, u64>>,
    ws_nonces: Mutex<BTreeMap<String, (String, u64)>>,
}

/// Live local UI registration on the unified `local_browser` listener.
/// Removes its `0600` endpoint descriptor and disables Mode A when dropped.
pub(crate) struct LocalUiHandle {
    direct: std::sync::Weak<LocalBrowserDirect>,
    state_ptr: usize,
    port: u16,
    endpoint_path: PathBuf,
    #[cfg(test)]
    owner_secret: String,
}

impl LocalUiHandle {
    pub(crate) fn port(&self) -> u16 {
        self.port
    }

    #[cfg(test)]
    pub(crate) fn owner_secret(&self) -> &str {
        &self.owner_secret
    }
}

impl Drop for LocalUiHandle {
    fn drop(&mut self) {
        if let Some(direct) = self.direct.upgrade() {
            if let Some(state) = direct.clear_local_ui_if_matching(self.state_ptr) {
                #[cfg(unix)]
                if crate::hot_reload::handing_over() {
                    state.hand_over_sessions();
                }
            }
        }
        let _ = std::fs::remove_file(&self.endpoint_path);
    }
}

impl LocalUiState {
    #[cfg(test)]
    pub(super) fn new(ui_root: PathBuf, port: u16, endpoint_epoch: String) -> Self {
        Self::new_with_sessions(ui_root, port, endpoint_epoch, BTreeMap::new())
    }

    pub(super) fn new_with_sessions(
        ui_root: PathBuf,
        port: u16,
        endpoint_epoch: String,
        mut adopted_sessions: BTreeMap<String, u64>,
    ) -> Self {
        adopted_sessions.retain(|cookie, _| !cookie.is_empty());
        while adopted_sessions.len() > MAX_SESSIONS {
            if let Some(oldest) = adopted_sessions
                .iter()
                .min_by_key(|(_, created)| *created)
                .map(|(k, _)| k.clone())
            {
                adopted_sessions.remove(&oldest);
            } else {
                break;
            }
        }
        Self {
            phone_timing: std::env::var("CHARIOX_DEV_PHONE_TIMING").as_deref() == Ok("1"),
            ui_root,
            port,
            endpoint_epoch,
            owner_secret: random_token(),
            tickets: Mutex::new(BTreeMap::new()),
            launch: Mutex::new(None),
            sessions: Mutex::new(adopted_sessions),
            ws_nonces: Mutex::new(BTreeMap::new()),
        }
    }

    #[cfg(unix)]
    fn hand_over_sessions(&self) {
        let sessions = self.sessions.lock().expect("local ui sessions poisoned");
        crate::hot_reload::stage_local_ui_sessions(&sessions);
    }

    pub(super) fn port(&self) -> u16 {
        self.port
    }

    pub(super) fn owner_secret(&self) -> &str {
        &self.owner_secret
    }

    pub(super) fn origin(&self) -> String {
        expected_origin(self.port)
    }

    pub(super) fn validate_session_cookie(&self, req: &Request<Incoming>) -> Option<String> {
        let cookie = extract_local_ui_cookie(req)?;
        self.accept_session(&cookie).then_some(cookie)
    }

    /// Whether the session is live. Its first request proves that the page has it: the launch or
    /// ticket that opened it is used up.
    fn accept_session(&self, cookie: &str) -> bool {
        let mut launch = self.launch.lock().expect("local ui launch poisoned");
        let mut tickets = self.tickets.lock().expect("local ui tickets poisoned");
        let live = self
            .sessions
            .lock()
            .expect("local ui sessions poisoned")
            .contains_key(cookie);
        if live {
            if launch.as_ref().is_some_and(|armed| armed.opened(cookie)) {
                *launch = None;
            }
            tickets.retain(|_, ticket| !ticket.opened(cookie));
        }
        live
    }

    /// A sign-in before the offer's session was used takes that session's place, so that one offer
    /// never has two live sessions. The offer's time runs on unchanged.
    fn open_offered_session(&self, offer: &mut ArmedLaunch, now_ms: u64) -> String {
        if let Some(unanswered) = offer.unconfirmed_session.take() {
            self.sessions
                .lock()
                .expect("local ui sessions poisoned")
                .remove(&unanswered);
        }
        let session_cookie = self.open_session(now_ms);
        offer.unconfirmed_session = Some(session_cookie.clone());
        session_cookie
    }

    fn open_session(&self, now_ms: u64) -> String {
        let session_cookie = random_token();
        let mut sessions = self.sessions.lock().expect("local ui sessions poisoned");
        while sessions.len() >= MAX_SESSIONS {
            if let Some(oldest) = sessions
                .iter()
                .min_by_key(|(_, created)| *created)
                .map(|(k, _)| k.clone())
            {
                sessions.remove(&oldest);
            } else {
                break;
            }
        }
        sessions.insert(session_cookie.clone(), now_ms);
        session_cookie
    }

    /// Single-use redemption of a Mode A WebSocket nonce bound to the authenticated session cookie.
    pub(super) fn redeem_ws_nonce(
        &self,
        direct: &LocalBrowserDirect,
        nonce: &str,
        session_cookie: &str,
        thumbprint: &str,
    ) -> Result<LocalBrowserGrant, &'static str> {
        let now_ms = crate::session::unix_epoch_ms();
        let bound = {
            let mut nonces = self.ws_nonces.lock().expect("local ui ws nonces poisoned");
            nonces.retain(|_, (_, exp)| *exp > now_ms);
            nonces.remove(nonce)
        };
        let Some((cookie, exp)) = bound else {
            return Err("local ui websocket nonce is unknown or already used");
        };
        if exp <= now_ms || !constant_time_eq(cookie.as_bytes(), session_cookie.as_bytes()) {
            return Err("local ui websocket nonce is expired or bound to another session");
        }
        let session_live = self
            .sessions
            .lock()
            .expect("local ui sessions poisoned")
            .contains_key(session_cookie);
        if !session_live {
            return Err("local ui session is no longer active");
        }
        let (identity, account_id) = page_identity(direct, thumbprint);
        let authority = LocalBrowserAuthority {
            realm_id: identity.realm_id.clone(),
            account_id,
            user_id: identity.user_id.clone().unwrap_or_default(),
            origin: self.origin(),
            relay_public_key: direct.router.relay_config_snapshot().relay_public_key,
        };
        Ok(LocalBrowserGrant {
            lease_id: format!("local-ui-{}", random_token()),
            client: LocalDirectClient::Browser,
            identity,
            thumbprint: thumbprint.to_owned(),
            authority,
            expires_at_ms: u64::MAX,
            local_ui: true,
        })
    }
}

/// Who a session's page is, on its connection and before it has one; with the account it belongs to.
fn page_identity(direct: &LocalBrowserDirect, thumbprint: &str) -> (RelayCallerIdentity, String) {
    let owner_user_id = direct.router.local_owner_user_id();
    let (realm_id, account_id, user_id) = match direct.router.relay_config_snapshot().cloud_relay {
        Some(profile) => (profile.realm_id, profile.account_id, profile.user_id),
        None => ("local-ui".to_owned(), owner_user_id.clone(), owner_user_id),
    };
    let identity = RelayCallerIdentity {
        subject: format!("local-ui:{thumbprint}"),
        subject_kind: RelaySubjectKind::Client,
        realm_id,
        user_id: Some(user_id),
        token_id: None,
        public_key_thumbprint: Some(thumbprint.to_owned()),
        expires_at_ms: u64::MAX,
    };
    (identity, account_id)
}

fn starting_page_caller(direct: &LocalBrowserDirect) -> crate::runtime::command::KernelCaller {
    let (identity, _) = page_identity(direct, "starting-page");
    crate::runtime::command::KernelCaller::from_relay_identity(identity)
}

/// The Inbox cards of the calls that ring now, as a locked screen gets them: a page that starts
/// during a call shows it before its connection is there. A failed read must not stop the page:
/// the Inbox on its connection brings the same cards.
fn ringing_calls(
    direct: &LocalBrowserDirect,
    caller: &crate::runtime::command::KernelCaller,
) -> serde_json::Value {
    match crate::runtime::person_inbox::locked_call_inbox_response(
        &direct.router.runtime_state(),
        caller,
    ) {
        Ok(crate::local::LocalDaemonResponse::PersonInbox { cards, .. }) => {
            serde_json::json!(cards)
        }
        Ok(_) => serde_json::json!([]),
        Err(error) => {
            tracing::warn!(%error, "calls for a starting page could not be read");
            serde_json::json!([])
        }
    }
}

pub(super) fn build_handle(
    direct: &Arc<LocalBrowserDirect>,
    state: &Arc<LocalUiState>,
    endpoint_path: PathBuf,
) -> Result<LocalUiHandle, String> {
    let config = direct.router.relay_config_snapshot();
    write_endpoint_file(
        &endpoint_path,
        &EndpointFileRecord {
            port: state.port(),
            url: state.origin(),
            secret: state.owner_secret().to_owned(),
            kernel_id: config.daemon_id,
            daemon_public_key: config.relay_public_key,
        },
    )?;
    Ok(LocalUiHandle {
        direct: Arc::downgrade(direct),
        state_ptr: Arc::as_ptr(state) as usize,
        port: state.port(),
        endpoint_path,
        #[cfg(test)]
        owner_secret: state.owner_secret().to_owned(),
    })
}

pub(super) fn validate_ui_root(ui_root: &Path) -> Result<PathBuf, String> {
    let canonical = std::fs::canonicalize(ui_root)
        .map_err(|error| format!("local ui dir invalid ({}): {error}", ui_root.display()))?;
    let index_path = canonical.join("index.html");
    if !index_path.is_file() {
        return Err(format!(
            "local ui dir missing index.html ({})",
            canonical.display()
        ));
    }
    Ok(canonical)
}

pub(super) fn default_endpoint_file_path() -> PathBuf {
    if let Ok(path) = std::env::var(LOCAL_UI_ENDPOINT_FILE_ENV) {
        let trimmed = path.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    let home = std::env::var("CHARIOX_HOME")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let base = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_owned());
            PathBuf::from(base).join(".chariox")
        });
    home.join("private").join("local-ui.json")
}

pub(super) fn expected_origin(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

pub(super) async fn handle_http(
    direct: &LocalBrowserDirect,
    state: &LocalUiState,
    peer: std::net::SocketAddr,
    req: Request<Incoming>,
) -> Response<Full<Bytes>> {
    let path = req.uri().path();
    match (req.method(), path) {
        (&Method::POST, phone_timing::PATH) if state.phone_timing => {
            phone_timing::report(state, req).await
        }
        (&Method::POST, LOCAL_UI_TICKET_PATH) => handle_mint_ticket(direct, state, &req),
        (&Method::POST, LOCAL_UI_LAUNCH_PATH) => handle_arm_launch(direct, state, &req),
        (&Method::POST, LOCAL_UI_SESSION_PATH) => handle_redeem_session(direct, state, req).await,
        (&Method::GET, LOCAL_UI_SESSION_PATH) => {
            handle_get_session(direct, state, peer, &req).await
        }
        (&Method::POST, LOCAL_UI_WS_NONCE_PATH) => handle_mint_ws_nonce(direct, state, &req),
        (&Method::POST, LOCAL_UI_CALL_SCREEN_PATH) => {
            handle_call_screen_drawn(direct, state, req).await
        }
        (&Method::GET, _) | (&Method::HEAD, _) => {
            handle_static_asset(state, &req, account_relay_origin(direct).as_deref())
        }
        _ => plain_response(StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed"),
    }
}

fn check_exact_origin(req: &Request<Incoming>, port: u16) -> Result<(), &'static str> {
    let want = expected_origin(port);
    let mut origins = req.headers().get_all(ORIGIN).iter();
    if origins.next().and_then(|v| v.to_str().ok()) != Some(want.as_str())
        || origins.next().is_some()
    {
        return Err("origin is not the local ui origin");
    }
    Ok(())
}

fn check_optional_same_origin(req: &Request<Incoming>, port: u16) -> Result<(), &'static str> {
    if let Some(site) = req
        .headers()
        .get("sec-fetch-site")
        .and_then(|v| v.to_str().ok())
    {
        if site != "same-origin" {
            return Err("cross-site fetch refused on local ui session");
        }
    }
    let mut origins = req.headers().get_all(ORIGIN).iter();
    if let Some(first) = origins.next() {
        let want = expected_origin(port);
        if first.to_str().ok() != Some(want.as_str()) || origins.next().is_some() {
            return Err("origin is not the local ui origin");
        }
    }
    Ok(())
}

fn extract_local_ui_cookie(req: &Request<Incoming>) -> Option<String> {
    let prefix = format!("{LOCAL_UI_COOKIE_NAME}=");
    for header in req.headers().get_all(COOKIE) {
        let Ok(raw) = header.to_str() else {
            continue;
        };
        for part in raw.split(';') {
            let trimmed = part.trim();
            if let Some(value) = trimmed.strip_prefix(&prefix) {
                if !value.is_empty() {
                    return Some(value.to_owned());
                }
            }
        }
    }
    None
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0_u8;
    for (&a, &b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

/// The ticket and launch endpoints answer only the local OS user holding the endpoint file's secret.
#[allow(clippy::result_large_err)]
fn check_owner_request(
    state: &LocalUiState,
    req: &Request<Incoming>,
) -> Result<(), Response<Full<Bytes>>> {
    // Browser fetches send Origin on POST; local CLI/launcher requests never do.
    if req.headers().contains_key(ORIGIN) {
        return Err(plain_response(
            StatusCode::FORBIDDEN,
            "browser origin refused on ticket endpoint",
        ));
    }
    let Some(supplied) = req
        .headers()
        .get(LOCAL_UI_OWNER_HEADER)
        .and_then(|v| v.to_str().ok())
    else {
        return Err(plain_response(
            StatusCode::FORBIDDEN,
            "missing local ui owner secret",
        ));
    };
    if !constant_time_eq(supplied.as_bytes(), state.owner_secret.as_bytes()) {
        return Err(plain_response(
            StatusCode::FORBIDDEN,
            "invalid local ui owner secret",
        ));
    }
    Ok(())
}

fn handle_mint_ticket(
    direct: &LocalBrowserDirect,
    state: &LocalUiState,
    req: &Request<Incoming>,
) -> Response<Full<Bytes>> {
    if let Err(refused) = check_owner_request(state, req) {
        return refused;
    }
    let now_ms = crate::session::unix_epoch_ms();
    let ticket = random_token();
    {
        let mut tickets = state.tickets.lock().expect("local ui tickets poisoned");
        tickets.retain(|_, ticket| ticket.expires_at_ms > now_ms);
        while tickets.len() >= MAX_TICKETS {
            if let Some(oldest) = tickets
                .iter()
                .min_by_key(|(_, ticket)| ticket.expires_at_ms)
                .map(|(k, _)| k.clone())
            {
                tickets.remove(&oldest);
            } else {
                break;
            }
        }
        tickets.insert(
            ticket.clone(),
            ArmedLaunch::until(now_ms.saturating_add(TICKET_TTL_MS)),
        );
    }
    let config = direct.router.relay_config_snapshot();
    json_response(
        StatusCode::OK,
        serde_json::json!({
            "ticket": ticket,
            "port": state.port,
            "url": state.origin(),
            "kernel_id": config.daemon_id,
            "daemon_public_key": config.relay_public_key,
        }),
        None,
    )
}

/// Arms one single-use launch for a browser the owner is starting. The browser's URL carries no
/// secret; its page claims the launch with a cookie-less `GET /v1/local-ui/session`.
fn handle_arm_launch(
    direct: &LocalBrowserDirect,
    state: &LocalUiState,
    req: &Request<Incoming>,
) -> Response<Full<Bytes>> {
    if let Err(refused) = check_owner_request(state, req) {
        return refused;
    }
    if !cfg!(target_os = "linux") {
        return plain_response(
            StatusCode::NOT_IMPLEMENTED,
            "local ui launch needs loopback peer owners (Linux)",
        );
    }
    let now_ms = crate::session::unix_epoch_ms();
    *state.launch.lock().expect("local ui launch poisoned") =
        Some(ArmedLaunch::until(now_ms.saturating_add(TICKET_TTL_MS)));
    let config = direct.router.relay_config_snapshot();
    json_response(
        StatusCode::OK,
        serde_json::json!({
            "port": state.port,
            "url": state.origin(),
            "kernel_id": config.daemon_id,
            "daemon_public_key": config.relay_public_key,
        }),
        None,
    )
}

/// Opens the armed launch's session for a loopback peer socket owned by the kernel's own OS user.
/// A peer of another user neither claims nor spends it.
fn claim_launch(state: &LocalUiState, peer: std::net::SocketAddr, now_ms: u64) -> Option<String> {
    let local = std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, state.port));
    claim_launch_as(state, now_ms, || {
        loopback_peer_uid(peer, local) == Some(kernel_uid())
    })
}

fn claim_launch_as(
    state: &LocalUiState,
    now_ms: u64,
    own_user: impl FnOnce() -> bool,
) -> Option<String> {
    let mut launch = state.launch.lock().expect("local ui launch poisoned");
    if launch
        .as_ref()
        .is_none_or(|armed| armed.expires_at_ms <= now_ms)
    {
        *launch = None;
        return None;
    }
    if !own_user() {
        return None;
    }
    let armed = launch.as_mut()?;
    Some(state.open_offered_session(armed, now_ms))
}

/// Opens a boot ticket's session. The ticket is used up once that session comes back with a
/// request; until then a page whose answer was lost may send it again.
fn redeem_ticket(state: &LocalUiState, ticket: &str, now_ms: u64) -> Option<String> {
    let mut tickets = state.tickets.lock().expect("local ui tickets poisoned");
    tickets.retain(|_, ticket| ticket.expires_at_ms > now_ms);
    let offer = tickets.get_mut(ticket)?;
    Some(state.open_offered_session(offer, now_ms))
}

#[cfg(unix)]
fn kernel_uid() -> u32 {
    unsafe { libc::geteuid() }
}

#[cfg(not(unix))]
fn kernel_uid() -> u32 {
    u32::MAX
}

#[cfg(target_os = "linux")]
fn loopback_peer_uid(peer: std::net::SocketAddr, local: std::net::SocketAddr) -> Option<u32> {
    ["/proc/net/tcp", "/proc/net/tcp6"].iter().find_map(|file| {
        let table = std::fs::read_to_string(file).ok()?;
        peer_uid_in_tcp_table(&table, peer, local)
    })
}

#[cfg(not(target_os = "linux"))]
fn loopback_peer_uid(_peer: std::net::SocketAddr, _local: std::net::SocketAddr) -> Option<u32> {
    None
}

/// Finds the owner uid of the established socket `peer -> local` in a `/proc/net/tcp{,6}` table.
#[cfg(any(target_os = "linux", test))]
fn peer_uid_in_tcp_table(
    table: &str,
    peer: std::net::SocketAddr,
    local: std::net::SocketAddr,
) -> Option<u32> {
    let mut found = None;
    for line in table.lines().skip(1) {
        let fields = line.split_whitespace().collect::<Vec<_>>();
        // sl local_address rem_address st ... uid; 01 = ESTABLISHED.
        if fields.len() < 8 || fields[3] != "01" {
            continue;
        }
        if parse_proc_net_addr(fields[1]) != Some(peer)
            || parse_proc_net_addr(fields[2]) != Some(local)
        {
            continue;
        }
        let uid = fields[7].parse::<u32>().ok()?;
        // One address pair has one live socket; refuse a table that disagrees.
        if found.is_some_and(|seen| seen != uid) {
            return None;
        }
        found = Some(uid);
    }
    found
}

#[cfg(any(target_os = "linux", test))]
fn parse_proc_net_addr(field: &str) -> Option<std::net::SocketAddr> {
    let (host, port) = field.split_once(':')?;
    let port = u16::from_str_radix(port, 16).ok()?;
    let words = (0..host.len())
        .step_by(8)
        .map(|offset| {
            u32::from_str_radix(host.get(offset..offset + 8)?, 16)
                .ok()
                .map(u32::to_ne_bytes)
        })
        .collect::<Option<Vec<_>>>()?;
    let ip = match words.as_slice() {
        [word] => std::net::IpAddr::from(*word),
        [a, b, c, d] => {
            let bytes: [u8; 16] = [*a, *b, *c, *d].concat().try_into().ok()?;
            std::net::IpAddr::from(bytes).to_canonical()
        }
        _ => return None,
    };
    Some(std::net::SocketAddr::new(ip, port))
}

async fn handle_redeem_session(
    direct: &LocalBrowserDirect,
    state: &LocalUiState,
    req: Request<Incoming>,
) -> Response<Full<Bytes>> {
    if let Err(reason) = check_exact_origin(&req, state.port) {
        return plain_response(StatusCode::FORBIDDEN, reason);
    }
    let body_bytes = match Limited::new(req.into_body(), MAX_JSON_BODY_BYTES)
        .collect()
        .await
    {
        Ok(collected) => collected.to_bytes(),
        Err(_) => return plain_response(StatusCode::BAD_REQUEST, "invalid request body"),
    };
    let parsed: RedeemTicketRequest = match serde_json::from_slice(&body_bytes) {
        Ok(parsed) => parsed,
        Err(_) => return plain_response(StatusCode::BAD_REQUEST, "invalid ticket payload"),
    };
    let now_ms = crate::session::unix_epoch_ms();
    let Some(session_cookie) = redeem_ticket(state, &parsed.ticket, now_ms) else {
        return plain_response(
            StatusCode::FORBIDDEN,
            "local ui boot ticket is invalid or expired",
        );
    };
    answer_new_session(direct, state, &session_cookie, now_ms).await
}

/// Answers a new cookie session with its bootstrap and a first websocket nonce.
async fn answer_new_session(
    direct: &LocalBrowserDirect,
    state: &LocalUiState,
    session_cookie: &str,
    now_ms: u64,
) -> Response<Full<Bytes>> {
    let ws_nonce = mint_ws_nonce(state, session_cookie, now_ms);
    let cookie_header =
        format!("{LOCAL_UI_COOKIE_NAME}={session_cookie}; HttpOnly; SameSite=Strict; Path=/");
    json_response(
        StatusCode::OK,
        first_answer(direct, state, Some(&ws_nonce)).await,
        Some(&cookie_header),
    )
}

async fn handle_get_session(
    direct: &LocalBrowserDirect,
    state: &LocalUiState,
    peer: std::net::SocketAddr,
    req: &Request<Incoming>,
) -> Response<Full<Bytes>> {
    if let Err(reason) = check_optional_same_origin(req, state.port) {
        return plain_response(StatusCode::FORBIDDEN, reason);
    }
    if state.validate_session_cookie(req).is_none() {
        let now_ms = crate::session::unix_epoch_ms();
        if let Some(session_cookie) = claim_launch(state, peer, now_ms) {
            return answer_new_session(direct, state, &session_cookie, now_ms).await;
        }
        return plain_response(
            StatusCode::UNAUTHORIZED,
            "missing or invalid local ui session",
        );
    }
    json_response(
        StatusCode::OK,
        first_answer(direct, state, None).await,
        None,
    )
}

/// Also from a locked page: it says nothing about the call and changes nothing, and the answer is the same for any card.
async fn handle_call_screen_drawn(
    direct: &LocalBrowserDirect,
    state: &LocalUiState,
    req: Request<Incoming>,
) -> Response<Full<Bytes>> {
    if let Err(reason) = check_exact_origin(&req, state.port) {
        return plain_response(StatusCode::FORBIDDEN, reason);
    }
    if state.validate_session_cookie(&req).is_none() {
        return plain_response(StatusCode::FORBIDDEN, "missing or invalid local ui session");
    }
    let drawn = Limited::new(req.into_body(), MAX_JSON_BODY_BYTES)
        .collect()
        .await
        .ok()
        .and_then(|body| serde_json::from_slice::<CallScreenDrawn>(&body.to_bytes()).ok());
    let Some(drawn) = drawn else {
        return plain_response(StatusCode::BAD_REQUEST, "invalid call screen report");
    };
    direct
        .router
        .call_screen_drawn(&drawn.card, drawn.ago_ms.into());
    plain_response(StatusCode::OK, "ok")
}

fn handle_mint_ws_nonce(
    direct: &LocalBrowserDirect,
    state: &LocalUiState,
    req: &Request<Incoming>,
) -> Response<Full<Bytes>> {
    if let Err(reason) = check_exact_origin(req, state.port) {
        return plain_response(StatusCode::FORBIDDEN, reason);
    }
    let Some(session_cookie) = state.validate_session_cookie(req) else {
        return plain_response(StatusCode::FORBIDDEN, "missing or invalid local ui session");
    };
    let now_ms = crate::session::unix_epoch_ms();
    let ws_nonce = mint_ws_nonce(state, &session_cookie, now_ms);
    json_response(
        StatusCode::OK,
        session_bootstrap_payload(direct, state, Some(&ws_nonce)),
        None,
    )
}

/// What a page asks for before anything else. Only this answer names a ringing call and says
/// whether the screen is locked: a page that asks for another nonce is about to hear both.
async fn first_answer(
    direct: &LocalBrowserDirect,
    state: &LocalUiState,
    ws_nonce: Option<&str>,
) -> serde_json::Value {
    // A call that rings but has no card yet would be missing here. Its card takes a moment, which
    // is bounded so that nothing about calls can keep a page from starting.
    let runtime = direct.router.runtime_state();
    if tokio::time::timeout(CARDS_RAISED_WAIT, runtime.calls().cards_raised())
        .await
        .is_err()
    {
        tracing::warn!("a page starts without waiting any longer for the card of a ringing call");
    }
    let mut payload = session_bootstrap_payload(direct, state, ws_nonce);
    let caller = starting_page_caller(direct);
    payload["ringing_calls"] = ringing_calls(direct, &caller);
    // A page of this server is always on this computer. A locked one starts with its lock screen, not
    // with the desk; what waits behind the lock comes with the live state on its connection.
    if direct.router.is_device_screen_locked(&caller, true) {
        let mut lock = runtime.device_services().lock_snapshot();
        lock.enforced_for_client = true;
        payload["screen_lock"] = serde_json::json!(lock);
    }
    payload
}

fn session_bootstrap_payload(
    direct: &LocalBrowserDirect,
    state: &LocalUiState,
    ws_nonce: Option<&str>,
) -> serde_json::Value {
    let config = direct.router.relay_config_snapshot();
    // The linked Cloud, or the one this page may sign in to while no account is linked.
    let cloud_origin = match config.cloud_relay.as_ref() {
        Some(profile) => paired_cloud_origin(&profile.api_url),
        None if crate::runtime::self_host_terminal_grants::required(&config) => None,
        None => config.cloud_sign_in_origin,
    };
    let mut payload = serde_json::json!({
        "kernel_id": config.daemon_id,
        "daemon_public_key": config.relay_public_key,
        "endpoint_epoch": state.endpoint_epoch,
        "ws_url": format!("ws://127.0.0.1:{}{LOCAL_BROWSER_PATH}", state.port),
        "cloud_origin": cloud_origin,
    });
    if let Some(nonce) = ws_nonce {
        payload["ws_nonce"] = serde_json::json!(nonce);
    }
    payload
}

fn mint_ws_nonce(state: &LocalUiState, session_cookie: &str, now_ms: u64) -> String {
    let nonce = random_token();
    let mut nonces = state.ws_nonces.lock().expect("local ui ws nonces poisoned");
    nonces.retain(|_, (_, exp)| *exp > now_ms);
    while nonces.len() >= MAX_WS_NONCES {
        if let Some(oldest) = nonces
            .iter()
            .min_by_key(|(_, (_, exp))| *exp)
            .map(|(k, _)| k.clone())
        {
            nonces.remove(&oldest);
        } else {
            break;
        }
    }
    nonces.insert(
        nonce.clone(),
        (
            session_cookie.to_owned(),
            now_ms.saturating_add(WS_NONCE_TTL_MS),
        ),
    );
    nonce
}

/// The relay the page may open for the account's other machines: the linked account's own, and
/// none while no account is linked or a private relay is in use.
fn account_relay_origin(direct: &LocalBrowserDirect) -> Option<String> {
    let config = direct.router.relay_config_snapshot();
    let profile = crate::runtime::cloud_relay_control::active_cloud_profile(&config)?;
    if profile.kernel_unlinked || profile.kernel_removal_pending {
        return None;
    }
    let url = url::Url::parse(&profile.relay_url).ok()?;
    let loopback = matches!(url.host(), Some(url::Host::Ipv4(ip)) if ip.is_loopback());
    if url.scheme() != "wss" && !(url.scheme() == "ws" && loopback) {
        return None;
    }
    let port = url
        .port()
        .map(|port| format!(":{port}"))
        .unwrap_or_default();
    Some(format!("{}://{}{port}", url.scheme(), url.host()?))
}

fn handle_static_asset(
    state: &LocalUiState,
    req: &Request<Incoming>,
    account_relay: Option<&str>,
) -> Response<Full<Bytes>> {
    let raw_path = req.uri().path();
    let decoded = match percent_decode_path(raw_path) {
        Some(path) => path,
        None => return plain_response(StatusCode::BAD_REQUEST, "invalid path"),
    };
    let is_asset_path = STATIC_ASSET_PREFIXES
        .iter()
        .any(|prefix| decoded.starts_with(prefix))
        || (decoded.starts_with("/terminal/") && decoded != "/terminal/");
    let relative = decoded.trim_start_matches('/');
    let target = if relative.is_empty() {
        Some(state.ui_root.join("index.html"))
    } else {
        safe_join(&state.ui_root, relative)
    };
    let Some(candidate) = target else {
        return plain_response(StatusCode::FORBIDDEN, "path traversal refused");
    };
    let resolved = match std::fs::canonicalize(&candidate) {
        Ok(canonical) if canonical.starts_with(&state.ui_root) && canonical.is_file() => canonical,
        _ if !is_asset_path => match std::fs::canonicalize(state.ui_root.join("index.html")) {
            Ok(index) if index.starts_with(&state.ui_root) && index.is_file() => index,
            _ => return plain_response(StatusCode::NOT_FOUND, "Not Found"),
        },
        _ => return plain_response(StatusCode::NOT_FOUND, "Not Found"),
    };
    let raw_bytes = match std::fs::read(&resolved) {
        Ok(bytes) => bytes,
        Err(_) => return plain_response(StatusCode::NOT_FOUND, "Not Found"),
    };
    let content_type = content_type_for(&resolved);
    let rel = resolved.strip_prefix(&state.ui_root).ok();
    let is_spa_index = rel == Some(Path::new("index.html"));
    let is_iframe_host_html = content_type.starts_with("text/html")
        && rel
            .map(|p| {
                p.starts_with(Path::new("assets/app-view-host"))
                    || p.starts_with(Path::new("assets/visual-host"))
            })
            .unwrap_or(false);
    let bytes = if is_spa_index {
        let html = stamp_local_ui_html_marker(raw_bytes);
        if state.phone_timing {
            phone_timing::instrument(html)
        } else {
            html
        }
    } else {
        raw_bytes
    };
    let cache = if decoded.starts_with("/assets/")
        && !resolved.ends_with("build-identity.json")
        && !content_type.starts_with("text/html")
    {
        "public, max-age=31536000, immutable"
    } else {
        "no-store"
    };
    let body = if req.method() == Method::HEAD {
        Bytes::new()
    } else {
        Bytes::from(bytes)
    };
    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, content_type)
        .header(CACHE_CONTROL, cache)
        .header("x-content-type-options", "nosniff")
        .header("referrer-policy", "no-referrer")
        .header("cross-origin-resource-policy", "same-origin");
    if is_iframe_host_html {
        // Sandboxed app-view and visual host iframes enforce their own strict
        // `<meta http-equiv="Content-Security-Policy">`; allow same-origin framing
        // without layering the shell's broader CSP directives onto them.
        builder = builder.header("content-security-policy", "frame-ancestors 'self'");
    } else if content_type.starts_with("text/html") {
        let csp = format!(
            "default-src 'self'; script-src 'self' 'unsafe-inline' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; connect-src 'self' ws://127.0.0.1:{}{}; img-src 'self' data: blob:; media-src 'self' blob: data:; font-src 'self' data: blob:; frame-src 'self' blob:; worker-src 'self' blob:; frame-ancestors 'none'",
            state.port,
            account_relay.map(|origin| format!(" {origin}")).unwrap_or_default(),
        );
        builder = builder.header("content-security-policy", csp);
    }
    builder.body(Full::new(body)).expect("static response")
}

fn stamp_local_ui_html_marker(bytes: Vec<u8>) -> Vec<u8> {
    let html = match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(err) => return err.into_bytes(),
    };
    if html.contains("data-chariox-local-ui=") {
        return html.into_bytes();
    }
    let lower = html.to_ascii_lowercase();
    if let Some(pos) = lower.find("<html") {
        let insert_at = pos + "<html".len();
        if matches!(
            html.as_bytes().get(insert_at).copied(),
            Some(b'>' | b' ' | b'\t' | b'\r' | b'\n' | b'/')
        ) {
            let mut stamped = String::with_capacity(html.len() + 26);
            stamped.push_str(&html[..insert_at]);
            stamped.push_str(" data-chariox-local-ui=\"1\"");
            stamped.push_str(&html[insert_at..]);
            return stamped.into_bytes();
        }
    }
    html.into_bytes()
}

fn safe_join(root: &Path, relative: &str) -> Option<PathBuf> {
    if relative.contains('\0') || relative.contains('\\') {
        return None;
    }
    let mut out = root.to_path_buf();
    for component in Path::new(relative).components() {
        match component {
            Component::Normal(part) => out.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(out)
}

fn percent_decode_path(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = (bytes[i + 1] as char).to_digit(16)?;
            let lo = (bytes[i + 2] as char).to_digit(16)?;
            let value = ((hi << 4) | lo) as u8;
            if value == 0 || value < 0x20 || value == 0x7f {
                return None;
            }
            out.push(value);
            i += 3;
        } else {
            if bytes[i] == 0 || bytes[i] < 0x20 || bytes[i] == 0x7f {
                return None;
            }
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn content_type_for(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}

pub(super) fn plain_response(status: StatusCode, body: &str) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .header(CONTENT_TYPE, "text/plain; charset=utf-8")
        .header(CACHE_CONTROL, "no-store")
        .header("x-content-type-options", "nosniff")
        .body(Full::new(Bytes::from(body.to_owned())))
        .expect("plain response")
}

fn json_response(
    status: StatusCode,
    value: serde_json::Value,
    set_cookie: Option<&str>,
) -> Response<Full<Bytes>> {
    let mut builder = Response::builder()
        .status(status)
        .header(CONTENT_TYPE, "application/json; charset=utf-8")
        .header(CACHE_CONTROL, "no-store")
        .header("x-content-type-options", "nosniff");
    if let Some(cookie) = set_cookie {
        builder = builder.header(SET_COOKIE, cookie);
    }
    builder
        .body(Full::new(Bytes::from(value.to_string())))
        .expect("json response")
}

fn write_endpoint_file(path: &Path, record: &EndpointFileRecord) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("failed to create local ui endpoint dir: {error}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        }
    }
    let serialized = serde_json::to_vec(record)
        .map_err(|error| format!("failed to encode local ui endpoint record: {error}"))?;
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|error| format!("failed to create local ui endpoint temp file: {error}"))?;
        file.write_all(&serialized)
            .map_err(|error| format!("failed to write local ui endpoint temp file: {error}"))?;
    }
    #[cfg(not(unix))]
    {
        std::fs::write(&tmp, &serialized)
            .map_err(|error| format!("failed to write local ui endpoint temp file: {error}"))?;
    }
    std::fs::rename(&tmp, path)
        .map_err(|error| format!("failed to publish local ui endpoint file: {error}"))?;
    Ok(())
}

/// Local OS-user CLI helper (`chariox-kernel --local-ui-ticket` / `chariox-cli --local-ui-ticket`):
/// reads the owner-only `0600` endpoint file and mints one single-use 30 s boot ticket over `127.0.0.1`.
pub fn mint_local_ui_ticket_from_endpoint(
    endpoint_override: Option<&Path>,
) -> Result<serde_json::Value, String> {
    post_owner_request(endpoint_override, LOCAL_UI_TICKET_PATH)
}

/// Arms one single-use 30 s browser launch (`--local-ui-ticket --url`): the URL it is for carries
/// no ticket, so nothing secret reaches a browser command line.
pub fn arm_local_ui_launch_from_endpoint(
    endpoint_override: Option<&Path>,
) -> Result<serde_json::Value, String> {
    post_owner_request(endpoint_override, LOCAL_UI_LAUNCH_PATH)
}

fn post_owner_request(
    endpoint_override: Option<&Path>,
    request_path: &str,
) -> Result<serde_json::Value, String> {
    let path = endpoint_override
        .map(Path::to_path_buf)
        .unwrap_or_else(default_endpoint_file_path);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::symlink_metadata(&path).map_err(|error| {
            format!(
                "local ui endpoint file unavailable ({}): {error}",
                path.display()
            )
        })?;
        if !meta.is_file() || meta.uid() != unsafe { libc::geteuid() } || (meta.mode() & 0o077) != 0
        {
            return Err("local ui endpoint file must be a private owner-only 0600 file".into());
        }
    }
    let raw = std::fs::read(&path)
        .map_err(|error| format!("failed to read local ui endpoint file: {error}"))?;
    let record: EndpointFileRecord = serde_json::from_slice(&raw)
        .map_err(|error| format!("invalid local ui endpoint file: {error}"))?;
    let url = format!("http://127.0.0.1:{}{request_path}", record.port);
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(5))
        .try_proxy_from_env(false)
        .build();
    let response = agent
        .post(&url)
        .set(LOCAL_UI_OWNER_HEADER, &record.secret)
        .call()
        .map_err(|error| format!("local ui ticket request failed: {error}"))?;
    let body = response
        .into_string()
        .map_err(|error| format!("failed to read local ui ticket response: {error}"))?;
    serde_json::from_str::<serde_json::Value>(&body)
        .map_err(|error| format!("invalid local ui ticket response: {error}"))
}

/// Runs `--local-ui-ticket [--endpoint PATH] [--kiosk] [--top-inset N] [--url]`
/// and prints a ticket as JSON, or (`--url`) arms a launch and prints its secret-free URL.
pub fn run_local_ui_ticket_cli(args: &[String]) -> Result<(), String> {
    let mut endpoint: Option<PathBuf> = None;
    let mut top_inset: Option<String> = None;
    let mut kiosk = false;
    let mut print_url = false;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--endpoint" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| "--endpoint requires a path".to_string())?;
                endpoint = Some(PathBuf::from(value));
            }
            "--top-inset" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| "--top-inset requires a pixel value".to_string())?;
                if !value.chars().all(|c| c.is_ascii_digit()) || value.is_empty() {
                    return Err("--top-inset must be a non-negative integer".into());
                }
                top_inset = Some(value.clone());
            }
            "--kiosk" => kiosk = true,
            "--url" => print_url = true,
            other => return Err(format!("unknown --local-ui-ticket option `{other}`")),
        }
        index += 1;
    }
    if print_url {
        let armed = arm_local_ui_launch_from_endpoint(endpoint.as_deref())?;
        println!(
            "{}",
            local_ui_launch_url(&armed, kiosk, top_inset.as_deref())?
        );
    } else {
        println!(
            "{}",
            mint_local_ui_ticket_from_endpoint(endpoint.as_deref())?
        );
    }
    Ok(())
}

fn local_ui_launch_url(
    armed: &serde_json::Value,
    kiosk: bool,
    top_inset: Option<&str>,
) -> Result<String, String> {
    let base = armed["url"]
        .as_str()
        .ok_or_else(|| "missing url in launch response".to_string())?;
    let mut launch = format!("{base}/terminal?local_ui=1");
    if kiosk {
        launch.push_str("&kiosk=1");
    }
    if let Some(inset) = top_inset {
        launch.push_str(&format!("&top_inset={inset}"));
    }
    if let Some(kernel_id) = armed["kernel_id"].as_str().filter(|id| !id.is_empty()) {
        launch.push_str(&format!("&machine={kernel_id}"));
    }
    Ok(launch)
}

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
#[path = "local_ui_tests.rs"]
mod tests;
