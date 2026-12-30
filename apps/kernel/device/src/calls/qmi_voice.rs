// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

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
//! - VoIP/VoLTE (`CALL_TYPE_VOICE_IP_V02 == 0x02`, `VT == 0x03`, `EMERGENCY_IP == 0x0B`) or
//!   fallback if `VOICE_MANAGE_CALLS` is rejected by firmware: `QMI_VOICE_END_CALL` (`0x0021`)
//!   with TLV `0x01` (`call_id`) + TLV `0x10` `VOICE_REJECT_CAUSE_USER_BUSY` (`0x01`, u32 LE).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use super::policy::normalize_phone_number;

pub const QMI_SERVICE_VOICE: u32 = 0x09;
pub const QMI_VOICE_MSG_IND_REGISTER: u16 = 0x0003;
pub const QMI_VOICE_MSG_END_CALL: u16 = 0x0021;
pub const QMI_VOICE_MSG_ALL_CALL_STATUS_IND: u16 = 0x002E;
pub const QMI_VOICE_MSG_GET_ALL_CALL_INFO: u16 = 0x002F;
pub const QMI_VOICE_MSG_MANAGE_CALLS: u16 = 0x0031;

/// `QMI_VOICE_ALL_CALL_STATUS_IND` (`0x002E`) TLV tags from `voice_service_v02` / `libqmi`.
pub const QMI_VOICE_TLV_ALL_CALL_STATUS_CALL_INFO: u8 = 0x01;
pub const QMI_VOICE_TLV_ALL_CALL_STATUS_REMOTE_PARTY_NUMBER: u8 = 0x10;
pub const QMI_VOICE_TLV_ALL_CALL_STATUS_CALL_END_REASON: u8 = 0x14;
/// `QMI_VOICE_GET_ALL_CALL_INFO_RESP` (`0x002F`) optional call-end-reason TLV tag.
pub const QMI_VOICE_TLV_GET_ALL_CALL_INFO_CALL_END_REASON: u8 = 0x15;

/// `QmiVoiceCallEndReason` (`u16` LE on wire) from `libqmi` `qmi-enums-voice.h` / Qualcomm `voice_service_v02`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QmiVoiceCallEndReason(pub u16);

impl QmiVoiceCallEndReason {
    pub const OFFLINE: Self = Self(0);
    pub const NO_SERVICE: Self = Self(21);
    pub const RELEASE_NORMAL: Self = Self(25);
    pub const CLIENT_END: Self = Self(29);
    pub const REJECTED_BY_BS: Self = Self(40);
    pub const ACCESS_FAILURE_REJECT_ORDER: Self = Self(52);
    pub const INCOMING_REJECTED: Self = Self(102);
    pub const SETUP_REJECTED: Self = Self(103);
    pub const NETWORK_END: Self = Self(104);
    pub const NO_FUNDS: Self = Self(105);
    pub const NO_GW_SERVICE: Self = Self(106);
    pub const CALL_BARRED: Self = Self(115);
    pub const REJECTED_BY_USER: Self = Self(134);
    pub const REJECTED_BY_NETWORK: Self = Self(135);
    pub const RESOURCES_NOT_AVAILABLE: Self = Self(140);
    pub const UNASSIGNED_NUMBER: Self = Self(141);
    pub const OPERATOR_DETERMINED_BARRING: Self = Self(144);
    pub const NORMAL_CALL_CLEARING: Self = Self(145);
    pub const USER_BUSY: Self = Self(146);
    pub const NO_USER_RESPONDING: Self = Self(147);
    pub const USER_ALERTING_NO_ANSWER: Self = Self(148);
    pub const CALL_REJECTED: Self = Self(149);
    pub const DESTINATION_OUT_OF_ORDER: Self = Self(152);
    pub const FACILITY_REJECTED: Self = Self(154);
    pub const NORMAL_UNSPECIFIED: Self = Self(156);
    pub const TEMPORARY_FAILURE: Self = Self(159);
    pub const REQUESTED_FACILITY_NOT_SUBSCRIBED: Self = Self(165);
    pub const INCOMING_CALLS_BARRED_WITHIN_CUG: Self = Self(166);
    pub const ACM_LIMIT_EXCEEDED: Self = Self(170);
    pub const OUTGOING_CALLS_BARRED_WITHIN_CUG: Self = Self(189);
    pub const SERVICE_NOT_SUBSCRIBED: Self = Self(211);
    pub const SIP_403_FORBIDDEN: Self = Self(309);
    pub const SSAC_REJECT: Self = Self(313);

    pub fn code(self) -> u16 {
        self.0
    }

    pub fn name(self) -> &'static str {
        match self.0 {
            0 => "offline",
            21 => "no_service",
            25 => "release_normal",
            29 => "client_end",
            40 => "rejected_by_bs",
            52 => "access_failure_reject_order",
            102 => "incoming_rejected",
            103 => "setup_rejected",
            104 => "network_end",
            105 => "no_funds",
            106 => "no_gw_service",
            115 => "call_barred",
            134 => "rejected_by_user",
            135 => "rejected_by_network",
            140 => "resources_not_available",
            141 => "unassigned_number",
            144 => "operator_determined_barring",
            145 => "normal_call_clearing",
            146 => "user_busy",
            147 => "no_user_responding",
            148 => "user_alerting_no_answer",
            149 => "call_rejected",
            152 => "destination_out_of_order",
            154 => "facility_rejected",
            156 => "normal_unspecified",
            159 => "temporary_failure",
            165 => "requested_facility_not_subscribed",
            166 => "incoming_calls_barred_within_cug",
            170 => "acm_limit_exceeded",
            189 => "outgoing_calls_barred_within_cug",
            211 => "service_not_subscribed",
            309 => "sip_403_forbidden",
            313 => "ssac_reject",
            _ => "unknown",
        }
    }

    /// True when the far party rang out without answering.
    pub fn is_no_answer(self) -> bool {
        matches!(
            self,
            Self::NO_USER_RESPONDING | Self::USER_ALERTING_NO_ANSWER
        )
    }

    /// Classifies a QMI call end reason on an outgoing pre-answer termination into the closed
    /// `CallEndCause` enum (Local 1114, row 2542). Returns `None` for normal local clearing.
    pub fn outgoing_pre_answer_cause(self) -> Option<crate::local::CallEndCause> {
        use crate::local::CallEndCause;
        match self {
            Self::RELEASE_NORMAL
            | Self::CLIENT_END
            | Self::NORMAL_CALL_CLEARING
            | Self::NORMAL_UNSPECIFIED => None,
            // 3GPP Cause 17 (`USER_BUSY`); Qualcomm IMS also maps SIP 486/600 busy responses here.
            Self::USER_BUSY => Some(CallEndCause::Busy),
            // 3GPP Cause 21 (`CALL_REJECTED`) / user reject; Qualcomm IMS also maps SIP 603 Decline here.
            Self::INCOMING_REJECTED | Self::REJECTED_BY_USER | Self::CALL_REJECTED => {
                Some(CallEndCause::Declined)
            }
            Self::NO_USER_RESPONDING | Self::USER_ALERTING_NO_ANSWER => {
                Some(CallEndCause::NoAnswer)
            }
            // Reasons that genuinely indicate no credit, barring, or operator/network rejection.
            Self::NO_FUNDS
            | Self::CALL_BARRED
            | Self::OPERATOR_DETERMINED_BARRING
            | Self::REJECTED_BY_NETWORK
            | Self::SETUP_REJECTED
            | Self::NETWORK_END
            | Self::FACILITY_REJECTED
            | Self::REQUESTED_FACILITY_NOT_SUBSCRIBED
            | Self::INCOMING_CALLS_BARRED_WITHIN_CUG
            | Self::ACM_LIMIT_EXCEEDED
            | Self::OUTGOING_CALLS_BARRED_WITHIN_CUG
            | Self::SERVICE_NOT_SUBSCRIBED
            | Self::SIP_403_FORBIDDEN
            | Self::REJECTED_BY_BS
            | Self::ACCESS_FAILURE_REJECT_ORDER
            | Self::SSAC_REJECT => Some(CallEndCause::CreditOrBarred),
            // Any other network/service failure: never claim SIM credit.
            _ => Some(CallEndCause::Network),
        }
    }
}

/// One call end reason extracted from `QMI_VOICE_ALL_CALL_STATUS_IND` (`0x002E`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QmiCallEndRecord {
    pub qmi_call_id: u8,
    pub direction: QmiVoiceDirection,
    pub number: Option<String>,
    pub end_reason: QmiVoiceCallEndReason,
    pub observed_at_ms: u64,
}

/// Parsed `QMI_VOICE_ALL_CALL_STATUS_IND` (`0x002E`) indication payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QmiVoiceAllCallStatusIndication {
    pub calls: Vec<QmiVoiceCallInfo>,
    pub end_reasons: Vec<(u8, QmiVoiceCallEndReason)>,
}

/// `call_type_enum_v02` IP/IMS values from Qualcomm `voice_service_common_v02.h` and `libqmi`
/// `qmi-enums-voice.h` (`0x00` = CS VOICE, `0x02` = VOICE_IP, `0x03` = VT, `0x09` = EMERGENCY,
/// `0x0B` = EMERGENCY_IP).
pub const QMI_VOICE_CALL_TYPE_VOIP: u8 = 0x02;
pub const QMI_VOICE_CALL_TYPE_VT: u8 = 0x03;
pub const QMI_VOICE_CALL_TYPE_EMERGENCY_IP: u8 = 0x0B;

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
    pub end_reason: Option<QmiVoiceCallEndReason>,
}

impl QmiVoiceCallInfo {
    pub fn is_voip(&self) -> bool {
        matches!(
            self.call_type,
            QMI_VOICE_CALL_TYPE_VOIP | QMI_VOICE_CALL_TYPE_VT | QMI_VOICE_CALL_TYPE_EMERGENCY_IP
        )
    }
}

/// A discovered QRTR `(node, port)` of one QMI service.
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

/// Interruptible cancellation token shared between the async decline deadline and the blocking
/// QRTR worker thread.
///
/// On Linux, `net/qrtr/af_qrtr.c` waits in `wait_event_interruptible_locked_irq` during
/// `qrtr_tx_wait` (ignoring `SO_SNDTIMEO` and `MSG_DONTWAIT`). When `cancel()` runs, it sends a
/// dedicated real-time signal (`SIGRTMAX - 1`, installed without `SA_RESTART`) to the in-flight
/// worker thread via `pthread_kill`, waking `qrtr_tx_wait` with `-ERESTARTSYS` so `qrtr_node_enqueue`
/// frees the packet (`kfree_skb`) instead of transmitting a stale reject after timeout.
pub struct QmiCancelToken {
    cancelled: AtomicBool,
    notify: (Mutex<bool>, Condvar),
    #[cfg(target_os = "linux")]
    in_flight_tid: Mutex<Option<libc::pthread_t>>,
}

#[cfg(target_os = "linux")]
extern "C" fn qrtr_interrupt_noop(_sig: libc::c_int) {}

#[cfg(target_os = "linux")]
fn qrtr_interrupt_signal() -> libc::c_int {
    // Dedicated real-time signal clear of SIGUSR1/SIGUSR2 (hot reload) and glibc's internal
    // SIGRTMIN..SIGRTMIN+2 timers/cancellation signals.
    let sig = libc::SIGRTMAX() - 1;
    if sig >= libc::SIGRTMIN() {
        sig
    } else {
        libc::SIGRTMAX()
    }
}

#[cfg(target_os = "linux")]
fn ensure_qrtr_interrupt_handler() {
    static INSTALL: std::sync::Once = std::sync::Once::new();
    INSTALL.call_once(|| unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = qrtr_interrupt_noop as *const () as usize;
        // Critically omit SA_RESTART so interrupted `sendto()` returns EINTR immediately.
        sa.sa_flags = 0;
        libc::sigemptyset(&mut sa.sa_mask);
        let _ = libc::sigaction(qrtr_interrupt_signal(), &sa, std::ptr::null_mut());
    });
}

impl Default for QmiCancelToken {
    fn default() -> Self {
        Self::new()
    }
}

impl QmiCancelToken {
    pub fn new() -> Self {
        Self {
            cancelled: AtomicBool::new(false),
            notify: (Mutex::new(false), Condvar::new()),
            #[cfg(target_os = "linux")]
            in_flight_tid: Mutex::new(None),
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    /// Sleeps up to `timeout`, returning early with `true` as soon as `cancel()` is invoked.
    pub fn wait_timeout(&self, timeout: Duration) -> bool {
        if self.is_cancelled() {
            return true;
        }
        let (lock, cv) = &self.notify;
        let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        if *guard {
            return true;
        }
        let (guard, _) = cv
            .wait_timeout_while(guard, timeout, |cancelled| !*cancelled)
            .unwrap_or_else(|e| e.into_inner());
        *guard
    }

    /// Marks the token cancelled, wakes condvar waiters, and on Linux interrupts any thread
    /// currently blocked inside `run_interruptible_syscall`.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        {
            let (lock, cv) = &self.notify;
            let mut flag = lock.lock().unwrap_or_else(|e| e.into_inner());
            *flag = true;
            cv.notify_all();
        }
        #[cfg(target_os = "linux")]
        {
            ensure_qrtr_interrupt_handler();
            let sig = qrtr_interrupt_signal();
            // Hold `in_flight_tid` across `pthread_kill` so the worker cannot exit or have its
            // thread ID recycled concurrently; re-nudge briefly in case the worker was just
            // entering the syscall.
            for _ in 0..25 {
                let signalled = {
                    let guard = self.in_flight_tid.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(tid) = *guard {
                        unsafe {
                            let _ = libc::pthread_kill(tid, sig);
                        }
                        true
                    } else {
                        false
                    }
                };
                if !signalled {
                    break;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    }

    /// Runs a blocking Linux syscall under an interruptible boundary so `cancel()` wakes
    /// `wait_event_interruptible_locked_irq` with `EINTR` (dropping any queued QRTR skb without
    /// transmitting it).
    #[cfg(target_os = "linux")]
    pub fn run_interruptible_syscall<F>(&self, f: F) -> Result<libc::ssize_t, std::io::Error>
    where
        F: FnOnce() -> libc::ssize_t,
    {
        ensure_qrtr_interrupt_handler();
        struct ClearGuard<'a>(&'a Mutex<Option<libc::pthread_t>>);
        impl Drop for ClearGuard<'_> {
            fn drop(&mut self) {
                let mut guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
                *guard = None;
            }
        }

        {
            let mut guard = self.in_flight_tid.lock().unwrap_or_else(|e| e.into_inner());
            if self.is_cancelled() {
                return Err(std::io::Error::from_raw_os_error(libc::EINTR));
            }
            *guard = Some(unsafe { libc::pthread_self() });
        }
        let _clear = ClearGuard(&self.in_flight_tid);
        let rc = f();
        if rc < 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(rc)
        }
    }
}

/// Raw QMI VOICE discovery + pinned endpoint exchange (real Linux QRTR socket in production, mock
/// in tests).
pub trait QmiVoiceTransport: Send + Sync {
    /// Discovers all registered `QMI_SERVICE_VOICE` endpoints on QRTR.
    fn discover_endpoints(
        &self,
        deadline: Instant,
        cancel: &QmiCancelToken,
    ) -> Result<Vec<QmiVoiceEndpoint>, QmiTransportError>;

    /// Discovers all registered `QMI_SERVICE_NAS` endpoints on QRTR. A transport without any leaves what the network
    /// offers not known.
    fn discover_network_endpoints(
        &self,
        _deadline: Instant,
        _cancel: &QmiCancelToken,
    ) -> Result<Vec<QmiVoiceEndpoint>, QmiTransportError> {
        Ok(Vec::new())
    }

    /// Exchanges one QMI request/response with a specific pinned endpoint.
    fn exchange_on(
        &self,
        endpoint: QmiVoiceEndpoint,
        request: &[u8],
        timeout: Duration,
        cancel: &QmiCancelToken,
    ) -> Result<Vec<u8>, QmiTransportError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QmiRejectOutcome {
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
    /// Discovery/pinning, call query, reject command, or verification failed/timed out on a known
    /// QRTR modem. Callers must NOT fall back to `mmcli --hangup` or accept synthetic ModemManager
    /// termination.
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

/// Encodes `QMI_VOICE_IND_REGISTER_REQ` (`0x0003`) enabling `Call Notification Events` (TLV `0x13` = 1).
pub fn encode_ind_register_call_events_request(txn_id: u16) -> Vec<u8> {
    encode_qmi_request(txn_id, QMI_VOICE_MSG_IND_REGISTER, &[(0x13, &[1u8])])
}

#[derive(Debug)]
pub(super) struct ParsedQmiPacket<'a> {
    pub(super) flags: u8,
    pub(super) msg_id: u16,
    pub(super) txn_id: u16,
    pub(super) tlvs: Vec<(u8, &'a [u8])>,
}

fn parse_qmi_packet(packet: &[u8]) -> Result<ParsedQmiPacket<'_>, QmiTransportError> {
    if packet.len() < 7 {
        return Err(QmiTransportError::Protocol(
            "QMI response shorter than 7-byte header".into(),
        ));
    }
    let flags = packet[0];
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
    Ok(ParsedQmiPacket {
        flags,
        msg_id,
        txn_id,
        tlvs,
    })
}

pub(super) fn parse_qmi_response(packet: &[u8]) -> Result<ParsedQmiPacket<'_>, QmiTransportError> {
    let parsed = parse_qmi_packet(packet)?;
    if parsed.flags != 0x02 {
        return Err(QmiTransportError::Protocol(format!(
            "unexpected QMI service flags 0x{:02x}",
            parsed.flags
        )));
    }
    Ok(parsed)
}

pub(super) enum QmiResultError {
    MissingOrMalformed(&'static str),
    ServiceError(u16),
}

/// Validates mandatory QMI result TLV `0x02` (`qmi_response_type_v01`, 4 bytes).
pub(super) fn check_qmi_result(resp: &ParsedQmiPacket<'_>) -> Result<(), QmiResultError> {
    let Some((_, val)) = resp.tlvs.iter().find(|(tag, _)| *tag == 0x02) else {
        return Err(QmiResultError::MissingOrMalformed(
            "QMI response missing mandatory result TLV 0x02",
        ));
    };
    if val.len() != 4 {
        return Err(QmiResultError::MissingOrMalformed(
            "QMI result TLV 0x02 has invalid length",
        ));
    }
    let result = u16::from_le_bytes([val[0], val[1]]);
    let error = u16::from_le_bytes([val[2], val[3]]);
    if result == 0 {
        Ok(())
    } else {
        Err(QmiResultError::ServiceError(error))
    }
}

fn parse_call_info_tlv(val: &[u8], tag: u8) -> Result<Vec<QmiVoiceCallInfo>, QmiTransportError> {
    if val.is_empty() {
        return Err(QmiTransportError::Protocol(format!(
            "QMI call_info TLV 0x{tag:02x} is empty"
        )));
    }
    let count = val[0] as usize;
    let expected_len = 1 + count * 7;
    if val.len() != expected_len {
        return Err(QmiTransportError::Protocol(format!(
            "QMI call_info TLV 0x{tag:02x} length mismatch (count={count}, len={}, expected={expected_len})",
            val.len()
        )));
    }
    let mut calls = Vec::with_capacity(count);
    let mut offset = 1;
    for _ in 0..count {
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
            end_reason: None,
        });
        offset += 7;
    }
    Ok(calls)
}

fn apply_remote_party_number_tlv(
    val: &[u8],
    tag: u8,
    calls: &mut [QmiVoiceCallInfo],
) -> Result<(), QmiTransportError> {
    if val.is_empty() {
        return Err(QmiTransportError::Protocol(format!(
            "QMI remote_party_number TLV 0x{tag:02x} is empty"
        )));
    }
    let count = val[0] as usize;
    let mut offset = 1;
    for _ in 0..count {
        if offset + 3 > val.len() {
            return Err(QmiTransportError::Protocol(format!(
                "QMI remote_party_number TLV 0x{tag:02x} entry header truncated"
            )));
        }
        let id = val[offset];
        let num_len = val[offset + 2] as usize;
        offset += 3;
        if offset + num_len > val.len() {
            return Err(QmiTransportError::Protocol(format!(
                "QMI remote_party_number TLV 0x{tag:02x} number truncated"
            )));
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
    if offset != val.len() {
        return Err(QmiTransportError::Protocol(format!(
            "QMI remote_party_number TLV 0x{tag:02x} has trailing bytes (parsed={offset}, len={})",
            val.len()
        )));
    }
    Ok(())
}

fn parse_call_end_reason_tlv(
    val: &[u8],
    tag: u8,
) -> Result<Vec<(u8, QmiVoiceCallEndReason)>, QmiTransportError> {
    if val.is_empty() {
        return Err(QmiTransportError::Protocol(format!(
            "QMI call_end_reason TLV 0x{tag:02x} is empty"
        )));
    }
    let count = val[0] as usize;
    let expected_len = 1 + count * 3;
    if val.len() != expected_len {
        return Err(QmiTransportError::Protocol(format!(
            "QMI call_end_reason TLV 0x{tag:02x} length mismatch (count={count}, len={}, expected={expected_len})",
            val.len()
        )));
    }
    let mut out = Vec::with_capacity(count);
    let mut offset = 1;
    for _ in 0..count {
        let call_id = val[offset];
        let reason = u16::from_le_bytes([val[offset + 1], val[offset + 2]]);
        out.push((call_id, QmiVoiceCallEndReason(reason)));
        offset += 3;
    }
    Ok(out)
}

/// Parses a `QMI_VOICE_ALL_CALL_STATUS_IND` (`0x002E`) packet including optional call end reasons (TLV `0x14`).
pub fn parse_all_call_status_indication(
    packet: &[u8],
) -> Result<QmiVoiceAllCallStatusIndication, QmiTransportError> {
    let ind = parse_qmi_packet(packet)?;
    if ind.flags != 0x04 {
        return Err(QmiTransportError::Protocol(format!(
            "unexpected QMI indication flags 0x{:02x}",
            ind.flags
        )));
    }
    if ind.msg_id != QMI_VOICE_MSG_ALL_CALL_STATUS_IND {
        return Err(QmiTransportError::Protocol(format!(
            "unexpected QMI indication msg=0x{:04x}",
            ind.msg_id
        )));
    }
    let Some((_, call_info_val)) = ind
        .tlvs
        .iter()
        .find(|(tag, _)| *tag == QMI_VOICE_TLV_ALL_CALL_STATUS_CALL_INFO)
    else {
        return Err(QmiTransportError::Protocol(
            "QMI_VOICE_ALL_CALL_STATUS_IND missing mandatory call_info TLV 0x01".into(),
        ));
    };
    let mut calls = parse_call_info_tlv(call_info_val, QMI_VOICE_TLV_ALL_CALL_STATUS_CALL_INFO)?;
    if let Some((_, val)) = ind
        .tlvs
        .iter()
        .find(|(tag, _)| *tag == QMI_VOICE_TLV_ALL_CALL_STATUS_REMOTE_PARTY_NUMBER)
    {
        apply_remote_party_number_tlv(
            val,
            QMI_VOICE_TLV_ALL_CALL_STATUS_REMOTE_PARTY_NUMBER,
            &mut calls,
        )?;
    }
    let end_reasons = if let Some((_, val)) = ind
        .tlvs
        .iter()
        .find(|(tag, _)| *tag == QMI_VOICE_TLV_ALL_CALL_STATUS_CALL_END_REASON)
    {
        let parsed = parse_call_end_reason_tlv(val, QMI_VOICE_TLV_ALL_CALL_STATUS_CALL_END_REASON)?;
        for &(call_id, reason) in &parsed {
            if let Some(entry) = calls.iter_mut().find(|call| call.id == call_id) {
                entry.end_reason = Some(reason);
            }
        }
        parsed
    } else {
        Vec::new()
    };
    Ok(QmiVoiceAllCallStatusIndication { calls, end_reasons })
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
    match check_qmi_result(&resp) {
        Ok(()) => {}
        Err(QmiResultError::MissingOrMalformed(msg)) => {
            return Err(QmiTransportError::Protocol(msg.into()));
        }
        Err(QmiResultError::ServiceError(code)) => {
            return Err(QmiTransportError::Protocol(format!(
                "QMI_VOICE_GET_ALL_CALL_INFO failed (qmi_err=0x{code:04x})"
            )));
        }
    }

    let mut calls = if let Some((_, val)) = resp.tlvs.iter().find(|(tag, _)| *tag == 0x10) {
        parse_call_info_tlv(val, 0x10)?
    } else {
        Vec::new()
    };

    if let Some((_, val)) = resp.tlvs.iter().find(|(tag, _)| *tag == 0x11) {
        apply_remote_party_number_tlv(val, 0x11, &mut calls)?;
    }

    if let Some((_, val)) = resp
        .tlvs
        .iter()
        .find(|(tag, _)| *tag == QMI_VOICE_TLV_GET_ALL_CALL_INFO_CALL_END_REASON)
    {
        if let Ok(reasons) =
            parse_call_end_reason_tlv(val, QMI_VOICE_TLV_GET_ALL_CALL_INFO_CALL_END_REASON)
        {
            for (call_id, reason) in reasons {
                if let Some(entry) = calls.iter_mut().find(|call| call.id == call_id) {
                    entry.end_reason = Some(reason);
                }
            }
        }
    }

    Ok(calls)
}

pub fn numbers_match(a: &str, b: &str) -> bool {
    if a.trim() == b.trim() {
        return true;
    }
    match (normalize_phone_number(a), normalize_phone_number(b)) {
        (Ok(na), Ok(nb)) => na == nb,
        _ => false,
    }
}

/// Checks whether `call` still matches the requested target caller identity (both known-number and
/// withheld/anonymous targets: an anonymous target must remain anonymous and never match a reused
/// call ID that now belongs to a numbered caller).
fn call_matches_target_identity(call: &QmiVoiceCallInfo, expected_number: Option<&str>) -> bool {
    let call_num = call
        .number
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match expected_number {
        Some(expected) => call_num.is_some_and(|n| numbers_match(n, expected)),
        None => call_num.is_none(),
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
    let expected = target_number.map(str::trim).filter(|s| !s.is_empty());
    let matched: Vec<&QmiVoiceCallInfo> = incoming
        .iter()
        .copied()
        .filter(|call| call_matches_target_identity(call, expected))
        .collect();
    match matched.as_slice() {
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
    cancel: &QmiCancelToken,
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
        .exchange_on(endpoint, &req, timeout, cancel)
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
    match check_qmi_result(&parsed) {
        Ok(()) => Ok(()),
        Err(QmiResultError::MissingOrMalformed(msg)) => Err((None, msg.into())),
        Err(QmiResultError::ServiceError(code)) => Err((
            Some(code),
            format!("QMI reject command {command:?} failed (qmi_err=0x{code:04x})"),
        )),
    }
}

/// Sends a network-level incoming-call rejection over a single pinned QRTR `QMI_SERVICE_VOICE`
/// endpoint (`pinned_qrtr_node`) and verifies on the baseband (`VOICE_GET_ALL_CALL_INFO` `0x002F`)
/// that the target call stopped ringing, strictly respecting `deadline` and `cancel`.
///
/// Only called for modems with a proven `qrtr<N>` port binding; every discovery, query, protocol,
/// or command error fails closed (`QmiError`) rather than falling back to `mmcli --hangup`.
pub fn reject_incoming_via_qmi(
    transport: &dyn QmiVoiceTransport,
    pinned_qrtr_node: u32,
    target_number: Option<&str>,
    deadline: Instant,
    retry_delays: &[Duration],
    cancel: &QmiCancelToken,
) -> QmiRejectOutcome {
    let remaining = || deadline.saturating_duration_since(Instant::now());
    let cancelled_or_expired = || cancel.is_cancelled() || remaining().is_zero();

    if cancelled_or_expired() {
        return QmiRejectOutcome::QmiError {
            reason: "decline deadline expired before QMI discovery".into(),
        };
    }

    let mut endpoints = match transport.discover_endpoints(deadline, cancel) {
        Ok(eps) => eps,
        Err(error) => {
            return QmiRejectOutcome::QmiError {
                reason: format!(
                    "QMI VOICE discovery failed for watched modem qrtr{pinned_qrtr_node}: {error:?}"
                ),
            };
        }
    };
    let mut unique_endpoints = Vec::with_capacity(endpoints.len());
    for ep in endpoints.drain(..) {
        if ep.node == pinned_qrtr_node && !unique_endpoints.contains(&ep) {
            unique_endpoints.push(ep);
        }
    }
    if unique_endpoints.is_empty() {
        return QmiRejectOutcome::QmiError {
            reason: format!(
                "no QMI_SERVICE_VOICE server registered on watched modem qrtr{pinned_qrtr_node}"
            ),
        };
    }
    if unique_endpoints.len() != 1 {
        return QmiRejectOutcome::QmiError {
            reason: format!(
                "ambiguous QMI_SERVICE_VOICE routing on qrtr{pinned_qrtr_node}: {} endpoints discovered",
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
    let initial_calls = match transport.exchange_on(endpoint, &query_req, remaining(), cancel) {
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

        // Revalidate target identity (including anonymous-only binding), direction, ringing state,
        // and competing lines from the latest fresh 0x002F snapshot before every command.
        let Some(live_target) = current_calls.iter().find(|call| call.id == qmi_call_id) else {
            return QmiRejectOutcome::AlreadyGone;
        };
        if live_target.state.is_ended() {
            return QmiRejectOutcome::AlreadyGone;
        }
        if !call_matches_target_identity(live_target, expected_number) {
            return QmiRejectOutcome::AlreadyGone;
        }
        if live_target.direction != QmiVoiceDirection::Mt || !live_target.state.is_ringing_in() {
            return QmiRejectOutcome::NoLongerRinging {
                qmi_call_id,
                state: live_target.state,
            };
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
            cancel,
        ) {
            // If VOICE_MANAGE_CALLS returned a QMI service error, revalidate target identity and
            // ringing state via 0x002F and try targeted VOICE_END_CALL (USER_BUSY) once.
            let can_try_end_call =
                qmi_err.is_some() && matches!(command, QmiRejectCommand::ManageCalls { .. });
            if !can_try_end_call || cancelled_or_expired() {
                return QmiRejectOutcome::QmiError { reason };
            }
            force_end_call = true;
            txn_id = txn_id.wrapping_add(1).max(1);
            let recheck_req = encode_get_all_call_info_request(txn_id);
            let recheck_calls =
                match transport.exchange_on(endpoint, &recheck_req, remaining(), cancel) {
                    Ok(resp) => match parse_get_all_call_info_response(&resp, txn_id) {
                        Ok(calls) => calls,
                        Err(error) => {
                            return QmiRejectOutcome::QmiError {
                                reason: format!(
                                    "{reason}; baseband recheck parse failed: {error:?}"
                                ),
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
                Some(call) if !call_matches_target_identity(call, expected_number) => {
                    return QmiRejectOutcome::AlreadyGone;
                }
                Some(call)
                    if call.direction != QmiVoiceDirection::Mt || !call.state.is_ringing_in() =>
                {
                    return QmiRejectOutcome::NoLongerRinging {
                        qmi_call_id,
                        state: call.state,
                    };
                }
                Some(_) => {}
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
                cancel,
            ) {
                return QmiRejectOutcome::QmiError {
                    reason: format!("{reason}; {end_reason}"),
                };
            }
        }

        // Verify baseband call state via GET_ALL_CALL_INFO on the same pinned endpoint rather than
        // trusting ModemManager's synthetic `terminated` state. Every verification step replaces
        // `latest_verified` so a failure on the final read after the retry delay never lets a retry
        // act on stale state from before the delay.
        let check_delay = retry_delays.get(attempt).copied().unwrap_or(Duration::ZERO);
        let check_steps = if attempt + 1 < max_attempts || !check_delay.is_zero() {
            2
        } else {
            1
        };
        let mut latest_verified: Option<Vec<QmiVoiceCallInfo>> = None;
        for check_step in 0..check_steps {
            if check_step == 1 && !check_delay.is_zero() {
                let sleep_for = check_delay.min(remaining());
                if sleep_for.is_zero() || cancel.wait_timeout(sleep_for) {
                    latest_verified = None;
                    break;
                }
            }
            // Clear prior snapshot before issuing the next read so only the final read counts.
            latest_verified = None;
            if cancelled_or_expired() {
                break;
            }
            txn_id = txn_id.wrapping_add(1).max(1);
            let check_req = encode_get_all_call_info_request(txn_id);
            if let Ok(resp) = transport.exchange_on(endpoint, &check_req, remaining(), cancel) {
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
                        Some(call) if !call_matches_target_identity(call, expected_number) => {
                            return QmiRejectOutcome::AlreadyGone;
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

        // Stop on uncertainty: never issue another reject attempt unless the final baseband read
        // succeeded cleanly.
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
pub struct SockAddrQrtr {
    pub sq_family: libc::sa_family_t,
    pub sq_node: u32,
    pub sq_port: u32,
}

/// Builds the bind address for an ephemeral QRTR client port from the socket's kernel-assigned
/// `getsockname()` address (`qrtr_local_nid` = 1 on Linux v6.12; binding any other node returns
/// `EINVAL` per `net/qrtr/af_qrtr.c`).
#[cfg(target_os = "linux")]
pub fn local_qrtr_bind_addr(sockname: SockAddrQrtr) -> SockAddrQrtr {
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
    pub const AF_QIPCRTR: libc::c_int = 42;
    const QRTR_PORT_CTRL: u32 = 0xFFFF_FFFE;
    const QRTR_TYPE_BYE: u32 = 3;
    const QRTR_TYPE_NEW_SERVER: u32 = 4;
    const QRTR_TYPE_DEL_SERVER: u32 = 5;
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

    fn poll_readable(
        fd: libc::c_int,
        deadline: Instant,
        cancel: &QmiCancelToken,
    ) -> Result<(), QmiTransportError> {
        loop {
            if cancel.is_cancelled() {
                return Err(QmiTransportError::Timeout);
            }
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return Err(QmiTransportError::Timeout);
            }
            let slice = rem.min(Duration::from_millis(25));
            let mut pfd = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            let ms = slice.as_millis().clamp(1, i32::MAX as u128) as libc::c_int;
            let rc = unsafe { libc::poll(&mut pfd, 1, ms) };
            if rc > 0 {
                return Ok(());
            }
            if rc < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(QmiTransportError::Io(err.to_string()));
            }
        }
    }
}

#[cfg(target_os = "linux")]
impl QrtrQmiVoiceTransport {
    fn discover_service(
        wanted: u32,
        deadline: Instant,
        cancel: &QmiCancelToken,
    ) -> Result<Vec<QmiVoiceEndpoint>, QmiTransportError> {
        let (fd, local) = Self::open_socket()?;

        let mut lookup = [0u8; 20];
        lookup[0..4].copy_from_slice(&Self::QRTR_TYPE_NEW_LOOKUP.to_le_bytes());
        lookup[4..8].copy_from_slice(&wanted.to_le_bytes());
        let ctrl_addr = SockAddrQrtr {
            sq_family: Self::AF_QIPCRTR as libc::sa_family_t,
            sq_node: local.sq_node,
            sq_port: Self::QRTR_PORT_CTRL,
        };
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() || cancel.is_cancelled() {
            return Err(QmiTransportError::Timeout);
        }
        Self::set_socket_timeout(fd.0, rem);
        if let Err(err) = cancel.run_interruptible_syscall(|| unsafe {
            libc::sendto(
                fd.0,
                lookup.as_ptr().cast(),
                lookup.len(),
                libc::MSG_DONTWAIT,
                (&ctrl_addr as *const SockAddrQrtr).cast(),
                std::mem::size_of::<SockAddrQrtr>() as libc::socklen_t,
            )
        }) {
            if err.kind() == std::io::ErrorKind::WouldBlock
                || err.kind() == std::io::ErrorKind::Interrupted
            {
                return Err(QmiTransportError::Timeout);
            }
            return Err(QmiTransportError::Unavailable(err.to_string()));
        }

        let mut endpoints = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            Self::poll_readable(fd.0, deadline, cancel)?;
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
            if service == wanted {
                let ep = QmiVoiceEndpoint { node, port };
                if !endpoints.contains(&ep) {
                    endpoints.push(ep);
                }
            }
        }
        Ok(endpoints)
    }
}

#[cfg(target_os = "linux")]
impl QmiVoiceTransport for QrtrQmiVoiceTransport {
    fn discover_endpoints(
        &self,
        deadline: Instant,
        cancel: &QmiCancelToken,
    ) -> Result<Vec<QmiVoiceEndpoint>, QmiTransportError> {
        Self::discover_service(QMI_SERVICE_VOICE, deadline, cancel)
    }

    fn discover_network_endpoints(
        &self,
        deadline: Instant,
        cancel: &QmiCancelToken,
    ) -> Result<Vec<QmiVoiceEndpoint>, QmiTransportError> {
        Self::discover_service(super::qmi_nas::QMI_SERVICE_NAS, deadline, cancel)
    }

    fn exchange_on(
        &self,
        endpoint: QmiVoiceEndpoint,
        request: &[u8],
        timeout: Duration,
        cancel: &QmiCancelToken,
    ) -> Result<Vec<u8>, QmiTransportError> {
        let deadline = Instant::now() + timeout;
        let (fd, _local) = Self::open_socket()?;

        let target_addr = SockAddrQrtr {
            sq_family: Self::AF_QIPCRTR as libc::sa_family_t,
            sq_node: endpoint.node,
            sq_port: endpoint.port,
        };
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() || cancel.is_cancelled() {
            return Err(QmiTransportError::Timeout);
        }
        Self::set_socket_timeout(fd.0, rem);
        // Wrap `sendto` in the interruptible signal boundary so `cancel.cancel()` wakes a
        // flow-controlled `qrtr_tx_wait` immediately with `-ERESTARTSYS` -> `kfree_skb(skb)`.
        if let Err(err) = cancel.run_interruptible_syscall(|| unsafe {
            libc::sendto(
                fd.0,
                request.as_ptr().cast(),
                request.len(),
                libc::MSG_DONTWAIT,
                (&target_addr as *const SockAddrQrtr).cast(),
                std::mem::size_of::<SockAddrQrtr>() as libc::socklen_t,
            )
        }) {
            if err.kind() == std::io::ErrorKind::WouldBlock
                || err.kind() == std::io::ErrorKind::Interrupted
            {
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
            Self::poll_readable(fd.0, deadline, cancel)?;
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

/// Outcome of one QMI voice end-reason listener run (row 2542).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QmiListenerOutcome {
    /// QRTR is unsupported on this host or disabled via env: never retry.
    Unsupported,
    /// QRTR exists on this host, but no voice service was registered yet or the stream ended:
    /// re-arm discovery once ModemManager reports a voice modem available/recovered.
    RetryOnModemAvailable,
}

/// Runs a QMI voice indication listener and re-arms discovery whenever `modem_ready` advances
/// (for example when a modem finishes booting or recovers after kernel startup). Exits immediately
/// without spinning when the host has no QRTR support.
pub async fn follow_qmi_voice_with_rearm<Run, RunFut>(
    mut modem_ready: tokio::sync::watch::Receiver<u64>,
    mut run_once: Run,
) where
    Run: FnMut() -> RunFut,
    RunFut: std::future::Future<Output = QmiListenerOutcome>,
{
    loop {
        // Mark the current modem generation seen before probing so any modem-ready transition
        // landing during or after this attempt is never missed.
        let _ = modem_ready.borrow_and_update();
        match run_once().await {
            QmiListenerOutcome::Unsupported => return,
            QmiListenerOutcome::RetryOnModemAvailable => {
                if modem_ready.changed().await.is_err() {
                    return;
                }
            }
        }
    }
}

/// Best-effort Linux QRTR listener for `QMI_VOICE_ALL_CALL_STATUS_IND` (`0x002E`) call end reasons.
/// Returns [`QmiListenerOutcome::Unsupported`] on machines without QRTR or when
/// `CHARIOX_DISABLE_QMI_VOICE=1`, and [`QmiListenerOutcome::RetryOnModemAvailable`] when QRTR is
/// supported but the voice service is not registered yet or disconnects.
#[cfg(target_os = "linux")]
pub async fn follow_qmi_voice_end_reasons<F>(mut on_end_reason: F) -> QmiListenerOutcome
where
    F: FnMut(QmiCallEndRecord) + Send + 'static,
{
    if std::env::var_os("CHARIOX_DISABLE_QMI_VOICE").as_deref() == Some(std::ffi::OsStr::new("1")) {
        return QmiListenerOutcome::Unsupported;
    }
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let cancel = std::sync::Arc::new(QmiCancelToken::new());
    let cancel_thread = cancel.clone();
    let reader = tokio::task::spawn_blocking(move || {
        // Distinguish hosts without AF_QIPCRTR (never retry) from Qualcomm hosts where the modem
        // voice service has not registered on QRTR yet.
        match QrtrQmiVoiceTransport::open_socket() {
            Ok(_probe) => {}
            Err(_) => return QmiListenerOutcome::Unsupported,
        }
        let transport = QrtrQmiVoiceTransport;
        let deadline = Instant::now() + Duration::from_secs(3);
        let endpoints = match transport.discover_endpoints(deadline, &cancel_thread) {
            Ok(endpoints) if !endpoints.is_empty() => endpoints,
            _ => return QmiListenerOutcome::RetryOnModemAvailable,
        };
        let endpoint = endpoints[0];
        let (fd, _) = match QrtrQmiVoiceTransport::open_socket() {
            Ok(opened) => opened,
            Err(_) => return QmiListenerOutcome::RetryOnModemAvailable,
        };
        let dest = SockAddrQrtr {
            sq_family: QrtrQmiVoiceTransport::AF_QIPCRTR as libc::sa_family_t,
            sq_node: endpoint.node,
            sq_port: endpoint.port,
        };
        let reg = encode_ind_register_call_events_request(1);
        let _ = unsafe {
            libc::sendto(
                fd.0,
                reg.as_ptr().cast(),
                reg.len(),
                0,
                (&dest as *const SockAddrQrtr).cast(),
                std::mem::size_of::<SockAddrQrtr>() as libc::socklen_t,
            )
        };
        let mut buf = [0u8; 4096];
        while !cancel_thread.is_cancelled() {
            let mut pfd = libc::pollfd {
                fd: fd.0,
                events: libc::POLLIN,
                revents: 0,
            };
            let rc = unsafe { libc::poll(&mut pfd, 1, 500) };
            if rc < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return QmiListenerOutcome::RetryOnModemAvailable;
            }
            if rc == 0 {
                continue;
            }
            if pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
                return QmiListenerOutcome::RetryOnModemAvailable;
            }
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
                return QmiListenerOutcome::RetryOnModemAvailable;
            }
            if from.sq_port == QrtrQmiVoiceTransport::QRTR_PORT_CTRL && (n as usize) >= 4 {
                let cmd = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
                if cmd == QrtrQmiVoiceTransport::QRTR_TYPE_BYE
                    || cmd == QrtrQmiVoiceTransport::QRTR_TYPE_DEL_SERVER
                {
                    return QmiListenerOutcome::RetryOnModemAvailable;
                }
                continue;
            }
            if n < 7 || from.sq_node != endpoint.node || from.sq_port != endpoint.port {
                continue;
            }
            let Ok(ind) = parse_all_call_status_indication(&buf[..n as usize]) else {
                continue;
            };
            let now_ms = crate::session::unix_epoch_ms();
            for (call_id, end_reason) in ind.end_reasons {
                let info = ind.calls.iter().find(|c| c.id == call_id);
                let record = QmiCallEndRecord {
                    qmi_call_id: call_id,
                    direction: info
                        .map(|c| c.direction)
                        .unwrap_or(QmiVoiceDirection::Unknown),
                    number: info.and_then(|c| c.number.clone()),
                    end_reason,
                    observed_at_ms: now_ms,
                };
                if tx.send(record).is_err() {
                    return QmiListenerOutcome::RetryOnModemAvailable;
                }
            }
        }
        QmiListenerOutcome::RetryOnModemAvailable
    });
    struct CancelGuard(std::sync::Arc<QmiCancelToken>);
    impl Drop for CancelGuard {
        fn drop(&mut self) {
            self.0.cancel();
        }
    }
    let _guard = CancelGuard(cancel);
    while let Some(record) = rx.recv().await {
        on_end_reason(record);
    }
    reader
        .await
        .unwrap_or(QmiListenerOutcome::RetryOnModemAvailable)
}

#[cfg(not(target_os = "linux"))]
pub async fn follow_qmi_voice_end_reasons<F>(_on_end_reason: F) -> QmiListenerOutcome
where
    F: FnMut(QmiCallEndRecord) + Send + 'static,
{
    QmiListenerOutcome::Unsupported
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
        _cancel: &QmiCancelToken,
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
        _cancel: &QmiCancelToken,
    ) -> Result<Vec<u8>, QmiTransportError> {
        Err(QmiTransportError::Unavailable(
            "QRTR QMI voice is Linux-only".into(),
        ))
    }
}
