//! Direct Qualcomm QMI VOICE (service `0x09`) incoming-call rejection over Linux QRTR (`AF_QIPCRTR`).
//!
//! Upstream ModemManager's QMI call plugin (`mm-call-qmi.c`) implements `Call.Hangup()` by sending
//! `QMI_VOICE_END_CALL` (`0x0021`) with only TLV `0x01` (`call_id`), and `mm-base-call.c` marks the
//! D-Bus call `terminated` unconditionally without waiting for network release. On Qualcomm SDM845
//! (`qcom-soc`, QRTR-only with no AT port), rejecting an alerting MT incoming call on the network
//! requires `QMI_VOICE_MANAGE_CALLS` (`0x0031`) with `SUPS_TYPE_RELEASE_HELD_OR_WAITING` (`0x01`,
//! 3GPP UDUB / User Busy Cause 17) when no held call is present, or `SUPS_TYPE_RELEASE_SPECIFIED_CALL`
//! (`0x09`) with `call_id` when a held call exists so the held line is never dropped.

use std::time::{Duration, Instant};

use super::policy::normalize_phone_number;

pub const QMI_SERVICE_VOICE: u32 = 0x09;
pub const QMI_VOICE_MSG_GET_ALL_CALL_INFO: u16 = 0x002F;
pub const QMI_VOICE_MSG_MANAGE_CALLS: u16 = 0x0031;

/// `QmiVoiceSupplementaryServiceType` values from `libqmi` `qmi-enums-voice.h`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum QmiVoiceSupsType {
    /// 3GPP `AT+CHLD=0` / UDUB (User Determined User Busy, Cause 17).
    ReleaseHeldOrWaiting = 0x01,
    /// 3GPP `AT+CHLD=1x`: release one specific call without touching held lines.
    ReleaseSpecifiedCall = 0x09,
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
    pub direction: QmiVoiceDirection,
    pub number: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QmiTransportError {
    Unavailable(String),
    Timeout,
    Io(String),
    Protocol(String),
}

/// Raw QMI VOICE request/response exchange (real Linux QRTR socket in production, mock in tests).
pub trait QmiVoiceTransport: Send + Sync {
    fn exchange(&self, request: &[u8], timeout: Duration) -> Result<Vec<u8>, QmiTransportError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QmiRejectOutcome {
    /// Modem is not a Qualcomm QRTR/QMI voice modem (e.g. AT modem, desktop, simulator).
    NotQmiModem,
    /// The incoming call was already gone or in `END` state on the baseband before reject ran.
    AlreadyGone,
    /// Baseband confirmed the target incoming call left ringing state after `VOICE_MANAGE_CALLS`.
    Rejected {
        qmi_call_id: u8,
        sups_type: QmiVoiceSupsType,
    },
    /// QMI VOICE was reachable and found the incoming call still alerting after reject attempts.
    StillRinging {
        qmi_call_id: u8,
        state: QmiVoiceCallState,
    },
    /// QMI VOICE identified the target call on the baseband, but `VOICE_MANAGE_CALLS` failed;
    /// callers must NOT accept synthetic ModemManager termination without baseband confirmation.
    RejectFailed { qmi_call_id: u8, reason: String },
    /// QMI could not identify a single baseband call (e.g. query error or ambiguous callers);
    /// caller may fall back to per-call `mmcli --hangup`.
    Fallback { reason: String },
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

pub fn encode_manage_calls_request(
    txn_id: u16,
    sups_type: QmiVoiceSupsType,
    call_id: u8,
) -> Vec<u8> {
    let sups = [sups_type as u8];
    let cid = [call_id];
    encode_qmi_request(
        txn_id,
        QMI_VOICE_MSG_MANAGE_CALLS,
        &[(0x01, &sups), (0x10, &cid)],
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
                let direction = QmiVoiceDirection::from_raw(val[offset + 3]);
                calls.push(QmiVoiceCallInfo {
                    id,
                    state,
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

/// Checks via QMI `VOICE_GET_ALL_CALL_INFO` (`0x002F`) whether `qmi_call_id` has left ringing /
/// active state on the baseband (absent or `END`). Bounded by `deadline`.
pub fn verify_baseband_call_released(
    transport: &dyn QmiVoiceTransport,
    qmi_call_id: u8,
    deadline: Instant,
) -> Result<bool, QmiTransportError> {
    let remaining = || deadline.saturating_duration_since(Instant::now());
    for attempt in 0..2 {
        if attempt == 1 {
            let sleep_for = Duration::from_millis(50).min(remaining());
            if sleep_for.is_zero() {
                return Ok(false);
            }
            std::thread::sleep(sleep_for);
        }
        let rem = remaining();
        if rem.is_zero() {
            return Ok(false);
        }
        let txn_id = 0x7001u16.wrapping_add(attempt as u16);
        let req = encode_get_all_call_info_request(txn_id);
        let resp = transport.exchange(&req, rem)?;
        let calls = parse_get_all_call_info_response(&resp, txn_id)?;
        let released = calls
            .iter()
            .find(|call| call.id == qmi_call_id)
            .is_none_or(|call| call.state.is_ended());
        if released {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Sends a network-level incoming-call rejection via QMI `VOICE_MANAGE_CALLS` (`0x0031`) and
/// verifies on the baseband (`VOICE_GET_ALL_CALL_INFO` `0x002F`) that the call stopped ringing.
pub fn reject_incoming_via_qmi(
    transport: &dyn QmiVoiceTransport,
    target_number: Option<&str>,
    deadline: Instant,
    retry_delays: &[Duration],
) -> QmiRejectOutcome {
    let remaining = || deadline.saturating_duration_since(Instant::now());
    let first_timeout = remaining();
    if first_timeout.is_zero() {
        return QmiRejectOutcome::Fallback {
            reason: "decline deadline expired before QMI call query".into(),
        };
    }

    let mut txn_id: u16 = 1;
    let query_req = encode_get_all_call_info_request(txn_id);
    let initial_calls = match transport.exchange(&query_req, first_timeout) {
        Ok(resp) => match parse_get_all_call_info_response(&resp, txn_id) {
            Ok(calls) => calls,
            Err(error) => {
                return QmiRejectOutcome::Fallback {
                    reason: format!("QMI call info parse failed: {error:?}"),
                };
            }
        },
        Err(QmiTransportError::Unavailable(_)) => return QmiRejectOutcome::NotQmiModem,
        Err(error) => {
            return QmiRejectOutcome::Fallback {
                reason: format!("QMI call info query failed: {error:?}"),
            };
        }
    };

    let target = match select_incoming_call(&initial_calls, target_number) {
        IncomingMatch::Matched(call) => call,
        IncomingMatch::AlreadyGone => return QmiRejectOutcome::AlreadyGone,
        IncomingMatch::Ambiguous => {
            return QmiRejectOutcome::Fallback {
                reason: "multiple incoming QMI calls could not be matched to one target".into(),
            };
        }
    };

    let qmi_call_id = target.id;
    let has_held = initial_calls
        .iter()
        .any(|call| call.id != qmi_call_id && call.state == QmiVoiceCallState::Hold);
    let sups_type = if has_held {
        QmiVoiceSupsType::ReleaseSpecifiedCall
    } else {
        QmiVoiceSupsType::ReleaseHeldOrWaiting
    };

    let max_attempts = retry_delays.len() + 1;
    let mut last_state = target.state;

    for attempt in 0..max_attempts {
        let rem = remaining();
        if rem.is_zero() {
            break;
        }
        txn_id = txn_id.wrapping_add(1).max(1);
        let req = encode_manage_calls_request(txn_id, sups_type, qmi_call_id);
        match transport.exchange(&req, rem) {
            Ok(resp) => match parse_qmi_response(&resp) {
                Ok(parsed)
                    if parsed.msg_id == QMI_VOICE_MSG_MANAGE_CALLS && parsed.txn_id == txn_id =>
                {
                    if let Err(code) = check_qmi_result(&parsed) {
                        return QmiRejectOutcome::RejectFailed {
                            qmi_call_id,
                            reason: format!(
                                "QMI_VOICE_MANAGE_CALLS rejected (sups={sups_type:?}, qmi_err=0x{code:04x})"
                            ),
                        };
                    }
                }
                Ok(_) | Err(_) => {
                    return QmiRejectOutcome::RejectFailed {
                        qmi_call_id,
                        reason: "unexpected QMI_VOICE_MANAGE_CALLS response".into(),
                    };
                }
            },
            Err(error) => {
                return QmiRejectOutcome::RejectFailed {
                    qmi_call_id,
                    reason: format!("QMI_VOICE_MANAGE_CALLS transport error: {error:?}"),
                };
            }
        }

        // Verify baseband call state via GET_ALL_CALL_INFO rather than trusting synthetic MM state.
        let check_delay = retry_delays.get(attempt).copied().unwrap_or(Duration::ZERO);
        for check_step in 0..2 {
            if check_step == 1 && !check_delay.is_zero() {
                let sleep_for = check_delay.min(remaining());
                if sleep_for.is_zero() {
                    break;
                }
                std::thread::sleep(sleep_for);
            }
            let rem = remaining();
            if rem.is_zero() {
                break;
            }
            txn_id = txn_id.wrapping_add(1).max(1);
            let check_req = encode_get_all_call_info_request(txn_id);
            if let Ok(resp) = transport.exchange(&check_req, rem) {
                if let Ok(calls) = parse_get_all_call_info_response(&resp, txn_id) {
                    match calls.iter().find(|call| call.id == qmi_call_id) {
                        None => {
                            return QmiRejectOutcome::Rejected {
                                qmi_call_id,
                                sups_type,
                            };
                        }
                        Some(call) if call.state.is_ended() => {
                            return QmiRejectOutcome::Rejected {
                                qmi_call_id,
                                sups_type,
                            };
                        }
                        Some(call) => {
                            last_state = call.state;
                        }
                    }
                }
            }
        }
    }

    QmiRejectOutcome::StillRinging {
        qmi_call_id,
        state: last_state,
    }
}

/// Real Linux `AF_QIPCRTR` transport talking to Qualcomm `QMI_SERVICE_VOICE` (`0x09`).
#[cfg(target_os = "linux")]
#[derive(Debug, Default)]
pub struct QrtrQmiVoiceTransport;

#[cfg(target_os = "linux")]
impl QrtrQmiVoiceTransport {
    const AF_QIPCRTR: libc::c_int = 42;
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
}

#[cfg(target_os = "linux")]
#[repr(C)]
#[derive(Clone, Copy)]
struct SockAddrQrtr {
    sq_family: u16,
    sq_node: u32,
    sq_port: u32,
}

#[cfg(target_os = "linux")]
struct OwnedFd(libc::c_int);

#[cfg(target_os = "linux")]
impl Drop for OwnedFd {
    fn drop(&mut self) {
        unsafe {
            libc::close(self.0);
        }
    }
}

#[cfg(target_os = "linux")]
impl QmiVoiceTransport for QrtrQmiVoiceTransport {
    fn exchange(&self, request: &[u8], timeout: Duration) -> Result<Vec<u8>, QmiTransportError> {
        let deadline = Instant::now() + timeout;
        let fd =
            unsafe { libc::socket(Self::AF_QIPCRTR, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0) };
        if fd < 0 {
            let err = std::io::Error::last_os_error();
            if matches!(
                err.raw_os_error(),
                Some(libc::EAFNOSUPPORT | libc::EPROTONOSUPPORT | libc::EPERM | libc::EACCES)
            ) {
                return Err(QmiTransportError::Unavailable(err.to_string()));
            }
            return Err(QmiTransportError::Io(err.to_string()));
        }
        let fd = OwnedFd(fd);

        let bind_addr = SockAddrQrtr {
            sq_family: Self::AF_QIPCRTR as u16,
            sq_node: 0,
            sq_port: 0,
        };
        if unsafe {
            libc::bind(
                fd.0,
                (&bind_addr as *const SockAddrQrtr).cast(),
                std::mem::size_of::<SockAddrQrtr>() as libc::socklen_t,
            )
        } < 0
        {
            return Err(QmiTransportError::Unavailable(
                std::io::Error::last_os_error().to_string(),
            ));
        }

        let mut local = SockAddrQrtr {
            sq_family: 0,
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
            return Err(QmiTransportError::Io(
                std::io::Error::last_os_error().to_string(),
            ));
        }

        // Look up QMI_SERVICE_VOICE (0x09) via the local QRTR name service control port.
        let mut lookup = [0u8; 20];
        lookup[0..4].copy_from_slice(&Self::QRTR_TYPE_NEW_LOOKUP.to_le_bytes());
        lookup[4..8].copy_from_slice(&QMI_SERVICE_VOICE.to_le_bytes());
        let ctrl_addr = SockAddrQrtr {
            sq_family: Self::AF_QIPCRTR as u16,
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
                0,
                (&ctrl_addr as *const SockAddrQrtr).cast(),
                std::mem::size_of::<SockAddrQrtr>() as libc::socklen_t,
            )
        } < 0
        {
            let err = std::io::Error::last_os_error();
            return Err(QmiTransportError::Unavailable(err.to_string()));
        }

        let mut voice_addr: Option<SockAddrQrtr> = None;
        let mut buf = [0u8; 4096];
        loop {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return Err(QmiTransportError::Timeout);
            }
            Self::set_socket_timeout(fd.0, rem);
            let n = unsafe { libc::recv(fd.0, buf.as_mut_ptr().cast(), buf.len(), 0) };
            if n < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::WouldBlock {
                    return Err(QmiTransportError::Unavailable(
                        "QRTR lookup for QMI_SERVICE_VOICE timed out".into(),
                    ));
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
            if service == QMI_SERVICE_VOICE && voice_addr.is_none() {
                voice_addr = Some(SockAddrQrtr {
                    sq_family: Self::AF_QIPCRTR as u16,
                    sq_node: node,
                    sq_port: port,
                });
            }
        }

        let Some(target_addr) = voice_addr else {
            return Err(QmiTransportError::Unavailable(
                "no QMI_SERVICE_VOICE server registered on QRTR".into(),
            ));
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
                0,
                (&target_addr as *const SockAddrQrtr).cast(),
                std::mem::size_of::<SockAddrQrtr>() as libc::socklen_t,
            )
        } < 0
        {
            return Err(QmiTransportError::Io(
                std::io::Error::last_os_error().to_string(),
            ));
        }

        let expected_txn = if request.len() >= 5 {
            Some((
                u16::from_le_bytes([request[1], request[2]]),
                u16::from_le_bytes([request[3], request[4]]),
            ))
        } else {
            None
        };

        loop {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return Err(QmiTransportError::Timeout);
            }
            Self::set_socket_timeout(fd.0, rem);
            let n = unsafe { libc::recv(fd.0, buf.as_mut_ptr().cast(), buf.len(), 0) };
            if n < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::WouldBlock {
                    return Err(QmiTransportError::Timeout);
                }
                return Err(QmiTransportError::Io(err.to_string()));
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
    fn exchange(&self, _request: &[u8], _timeout: Duration) -> Result<Vec<u8>, QmiTransportError> {
        Err(QmiTransportError::Unavailable(
            "QRTR QMI voice is Linux-only".into(),
        ))
    }
}
