//! Direct Qualcomm QMI VOICE (service `0x09`) incoming-call rejection over Linux QRTR (`AF_QIPCRTR`).
//!
//! Upstream ModemManager's QMI call plugin (`mm-call-qmi.c`) implements `Call.Hangup()` by sending
//! bare `QMI_VOICE_END_CALL` (`0x0021`) with only TLV `0x01` (`call_id`), and `mm-base-call.c`
//! marks the D-Bus call `terminated` unconditionally without waiting for network release. On
//! Qualcomm SDM845 (`qcom-soc`, QRTR-only with no AT port), rejecting an alerting MT incoming call
//! on the network requires an explicit network reject cause:
//! - CS voice with no other held/waiting line: `QMI_VOICE_MANAGE_CALLS` (`0x0031`) with
//!   `SUPS_TYPE_RELEASE_HELD_OR_WAITING` (`0x01`, 3GPP UDUB) + TLV `0x11`
//!   `VOICE_REJECT_CAUSE_USER_BUSY` (`0x01`, u32 LE), omitting TLV `0x10` (`call_id`) per QMI IDL.
//! - CS voice when another line is held or ringing: `QMI_VOICE_MANAGE_CALLS` (`0x0031`) with
//!   `SUPS_TYPE_RELEASE_SPECIFIED_CALL` (`0x09`) + TLV `0x10` (`call_id`) + TLV `0x11`
//!   `VOICE_REJECT_CAUSE_USER_BUSY` (`0x01`, u32 LE) so the other line is never dropped.
//! - VoIP/VoLTE (`call_type == 0x09`) or fallback if `VOICE_MANAGE_CALLS` is rejected by firmware:
//!   `QMI_VOICE_END_CALL` (`0x0021`) with TLV `0x01` (`call_id`) + TLV `0x10`
//!   `VOICE_REJECT_CAUSE_USER_BUSY` (`0x01`, u32 LE).

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::policy::normalize_phone_number;

pub const QMI_SERVICE_VOICE: u32 = 0x09;
pub const QMI_VOICE_MSG_END_CALL: u16 = 0x0021;
pub const QMI_VOICE_MSG_GET_ALL_CALL_INFO: u16 = 0x002F;
pub const QMI_VOICE_MSG_MANAGE_CALLS: u16 = 0x0031;

/// `CALL_TYPE_VOICE_IP_V02` from Qualcomm `voice_service_v02.h`.
pub const QMI_VOICE_CALL_TYPE_VOIP: u8 = 0x09;

/// `QmiVoiceSupplementaryServiceType` values from `voice_service_v02.h`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum QmiVoiceSupsType {
    /// 3GPP `AT+CHLD=0` / UDUB (User Determined User Busy, Cause 17).
    /// Applies globally to held/waiting CS calls; QMI IDL forbids pairing with TLV `0x10` `call_id`.
    ReleaseHeldOrWaiting = 0x01,
    /// 3GPP `AT+CHLD=1x`: release one specific call without touching held or waiting lines.
    ReleaseSpecifiedCall = 0x09,
}

/// `voice_reject_cause_enum_v02` values from Qualcomm `voice_service_v02.h` (4-byte LE on wire).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum QmiVoiceRejectCause {
    UserBusy = 0x01,
    UserReject = 0x02,
}

/// Exact QMI reject command chosen for a verified incoming call snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QmiRejectCommand {
    ManageCalls {
        sups_type: QmiVoiceSupsType,
        reject_cause: QmiVoiceRejectCause,
    },
    EndCall {
        reject_cause: QmiVoiceRejectCause,
    },
}

/// `QmiVoiceCallState` values from `libqmi` `qmi-enums-voice.h`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QmiVoiceCallState {
    Unknown,
    Origination,
    Incoming,
    Conversation,
    CcInProgress,
    Alerting,
    Hold,
    Waiting,
    Disconnecting,
    End,
    Setup,
    PreAlerting,
}

impl QmiVoiceCallState {
    pub fn from_raw(raw: u8) -> Self {
        match raw {
            0x01 => Self::Origination,
            0x02 => Self::Incoming,
            0x03 => Self::Conversation,
            0x04 => Self::CcInProgress,
            0x05 => Self::Alerting,
            0x06 => Self::Hold,
            0x07 => Self::Waiting,
            0x08 => Self::Disconnecting,
            0x09 => Self::End,
            0x0A => Self::Setup,
            0x0B => Self::PreAlerting,
            _ => Self::Unknown,
        }
    }

    pub fn is_ringing_in(self) -> bool {
        matches!(
            self,
            Self::Incoming | Self::Waiting | Self::Setup | Self::PreAlerting
        )
    }

    pub fn is_ended(self) -> bool {
        matches!(self, Self::End)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QmiVoiceDirection {
    Unknown,
    Mo,
    Mt,
}

impl QmiVoiceDirection {
    fn from_raw(raw: u8) -> Self {
        match raw {
            0x01 => Self::Mo,
            0x02 => Self::Mt,
            _ => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QmiVoiceCallInfo {
    pub id: u8,
    pub state: QmiVoiceCallState,
    pub call_type: u8,
    pub direction: QmiVoiceDirection,
    pub number: Option<String>,
}

impl QmiVoiceCallInfo {
    pub fn is_voip(&self) -> bool {
        self.call_type == QMI_VOICE_CALL_TYPE_VOIP
    }
}

/// A discovered QRTR `(node, port)` serving `QMI_SERVICE_VOICE` (`0x09`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct QmiVoiceEndpoint {
    pub node: u32,
    pub port: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QmiTransportError {
    Unavailable(String),
    Timeout,
    Io(String),
    Protocol(String),
}

/// Raw QMI VOICE discovery + pinned endpoint exchange (real Linux QRTR socket in production, mock
/// in tests).
pub trait QmiVoiceTransport: Send + Sync {
    /// Discovers all registered `QMI_SERVICE_VOICE` endpoints on QRTR.
    fn discover_endpoints(
        &self,
        deadline: Instant,
    ) -> Result<Vec<QmiVoiceEndpoint>, QmiTransportError>;

    /// Exchanges one QMI VOICE request/response with a specific pinned endpoint.
    fn exchange_on(
        &self,
        endpoint: QmiVoiceEndpoint,
        request: &[u8],
        timeout: Duration,
    ) -> Result<Vec<u8>, QmiTransportError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QmiRejectOutcome {
    /// Modem is not a Qualcomm QRTR/QMI voice modem (no QRTR or zero VOICE servers).
    NotQmiModem,
    /// The target incoming call was already gone or in `END` state on the baseband.
    AlreadyGone,
    /// The target call is no longer ringing (e.g. answered elsewhere -> `Conversation`).
    NoLongerRinging {
        qmi_call_id: u8,
        state: QmiVoiceCallState,
    },
    /// Baseband confirmed the target incoming call left ringing/active state (`END` or absent).
    Rejected {
        qmi_call_id: u8,
        command: QmiRejectCommand,
    },
    /// QMI VOICE was reachable and found the incoming call still alerting after reject attempts.
    StillRinging {
        qmi_call_id: u8,
        state: QmiVoiceCallState,
    },
    /// QMI VOICE is present on this modem, but discovery/pinning, call query, reject command,
    /// or verification failed/timed out. Callers must NOT fall back to `mmcli --hangup` or accept
    /// synthetic ModemManager termination.
    QmiError { reason: String },
}

pub fn encode_qmi_request(txn_id: u16, msg_id: u16, tlvs: &[(u8, &[u8])]) -> Vec<u8> {
    let tlv_len: usize = tlvs.iter().map(|(_, value)| 3 + value.len()).sum();
    let mut buf = Vec::with_capacity(7 + tlv_len);
    buf.push(0x00); // flags: QMI service request
    buf.extend_from_slice(&txn_id.to_le_bytes());
    buf.extend_from_slice(&msg_id.to_le_bytes());
    buf.extend_from_slice(&(tlv_len as u16).to_le_bytes());
    for (tag, value) in tlvs {
        buf.push(*tag);
        buf.extend_from_slice(&(value.len() as u16).to_le_bytes());
        buf.extend_from_slice(value);
    }
    buf
}

pub fn encode_get_all_call_info_request(txn_id: u16) -> Vec<u8> {
    encode_qmi_request(txn_id, QMI_VOICE_MSG_GET_ALL_CALL_INFO, &[])
}

/// Encodes `QMI_VOICE_MANAGE_CALLS_REQ_V02` (`0x0031`) per Qualcomm `voice_service_v02.c`:
/// - TLV `0x01` (1 byte): `sups_type`
/// - TLV `0x10` (1 byte, optional): `call_id` — included ONLY for `ReleaseSpecifiedCall` (`0x09`)
/// - TLV `0x11` (4 bytes LE, optional): `reject_cause` (`VOICE_REJECT_CAUSE_USER_BUSY = 0x01`)
pub fn encode_manage_calls_request(
    txn_id: u16,
    sups_type: QmiVoiceSupsType,
    call_id: Option<u8>,
    reject_cause: QmiVoiceRejectCause,
) -> Vec<u8> {
    let sups = [sups_type as u8];
    let cause = (reject_cause as u32).to_le_bytes();
    let cid = [call_id.unwrap_or(0)];
    match (sups_type, call_id) {
        (QmiVoiceSupsType::ReleaseSpecifiedCall, Some(_)) => encode_qmi_request(
            txn_id,
            QMI_VOICE_MSG_MANAGE_CALLS,
            &[(0x01, &sups), (0x10, &cid), (0x11, &cause)],
        ),
        _ => encode_qmi_request(
            txn_id,
            QMI_VOICE_MSG_MANAGE_CALLS,
            &[(0x01, &sups), (0x11, &cause)],
        ),
    }
}

/// Encodes `QMI_VOICE_END_CALL_REQ_V02` (`0x0021`) with explicit reject cause per `voice_service_v02.c`:
/// - TLV `0x01` (1 byte): `call_id`
/// - TLV `0x10` (4 bytes LE, optional): `end_cause` (`VOICE_REJECT_CAUSE_USER_BUSY = 0x01`)
pub fn encode_end_call_request(
    txn_id: u16,
    call_id: u8,
    end_cause: QmiVoiceRejectCause,
) -> Vec<u8> {
    let cid = [call_id];
    let cause = (end_cause as u32).to_le_bytes();
    encode_qmi_request(
        txn_id,
        QMI_VOICE_MSG_END_CALL,
        &[(0x01, &cid), (0x10, &cause)],
    )
}

#[derive(Debug)]
struct ParsedQmiResponse<'a> {
    msg_id: u16,
    txn_id: u16,
    tlvs: Vec<(u8, &'a [u8])>,
}

fn parse_qmi_response(packet: &[u8]) -> Result<ParsedQmiResponse<'_>, QmiTransportError> {
    if packet.len() < 7 {
        return Err(QmiTransportError::Protocol(
            "QMI response shorter than 7-byte header".into(),
        ));
    }
    let flags = packet[0];
    if flags != 0x02 {
        return Err(QmiTransportError::Protocol(format!(
            "unexpected QMI service flags 0x{flags:02x}"
        )));
    }
    let txn_id = u16::from_le_bytes([packet[1], packet[2]]);
    let msg_id = u16::from_le_bytes([packet[3], packet[4]]);
    let tlv_len = u16::from_le_bytes([packet[5], packet[6]]) as usize;
    if packet.len() < 7 + tlv_len {
        return Err(QmiTransportError::Protocol(
            "QMI response truncated before TLV end".into(),
        ));
    }
    let mut cursor = 7;
    let end = 7 + tlv_len;
    let mut tlvs = Vec::new();
    while cursor < end {
        if cursor + 3 > end {
            return Err(QmiTransportError::Protocol(
                "QMI response TLV header truncated".into(),
            ));
        }
        let tag = packet[cursor];
        let len = u16::from_le_bytes([packet[cursor + 1], packet[cursor + 2]]) as usize;
        cursor += 3;
        if cursor + len > end {
            return Err(QmiTransportError::Protocol(
                "QMI response TLV value truncated".into(),
            ));
        }
        tlvs.push((tag, &packet[cursor..cursor + len]));
        cursor += len;
    }
    Ok(ParsedQmiResponse {
        msg_id,
        txn_id,
        tlvs,
    })
}

fn check_qmi_result(resp: &ParsedQmiResponse<'_>) -> Result<(), u16> {
    let Some((_, val)) = resp.tlvs.iter().find(|(tag, _)| *tag == 0x02) else {
        return Ok(());
    };
    if val.len() < 4 {
        return Err(0xFFFF);
    }
    let result = u16::from_le_bytes([val[0], val[1]]);
    let error = u16::from_le_bytes([val[2], val[3]]);
    if result == 0 {
        Ok(())
    } else {
        Err(error)
    }
}

pub fn parse_get_all_call_info_response(
    packet: &[u8],
    expected_txn_id: u16,
) -> Result<Vec<QmiVoiceCallInfo>, QmiTransportError> {
    let resp = parse_qmi_response(packet)?;
    if resp.msg_id != QMI_VOICE_MSG_GET_ALL_CALL_INFO || resp.txn_id != expected_txn_id {
        return Err(QmiTransportError::Protocol(format!(
            "mismatched QMI response msg=0x{:04x} txn={}",
            resp.msg_id, resp.txn_id
        )));
    }
    if let Err(code) = check_qmi_result(&resp) {
        return Err(QmiTransportError::Protocol(format!(
            "QMI_VOICE_GET_ALL_CALL_INFO failed (qmi_err=0x{code:04x})"
        )));
    }

    let mut calls = Vec::new();
    if let Some((_, val)) = resp.tlvs.iter().find(|(tag, _)| *tag == 0x10) {
        if !val.is_empty() {
            let count = val[0] as usize;
            let mut offset = 1;
            for _ in 0..count {
                if offset + 7 > val.len() {
                    break;
                }
                let id = val[offset];
                let state = QmiVoiceCallState::from_raw(val[offset + 1]);
                let call_type = val[offset + 2];
                let direction = QmiVoiceDirection::from_raw(val[offset + 3]);
                calls.push(QmiVoiceCallInfo {
                    id,
                    state,
                    call_type,
                    direction,
                    number: None,
                });
                offset += 7;
            }
        }
    }

    if let Some((_, val)) = resp.tlvs.iter().find(|(tag, _)| *tag == 0x11) {
        if !val.is_empty() {
            let count = val[0] as usize;
            let mut offset = 1;
            for _ in 0..count {
                if offset + 3 > val.len() {
                    break;
                }
                let id = val[offset];
                let num_len = val[offset + 2] as usize;
                offset += 3;
                if offset + num_len > val.len() {
                    break;
                }
                let number = String::from_utf8_lossy(&val[offset..offset + num_len])
                    .trim()
                    .to_string();
                offset += num_len;
                if !number.is_empty() {
                    if let Some(entry) = calls.iter_mut().find(|call| call.id == id) {
                        entry.number = Some(number);
                    }
                }
            }
        }
    }

    Ok(calls)
}

pub(super) fn numbers_match(a: &str, b: &str) -> bool {
    if a.trim() == b.trim() {
        return true;
    }
    match (normalize_phone_number(a), normalize_phone_number(b)) {
        (Ok(na), Ok(nb)) => na == nb,
        _ => false,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IncomingMatch<'a> {
    Matched(&'a QmiVoiceCallInfo),
    AlreadyGone,
    Ambiguous,
}

fn select_incoming_call<'a>(
    calls: &'a [QmiVoiceCallInfo],
    target_number: Option<&str>,
) -> IncomingMatch<'a> {
    let incoming: Vec<&QmiVoiceCallInfo> = calls
        .iter()
        .filter(|call| call.direction == QmiVoiceDirection::Mt && call.state.is_ringing_in())
        .collect();
    if incoming.is_empty() {
        return IncomingMatch::AlreadyGone;
    }
    let target = target_number.map(str::trim).filter(|s| !s.is_empty());
    if let Some(target) = target {
        let matched: Vec<&QmiVoiceCallInfo> = incoming
            .iter()
            .copied()
            .filter(|call| {
                call.number
                    .as_deref()
                    .is_some_and(|n| numbers_match(n, target))
            })
            .collect();
        return match matched.as_slice() {
            [only] => IncomingMatch::Matched(only),
            // Never substitute a different numbered (or anonymous) incoming call when the
            // requested target number is known and no longer ringing on the baseband.
            [] => IncomingMatch::AlreadyGone,
            _ => IncomingMatch::Ambiguous,
        };
    }
    // Anonymous / withheld target: only match an anonymous incoming call, never a numbered one.
    let anonymous: Vec<&QmiVoiceCallInfo> = incoming
        .iter()
        .copied()
        .filter(|call| {
            call.number
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .is_none()
        })
        .collect();
    match anonymous.as_slice() {
        [only] => IncomingMatch::Matched(only),
        [] => IncomingMatch::AlreadyGone,
        _ => IncomingMatch::Ambiguous,
    }
}

fn choose_reject_command(
    calls: &[QmiVoiceCallInfo],
    target: &QmiVoiceCallInfo,
) -> QmiRejectCommand {
    if target.is_voip() {
        return QmiRejectCommand::EndCall {
            reject_cause: QmiVoiceRejectCause::UserBusy,
        };
    }
    let has_competing_line = calls.iter().any(|call| {
        call.id != target.id
            && (call.state == QmiVoiceCallState::Hold || call.state.is_ringing_in())
    });
    let sups_type = if has_competing_line {
        QmiVoiceSupsType::ReleaseSpecifiedCall
    } else {
        QmiVoiceSupsType::ReleaseHeldOrWaiting
    };
    QmiRejectCommand::ManageCalls {
        sups_type,
        reject_cause: QmiVoiceRejectCause::UserBusy,
    }
}

fn send_reject_command(
    transport: &dyn QmiVoiceTransport,
    endpoint: QmiVoiceEndpoint,
    txn_id: u16,
    qmi_call_id: u8,
    command: QmiRejectCommand,
    timeout: Duration,
) -> Result<(), (Option<u16>, String)> {
    let (expected_msg_id, req) = match command {
        QmiRejectCommand::ManageCalls {
            sups_type,
            reject_cause,
        } => (
            QMI_VOICE_MSG_MANAGE_CALLS,
            encode_manage_calls_request(
                txn_id,
                sups_type,
                matches!(sups_type, QmiVoiceSupsType::ReleaseSpecifiedCall).then_some(qmi_call_id),
                reject_cause,
            ),
        ),
        QmiRejectCommand::EndCall { reject_cause } => (
            QMI_VOICE_MSG_END_CALL,
            encode_end_call_request(txn_id, qmi_call_id, reject_cause),
        ),
    };

    let resp = transport
        .exchange_on(endpoint, &req, timeout)
        .map_err(|error| (None, format!("QMI reject transport error: {error:?}")))?;
    let parsed = parse_qmi_response(&resp)
        .map_err(|error| (None, format!("unexpected QMI reject response: {error:?}")))?;
    if parsed.msg_id != expected_msg_id || parsed.txn_id != txn_id {
        return Err((
            None,
            format!(
                "mismatched QMI reject response msg=0x{:04x} txn={}",
                parsed.msg_id, parsed.txn_id
            ),
        ));
    }
    if let Err(code) = check_qmi_result(&parsed) {
        return Err((
            Some(code),
            format!("QMI reject command {command:?} failed (qmi_err=0x{code:04x})"),
        ));
    }
    Ok(())
}

/// Sends a network-level incoming-call rejection over a single pinned QRTR `QMI_SERVICE_VOICE`
/// endpoint and verifies on the baseband (`VOICE_GET_ALL_CALL_INFO` `0x002F`) that the target call
/// stopped ringing, strictly respecting `deadline` and `cancel`.
pub fn reject_incoming_via_qmi(
    transport: &dyn QmiVoiceTransport,
    preferred_qrtr_node: Option<u32>,
    target_number: Option<&str>,
    deadline: Instant,
    retry_delays: &[Duration],
    cancel: &AtomicBool,
) -> QmiRejectOutcome {
    let remaining = || deadline.saturating_duration_since(Instant::now());
    let cancelled_or_expired = || cancel.load(Ordering::SeqCst) || remaining().is_zero();

    if cancelled_or_expired() {
        return QmiRejectOutcome::QmiError {
            reason: "decline deadline expired before QMI discovery".into(),
        };
    }

    let mut endpoints = match transport.discover_endpoints(deadline) {
        Ok(eps) => eps,
        Err(QmiTransportError::Unavailable(_)) => return QmiRejectOutcome::NotQmiModem,
        Err(error) => {
            return QmiRejectOutcome::QmiError {
                reason: format!("QMI VOICE discovery failed: {error:?}"),
            };
        }
    };
    let mut unique_endpoints = Vec::with_capacity(endpoints.len());
    for ep in endpoints.drain(..) {
        if !unique_endpoints.contains(&ep) {
            unique_endpoints.push(ep);
        }
    }
    if unique_endpoints.is_empty() {
        return QmiRejectOutcome::NotQmiModem;
    }
    if let Some(node) = preferred_qrtr_node {
        unique_endpoints.retain(|ep| ep.node == node);
        if unique_endpoints.is_empty() {
            return QmiRejectOutcome::QmiError {
                reason: format!(
                    "no QMI_SERVICE_VOICE server registered on watched modem qrtr{node}"
                ),
            };
        }
    }
    if unique_endpoints.len() != 1 {
        return QmiRejectOutcome::QmiError {
            reason: format!(
                "ambiguous QMI_SERVICE_VOICE routing: {} endpoints discovered",
                unique_endpoints.len()
            ),
        };
    }
    let endpoint = unique_endpoints[0];

    if cancelled_or_expired() {
        return QmiRejectOutcome::QmiError {
            reason: "decline cancelled or expired before QMI call query".into(),
        };
    }

    let mut txn_id: u16 = 1;
    let query_req = encode_get_all_call_info_request(txn_id);
    let initial_calls = match transport.exchange_on(endpoint, &query_req, remaining()) {
        Ok(resp) => match parse_get_all_call_info_response(&resp, txn_id) {
            Ok(calls) => calls,
            Err(error) => {
                return QmiRejectOutcome::QmiError {
                    reason: format!("QMI call info parse failed: {error:?}"),
                };
            }
        },
        Err(error) => {
            return QmiRejectOutcome::QmiError {
                reason: format!("QMI call info query failed: {error:?}"),
            };
        }
    };

    let target = match select_incoming_call(&initial_calls, target_number) {
        IncomingMatch::Matched(call) => call,
        IncomingMatch::AlreadyGone => return QmiRejectOutcome::AlreadyGone,
        IncomingMatch::Ambiguous => {
            return QmiRejectOutcome::QmiError {
                reason: "multiple incoming QMI calls matched target; refusing ambiguous reject"
                    .into(),
            };
        }
    };

    let qmi_call_id = target.id;
    let expected_number = target_number.map(str::trim).filter(|s| !s.is_empty());
    let max_attempts = retry_delays.len() + 1;
    let mut last_state = target.state;
    let mut current_calls = initial_calls;
    let mut force_end_call = false;

    for attempt in 0..max_attempts {
        if cancelled_or_expired() {
            return QmiRejectOutcome::QmiError {
                reason: "decline cancelled or deadline expired before QMI reject command".into(),
            };
        }

        // Revalidate target identity, direction, ringing state, and competing lines before every
        // command so retries can never release an answered call or a newly held line.
        let Some(live_target) = current_calls.iter().find(|call| call.id == qmi_call_id) else {
            return QmiRejectOutcome::AlreadyGone;
        };
        if live_target.state.is_ended() {
            return QmiRejectOutcome::AlreadyGone;
        }
        if live_target.direction != QmiVoiceDirection::Mt || !live_target.state.is_ringing_in() {
            return QmiRejectOutcome::NoLongerRinging {
                qmi_call_id,
                state: live_target.state,
            };
        }
        if let Some(expected) = expected_number {
            if !live_target
                .number
                .as_deref()
                .is_some_and(|n| numbers_match(n, expected))
            {
                return QmiRejectOutcome::AlreadyGone;
            }
        }

        let mut command = if force_end_call {
            QmiRejectCommand::EndCall {
                reject_cause: QmiVoiceRejectCause::UserBusy,
            }
        } else {
            choose_reject_command(&current_calls, live_target)
        };

        txn_id = txn_id.wrapping_add(1).max(1);
        if let Err((qmi_err, reason)) = send_reject_command(
            transport,
            endpoint,
            txn_id,
            qmi_call_id,
            command,
            remaining(),
        ) {
            // If VOICE_MANAGE_CALLS returned a QMI service error, revalidate the baseband and try
            // targeted VOICE_END_CALL (with VOICE_REJECT_CAUSE_USER_BUSY) once before failing.
            let can_try_end_call =
                qmi_err.is_some() && matches!(command, QmiRejectCommand::ManageCalls { .. });
            if !can_try_end_call || cancelled_or_expired() {
                return QmiRejectOutcome::QmiError { reason };
            }
            force_end_call = true;
            txn_id = txn_id.wrapping_add(1).max(1);
            let recheck_req = encode_get_all_call_info_request(txn_id);
            let recheck_calls = match transport.exchange_on(endpoint, &recheck_req, remaining()) {
                Ok(resp) => match parse_get_all_call_info_response(&resp, txn_id) {
                    Ok(calls) => calls,
                    Err(error) => {
                        return QmiRejectOutcome::QmiError {
                            reason: format!("{reason}; baseband recheck parse failed: {error:?}"),
                        };
                    }
                },
                Err(error) => {
                    return QmiRejectOutcome::QmiError {
                        reason: format!("{reason}; baseband recheck failed: {error:?}"),
                    };
                }
            };
            match recheck_calls.iter().find(|call| call.id == qmi_call_id) {
                None => {
                    return QmiRejectOutcome::Rejected {
                        qmi_call_id,
                        command,
                    };
                }
                Some(call) if call.state.is_ended() => {
                    return QmiRejectOutcome::Rejected {
                        qmi_call_id,
                        command,
                    };
                }
                Some(call)
                    if call.direction != QmiVoiceDirection::Mt || !call.state.is_ringing_in() =>
                {
                    return QmiRejectOutcome::NoLongerRinging {
                        qmi_call_id,
                        state: call.state,
                    };
                }
                Some(call) => {
                    if let Some(expected) = expected_number {
                        if !call
                            .number
                            .as_deref()
                            .is_some_and(|n| numbers_match(n, expected))
                        {
                            return QmiRejectOutcome::AlreadyGone;
                        }
                    }
                }
            }
            if cancelled_or_expired() {
                return QmiRejectOutcome::QmiError {
                    reason: format!("{reason}; deadline expired before VOICE_END_CALL"),
                };
            }
            command = QmiRejectCommand::EndCall {
                reject_cause: QmiVoiceRejectCause::UserBusy,
            };
            txn_id = txn_id.wrapping_add(1).max(1);
            if let Err((_, end_reason)) = send_reject_command(
                transport,
                endpoint,
                txn_id,
                qmi_call_id,
                command,
                remaining(),
            ) {
                return QmiRejectOutcome::QmiError {
                    reason: format!("{reason}; {end_reason}"),
                };
            }
        }

        // Verify baseband call state via GET_ALL_CALL_INFO on the same pinned endpoint rather than
        // trusting ModemManager's synthetic `terminated` state.
        let check_delay = retry_delays.get(attempt).copied().unwrap_or(Duration::ZERO);
        let mut latest_verified: Option<Vec<QmiVoiceCallInfo>> = None;
        for check_step in 0..2 {
            if check_step == 1 && !check_delay.is_zero() {
                let sleep_for = check_delay.min(remaining());
                if sleep_for.is_zero() || cancel.load(Ordering::SeqCst) {
                    break;
                }
                std::thread::sleep(sleep_for);
            }
            if cancelled_or_expired() {
                break;
            }
            txn_id = txn_id.wrapping_add(1).max(1);
            let check_req = encode_get_all_call_info_request(txn_id);
            if let Ok(resp) = transport.exchange_on(endpoint, &check_req, remaining()) {
                if let Ok(calls) = parse_get_all_call_info_response(&resp, txn_id) {
                    match calls.iter().find(|call| call.id == qmi_call_id) {
                        None => {
                            return QmiRejectOutcome::Rejected {
                                qmi_call_id,
                                command,
                            };
                        }
                        Some(call) if call.state.is_ended() => {
                            return QmiRejectOutcome::Rejected {
                                qmi_call_id,
                                command,
                            };
                        }
                        Some(call)
                            if call.direction != QmiVoiceDirection::Mt
                                || !call.state.is_ringing_in() =>
                        {
                            return QmiRejectOutcome::NoLongerRinging {
                                qmi_call_id,
                                state: call.state,
                            };
                        }
                        Some(call) => {
                            last_state = call.state;
                            latest_verified = Some(calls);
                        }
                    }
                }
            }
        }

        // Stop on uncertainty: never issue another reject attempt if baseband verification failed.
        match latest_verified {
            Some(fresh) => current_calls = fresh,
            None => {
                return QmiRejectOutcome::QmiError {
                    reason: "baseband verification (0x002F) failed after reject; refusing retry"
                        .into(),
                };
            }
        }
    }

    QmiRejectOutcome::StillRinging {
        qmi_call_id,
        state: last_state,
    }
}

/// Linux `struct sockaddr_qrtr` (`include/uapi/linux/qrtr.h`).
#[cfg(target_os = "linux")]
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SockAddrQrtr {
    pub sq_family: libc::sa_family_t,
    pub sq_node: u32,
    pub sq_port: u32,
}

/// Builds the bind address for an ephemeral QRTR client port from the socket's kernel-assigned
/// `getsockname()` address (`qrtr_local_nid` = 1 on Linux v6.12; binding any other node returns
/// `EINVAL` per `net/qrtr/af_qrtr.c`).
#[cfg(target_os = "linux")]
pub(crate) fn local_qrtr_bind_addr(sockname: SockAddrQrtr) -> SockAddrQrtr {
    SockAddrQrtr {
        sq_family: QrtrQmiVoiceTransport::AF_QIPCRTR as libc::sa_family_t,
        sq_node: sockname.sq_node,
        sq_port: 0,
    }
}

/// Real Linux `AF_QIPCRTR` transport talking to Qualcomm `QMI_SERVICE_VOICE` (`0x09`).
#[cfg(target_os = "linux")]
#[derive(Debug, Default)]
pub struct QrtrQmiVoiceTransport;

#[cfg(target_os = "linux")]
struct OwnedFd(libc::c_int);

#[cfg(target_os = "linux")]
impl Drop for OwnedFd {
    fn drop(&mut self) {
        if self.0 >= 0 {
            unsafe {
                libc::close(self.0);
            }
        }
    }
}

#[cfg(target_os = "linux")]
impl QrtrQmiVoiceTransport {
    pub(crate) const AF_QIPCRTR: libc::c_int = 42;
    const QRTR_PORT_CTRL: u32 = 0xFFFF_FFFE;
    const QRTR_TYPE_NEW_SERVER: u32 = 4;
    const QRTR_TYPE_NEW_LOOKUP: u32 = 10;

    fn set_socket_timeout(fd: libc::c_int, timeout: Duration) {
        let clamped = timeout.max(Duration::from_millis(1));
        let tv = libc::timeval {
            tv_sec: clamped.as_secs() as libc::time_t,
            tv_usec: clamped.subsec_micros() as libc::suseconds_t,
        };
        unsafe {
            libc::setsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_RCVTIMEO,
                (&tv as *const libc::timeval).cast(),
                std::mem::size_of::<libc::timeval>() as libc::socklen_t,
            );
            libc::setsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_SNDTIMEO,
                (&tv as *const libc::timeval).cast(),
                std::mem::size_of::<libc::timeval>() as libc::socklen_t,
            );
        }
    }

    fn open_socket() -> Result<(OwnedFd, SockAddrQrtr), QmiTransportError> {
        let raw_fd =
            unsafe { libc::socket(Self::AF_QIPCRTR, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0) };
        if raw_fd < 0 {
            let err = std::io::Error::last_os_error();
            return Err(QmiTransportError::Unavailable(err.to_string()));
        }
        let fd = OwnedFd(raw_fd);

        let mut local = SockAddrQrtr {
            sq_family: Self::AF_QIPCRTR as libc::sa_family_t,
            sq_node: 0,
            sq_port: 0,
        };
        let mut local_len = std::mem::size_of::<SockAddrQrtr>() as libc::socklen_t;
        if unsafe {
            libc::getsockname(
                fd.0,
                (&mut local as *mut SockAddrQrtr).cast(),
                &mut local_len,
            )
        } < 0
        {
            let err = std::io::Error::last_os_error();
            return Err(QmiTransportError::Unavailable(err.to_string()));
        }

        let bind_addr = local_qrtr_bind_addr(local);
        if unsafe {
            libc::bind(
                fd.0,
                (&bind_addr as *const SockAddrQrtr).cast(),
                std::mem::size_of::<SockAddrQrtr>() as libc::socklen_t,
            )
        } < 0
        {
            let err = std::io::Error::last_os_error();
            return Err(QmiTransportError::Unavailable(err.to_string()));
        }

        let mut bound_len = std::mem::size_of::<SockAddrQrtr>() as libc::socklen_t;
        if unsafe {
            libc::getsockname(
                fd.0,
                (&mut local as *mut SockAddrQrtr).cast(),
                &mut bound_len,
            )
        } < 0
        {
            let err = std::io::Error::last_os_error();
            return Err(QmiTransportError::Unavailable(err.to_string()));
        }
        Ok((fd, local))
    }

    fn poll_readable(fd: libc::c_int, timeout: Duration) -> Result<(), QmiTransportError> {
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let ms = timeout.as_millis().clamp(1, i32::MAX as u128) as libc::c_int;
        let rc = unsafe { libc::poll(&mut pfd, 1, ms) };
        if rc == 0 {
            return Err(QmiTransportError::Timeout);
        }
        if rc < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                return Ok(());
            }
            return Err(QmiTransportError::Io(err.to_string()));
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
impl QmiVoiceTransport for QrtrQmiVoiceTransport {
    fn discover_endpoints(
        &self,
        deadline: Instant,
    ) -> Result<Vec<QmiVoiceEndpoint>, QmiTransportError> {
        let (fd, local) = Self::open_socket()?;

        let mut lookup = [0u8; 20];
        lookup[0..4].copy_from_slice(&Self::QRTR_TYPE_NEW_LOOKUP.to_le_bytes());
        lookup[4..8].copy_from_slice(&QMI_SERVICE_VOICE.to_le_bytes());
        let ctrl_addr = SockAddrQrtr {
            sq_family: Self::AF_QIPCRTR as libc::sa_family_t,
            sq_node: local.sq_node,
            sq_port: Self::QRTR_PORT_CTRL,
        };
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            return Err(QmiTransportError::Timeout);
        }
        Self::set_socket_timeout(fd.0, rem);
        if unsafe {
            libc::sendto(
                fd.0,
                lookup.as_ptr().cast(),
                lookup.len(),
                libc::MSG_DONTWAIT,
                (&ctrl_addr as *const SockAddrQrtr).cast(),
                std::mem::size_of::<SockAddrQrtr>() as libc::socklen_t,
            )
        } < 0
        {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::WouldBlock {
                return Err(QmiTransportError::Timeout);
            }
            return Err(QmiTransportError::Unavailable(err.to_string()));
        }

        let mut endpoints = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return Err(QmiTransportError::Timeout);
            }
            Self::poll_readable(fd.0, rem)?;
            let n =
                unsafe { libc::recv(fd.0, buf.as_mut_ptr().cast(), buf.len(), libc::MSG_DONTWAIT) };
            if n < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::WouldBlock
                    || err.kind() == std::io::ErrorKind::Interrupted
                {
                    continue;
                }
                return Err(QmiTransportError::Io(err.to_string()));
            }
            if (n as usize) < 20 {
                continue;
            }
            let cmd = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
            if cmd != Self::QRTR_TYPE_NEW_SERVER {
                continue;
            }
            let service = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
            let node = u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]);
            let port = u32::from_le_bytes([buf[16], buf[17], buf[18], buf[19]]);
            if node == 0 && port == 0 {
                break; // QRTR end-of-lookup sentinel
            }
            if service == QMI_SERVICE_VOICE {
                let ep = QmiVoiceEndpoint { node, port };
                if !endpoints.contains(&ep) {
                    endpoints.push(ep);
                }
            }
        }
        Ok(endpoints)
    }

    fn exchange_on(
        &self,
        endpoint: QmiVoiceEndpoint,
        request: &[u8],
        timeout: Duration,
    ) -> Result<Vec<u8>, QmiTransportError> {
        let deadline = Instant::now() + timeout;
        let (fd, _local) = Self::open_socket()?;

        let target_addr = SockAddrQrtr {
            sq_family: Self::AF_QIPCRTR as libc::sa_family_t,
            sq_node: endpoint.node,
            sq_port: endpoint.port,
        };
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            return Err(QmiTransportError::Timeout);
        }
        Self::set_socket_timeout(fd.0, rem);
        if unsafe {
            libc::sendto(
                fd.0,
                request.as_ptr().cast(),
                request.len(),
                libc::MSG_DONTWAIT,
                (&target_addr as *const SockAddrQrtr).cast(),
                std::mem::size_of::<SockAddrQrtr>() as libc::socklen_t,
            )
        } < 0
        {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::WouldBlock {
                return Err(QmiTransportError::Timeout);
            }
            return Err(QmiTransportError::Io(err.to_string()));
        }

        let expected_txn = if request.len() >= 5 {
            Some((
                u16::from_le_bytes([request[1], request[2]]),
                u16::from_le_bytes([request[3], request[4]]),
            ))
        } else {
            None
        };

        let mut buf = [0u8; 4096];
        loop {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return Err(QmiTransportError::Timeout);
            }
            Self::poll_readable(fd.0, rem)?;
            let mut from = SockAddrQrtr {
                sq_family: 0,
                sq_node: 0,
                sq_port: 0,
            };
            let mut from_len = std::mem::size_of::<SockAddrQrtr>() as libc::socklen_t;
            let n = unsafe {
                libc::recvfrom(
                    fd.0,
                    buf.as_mut_ptr().cast(),
                    buf.len(),
                    libc::MSG_DONTWAIT,
                    (&mut from as *mut SockAddrQrtr).cast(),
                    &mut from_len,
                )
            };
            if n < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::WouldBlock
                    || err.kind() == std::io::ErrorKind::Interrupted
                {
                    continue;
                }
                return Err(QmiTransportError::Io(err.to_string()));
            }
            // Ignore packets from any other QRTR node/port.
            if from.sq_node != endpoint.node || from.sq_port != endpoint.port {
                continue;
            }
            let slice = &buf[..n as usize];
            if slice.len() < 7 {
                continue;
            }
            // Skip unsolicited QMI indications (flags == 0x04) and unrelated transactions.
            if slice[0] != 0x02 {
                continue;
            }
            if let Some((exp_txn, exp_msg)) = expected_txn {
                let txn = u16::from_le_bytes([slice[1], slice[2]]);
                let msg = u16::from_le_bytes([slice[3], slice[4]]);
                if txn != exp_txn || msg != exp_msg {
                    continue;
                }
            }
            return Ok(slice.to_vec());
        }
    }
}

/// Non-Linux stub (macOS / Windows never host a Linux QRTR Qualcomm modem).
#[cfg(not(target_os = "linux"))]
#[derive(Debug, Default)]
pub struct QrtrQmiVoiceTransport;

#[cfg(not(target_os = "linux"))]
impl QmiVoiceTransport for QrtrQmiVoiceTransport {
    fn discover_endpoints(
        &self,
        _deadline: Instant,
    ) -> Result<Vec<QmiVoiceEndpoint>, QmiTransportError> {
        Err(QmiTransportError::Unavailable(
            "QRTR QMI voice is Linux-only".into(),
        ))
    }

    fn exchange_on(
        &self,
        _endpoint: QmiVoiceEndpoint,
        _request: &[u8],
        _timeout: Duration,
    ) -> Result<Vec<u8>, QmiTransportError> {
        Err(QmiTransportError::Unavailable(
            "QRTR QMI voice is Linux-only".into(),
        ))
    }
}
