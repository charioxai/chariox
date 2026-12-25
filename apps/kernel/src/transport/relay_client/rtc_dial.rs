// SPDX-License-Identifier: AGPL-3.0-only

//! Shared `str0m` WebRTC DataChannel dialer (offerer) used by:
//! 1. CLI and native provider TUIs (`chariox-kernel --rtc-dial` over stdio NDJSON),
//! 2. Kernel-to-kernel direct transport (`peer_direct`).
//!
//! Uses the exact same binary framing (`FRAME_LAST`, `FRAME_MORE`, `FRAME_PING`,
//! `FRAME_PONG`) and liveness rules as `local_browser/rtc.rs` and the browser
//! `DataChannelSocket`.

use std::collections::VecDeque;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chariox_relay::protocol::RelayIceServer;
use chariox_relay::stun;
use serde::{Deserialize, Serialize};
use std::io::{BufRead, Write};
use str0m::change::{SdpAnswer, SdpPendingOffer};
use str0m::channel::ChannelId;
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc, RtcConfig};
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;

use super::daemon_requests::request_limits::MAX_MESSAGE_BYTES;
use super::local_browser::rtc::{crypto_provider, host_addresses};
use super::turn_client::TurnClient;

const FRAME_LAST: u8 = 0;
const FRAME_MORE: u8 = 1;
const FRAME_PING: u8 = 2;
const FRAME_PONG: u8 = 3;
const FRAGMENT_BYTES: usize = 16 * 1024;
const MAX_DATAGRAM: usize = 2048;
const STUN_WAIT: Duration = Duration::from_millis(250);
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(1);
const SILENCE_LIMIT: Duration = Duration::from_secs(3);
const SEND_BUFFER_HIGH: usize = 256 * 1024;

/// Only the final attempt may allocate a TURN relay. A reachable machine
/// can answer a host offer even when all discovery services are offline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum IcePhase {
    Host,
    Stun,
    Turn,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct RtcDialOptions {
    pub stun_servers: Vec<SocketAddr>,
    pub ice_servers: Vec<RelayIceServer>,
    pub relay_url: Option<String>,
    pub extra_candidates: Vec<(SocketAddr, SocketAddr)>,
    pub relay_candidates: Vec<(SocketAddr, SocketAddr)>,
    pub connect_timeout: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct RtcPathState {
    pub uses_turn: bool,
    pub turn_expires_at_ms: Option<u64>,
}

/// Tracks TURN dependence strictly from str0m's nominated outbound DTLS/SCTP
/// transmissions (`Output::Transmit` with RFC 7983 non-STUN payload), never
/// from raw unvalidated inbound UDP datagrams on former candidates.
struct IcePathTracker {
    turn_relayed_addr: Option<SocketAddr>,
    turn_expires_at_ms: Option<u64>,
    is_open: bool,
    active_via_turn: bool,
    reported_via_turn: Option<bool>,
}

impl IcePathTracker {
    fn new(turn_relayed_addr: Option<SocketAddr>, turn_expires_at_ms: Option<u64>) -> Self {
        Self {
            turn_relayed_addr,
            turn_expires_at_ms,
            is_open: false,
            active_via_turn: false,
            reported_via_turn: None,
        }
    }

    fn current_state(&self) -> RtcPathState {
        RtcPathState {
            uses_turn: self.active_via_turn,
            turn_expires_at_ms: if self.active_via_turn {
                self.turn_expires_at_ms
            } else {
                None
            },
        }
    }

    fn record_outbound(&mut self, source: SocketAddr, contents: &[u8]) -> Option<RtcPathState> {
        // RFC 7983 demux: STUN connectivity checks use 0..=3; DTLS/SCTP uses >= 20
        // and is emitted strictly on str0m's nominated local candidate.
        if !contents.first().is_some_and(|&b| b >= 20) {
            return None;
        }
        self.active_via_turn = self
            .turn_relayed_addr
            .is_some_and(|relayed| source == relayed);
        if self.is_open && self.reported_via_turn != Some(self.active_via_turn) {
            self.reported_via_turn = Some(self.active_via_turn);
            return Some(self.current_state());
        }
        None
    }

    fn on_channel_open(&mut self) -> RtcPathState {
        self.is_open = true;
        self.reported_via_turn = Some(self.active_via_turn);
        self.current_state()
    }
}

pub(crate) struct PendingRtcDial {
    rtc: Rtc,
    pending_offer: SdpPendingOffer,
    channel_id: ChannelId,
    sockets: Vec<Arc<UdpSocket>>,
    turn: Option<TurnClient>,
    offer_sdp: String,
    connect_timeout: Duration,
}

impl PendingRtcDial {
    pub(super) fn limit_connect_time(&mut self, remaining: Duration) {
        // Zero means "use the default" to the driver. Never reset a spent budget.
        self.connect_timeout = remaining.max(Duration::from_millis(1));
    }

    pub(crate) fn offer_sdp(&self) -> &str {
        &self.offer_sdp
    }

    pub(crate) async fn close_gracefully(mut self) {
        if let Some(ref mut turn) = self.turn {
            let _ = turn.close_allocation(Duration::from_millis(400)).await;
        }
    }

    pub(crate) async fn connect(mut self, answer_sdp: &str) -> Result<RtcDialHandle, String> {
        let answer = SdpAnswer::from_sdp_string(answer_sdp)
            .map_err(|e| format!("invalid WebRTC SDP answer: {e}"))?;
        if let Some(ref mut turn) = self.turn {
            turn.prime_permissions_from_sdp(answer_sdp).await;
        }
        self.rtc
            .sdp_api()
            .accept_answer(self.pending_offer, answer)
            .map_err(|e| format!("failed to apply WebRTC SDP answer: {e}"))?;

        let (cmd_tx, cmd_rx) = mpsc::channel::<DialCommand>(128);
        let (incoming_tx, incoming_rx) = mpsc::channel::<String>(256);
        let (path_tx, path_rx) = mpsc::unbounded_channel::<RtcPathState>();
        let (open_tx, open_rx) = oneshot::channel::<Result<RtcPathState, String>>();
        #[cfg(test)]
        let turn_inbound_dtls_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));

        let deadline = if self.connect_timeout.is_zero() {
            Duration::from_secs(5)
        } else {
            self.connect_timeout
        };
        let driver_task = tokio::spawn(drive_dialer(
            self.rtc,
            self.channel_id,
            self.sockets,
            self.turn,
            cmd_rx,
            incoming_tx,
            path_tx,
            open_tx,
            deadline,
            #[cfg(test)]
            Arc::clone(&turn_inbound_dtls_count),
        ));
        match timeout(deadline + Duration::from_millis(250), open_rx).await {
            Ok(Ok(Ok(initial_path))) => Ok(RtcDialHandle {
                cmd_tx,
                incoming_rx,
                initial_path,
                path_rx,
                driver_task,
                #[cfg(test)]
                turn_inbound_dtls_count,
            }),
            Ok(Ok(Err(reason))) => {
                let _ = timeout(Duration::from_millis(300), driver_task).await;
                Err(reason)
            }
            Ok(Err(_)) => Err("WebRTC dialer stopped before opening".to_string()),
            Err(_) => {
                let _ = cmd_tx.try_send(DialCommand::Close);
                let _ = timeout(Duration::from_millis(300), driver_task).await;
                Err("WebRTC data channel timed out before opening".to_string())
            }
        }
    }
}

pub(super) enum DialCommand {
    Send(String),
    Ping(oneshot::Sender<Option<f64>>),
    Close,
}

pub(crate) struct RtcDialHandle {
    cmd_tx: mpsc::Sender<DialCommand>,
    pub(crate) incoming_rx: mpsc::Receiver<String>,
    pub(crate) initial_path: RtcPathState,
    pub(crate) path_rx: mpsc::UnboundedReceiver<RtcPathState>,
    driver_task: tokio::task::JoinHandle<()>,
    #[cfg(test)]
    turn_inbound_dtls_count: Arc<std::sync::atomic::AtomicUsize>,
}

impl RtcDialHandle {
    pub(crate) fn clone_sender(&self) -> RtcDialSender {
        RtcDialSender {
            cmd_tx: self.cmd_tx.clone(),
        }
    }

    pub(crate) async fn send_text(&self, text: String) -> Result<(), String> {
        self.cmd_tx
            .send(DialCommand::Send(text))
            .await
            .map_err(|_| "WebRTC data channel is closed".to_string())
    }

    pub(crate) async fn ping_rtt_ms(&self) -> Option<f64> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx.send(DialCommand::Ping(tx)).await.ok()?;
        timeout(Duration::from_millis(1_500), rx).await.ok()?.ok()?
    }

    pub(crate) async fn measure_rtt_ms(&self, samples: usize) -> Option<f64> {
        let mut rtts = Vec::with_capacity(samples.max(1));
        for _ in 0..samples.max(1) {
            let Some(rtt) = self.ping_rtt_ms().await else {
                break;
            };
            rtts.push(rtt);
        }
        if rtts.is_empty() {
            return None;
        }
        rtts.sort_by(|a, b| a.total_cmp(b));
        Some(rtts[rtts.len() / 2])
    }

    pub(crate) fn close(&self) {
        let _ = self.cmd_tx.try_send(DialCommand::Close);
    }

    pub(crate) async fn close_gracefully(self, wait: Duration) {
        let _ = self.cmd_tx.send(DialCommand::Close).await;
        if timeout(wait, self.driver_task).await.is_err() {
            // Bounded wait elapsed; process exit or task drop cleans up.
        }
    }
}

#[derive(Clone)]
pub(crate) struct RtcDialSender {
    cmd_tx: mpsc::Sender<DialCommand>,
}

impl RtcDialSender {
    pub(crate) fn try_send_text(&self, text: String) -> Result<(), String> {
        self.cmd_tx
            .try_send(DialCommand::Send(text))
            .map_err(|_| "WebRTC data channel send queue full or closed".to_string())
    }

    pub(crate) async fn send_text(&self, text: String) -> Result<(), String> {
        self.cmd_tx
            .send(DialCommand::Send(text))
            .await
            .map_err(|_| "WebRTC data channel is closed".to_string())
    }

    pub(crate) async fn ping_rtt_ms(&self) -> Option<f64> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx.send(DialCommand::Ping(tx)).await.ok()?;
        timeout(Duration::from_millis(1_500), rx).await.ok()?.ok()?
    }

    pub(crate) fn close(&self) {
        let _ = self.cmd_tx.try_send(DialCommand::Close);
    }

    #[cfg(test)]
    pub(super) fn test_channel() -> (Self, mpsc::Receiver<DialCommand>) {
        let (cmd_tx, cmd_rx) = mpsc::channel(16);
        (Self { cmd_tx }, cmd_rx)
    }
}

/// Binds one UDP socket per usable interface (IPv4 + IPv6), optionally learns
/// STUN reflexive candidates, and returns a `PendingRtcDial` with its SDP offer.
pub(crate) async fn create_offer(options: RtcDialOptions) -> Result<PendingRtcDial, String> {
    let mut interfaces = host_addresses();
    if interfaces.is_empty() {
        interfaces.push(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST));
    }
    let mut sockets = Vec::new();
    let mut addresses = Vec::new();
    for ip in interfaces {
        if let Ok(socket) = UdpSocket::bind((ip, 0)).await {
            if let Ok(addr) = socket.local_addr() {
                sockets.push(Arc::new(socket));
                addresses.push(addr);
            }
        }
    }
    if sockets.is_empty() {
        return Err("failed to bind any UDP socket for WebRTC offer".to_string());
    }

    let stun_fut = async {
        let mut out = Vec::new();
        if !options.stun_servers.is_empty() {
            let lookups = sockets
                .iter()
                .zip(addresses.iter())
                .filter_map(|(sock, base)| {
                    let server = *options
                        .stun_servers
                        .iter()
                        .find(|s| s.is_ipv4() == base.is_ipv4())?;
                    Some(stun_lookup(Arc::clone(sock), *base, server))
                });
            for result in futures_util::future::join_all(lookups)
                .await
                .into_iter()
                .flatten()
            {
                if result.0 != result.1 {
                    out.push(result);
                }
            }
        }
        out
    };
    let turn_fut = async {
        if options.ice_servers.is_empty() {
            None
        } else {
            TurnClient::allocate(
                &options.ice_servers,
                options.relay_url.as_deref(),
                Duration::from_millis(600),
            )
            .await
        }
    };
    let (reflexive, turn) = tokio::join!(stun_fut, turn_fut);

    let mut rtc = RtcConfig::new()
        .set_crypto_provider(crypto_provider())
        .build(Instant::now());
    for addr in &addresses {
        if let Ok(candidate) = Candidate::host(*addr, "udp") {
            rtc.add_local_candidate(candidate);
        }
    }
    for (mapped, base) in reflexive.into_iter().chain(options.extra_candidates) {
        if let Ok(candidate) = Candidate::server_reflexive(mapped, base, "udp") {
            rtc.add_local_candidate(candidate);
        }
    }
    for (relayed, base) in options.relay_candidates {
        if let Ok(candidate) = Candidate::relayed(relayed, base, "udp") {
            rtc.add_local_candidate(candidate);
        }
    }
    if let Some(ref tc) = turn {
        if let Ok(candidate) = Candidate::relayed(tc.relayed_addr(), tc.local_addr(), "udp") {
            rtc.add_local_candidate(candidate);
        }
    }
    let mut api = rtc.sdp_api();
    let channel_id = api.add_channel("chariox".into());
    let (offer, pending_offer) = api
        .apply()
        .ok_or_else(|| "str0m produced no SDP offer".to_string())?;

    Ok(PendingRtcDial {
        rtc,
        pending_offer,
        channel_id,
        sockets,
        turn,
        offer_sdp: offer.to_sdp_string(),
        connect_timeout: options.connect_timeout,
    })
}

async fn stun_lookup(
    socket: Arc<UdpSocket>,
    base: SocketAddr,
    server: SocketAddr,
) -> Option<(SocketAddr, SocketAddr)> {
    let tx: [u8; 12] = rand::random();
    let req = stun::binding_request(tx);
    let _ = socket.send_to(&req, server).await;
    let mut buf = [0_u8; 512];
    let deadline = Instant::now() + STUN_WAIT;
    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        let Ok(Ok((len, _))) = timeout(remaining, socket.recv_from(&mut buf)).await else {
            break;
        };
        if let Some(mapped) = stun::mapped_address(&buf[..len], tx) {
            return Some((mapped, base));
        }
    }
    None
}

async fn resolve_stun_hosts(stun_urls: &[String]) -> Vec<SocketAddr> {
    let mut out = Vec::new();
    for raw in stun_urls {
        let trimmed = raw.trim().strip_prefix("stun:").unwrap_or(raw.trim());
        let (host, port) = match trimmed.rsplit_once(':') {
            Some((h, p)) => match p.parse::<u16>() {
                Ok(port) => (h.trim_matches(['[', ']']), port),
                Err(_) => (trimmed.trim_matches(['[', ']']), stun::DEFAULT_PORT),
            },
            None => (trimmed.trim_matches(['[', ']']), stun::DEFAULT_PORT),
        };
        if let Ok(Ok(addrs)) = timeout(STUN_WAIT, tokio::net::lookup_host((host, port))).await {
            out.extend(addrs);
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
async fn drive_dialer(
    mut rtc: Rtc,
    channel_id: ChannelId,
    sockets: Vec<Arc<UdpSocket>>,
    mut turn: Option<TurnClient>,
    mut cmd_rx: mpsc::Receiver<DialCommand>,
    incoming_tx: mpsc::Sender<String>,
    path_tx: mpsc::UnboundedSender<RtcPathState>,
    open_tx: oneshot::Sender<Result<RtcPathState, String>>,
    connect_timeout: Duration,
    #[cfg(test)] turn_inbound_dtls_count: Arc<std::sync::atomic::AtomicUsize>,
) {
    let mut open_tx = Some(open_tx);
    let mut path_tracker = IcePathTracker::new(
        turn.as_ref().map(|tc| tc.relayed_addr()),
        turn.as_ref().and_then(|tc| tc.credential_expires_at_ms()),
    );
    let (udp_tx, mut udp_rx) = mpsc::channel::<(Vec<u8>, SocketAddr, SocketAddr, bool)>(256);
    let mut reader_tasks = Vec::with_capacity(sockets.len() + usize::from(turn.is_some()));
    for socket in &sockets {
        let sock = Arc::clone(socket);
        let dest = match sock.local_addr() {
            Ok(a) => a,
            Err(_) => continue,
        };
        let tx = udp_tx.clone();
        reader_tasks.push(tokio::spawn(async move {
            let mut buf = vec![0_u8; MAX_DATAGRAM];
            while let Ok((len, src)) = sock.recv_from(&mut buf).await {
                if tx
                    .send((buf[..len].to_vec(), src, dest, false))
                    .await
                    .is_err()
                {
                    break;
                }
            }
        }));
    }
    if let Some(ref tc) = turn {
        let sock = tc.socket();
        let relayed = tc.relayed_addr();
        let server = tc.server_addr();
        let tx = udp_tx.clone();
        reader_tasks.push(tokio::spawn(async move {
            let mut buf = vec![0_u8; MAX_DATAGRAM];
            while let Ok((len, src)) = sock.recv_from(&mut buf).await {
                if src == server
                    && tx
                        .send((buf[..len].to_vec(), src, relayed, true))
                        .await
                        .is_err()
                {
                    break;
                }
            }
        }));
    }
    drop(udp_tx);

    let mut is_open = false;
    let mut reassembly = Vec::new();
    let mut pending_frames: VecDeque<Vec<u8>> = VecDeque::new();
    let mut ping_waiters: VecDeque<(Instant, oneshot::Sender<Option<f64>>)> = VecDeque::new();
    let open_deadline = Instant::now() + connect_timeout;
    let mut last_heard = Instant::now();
    let mut last_ping = Instant::now();
    let mut last_turn_refresh = Instant::now();
    let mut last_buffered = 0usize;

    let close_reason: String = loop {
        // Flush pending frames into SCTP while buffer allows
        let mut write_blocked = false;
        if is_open {
            if let Some(mut ch) = rtc.channel(channel_id) {
                while let Some(frame) = pending_frames.front() {
                    let is_pong = frame.first() == Some(&FRAME_PONG);
                    if ch.buffered_amount() >= SEND_BUFFER_HIGH && !is_pong {
                        write_blocked = true;
                        break;
                    }
                    match ch.write(true, frame) {
                        Ok(true) => {
                            pending_frames.pop_front();
                        }
                        Ok(false) => {
                            write_blocked = true;
                            break;
                        }
                        Err(_) => {
                            write_blocked = true;
                            break;
                        }
                    }
                }
                let buffered = ch.buffered_amount();
                if buffered < last_buffered {
                    last_heard = Instant::now();
                }
                last_buffered = buffered;
            }
        }

        // Poll str0m outputs
        let mut next_timeout = None;
        let mut terminal_error: Option<String> = None;
        while let Ok(output) = rtc.poll_output() {
            match output {
                Output::Timeout(t) => {
                    next_timeout = Some(t);
                    break;
                }
                Output::Transmit(transmit) => {
                    if let Some(changed) =
                        path_tracker.record_outbound(transmit.source, &transmit.contents)
                    {
                        let _ = path_tx.send(changed);
                    }
                    let via_turn = turn
                        .as_ref()
                        .is_some_and(|tc| transmit.source == tc.relayed_addr());
                    if via_turn {
                        if let Some(ref mut tc) = turn {
                            tc.send_to_peer(transmit.destination, &transmit.contents)
                                .await;
                            continue;
                        }
                    }
                    if let Some(sock) = sockets
                        .iter()
                        .find(|s| s.local_addr().is_ok_and(|a| a == transmit.source))
                    {
                        let _ = sock.send_to(&transmit.contents, transmit.destination).await;
                    } else if let Some(sock) = sockets.iter().find(|s| {
                        s.local_addr()
                            .is_ok_and(|a| a.is_ipv4() == transmit.destination.is_ipv4())
                    }) {
                        let _ = sock.send_to(&transmit.contents, transmit.destination).await;
                    }
                }
                Output::Event(event) => match event {
                    Event::IceConnectionStateChange(IceConnectionState::Disconnected) => {
                        terminal_error = Some("ICE disconnected".to_string());
                        break;
                    }
                    Event::ChannelOpen(id, _) if id == channel_id => {
                        is_open = true;
                        last_heard = Instant::now();
                        last_ping = Instant::now();
                        if let Some(mut ch) = rtc.channel(channel_id) {
                            ch.set_buffered_amount_low_threshold(SEND_BUFFER_HIGH / 2);
                        }
                        let initial = path_tracker.on_channel_open();
                        if let Some(tx) = open_tx.take() {
                            let _ = tx.send(Ok(initial));
                        }
                    }
                    Event::ChannelData(data) if data.id == channel_id => {
                        last_heard = Instant::now();
                        let Some((&kind, payload)) =
                            data.data.split_first().filter(|_| data.binary)
                        else {
                            terminal_error = Some("invalid data channel frame".to_string());
                            break;
                        };
                        match kind {
                            FRAME_PING => {
                                pending_frames.push_front(vec![FRAME_PONG]);
                            }
                            FRAME_PONG => {
                                if let Some((started, waiter)) = ping_waiters.pop_front() {
                                    let _ =
                                        waiter.send(Some(started.elapsed().as_secs_f64() * 1000.0));
                                }
                            }
                            FRAME_MORE | FRAME_LAST => {
                                if reassembly.len() + payload.len() > MAX_MESSAGE_BYTES {
                                    terminal_error =
                                        Some("oversized data channel message".to_string());
                                    break;
                                }
                                reassembly.extend_from_slice(payload);
                                if kind == FRAME_LAST {
                                    match String::from_utf8(std::mem::take(&mut reassembly)) {
                                        Ok(text) => {
                                            if incoming_tx.try_send(text).is_err() {
                                                terminal_error =
                                                    Some("incoming queue full".to_string());
                                                break;
                                            }
                                        }
                                        Err(_) => {
                                            terminal_error = Some(
                                                "invalid UTF-8 data channel message".to_string(),
                                            );
                                            break;
                                        }
                                    }
                                }
                            }
                            _ => {
                                terminal_error =
                                    Some("unknown data channel frame kind".to_string());
                                break;
                            }
                        }
                    }
                    Event::ChannelClose(id) if id == channel_id => {
                        terminal_error = Some("data channel closed".to_string());
                        break;
                    }
                    _ => {}
                },
            }
        }
        if let Some(err) = terminal_error {
            break err;
        }
        if !rtc.is_alive() {
            break "WebRTC peer closed".to_string();
        }
        let now = Instant::now();
        if !is_open && now >= open_deadline {
            break "WebRTC data channel open deadline exceeded".to_string();
        }
        if is_open {
            if last_heard.elapsed() >= SILENCE_LIMIT {
                break "direct path silent".to_string();
            }
            if last_ping.elapsed() >= KEEPALIVE_INTERVAL {
                pending_frames.push_front(vec![FRAME_PING]);
                last_ping = now;
                continue;
            }
        }

        if let Some(ref mut tc) = turn {
            if last_turn_refresh.elapsed() >= tc.refresh_interval() {
                tc.refresh(600).await;
                last_turn_refresh = now;
            }
        }
        // Never sleep while writable frames (especially FRAME_PONG or bulk chunks)
        // can be pushed into SCTP immediately.
        if is_open && !write_blocked && !pending_frames.is_empty() {
            if let Some(mut ch) = rtc.channel(channel_id) {
                let is_pong = pending_frames.front().and_then(|f| f.first()) == Some(&FRAME_PONG);
                if is_pong || ch.buffered_amount() < SEND_BUFFER_HIGH {
                    continue;
                }
            }
        }

        let wake_at = {
            let mut target = next_timeout.unwrap_or_else(|| now + Duration::from_millis(50));
            if !is_open {
                target = target.min(open_deadline);
            } else {
                target = target
                    .min(last_ping + KEEPALIVE_INTERVAL)
                    .min(last_heard + SILENCE_LIMIT);
            }
            target
        };
        let sleep_dur = wake_at.saturating_duration_since(Instant::now());

        tokio::select! {
            _ = tokio::time::sleep(sleep_dur) => {
                let _ = rtc.handle_input(Input::Timeout(Instant::now()));
            }
            Some((bytes, src, dst, from_turn)) = udp_rx.recv() => {
                let mut batch = vec![(bytes, src, dst, from_turn)];
                while batch.len() < 64 {
                    match udp_rx.try_recv() {
                        Ok(item) => batch.push(item),
                        Err(_) => break,
                    }
                }
                let rx_now = Instant::now();
                for (bytes, src, dst, from_turn) in batch {
                    let packet = if from_turn {
                        if let Some(tc) = turn.as_mut() {
                            tc.handle_packet(&bytes)
                                .await
                                .map(|(peer, payload)| (payload, peer, dst))
                        } else {
                            None
                        }
                    } else {
                        Some((bytes, src, dst))
                    };
                    if let Some((payload, real_src, real_dst)) = packet {
                        #[cfg(test)]
                        if from_turn && payload.first().is_some_and(|&b| b >= 20) {
                            turn_inbound_dtls_count
                                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        }
                        if let Ok(contents) = payload.as_slice().try_into() {
                            let _ = rtc.handle_input(Input::Receive(
                                rx_now,
                                Receive {
                                    proto: Protocol::Udp,
                                    source: real_src,
                                    destination: real_dst,
                                    contents,
                                },
                            ));
                        }
                    }
                }
            }
            cmd = cmd_rx.recv() => {
                match cmd {
                    Some(DialCommand::Send(text)) => {
                        let bytes = text.as_bytes();
                        if bytes.is_empty() {
                            pending_frames.push_back(vec![FRAME_LAST]);
                        } else {
                            let mut offset = 0;
                            while offset < bytes.len() {
                                let end = (offset + FRAGMENT_BYTES).min(bytes.len());
                                let kind = if end < bytes.len() { FRAME_MORE } else { FRAME_LAST };
                                let mut frame = Vec::with_capacity(1 + (end - offset));
                                frame.push(kind);
                                frame.extend_from_slice(&bytes[offset..end]);
                                pending_frames.push_back(frame);
                                offset = end;
                            }
                        }
                    }
                    Some(DialCommand::Ping(waiter)) => {
                        if is_open {
                            ping_waiters.push_back((Instant::now(), waiter));
                            pending_frames.push_front(vec![FRAME_PING]);
                        } else {
                            let _ = waiter.send(None);
                        }
                    }
                    Some(DialCommand::Close) | None => {
                        rtc.disconnect();
                        break "closed".to_string();
                    }
                }
            }
        }
    };

    // Stop reader tasks FIRST so `close_allocation` owns the TURN UDP socket
    // exclusively and can receive the correlated RefreshSuccess / 438 reply.
    for task in reader_tasks {
        task.abort();
        let _ = task.await;
    }
    if let Some(ref mut tc) = turn {
        let _ = tc.close_allocation(Duration::from_millis(400)).await;
    }
    if let Some(tx) = open_tx.take() {
        let _ = tx.send(Err(close_reason));
    }
    for (_, waiter) in ping_waiters {
        let _ = waiter.send(None);
    }
}

#[derive(Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum StdioCommand {
    Offer {
        #[serde(default)]
        stun_urls: Vec<String>,
        #[serde(default)]
        ice_servers: Vec<RelayIceServer>,
        #[serde(default)]
        relay_url: Option<String>,
        #[serde(default)]
        timeout_ms: Option<u64>,
    },
    Answer {
        sdp: String,
    },
    Send {
        text: String,
    },
    Ping {
        id: u64,
    },
    Close,
}

#[derive(Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum StdioEvent<'a> {
    Offer {
        sdp: &'a str,
    },
    Open {
        uses_turn: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        turn_expires_at_ms: Option<u64>,
    },
    Path {
        uses_turn: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        turn_expires_at_ms: Option<u64>,
    },
    Message {
        text: &'a str,
    },
    Pong {
        id: u64,
        rtt_ms: Option<f64>,
    },
    Close {
        reason: &'a str,
    },
    Error {
        message: &'a str,
    },
}

fn write_event(event: &StdioEvent<'_>) -> Result<(), std::io::Error> {
    let mut line = serde_json::to_string(event).unwrap_or_default();
    line.push('\n');
    let stdout = std::io::stdout();
    let mut lock = stdout.lock();
    lock.write_all(line.as_bytes())?;
    lock.flush()
}

/// Entrypoint for `chariox-kernel --rtc-dial`: exposes the shared `str0m`
/// WebRTC dialer over stdin/stdout NDJSON with zero local network listeners.
pub async fn run_cli_rtc_dial() -> Result<(), String> {
    let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<String>();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        for line in stdin.lock().lines() {
            match line {
                Ok(raw) => {
                    if stdin_tx.send(raw).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });

    let first_line = stdin_rx
        .recv()
        .await
        .ok_or_else(|| "stdin closed before offer command".to_string())?;
    let StdioCommand::Offer {
        stun_urls,
        ice_servers,
        relay_url,
        timeout_ms,
    } = serde_json::from_str::<StdioCommand>(&first_line).map_err(|e| e.to_string())?
    else {
        let _ = write_event(&StdioEvent::Error {
            message: "expected offer command first",
        });
        return Err("expected offer command first".to_string());
    };
    let stun_servers = resolve_stun_hosts(&stun_urls).await;
    let pending = match create_offer(RtcDialOptions {
        stun_servers,
        ice_servers,
        relay_url,
        connect_timeout: Duration::from_millis(timeout_ms.unwrap_or(4_000)),
        ..RtcDialOptions::default()
    })
    .await
    {
        Ok(p) => p,
        Err(message) => {
            let _ = write_event(&StdioEvent::Error { message: &message });
            return Err(message);
        }
    };
    write_event(&StdioEvent::Offer {
        sdp: pending.offer_sdp(),
    })
    .map_err(|e| e.to_string())?;

    let Some(second_line) = stdin_rx.recv().await else {
        pending.close_gracefully().await;
        return Err("stdin closed before answer command".to_string());
    };
    let StdioCommand::Answer { sdp } = (match serde_json::from_str::<StdioCommand>(&second_line) {
        Ok(cmd) => cmd,
        Err(e) => {
            pending.close_gracefully().await;
            return Err(e.to_string());
        }
    }) else {
        pending.close_gracefully().await;
        let _ = write_event(&StdioEvent::Close {
            reason: "cancelled before answer",
        });
        return Ok(());
    };
    let mut handle = match pending.connect(&sdp).await {
        Ok(h) => h,
        Err(message) => {
            let _ = write_event(&StdioEvent::Error { message: &message });
            return Err(message);
        }
    };
    write_event(&StdioEvent::Open {
        uses_turn: handle.initial_path.uses_turn,
        turn_expires_at_ms: handle.initial_path.turn_expires_at_ms,
    })
    .map_err(|e| e.to_string())?;

    let sender = handle.clone_sender();
    let (pong_tx, mut pong_rx) = mpsc::channel::<(u64, Option<f64>)>(32);

    let close_reason: Option<&str> = loop {
        tokio::select! {
            line = stdin_rx.recv() => {
                match line {
                    Some(raw) => {
                        match serde_json::from_str::<StdioCommand>(&raw) {
                            Ok(StdioCommand::Send { text }) => {
                                if sender.send_text(text).await.is_err() {
                                    break Some("send failed");
                                }
                            }
                            Ok(StdioCommand::Ping { id }) => {
                                let sender = sender.clone();
                                let pong_tx = pong_tx.clone();
                                tokio::spawn(async move {
                                    let rtt_ms = sender.ping_rtt_ms().await;
                                    let _ = pong_tx.send((id, rtt_ms)).await;
                                });
                            }
                            Ok(StdioCommand::Close) => {
                                break Some("client closed");
                            }
                            _ => {}
                        }
                    }
                    None => {
                        break None;
                    }
                }
            }
            Some(path) = handle.path_rx.recv() => {
                if write_event(&StdioEvent::Path {
                    uses_turn: path.uses_turn,
                    turn_expires_at_ms: path.turn_expires_at_ms,
                })
                .is_err()
                {
                    break None;
                }
            }
            incoming = handle.incoming_rx.recv() => {
                match incoming {
                    Some(text) => {
                        if write_event(&StdioEvent::Message { text: &text }).is_err() {
                            break None;
                        }
                    }
                    None => {
                        break Some("direct channel closed");
                    }
                }
            }
            Some((id, rtt_ms)) = pong_rx.recv() => {
                if write_event(&StdioEvent::Pong { id, rtt_ms }).is_err() {
                    break None;
                }
            }
        }
    };
    // Always await bounded graceful shutdown so TURN Refresh(0) completes
    // before the dialer process exits.
    handle.close_gracefully(Duration::from_millis(500)).await;
    if let Some(reason) = close_reason {
        let _ = write_event(&StdioEvent::Close { reason });
    }
    Ok(())
}

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ice_path_tracker_tracks_nominated_outbound_dtls_across_path_changes() {
        let host: SocketAddr = "192.0.2.10:50000".parse().unwrap();
        let relayed: SocketAddr = "198.51.100.2:55000".parse().unwrap();
        let exp = 1_900_000_000_000_u64;
        let mut tracker = IcePathTracker::new(Some(relayed), Some(exp));

        // STUN connectivity checks (first byte 0x00/0x01) must never flip path state.
        assert_eq!(
            tracker.record_outbound(relayed, &[0x00, 0x01, 0x00, 0x00]),
            None
        );
        assert!(!tracker.current_state().uses_turn);

        // Nominated DTLS handshake (first byte 0x16 = 22) emitted via TURN relay.
        assert_eq!(tracker.record_outbound(relayed, &[0x16, 0xfe, 0xfd]), None);
        assert_eq!(
            tracker.on_channel_open(),
            RtcPathState {
                uses_turn: true,
                turn_expires_at_ms: Some(exp),
            }
        );

        // ICE promotes host pair -> outbound DTLS switches to host -> emits non-TURN path.
        assert_eq!(
            tracker.record_outbound(host, &[0x17, 0xfe, 0xfd]),
            Some(RtcPathState {
                uses_turn: false,
                turn_expires_at_ms: None,
            })
        );
        // STUN keepalive on old relayed candidate does NOT overwrite nominated host pair.
        assert_eq!(tracker.record_outbound(relayed, &[0x00, 0x01]), None);
        assert!(!tracker.current_state().uses_turn);

        // ICE falls back to TURN relay -> emits TURN path with exact allocation expiry.
        assert_eq!(
            tracker.record_outbound(relayed, &[0x17, 0xfe, 0xfd]),
            Some(RtcPathState {
                uses_turn: true,
                turn_expires_at_ms: Some(exp),
            })
        );
    }

    #[tokio::test]
    async fn rtc_dial_ignores_late_inbound_traffic_on_unused_turn_path_and_confirms_release_on_close(
    ) {
        use chariox_relay::auth::RelayRevocationRegistry;
        use chariox_relay::meter::UsageMeter;
        use chariox_relay::turn::{serve, TurnConfig, TurnService};
        use str0m::change::SdpOffer;

        let turn_sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let turn_addr = turn_sock.local_addr().unwrap();
        let turn = TurnService::new(
            TurnConfig {
                public_host: Some("127.0.0.1".into()),
                stun_port: turn_addr.port(),
                bind_ip: IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
                external_ip: Some(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)),
                port_range: (53700, 53799),
                allow_loopback_peers: true,
            },
            UsageMeter::default(),
            RelayRevocationRegistry::new(),
        );
        let turn_task = tokio::spawn(serve(turn_sock, Arc::clone(&turn)));
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let ice_servers = turn.admit_session(
            "realm-dial",
            Some("k1"),
            "127.0.0.1:48100".parse().unwrap(),
            "cli-dial",
            None,
            None,
            now_ms + 60_000,
            false,
        );
        let peer_ice = turn.admit_session(
            "realm-dial",
            Some("k1"),
            "127.0.0.1:48101".parse().unwrap(),
            "k1",
            None,
            None,
            now_ms + 60_000,
            true,
        );

        let mut pending = create_offer(RtcDialOptions {
            ice_servers,
            connect_timeout: Duration::from_secs(5),
            ..RtcDialOptions::default()
        })
        .await
        .expect("offer with live TURN allocation must succeed");
        let relayed_addr = pending
            .turn
            .as_ref()
            .expect("TURN allocation must be present")
            .relayed_addr();
        let client_turn_sock = pending.turn.as_ref().unwrap().socket();
        let (client_turn_user, client_turn_pass, client_turn_nonce, client_turn_key) = {
            let t = pending.turn.as_ref().unwrap();
            (
                t.username().to_string(),
                t.realm().to_string(),
                t.nonce().to_string(),
                t.key(),
            )
        };

        // In-process str0m answerer bound on loopback host UDP (preferred over TURN relay).
        let ans_sock = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
        let ans_addr = ans_sock.local_addr().unwrap();
        let mut ans_rtc = RtcConfig::new()
            .set_crypto_provider(crypto_provider())
            .build(Instant::now());
        ans_rtc.add_local_candidate(Candidate::host(ans_addr, "udp").unwrap());
        let offer = SdpOffer::from_sdp_string(pending.offer_sdp()).unwrap();
        let answer = ans_rtc.sdp_api().accept_offer(offer).unwrap();
        let answer_sdp = answer.to_sdp_string();

        // Allocate peer on TURN and install + confirm BOTH directions of TURN
        // permissions so the real relay genuinely forwards our late datagram!
        let mut peer_turn = TurnClient::allocate(&peer_ice, None, Duration::from_secs(2))
            .await
            .expect("peer TURN allocation");
        assert!(
            pending
                .turn
                .as_mut()
                .unwrap()
                .confirm_permission(peer_turn.relayed_addr().ip())
                .await,
            "dialer TURN permission for peer must be confirmed before connect"
        );
        assert!(
            peer_turn.confirm_permission(relayed_addr.ip()).await,
            "peer TURN permission for dialer relayed addr must be confirmed"
        );

        let ans_sock_drive = Arc::clone(&ans_sock);
        let ans_task = tokio::spawn(async move {
            let mut buf = [0_u8; 2048];
            loop {
                let next_timeout = loop {
                    match ans_rtc.poll_output() {
                        Ok(Output::Timeout(t)) => break t,
                        Ok(Output::Transmit(tx)) => {
                            let _ = ans_sock_drive.send_to(&tx.contents, tx.destination).await;
                        }
                        Ok(Output::Event(_)) => {}
                        Err(_) => return,
                    }
                };
                if !ans_rtc.is_alive() {
                    return;
                }
                let wait = next_timeout.saturating_duration_since(Instant::now());
                tokio::select! {
                    _ = tokio::time::sleep(wait) => {
                        let _ = ans_rtc.handle_input(Input::Timeout(Instant::now()));
                    }
                    Ok((n, src)) = ans_sock_drive.recv_from(&mut buf) => {
                        if let Ok(contents) = buf[..n].try_into() {
                            let _ = ans_rtc.handle_input(Input::Receive(
                                Instant::now(),
                                Receive {
                                    proto: Protocol::Udp,
                                    source: src,
                                    destination: ans_addr,
                                    contents,
                                },
                            ));
                        }
                    }
                }
            }
        });

        let mut handle = pending
            .connect(&answer_sdp)
            .await
            .expect("host WebRTC channel must open");
        assert!(
            !handle.initial_path.uses_turn,
            "host-nominated WebRTC channel must NOT report uses_turn even when TURN is allocated"
        );
        assert_eq!(handle.initial_path.turn_expires_at_ms, None);

        // Inject a late/spurious DTLS-like datagram (first byte 0x16 >= 20) from the
        // peer's TURN socket straight into the dialer's unused TURN relayed address,
        // and verify it ACTUALLY arrived in drive_dialer over TURN!
        peer_turn
            .send_to_peer(relayed_addr, &[0x16, 0xfe, 0xfd, 0x00, 0x00, 0x00])
            .await;
        let wait_deadline = Instant::now() + Duration::from_secs(1);
        while handle
            .turn_inbound_dtls_count
            .load(std::sync::atomic::Ordering::SeqCst)
            == 0
        {
            assert!(
                Instant::now() < wait_deadline,
                "late DTLS datagram must actually be forwarded by the real TURN relay and received by drive_dialer"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(
            handle.path_rx.try_recv(),
            Err(mpsc::error::TryRecvError::Empty),
            "live path stream must remain open and emit no bogus TURN switch after late inbound TURN traffic"
        );

        // Graceful shutdown must confirm TURN Refresh(0) and remove the relay allocation.
        handle.close_gracefully(Duration::from_millis(800)).await;
        // Prove the REAL relay deleted the dialer's allocation: a Refresh(300)
        // from the dialer's TURN socket must now receive 437 Allocation Mismatch!
        {
            use chariox_relay::turn::{
                parse_attrs, parse_stun_header, StunBuilder, ATTR_LIFETIME, ATTR_NONCE, ATTR_REALM,
                ATTR_USERNAME, MSG_REFRESH_ERROR, MSG_REFRESH_REQUEST,
            };
            let tx = *b"dial-gone-01";
            let mut req = StunBuilder::new(MSG_REFRESH_REQUEST, tx);
            req.add_u32(ATTR_LIFETIME, 300);
            req.add_attr(ATTR_USERNAME, client_turn_user.as_bytes());
            req.add_attr(ATTR_REALM, client_turn_pass.as_bytes());
            req.add_attr(ATTR_NONCE, client_turn_nonce.as_bytes());
            client_turn_sock
                .send_to(&req.finish_signed(&client_turn_key), turn_addr)
                .await
                .unwrap();
            let mut buf = [0_u8; 1024];
            let (n, _) = timeout(Duration::from_secs(1), client_turn_sock.recv_from(&mut buf))
                .await
                .unwrap()
                .unwrap();
            let (kind, rx_tx, body) = parse_stun_header(&buf[..n]).unwrap();
            assert_eq!(kind, MSG_REFRESH_ERROR);
            assert_eq!(
                parse_attrs(body, &rx_tx).error_code,
                Some(437),
                "dialer close_gracefully must remove the TURN allocation on the relay"
            );
        }
        assert!(
            peer_turn.close_allocation(Duration::from_millis(500)).await,
            "peer TURN release must confirm"
        );
        ans_task.abort();
        turn_task.abort();
    }
}
