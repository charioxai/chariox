// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! ModemManager voice call abstraction, `mmcli -J` implementation, and mock backend.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::emergency::normalize_dial_number;
use super::qmi_voice::{
    numbers_match, reject_incoming_via_qmi, QmiCancelToken, QmiRejectOutcome, QmiVoiceTransport,
    QrtrQmiVoiceTransport,
};
use crate::error::DaemonError;
use crate::runtime::bounded_process::BoundedCommandExt as _;

const DEFAULT_MMCLI_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the question what the network offers may take. It runs beside the dial, which never waits for it.
const NETWORK_QUESTION_LIMIT: Duration = Duration::from_secs(1);
const MAX_OBJECT_ID_LEN: usize = 16;
const MAX_DTMF_LEN: usize = 64;

pub type ModemFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, DaemonError>> + Send + 'a>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModemCallDirection {
    Incoming,
    Outgoing,
}

impl ModemCallDirection {
    fn from_mmcli_str(raw: &str) -> Result<Self, DaemonError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "incoming" => Ok(Self::Incoming),
            "outgoing" => Ok(Self::Outgoing),
            other => Err(super::refuse(
                "calls_modem_parse_failed",
                format!("Unexpected ModemManager call direction `{other}`."),
                false,
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModemCallState {
    Unknown,
    Dialing,
    RingingOut,
    RingingIn,
    Active,
    Held,
    Waiting,
    Terminated,
}

impl ModemCallState {
    pub fn from_mmcli_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "dialing" => Self::Dialing,
            "ringing-out" | "ringing_out" => Self::RingingOut,
            "ringing-in" | "ringing_in" => Self::RingingIn,
            "active" => Self::Active,
            "held" => Self::Held,
            "waiting" => Self::Waiting,
            "terminated" => Self::Terminated,
            _ => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModemInfo {
    pub id: String,
    pub dbus_path: String,
    pub manufacturer: Option<String>,
    pub model: Option<String>,
    pub state: String,
    pub own_numbers: Vec<String>,
    #[serde(default)]
    pub emergency_numbers: Vec<String>,
    pub voice_capable: bool,
    /// Numeric SIM id extracted from `modem.generic.sim` (`/org/freedesktop/ModemManager1/SIM/<id>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sim_id: Option<String>,
    /// Optional 3-digit home mobile country code (MCC) read from the SIM.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sim_home_mcc: Option<String>,
    /// Currently registered 3GPP network operator PLMN (`modem.3gpp.operator-code`, first 3 digits = visited MCC).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_operator_code: Option<String>,
    /// 3GPP registration state (`modem.3gpp.registration-state`, e.g. `"home"` or `"roaming"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registration_state: Option<String>,
}

impl ModemInfo {
    /// Whether the modem explicitly reports roaming registration on a foreign network.
    pub fn is_roaming(&self) -> bool {
        self.registration_state
            .as_deref()
            .is_some_and(|state| state.trim().eq_ignore_ascii_case("roaming"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModemCall {
    pub id: String,
    pub modem_id: String,
    pub dbus_path: String,
    pub number: String,
    pub direction: ModemCallDirection,
    pub state: ModemCallState,
    pub state_reason: Option<String>,
    pub audio_port: Option<String>,
    pub audio_format: Option<String>,
    pub started_at_ms: Option<u64>,
}

impl ModemCall {
    /// Returns true iff this ModemManager call is an incoming call eligible for Decline
    /// (both primary `RingingIn` and call-waiting `Waiting`).
    pub fn is_declinable_incoming(&self) -> bool {
        self.direction == ModemCallDirection::Incoming
            && matches!(
                self.state,
                ModemCallState::RingingIn | ModemCallState::Waiting
            )
    }
}

pub trait ModemBackend: Send + Sync {
    fn list_modems(&self) -> ModemFuture<'_, Vec<ModemInfo>>;
    /// Reads SIM-listed emergency numbers for `sim_id` (best-effort; empty when absent or unreadable).
    /// Called when a modem is watched, never on the ordinary or emergency dial path.
    fn list_sim_emergency_numbers(&self, _sim_id: &str) -> ModemFuture<'_, Vec<String>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn list_calls(&self, modem_id: &str) -> ModemFuture<'_, Vec<ModemCall>>;
    /// The ids of every call object the modem keeps, ended ones included, without reading any of them.
    fn list_call_ids(&self, modem_id: &str) -> ModemFuture<'_, Vec<String>>;
    /// One call as the modem reports it now.
    fn read_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ModemCall>;
    /// Removes a call object from the modem. ModemManager keeps every ended call until it is deleted.
    fn delete_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ()>;
    /// Reads one modem call's current state, returning `Ok(None)` when the call object is gone.
    fn get_call_detail(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, Option<ModemCall>> {
        let modem_id = modem_id.to_string();
        let call_id = call_id.to_string();
        Box::pin(async move {
            validate_modem_id(&modem_id)?;
            validate_call_id(&call_id)?;
            let calls = self.list_calls(&modem_id).await?;
            Ok(calls.into_iter().find(|call| call.id == call_id))
        })
    }
    /// Reads one modem call's current state bounded by `timeout`.
    fn get_call_detail_with_timeout(
        &self,
        modem_id: &str,
        call_id: &str,
        timeout: Duration,
    ) -> ModemFuture<'_, Option<ModemCall>> {
        let modem_id = modem_id.to_string();
        let call_id = call_id.to_string();
        Box::pin(async move {
            tokio::time::timeout(timeout, self.get_call_detail(&modem_id, &call_id))
                .await
                .map_err(|_| {
                    super::refuse(
                        "calls_modem_timeout",
                        "Timed out reading the call state from the modem.",
                        true,
                    )
                })?
        })
    }
    /// Hangs up one call bounded by `timeout`.
    fn hangup_call_with_timeout(
        &self,
        modem_id: &str,
        call_id: &str,
        timeout: Duration,
    ) -> ModemFuture<'_, ()> {
        let modem_id = modem_id.to_string();
        let call_id = call_id.to_string();
        Box::pin(async move {
            tokio::time::timeout(timeout, self.hangup_call(&modem_id, &call_id))
                .await
                .map_err(|_| {
                    super::refuse(
                        "calls_modem_timeout",
                        "Timed out waiting for the modem to end the call.",
                        true,
                    )
                })?
        })
    }
    /// Rejects an incoming ringing call on the cellular network (using direct QMI UDUB /
    /// `VOICE_MANAGE_CALLS` when on a Qualcomm QRTR modem, falling back to per-call `hangup_call`)
    /// strictly within `deadline`. Returns `Some(result)` when handled natively, or `None` to let
    /// the caller run the bounded per-call hangup/verify loop.
    fn try_network_reject_incoming(
        &self,
        _modem_id: &str,
        _call_id: &str,
        _number: Option<&str>,
        _deadline: Instant,
        _retry_delays: &'static [Duration],
    ) -> ModemFuture<'_, Option<Result<(), DaemonError>>> {
        Box::pin(async { Ok(None) })
    }
    /// Reads the SIM's 3-digit home mobile country code (MCC) when available.
    /// Never fails a call; returns `Ok(None)` when the SIM is absent or cannot be read.
    fn read_sim_home_mcc(&self, _sim_id: &str) -> ModemFuture<'_, Option<String>> {
        Box::pin(async { Ok(None) })
    }
    fn create_and_start_call(&self, modem_id: &str, number: &str) -> ModemFuture<'_, ModemCall>;
    /// Whether the network the modem is on right now carries data and no calls. True only when the modem says so.
    fn network_carries_only_data(&self, _modem_id: &str) -> ModemFuture<'_, bool> {
        Box::pin(async { Ok(false) })
    }
    fn accept_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ModemCall>;
    fn hangup_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ()>;
    fn send_dtmf(&self, modem_id: &str, call_id: &str, tones: &str) -> ModemFuture<'_, ()>;
}

fn accept_not_confirmed() -> DaemonError {
    super::refuse(
        super::ACCEPT_NOT_CONFIRMED,
        "The phone could not confirm that it answered the call.",
        true,
    )
}

pub fn validate_modem_id(id: &str) -> Result<&str, DaemonError> {
    validate_numeric_object_id(id, "modem")
}

pub fn validate_call_id(id: &str) -> Result<&str, DaemonError> {
    validate_numeric_object_id(id, "call")
}

fn validate_numeric_object_id<'a>(id: &'a str, kind: &str) -> Result<&'a str, DaemonError> {
    if id.is_empty()
        || id.len() > MAX_OBJECT_ID_LEN
        || !id.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Err(super::refuse(
            "calls_invalid_id",
            format!("Invalid {kind} id `{id}`; expected 1..={MAX_OBJECT_ID_LEN} ASCII digits."),
            false,
        ));
    }
    Ok(id)
}

pub fn validate_dtmf_tones(tones: &str) -> Result<&str, DaemonError> {
    if tones.is_empty() || tones.len() > MAX_DTMF_LEN {
        return Err(super::refuse(
            "call_invalid_dtmf",
            format!("Enter between 1 and {MAX_DTMF_LEN} keypad tones."),
            false,
        ));
    }
    if !tones
        .bytes()
        .all(|byte| matches!(byte, b'0'..=b'9' | b'A'..=b'D' | b'*' | b'#'))
    {
        return Err(super::refuse(
            "call_invalid_dtmf",
            "Use only 0–9, A–D, * and # on the keypad.",
            false,
        ));
    }
    Ok(tones)
}

/// A tool's error text for the log: short, on one line, and without anything that may be a phone number.
fn without_long_numbers(text: &str) -> String {
    let mut out = String::new();
    let mut digits = String::new();
    for c in text.trim().chars().take(300).chain(std::iter::once('\n')) {
        if c.is_ascii_digit() {
            digits.push(c);
            continue;
        }
        out.push_str(if digits.len() > 4 {
            "<number>"
        } else {
            &digits
        });
        digits.clear();
        out.push(if c.is_control() { ' ' } else { c });
    }
    out.trim_end().to_string()
}

/// How a ModemManager modem maps onto the Linux QRTR QMI VOICE bus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModemQmiBinding {
    /// `mmcli -J -m <id>` explicitly reported a unique `qrtr<N>` port pinning this modem to node `N`.
    QrtrNode(u32),
    /// `mmcli -J -m <id>` explicitly reported concrete non-QRTR port metadata (for example USB
    /// `cdc-wdm0 (qmi)`, `ttyUSB2 (at)`, or `wwan0mbim0 (mbim)`) and zero `qrtr<N>` ports,
    /// proving this modem is not on QRTR. Must NOT issue direct QRTR commands against an
    /// unrelated local QRTR server.
    NonQrtr,
}

/// ModemManager backend executing `mmcli -J` through `bounded_process`, with optional direct
/// QMI VOICE transport for network-level incoming call rejection on Qualcomm QRTR modems.
#[derive(Clone)]
pub struct MmcliModemBackend {
    mmcli_binary: String,
    timeout: Duration,
    qmi_voice: Option<Arc<dyn QmiVoiceTransport>>,
    qmi_bindings: Arc<Mutex<BTreeMap<String, ModemQmiBinding>>>,
    sim_home_mccs: Arc<Mutex<BTreeMap<String, String>>>,
}

impl std::fmt::Debug for MmcliModemBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MmcliModemBackend")
            .field("mmcli_binary", &self.mmcli_binary)
            .field("timeout", &self.timeout)
            .field("qmi_voice", &self.qmi_voice.is_some())
            .finish()
    }
}

impl Default for MmcliModemBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl MmcliModemBackend {
    pub fn new() -> Self {
        let qmi_voice = if std::env::var_os("CHARIOX_DISABLE_QMI_VOICE").as_deref()
            == Some(std::ffi::OsStr::new("1"))
        {
            None
        } else {
            Some(Arc::new(QrtrQmiVoiceTransport) as Arc<dyn QmiVoiceTransport>)
        };
        Self {
            mmcli_binary: "mmcli".to_string(),
            timeout: DEFAULT_MMCLI_TIMEOUT,
            qmi_voice,
            qmi_bindings: Arc::new(Mutex::new(BTreeMap::new())),
            sim_home_mccs: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }

    pub fn with_binary(mmcli_binary: impl Into<String>, timeout: Duration) -> Self {
        Self {
            mmcli_binary: mmcli_binary.into(),
            timeout,
            qmi_voice: None,
            qmi_bindings: Arc::new(Mutex::new(BTreeMap::new())),
            sim_home_mccs: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }

    pub fn with_binary_and_qmi_voice(
        mmcli_binary: impl Into<String>,
        timeout: Duration,
        qmi_voice: Arc<dyn QmiVoiceTransport>,
    ) -> Self {
        Self {
            mmcli_binary: mmcli_binary.into(),
            timeout,
            qmi_voice: Some(qmi_voice),
            qmi_bindings: Arc::new(Mutex::new(BTreeMap::new())),
            sim_home_mccs: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }

    fn record_qmi_binding(&self, modem_id: &str, binding: ModemQmiBinding) {
        if let Ok(mut map) = self.qmi_bindings.lock() {
            map.insert(modem_id.to_string(), binding);
        }
    }

    fn clear_qmi_binding(&self, modem_id: &str) {
        if let Ok(mut map) = self.qmi_bindings.lock() {
            map.remove(modem_id);
        }
    }

    fn cached_qmi_binding(&self, modem_id: &str) -> Option<ModemQmiBinding> {
        self.qmi_bindings
            .lock()
            .ok()
            .and_then(|map| map.get(modem_id).copied())
    }

    /// The modem's place on the QMI bus, read once and kept; `None` when its ports do not prove one.
    async fn qmi_binding(&self, modem_id: &str, limit: Duration) -> Option<ModemQmiBinding> {
        if let Some(cached) = self.cached_qmi_binding(modem_id) {
            return Some(cached);
        }
        if limit.is_zero() {
            return None;
        }
        let args = vec!["-J".to_string(), "-m".to_string(), modem_id.to_string()];
        let detail = self.run_mmcli_with_timeout(args, limit).await.ok()?;
        let binding = parse_modem_qmi_binding_json(&detail)?;
        self.record_qmi_binding(modem_id, binding);
        Some(binding)
    }

    async fn run_mmcli(&self, args: Vec<String>) -> Result<String, DaemonError> {
        self.run_mmcli_with_timeout(args, self.timeout).await
    }

    async fn run_mmcli_with_timeout(
        &self,
        args: Vec<String>,
        timeout: Duration,
    ) -> Result<String, DaemonError> {
        let accepting = args.iter().any(|arg| arg == "--accept");
        let binary = self.mmcli_binary.clone();
        let effective_timeout = timeout.min(self.timeout).max(Duration::from_millis(1));
        let answering = args.iter().any(|arg| arg == "--accept");
        let output = tokio::task::spawn_blocking(move || {
            let mut command = crate::process_spawn::command(&binary);
            // Match the service's known refusal consistently on localized handsets.
            command.env("LC_ALL", "C").args(&args);
            command.output_with_deadline(effective_timeout)
        })
        .await
        .map_err(|_| {
            super::refuse(
                "calls_modem_exec_failed",
                "The phone service stopped responding. Try again.",
                true,
            )
        })?
        .map_err(|_| modem_unavailable())?;

        if !output.status.success() {
            if answering {
                // The only place that knows why the modem refused an answer.
                crate::logging::warn_with_fields(
                    "calls.modem",
                    "ModemManager refused to answer a call",
                    serde_json::json!({
                        "reason": without_long_numbers(&String::from_utf8_lossy(&output.stderr)),
                    }),
                );
            }
            // The keypad displays the service's refusal. Never forward system diagnostics.
            let reason = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase();
            if reason.contains("only emergency calls allowed")
                || reason.contains("only emergency calls are allowed")
            {
                return Err(super::refuse(
                    "call_emergency_only",
                    "Only emergency numbers are available. Wait for mobile service, then try again.",
                    true,
                ));
            }
            if super::is_call_already_gone_message(&reason) {
                return Err(super::refuse(
                    "calls_not_found",
                    "The call has ended.",
                    false,
                ));
            }
            // The modem did not refuse, it was only slow: the call may be connected, or be so in a moment.
            if accepting && (reason.contains("timed out") || reason.contains("timeout")) {
                return Err(accept_not_confirmed());
            }
            return Err(super::refuse(
                "calls_modem_command_failed",
                "The phone couldn’t do that. Check your SIM and mobile service, then try again.",
                true,
            ));
        }

        String::from_utf8(output.stdout).map_err(|_| {
            super::refuse(
                "calls_modem_parse_failed",
                "The phone could not read the mobile service response. Try again.",
                false,
            )
        })
    }

    async fn fetch_call_detail(
        &self,
        modem_id: &str,
        call_id: &str,
    ) -> Result<ModemCall, DaemonError> {
        self.fetch_call_detail_with_timeout(modem_id, call_id, self.timeout)
            .await
    }

    async fn fetch_call_detail_with_timeout(
        &self,
        modem_id: &str,
        call_id: &str,
        timeout: Duration,
    ) -> Result<ModemCall, DaemonError> {
        let stdout = self
            .run_mmcli_with_timeout(
                vec![
                    "-J".to_string(),
                    "-m".to_string(),
                    modem_id.to_string(),
                    "-o".to_string(),
                    call_id.to_string(),
                ],
                timeout,
            )
            .await?;
        parse_call_detail_json(modem_id, &stdout)
    }
}

/// Keep the specific service restriction, but never expose command or parsing errors.
fn dial_failure(error: DaemonError) -> DaemonError {
    match &error {
        DaemonError::RelayTransport { code, .. } if code == "call_emergency_only" => error,
        _ => super::refuse(
            "call_start_failed",
            "The phone couldn’t start the call. Check your SIM and mobile service, then try again.",
            true,
        ),
    }
}

fn modem_unavailable() -> DaemonError {
    super::refuse(
        "calls_modem_unavailable",
        "Phone service is unavailable. Wait a moment, then try again.",
        true,
    )
}

impl ModemBackend for MmcliModemBackend {
    fn list_modems(&self) -> ModemFuture<'_, Vec<ModemInfo>> {
        Box::pin(async move {
            let list_stdout = self
                .run_mmcli(vec!["-J".to_string(), "-L".to_string()])
                .await?;
            let modem_ids = parse_modem_list_json(&list_stdout)?;
            let mut modems = Vec::with_capacity(modem_ids.len());
            for modem_id in modem_ids {
                let detail_stdout = self
                    .run_mmcli(vec!["-J".to_string(), "-m".to_string(), modem_id.clone()])
                    .await?;
                if let Some(binding) = parse_modem_qmi_binding_json(&detail_stdout) {
                    self.record_qmi_binding(&modem_id, binding);
                } else {
                    self.clear_qmi_binding(&modem_id);
                }
                let mut info = parse_modem_detail_json(&detail_stdout)?;
                if !info.voice_capable {
                    // ModemManager 1.22+ (`mmcli -J -m <id>`) omits the top-level `voice` object even on
                    // voice-capable modems (the OnePlus 6 does). Listing its calls succeeds exactly on a modem
                    // with voice, also when there are no calls and whatever the idle list prints.
                    let voice = self
                        .run_mmcli(vec![
                            "-J".to_string(),
                            "-m".to_string(),
                            modem_id,
                            "--voice-list-calls".to_string(),
                        ])
                        .await;
                    info.voice_capable = match voice {
                        Ok(_) => true,
                        // ModemManager is too busy to answer: that says nothing about the modem.
                        Err(DaemonError::RelayTransport { code, .. })
                            if code == "calls_modem_unavailable" =>
                        {
                            return Err(modem_unavailable());
                        }
                        Err(_) => false,
                    };
                }
                modems.push(info);
            }
            Ok(modems)
        })
    }

    fn list_sim_emergency_numbers(&self, sim_id: &str) -> ModemFuture<'_, Vec<String>> {
        let sim_id = sim_id.to_owned();
        Box::pin(async move {
            validate_numeric_object_id(&sim_id, "sim")?;
            let Ok(sim_stdout) = self
                .run_mmcli(vec!["-J".to_string(), "-i".to_string(), sim_id])
                .await
            else {
                return Ok(Vec::new());
            };
            Ok(parse_sim_emergency_numbers_json(&sim_stdout))
        })
    }

    fn list_calls(&self, modem_id: &str) -> ModemFuture<'_, Vec<ModemCall>> {
        let modem_id = modem_id.to_string();
        Box::pin(async move {
            let call_ids = self.list_call_ids(&modem_id).await?;
            let mut calls = Vec::with_capacity(call_ids.len());
            for call_id in call_ids {
                match self.fetch_call_detail(&modem_id, &call_id).await {
                    Ok(call) => calls.push(call),
                    // A call that ended between the list and its read is gone: the others are still read.
                    Err(error) if super::is_call_already_gone_error(&error) => {}
                    Err(error) => return Err(error),
                }
            }
            Ok(calls)
        })
    }

    fn list_call_ids(&self, modem_id: &str) -> ModemFuture<'_, Vec<String>> {
        let modem_id = modem_id.to_string();
        Box::pin(async move {
            validate_modem_id(&modem_id)?;
            let list_stdout = self
                .run_mmcli(vec![
                    "-J".to_string(),
                    "-m".to_string(),
                    modem_id,
                    "--voice-list-calls".to_string(),
                ])
                .await?;
            parse_call_list_json(&list_stdout)
        })
    }

    fn read_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ModemCall> {
        let modem_id = modem_id.to_string();
        let call_id = call_id.to_string();
        Box::pin(async move {
            validate_modem_id(&modem_id)?;
            validate_call_id(&call_id)?;
            self.fetch_call_detail(&modem_id, &call_id).await
        })
    }

    fn delete_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ()> {
        let modem_id = modem_id.to_string();
        let call_id = call_id.to_string();
        Box::pin(async move {
            validate_modem_id(&modem_id)?;
            validate_call_id(&call_id)?;
            self.run_mmcli(vec![
                "-m".to_string(),
                modem_id,
                format!("--voice-delete-call={call_id}"),
            ])
            .await?;
            Ok(())
        })
    }

    fn get_call_detail(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, Option<ModemCall>> {
        self.get_call_detail_with_timeout(modem_id, call_id, self.timeout)
    }

    fn get_call_detail_with_timeout(
        &self,
        modem_id: &str,
        call_id: &str,
        timeout: Duration,
    ) -> ModemFuture<'_, Option<ModemCall>> {
        let modem_id = modem_id.to_string();
        let call_id = call_id.to_string();
        Box::pin(async move {
            validate_modem_id(&modem_id)?;
            validate_call_id(&call_id)?;
            match self
                .fetch_call_detail_with_timeout(&modem_id, &call_id, timeout)
                .await
            {
                Ok(call) => Ok(Some(call)),
                Err(error) if super::is_call_already_gone_error(&error) => Ok(None),
                Err(error) => Err(error),
            }
        })
    }

    fn hangup_call_with_timeout(
        &self,
        modem_id: &str,
        call_id: &str,
        timeout: Duration,
    ) -> ModemFuture<'_, ()> {
        let modem_id = modem_id.to_string();
        let call_id = call_id.to_string();
        Box::pin(async move {
            validate_modem_id(&modem_id)?;
            validate_call_id(&call_id)?;
            self.run_mmcli_with_timeout(
                vec![
                    "-m".to_string(),
                    modem_id,
                    "-o".to_string(),
                    call_id,
                    "--hangup".to_string(),
                ],
                timeout,
            )
            .await?;
            Ok(())
        })
    }

    fn try_network_reject_incoming(
        &self,
        modem_id: &str,
        call_id: &str,
        number: Option<&str>,
        deadline: Instant,
        retry_delays: &'static [Duration],
    ) -> ModemFuture<'_, Option<Result<(), DaemonError>>> {
        let Some(transport) = self.qmi_voice.clone() else {
            return Box::pin(async { Ok(None) });
        };
        let modem_id = modem_id.to_string();
        let call_id = call_id.to_string();
        let number = number.map(str::to_string);
        Box::pin(async move {
            validate_modem_id(&modem_id)?;
            validate_call_id(&call_id)?;

            // Resolve whether this watched modem has a proven unique `qrtr<N>` node binding or
            // concrete non-QRTR port metadata. Only proven non-QRTR metadata may fall through to
            // the generic `mmcli --hangup` path; lookup errors, timeouts, unparseable JSON,
            // missing port metadata, or ambiguous QRTR nodes must never be cached and must never
            // run `--hangup` (which marks the call `terminated` on a QRTR phone while the caller
            // keeps ringing).
            let lookup_limit = deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(250));
            let Some(binding) = self.qmi_binding(&modem_id, lookup_limit).await else {
                crate::logging::warn_with_fields(
                    "calls.qmi",
                    "modem port lookup did not prove QRTR or non-QRTR binding; refusing synthetic ModemManager hangup",
                    serde_json::json!({
                        "modem_id": modem_id,
                        "modem_call_id": call_id,
                    }),
                );
                return Ok(Some(Err(super::refuse(
                    "call_decline_failed",
                    "The phone could not decline the incoming call on the network. Try declining again.",
                    true,
                ))));
            };
            let ModemQmiBinding::QrtrNode(pinned_qrtr_node) = binding else {
                // Proven non-QRTR modem (e.g. USB `cdc-wdm0 (qmi)` or AT-only): use the generic
                // ModemManager path and never touch any local QRTR server.
                return Ok(None);
            };

            // Confirm the requested ModemManager call object is still an incoming ringing/waiting
            // call before issuing QMI rejection, so an already-expired or answered call cannot be
            // rejected or confused with a newer call.
            let mut target_number = number;
            let precheck_timeout = deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(250));
            if !precheck_timeout.is_zero() {
                match self
                    .get_call_detail_with_timeout(&modem_id, &call_id, precheck_timeout)
                    .await
                {
                    Ok(None) => {
                        return Ok(Some(Err(super::refuse(
                            "call_not_found",
                            "The call already ended.",
                            false,
                        ))));
                    }
                    Ok(Some(mm_call)) if mm_call.state == ModemCallState::Terminated => {
                        return Ok(Some(Err(super::refuse(
                            "call_not_found",
                            "The call already ended.",
                            false,
                        ))));
                    }
                    Ok(Some(mm_call)) if !mm_call.is_declinable_incoming() => {
                        return Ok(Some(Err(super::refuse(
                            "call_not_ringing",
                            "This call is no longer ringing; hang it up instead.",
                            false,
                        ))));
                    }
                    Ok(Some(mm_call)) => {
                        let requested = target_number
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty());
                        let live = Some(mm_call.number.trim()).filter(|s| !s.is_empty());
                        match (requested, live) {
                            (Some(req), Some(cur)) if !numbers_match(req, cur) => {
                                return Ok(Some(Err(super::refuse(
                                    "call_not_found",
                                    "The call already ended.",
                                    false,
                                ))));
                            }
                            (None, Some(cur)) => {
                                target_number = Some(cur.to_string());
                            }
                            _ => {}
                        }
                    }
                    Err(error) if super::is_call_already_gone_error(&error) => {
                        return Ok(Some(Err(super::refuse(
                            "call_not_found",
                            "The call already ended.",
                            false,
                        ))));
                    }
                    Err(_) => {}
                }
            }

            // Strictly bound the blocking QRTR worker with an outer async timeout and an
            // interruptible cancellation token: Linux QRTR transmit flow control (`qrtr_tx_wait`)
            // ignores `SO_SNDTIMEO`, so `cancel.cancel()` interrupts the blocked syscall before
            // returning so no stale reject can transmit after timeout.
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return Ok(Some(Err(super::refuse(
                    "call_decline_not_confirmed",
                    "The phone could not end the incoming call on the network. Try declining again.",
                    true,
                ))));
            }
            let cancel = Arc::new(QmiCancelToken::new());
            let cancel_worker = Arc::clone(&cancel);
            let outcome = match tokio::time::timeout(
                rem,
                tokio::task::spawn_blocking(move || {
                    reject_incoming_via_qmi(
                        transport.as_ref(),
                        pinned_qrtr_node,
                        target_number.as_deref(),
                        deadline,
                        retry_delays,
                        &cancel_worker,
                    )
                }),
            )
            .await
            {
                Ok(Ok(outcome)) => outcome,
                Ok(Err(error)) => {
                    let _ = tokio::task::spawn_blocking(move || cancel.cancel()).await;
                    return Err(super::refuse(
                        "calls_modem_exec_failed",
                        format!("QMI voice reject task failed: {error}."),
                        true,
                    ));
                }
                Err(_elapsed) => {
                    let _ = tokio::task::spawn_blocking(move || cancel.cancel()).await;
                    crate::logging::warn_with_fields(
                        "calls.qmi",
                        "QMI voice reject exceeded decline deadline (stalled transport)",
                        serde_json::json!({
                            "modem_id": modem_id,
                            "modem_call_id": call_id,
                        }),
                    );
                    return Ok(Some(Err(super::refuse(
                        "call_decline_not_confirmed",
                        "The phone could not end the incoming call on the network. Try declining again.",
                        true,
                    ))));
                }
            };

            match outcome {
                QmiRejectOutcome::AlreadyGone => Ok(Some(Err(super::refuse(
                    "call_not_found",
                    "The call already ended.",
                    false,
                )))),
                QmiRejectOutcome::NoLongerRinging { qmi_call_id, state } => {
                    crate::logging::warn_with_fields(
                        "calls.qmi",
                        "target call left ringing state during QMI decline; refusing reject",
                        serde_json::json!({
                            "modem_id": modem_id,
                            "modem_call_id": call_id,
                            "qmi_call_id": qmi_call_id,
                            "qmi_state": format!("{state:?}"),
                        }),
                    );
                    Ok(Some(Err(super::refuse(
                        "call_not_ringing",
                        "This call is no longer ringing; hang it up instead.",
                        false,
                    ))))
                }
                QmiRejectOutcome::Rejected {
                    qmi_call_id,
                    command,
                } => {
                    crate::logging::info_with_fields(
                        "calls.qmi",
                        "incoming call rejected on baseband via QMI VOICE",
                        serde_json::json!({
                            "modem_id": modem_id,
                            "modem_call_id": call_id,
                            "qmi_call_id": qmi_call_id,
                            "command": format!("{command:?}"),
                        }),
                    );
                    // Only sync ModemManager's D-Bus call object AFTER baseband release is already
                    // confirmed by QMI 0x002F, and only if MM still considers it declinable incoming.
                    let rem = deadline.saturating_duration_since(Instant::now());
                    if !rem.is_zero() {
                        if let Ok(Some(mm_call)) = self
                            .get_call_detail_with_timeout(&modem_id, &call_id, rem)
                            .await
                        {
                            if mm_call.is_declinable_incoming() {
                                let rem2 = deadline.saturating_duration_since(Instant::now());
                                if !rem2.is_zero() {
                                    let _ = self
                                        .hangup_call_with_timeout(&modem_id, &call_id, rem2)
                                        .await;
                                }
                            }
                        }
                    }
                    Ok(Some(Ok(())))
                }
                QmiRejectOutcome::StillRinging { qmi_call_id, state } => {
                    crate::logging::warn_with_fields(
                        "calls.qmi",
                        "baseband kept incoming call ringing after QMI reject attempts",
                        serde_json::json!({
                            "modem_id": modem_id,
                            "modem_call_id": call_id,
                            "qmi_call_id": qmi_call_id,
                            "qmi_state": format!("{state:?}"),
                        }),
                    );
                    // Never invoke `mmcli --hangup` on failure: ModemManager unconditionally marks
                    // the D-Bus call `terminated`, which would drop the retry card on reconcile.
                    Ok(Some(Err(super::refuse(
                        "call_decline_not_confirmed",
                        "The phone could not end the incoming call on the network. Try declining again.",
                        true,
                    ))))
                }
                QmiRejectOutcome::QmiError { reason } => {
                    crate::logging::warn_with_fields(
                        "calls.qmi",
                        "QMI incoming-call reject failed; refusing synthetic ModemManager fallback",
                        serde_json::json!({
                            "modem_id": modem_id,
                            "modem_call_id": call_id,
                            "reason": reason,
                        }),
                    );
                    // Do not fall back to `mmcli --hangup` on a QMI modem: synthetic `terminated`
                    // would either record a false Declined or erase the retry card on reconcile.
                    Ok(Some(Err(super::refuse(
                        "call_decline_not_confirmed",
                        "The phone could not end the incoming call on the network. Try declining again.",
                        true,
                    ))))
                }
            }
        })
    }

    fn read_sim_home_mcc(&self, sim_id: &str) -> ModemFuture<'_, Option<String>> {
        let sim_id = sim_id.to_string();
        Box::pin(async move {
            if validate_numeric_object_id(&sim_id, "sim").is_err() {
                return Ok(None);
            }
            if let Ok(cache) = self.sim_home_mccs.lock() {
                if let Some(cached) = cache.get(&sim_id) {
                    return Ok(Some(cached.clone()));
                }
            }
            let timeout = self.timeout.min(Duration::from_secs(2));
            let stdout = match self
                .run_mmcli_with_timeout(
                    vec!["-J".to_string(), "-i".to_string(), sim_id.clone()],
                    timeout,
                )
                .await
            {
                Ok(stdout) => stdout,
                Err(_) => return Ok(None),
            };
            let mcc = parse_sim_home_mcc_json(&stdout);
            if let (Some(mcc_val), Ok(mut cache)) = (mcc.as_ref(), self.sim_home_mccs.lock()) {
                cache.insert(sim_id, mcc_val.clone());
            }
            Ok(mcc)
        })
    }

    fn network_carries_only_data(&self, modem_id: &str) -> ModemFuture<'_, bool> {
        let modem_id = modem_id.to_string();
        Box::pin(async move {
            let Some(transport) = self.qmi_voice.clone() else {
                return Ok(false);
            };
            let deadline = Instant::now() + NETWORK_QUESTION_LIMIT;
            let Some(ModemQmiBinding::QrtrNode(node)) =
                self.qmi_binding(&modem_id, NETWORK_QUESTION_LIMIT).await
            else {
                return Ok(false);
            };
            let limit = deadline.saturating_duration_since(Instant::now());
            let answer = tokio::task::spawn_blocking(move || {
                super::qmi_nas::network_carries_only_data(transport.as_ref(), node, limit)
            });
            Ok(answer.await.unwrap_or(false))
        })
    }

    fn create_and_start_call(&self, modem_id: &str, number: &str) -> ModemFuture<'_, ModemCall> {
        let modem_id = modem_id.to_string();
        let number = number.to_string();
        Box::pin(async move {
            validate_modem_id(&modem_id)?;
            let normalized = normalize_dial_number(&number).map_err(|error| {
                super::refuse(
                    "calls_invalid_number",
                    format!("Invalid phone number: {error}."),
                    false,
                )
            })?;
            let create_stdout = self
                .run_mmcli(vec![
                    "-m".to_string(),
                    modem_id.clone(),
                    format!("--voice-create-call=number={normalized}"),
                ])
                .await
                .map_err(dial_failure)?;
            let call_id = parse_created_call_id(&create_stdout).map_err(dial_failure)?;
            if let Err(error) = self
                .run_mmcli(vec![
                    "-m".to_string(),
                    modem_id.clone(),
                    "-o".to_string(),
                    call_id.clone(),
                    "--start".to_string(),
                ])
                .await
            {
                let _ = self
                    .run_mmcli(vec![
                        "-m".to_string(),
                        modem_id.clone(),
                        format!("--voice-delete-call={call_id}"),
                    ])
                    .await;
                return Err(dial_failure(error));
            }
            match self.fetch_call_detail(&modem_id, &call_id).await {
                Ok(record) => Ok(record),
                Err(error) => {
                    let _ = self
                        .run_mmcli(vec![
                            "-m".to_string(),
                            modem_id.clone(),
                            "-o".to_string(),
                            call_id.clone(),
                            "--hangup".to_string(),
                        ])
                        .await;
                    Err(dial_failure(error))
                }
            }
        })
    }

    fn accept_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ModemCall> {
        let modem_id = modem_id.to_string();
        let call_id = call_id.to_string();
        Box::pin(async move {
            validate_modem_id(&modem_id)?;
            validate_call_id(&call_id)?;
            self.run_mmcli(vec![
                "-m".to_string(),
                modem_id.clone(),
                "-o".to_string(),
                call_id.clone(),
                "--accept".to_string(),
            ])
            .await?;
            match self.fetch_call_detail(&modem_id, &call_id).await {
                Ok(record) => Ok(record),
                Err(error) => {
                    let _ = self
                        .run_mmcli(vec![
                            "-m".to_string(),
                            modem_id.clone(),
                            "-o".to_string(),
                            call_id.clone(),
                            "--hangup".to_string(),
                        ])
                        .await;
                    // It was accepted: an error of the look afterwards is no refusal.
                    Err(if super::is_call_already_gone_error(&error) {
                        error
                    } else {
                        accept_not_confirmed()
                    })
                }
            }
        })
    }

    fn hangup_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ()> {
        let modem_id = modem_id.to_string();
        let call_id = call_id.to_string();
        Box::pin(async move {
            validate_modem_id(&modem_id)?;
            validate_call_id(&call_id)?;
            match self
                .run_mmcli(vec![
                    "-m".to_string(),
                    modem_id.clone(),
                    "-o".to_string(),
                    call_id.clone(),
                    "--hangup".to_string(),
                ])
                .await
            {
                Ok(_) => Ok(()),
                Err(error) if super::is_call_already_gone_error(&error) => Err(error),
                Err(error)
                    if matches!(
                        &error,
                        DaemonError::RelayTransport { code, .. }
                            if code == "calls_modem_command_failed"
                    ) =>
                {
                    // ModemManager can reject `--hangup` with a generic error when the remote
                    // party already disconnected milliseconds earlier. Re-read call state so
                    // hang-up of an already-terminated or gone call is idempotent.
                    match self.fetch_call_detail(&modem_id, &call_id).await {
                        Ok(detail) if detail.state == ModemCallState::Terminated => Ok(()),
                        Err(detail_err) if super::is_call_already_gone_error(&detail_err) => Ok(()),
                        _ => Err(error),
                    }
                }
                Err(error) => Err(error),
            }
        })
    }

    fn send_dtmf(&self, modem_id: &str, call_id: &str, tones: &str) -> ModemFuture<'_, ()> {
        let modem_id = modem_id.to_string();
        let call_id = call_id.to_string();
        let tones = tones.to_string();
        Box::pin(async move {
            validate_modem_id(&modem_id)?;
            validate_call_id(&call_id)?;
            validate_dtmf_tones(&tones)?;
            self.run_mmcli(vec![
                "-m".to_string(),
                modem_id,
                "-o".to_string(),
                call_id,
                format!("--send-dtmf={tones}"),
            ])
            .await?;
            Ok(())
        })
    }
}

/// Parses `mmcli -J -L` output into validated numeric modem IDs.
pub fn parse_modem_list_json(json: &str) -> Result<Vec<String>, DaemonError> {
    let value = parse_json(json)?;
    let list = value
        .get("modem-list")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            super::refuse(
                "calls_modem_parse_failed",
                "ModemManager modem list JSON is missing `modem-list` array.",
                false,
            )
        })?;
    let mut ids = Vec::with_capacity(list.len());
    for entry in list {
        let path = entry.as_str().ok_or_else(|| {
            super::refuse(
                "calls_modem_parse_failed",
                "ModemManager modem list entry is not a D-Bus path string.",
                false,
            )
        })?;
        ids.push(extract_dbus_object_id(path, "modem")?);
    }
    Ok(ids)
}

/// Parses `mmcli -J -m <id>` output into [`ModemInfo`].
pub fn parse_modem_detail_json(json: &str) -> Result<ModemInfo, DaemonError> {
    let value = parse_json(json)?;
    let modem = value.get("modem").ok_or_else(|| {
        super::refuse(
            "calls_modem_parse_failed",
            "ModemManager modem detail JSON is missing `modem` object.",
            false,
        )
    })?;
    let dbus_path = modem
        .get("dbus-path")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            super::refuse(
                "calls_modem_parse_failed",
                "ModemManager modem detail JSON is missing `modem.dbus-path`.",
                false,
            )
        })?
        .to_string();
    let id = extract_dbus_object_id(&dbus_path, "modem")?;
    let generic = modem.get("generic");
    let manufacturer = generic
        .and_then(|node| node.get("manufacturer"))
        .and_then(Value::as_str)
        .and_then(non_placeholder_str);
    let model = generic
        .and_then(|node| node.get("model"))
        .and_then(Value::as_str)
        .and_then(non_placeholder_str);
    let state = generic
        .and_then(|node| node.get("state"))
        .and_then(Value::as_str)
        .and_then(non_placeholder_str)
        .unwrap_or_else(|| "unknown".to_string());
    let own_numbers = generic
        .and_then(|node| node.get("own-numbers"))
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(Value::as_str)
                .filter_map(non_placeholder_str)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let sim_id = generic
        .and_then(|node| node.get("sim"))
        .and_then(Value::as_str)
        .and_then(non_placeholder_str)
        .filter(|path| path != "/")
        .and_then(|path| extract_dbus_object_id(&path, "sim").ok());
    let gpp = modem.get("3gpp");
    let network_operator_code = gpp
        .and_then(|node| node.get("operator-code"))
        .and_then(Value::as_str)
        .and_then(non_placeholder_str);
    let registration_state = gpp
        .and_then(|node| node.get("registration-state"))
        .and_then(Value::as_str)
        .and_then(non_placeholder_str);
    let voice_capable = modem.get("voice").is_some_and(|node| !node.is_null());

    Ok(ModemInfo {
        id,
        dbus_path,
        manufacturer,
        model,
        state,
        own_numbers,
        emergency_numbers: Vec::new(),
        voice_capable,
        sim_id,
        sim_home_mcc: None,
        network_operator_code,
        registration_state,
    })
}

/// Parses `mmcli -J -i <sim_id>` output and returns the SIM's 3-digit home MCC
/// from `sim.properties.operator-code` or `sim.properties.imsi`.
pub fn parse_sim_home_mcc_json(json: &str) -> Option<String> {
    let value = parse_json(json).ok()?;
    let props = value.get("sim")?.get("properties")?;
    for key in ["operator-code", "imsi"] {
        if let Some(mcc) = props
            .get(key)
            .and_then(Value::as_str)
            .and_then(non_placeholder_str)
            .and_then(|raw| super::dial_country::extract_mcc(&raw).map(str::to_owned))
        {
            return Some(mcc);
        }
    }
    None
}

/// Parses SIM-listed emergency numbers (`sim.properties.emergency-numbers`) from `mmcli -J -i <id>`.
pub fn parse_sim_emergency_numbers_json(json: &str) -> Vec<String> {
    let Ok(value) = parse_json(json) else {
        return Vec::new();
    };
    value
        .get("sim")
        .and_then(|node| node.get("properties"))
        .and_then(|node| node.get("emergency-numbers"))
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(Value::as_str)
                .filter_map(non_placeholder_str)
                .filter_map(|raw| normalize_dial_number(&raw).ok())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default()
}

fn parse_qrtr_port_node(raw: &str) -> Option<u32> {
    let token = raw.split_whitespace().next()?.trim();
    let suffix = token.strip_prefix("qrtr")?;
    if suffix.is_empty() || !suffix.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    suffix.parse::<u32>().ok()
}

/// Extracts a proven unique Linux QRTR node (`qrtr<N>`) or proven non-QRTR port binding from
/// `mmcli -J -m <id>` output.
///
/// Returns `None` when the JSON is unparseable, `modem.generic` is missing, no concrete port
/// metadata is present, or multiple distinct `qrtr<N>` nodes are listed — callers must never
/// cache `None` and must never fall through to generic `mmcli --hangup`.
fn parse_modem_qmi_binding_json(json: &str) -> Option<ModemQmiBinding> {
    let value = parse_json(json).ok()?;
    let generic = value.get("modem").and_then(|m| m.get("generic"))?;
    let mut qrtr_nodes = std::collections::BTreeSet::new();
    let mut has_non_qrtr_port = false;

    if let Some(primary) = generic
        .get("primary-port")
        .and_then(Value::as_str)
        .and_then(non_placeholder_str)
    {
        if let Some(node) = parse_qrtr_port_node(&primary) {
            qrtr_nodes.insert(node);
        } else {
            has_non_qrtr_port = true;
        }
    }
    if let Some(ports) = generic.get("ports").and_then(Value::as_array) {
        for entry in ports
            .iter()
            .filter_map(Value::as_str)
            .filter_map(non_placeholder_str)
        {
            if let Some(node) = parse_qrtr_port_node(&entry) {
                qrtr_nodes.insert(node);
            } else {
                has_non_qrtr_port = true;
            }
        }
    }

    if qrtr_nodes.len() == 1 {
        Some(ModemQmiBinding::QrtrNode(
            *qrtr_nodes.iter().next().unwrap(),
        ))
    } else if qrtr_nodes.is_empty() && has_non_qrtr_port {
        Some(ModemQmiBinding::NonQrtr)
    } else {
        None
    }
}

/// Parses `mmcli -J -m <id> --voice-list-calls` output into validated numeric call IDs.
pub fn parse_call_list_json(json: &str) -> Result<Vec<String>, DaemonError> {
    let value = parse_json(json)?;
    // Real `mmcli -J -m <id> --voice-list-calls` emits the flat dotted key `"modem.voice.call"`.
    let list = value
        .get("modem.voice.call")
        .or_else(|| value.pointer("/modem/voice/call"))
        .or_else(|| value.get("call-list"))
        .and_then(Value::as_array)
        .ok_or_else(|| {
            super::refuse(
                "calls_modem_parse_failed",
                "ModemManager call list JSON is missing `modem.voice.call` array.",
                false,
            )
        })?;
    let mut ids = Vec::with_capacity(list.len());
    for entry in list {
        let path = entry.as_str().ok_or_else(|| {
            super::refuse(
                "calls_modem_parse_failed",
                "ModemManager call list entry is not a D-Bus path string.",
                false,
            )
        })?;
        ids.push(extract_dbus_object_id(path, "call")?);
    }
    Ok(ids)
}

/// Parses `mmcli -J -o <id>` output into [`ModemCall`].
pub fn parse_call_detail_json(modem_id: &str, json: &str) -> Result<ModemCall, DaemonError> {
    validate_modem_id(modem_id)?;
    let value = parse_json(json)?;
    let call = value.get("call").ok_or_else(|| {
        super::refuse(
            "calls_modem_parse_failed",
            "ModemManager call detail JSON is missing `call` object.",
            false,
        )
    })?;
    let dbus_path = call
        .get("dbus-path")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            super::refuse(
                "calls_modem_parse_failed",
                "ModemManager call detail JSON is missing `call.dbus-path`.",
                false,
            )
        })?
        .to_string();
    let id = extract_dbus_object_id(&dbus_path, "call")?;
    let props = call.get("properties").ok_or_else(|| {
        super::refuse(
            "calls_modem_parse_failed",
            "ModemManager call detail JSON is missing `call.properties`.",
            false,
        )
    })?;
    let number = props
        .get("number")
        .and_then(Value::as_str)
        .and_then(non_placeholder_str)
        .unwrap_or_default();
    let direction_raw = props
        .get("direction")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            super::refuse(
                "calls_modem_parse_failed",
                "ModemManager call detail JSON is missing `call.properties.direction`.",
                false,
            )
        })?;
    let direction = ModemCallDirection::from_mmcli_str(direction_raw)?;
    let state = props
        .get("state")
        .and_then(Value::as_str)
        .map(ModemCallState::from_mmcli_str)
        .unwrap_or(ModemCallState::Unknown);
    let state_reason = props
        .get("state-reason")
        .and_then(Value::as_str)
        .and_then(non_placeholder_str);
    // Upstream ModemManager `cli/mmcli-output.c` emits `call.properties.audio-port` and
    // `call.audio-format`; keep fallback to nested `call.audio.{port,format}` for older dumps.
    let audio = call.get("audio");
    let audio_port = props
        .get("audio-port")
        .or_else(|| audio.and_then(|node| node.get("port")))
        .and_then(Value::as_str)
        .and_then(non_placeholder_str);
    let audio_format = call
        .get("audio-format")
        .or_else(|| audio.and_then(|node| node.get("format")))
        .and_then(parse_audio_format);

    Ok(ModemCall {
        id,
        modem_id: modem_id.to_string(),
        dbus_path,
        number,
        direction,
        state,
        state_reason,
        audio_port,
        audio_format,
        started_at_ms: None,
    })
}

fn parse_json(json: &str) -> Result<Value, DaemonError> {
    serde_json::from_str(json).map_err(|error| {
        super::refuse(
            "calls_modem_parse_failed",
            format!("Failed to parse ModemManager JSON output: {error}."),
            false,
        )
    })
}

fn non_placeholder_str(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "--" {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn parse_audio_format(value: &Value) -> Option<String> {
    if let Some(raw) = value.as_str() {
        return non_placeholder_str(raw);
    }
    let object = value.as_object()?;
    let encoding = object
        .get("encoding")
        .and_then(Value::as_str)
        .and_then(non_placeholder_str);
    let resolution = object
        .get("resolution")
        .and_then(Value::as_str)
        .and_then(non_placeholder_str);
    let rate = object
        .get("rate")
        .and_then(Value::as_str)
        .and_then(non_placeholder_str)
        .filter(|rate| rate != "0");
    let parts: Vec<String> = [encoding, resolution, rate].into_iter().flatten().collect();
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

fn extract_dbus_object_id(path: &str, kind: &str) -> Result<String, DaemonError> {
    let segment = path.trim().rsplit('/').next().unwrap_or("");
    validate_numeric_object_id(segment, kind).map(str::to_string)
}

fn parse_created_call_id(stdout: &str) -> Result<String, DaemonError> {
    if let Ok(value) = serde_json::from_str::<Value>(stdout) {
        if let Some(path) = value
            .pointer("/call/dbus-path")
            .or_else(|| value.get("dbus-path"))
            .and_then(Value::as_str)
        {
            return extract_dbus_object_id(path, "call");
        }
    }
    for token in stdout.split_whitespace() {
        if token.contains("/org/freedesktop/ModemManager1/Call/") {
            let trimmed = token.trim_matches(|ch: char| !ch.is_ascii_alphanumeric() && ch != '/');
            return extract_dbus_object_id(trimmed, "call");
        }
    }
    Err(super::refuse(
        "calls_modem_parse_failed",
        "Could not extract newly created call id from ModemManager output.",
        false,
    ))
}

#[derive(Debug)]
struct MockModemState {
    unanswered_lists: u32,
    modems: Vec<ModemInfo>,
    calls: BTreeMap<(String, String), ModemCall>,
    next_call_id: u64,
    dtmf_log: Vec<(String, String, String)>,
    hangup_log: Vec<(String, String)>,
    hangup_noop_remaining: BTreeMap<(String, String), usize>,
    hangup_error_remaining: BTreeMap<(String, String), usize>,
    accept_log: Vec<String>,
    accept_refusals: std::collections::VecDeque<AcceptRefusal>,
    #[cfg(test)]
    next_hangup_pause: Option<(
        tokio::sync::oneshot::Sender<()>,
        tokio::sync::oneshot::Receiver<()>,
    )>,
    accept_delay: Duration,
    network_only_data: bool,
    refuses_dials: bool,
}

/// How the simulated modem refuses the next answer.
#[derive(Debug, Clone)]
pub struct AcceptRefusal {
    /// ModemManager ends its entry of the call, with the reason `error`.
    pub ends_entry: bool,
    /// The numbers of the calls it then lists as new ringing ones.
    pub lists: Vec<String>,
}

/// Deterministic in-memory ModemManager simulator for tests and drills without SIM hardware.
#[derive(Debug)]
pub struct MockModemBackend {
    state: Mutex<MockModemState>,
}

impl Default for MockModemBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl MockModemBackend {
    pub fn new() -> Self {
        Self::with_modems(vec![ModemInfo {
            id: "0".to_string(),
            dbus_path: "/org/freedesktop/ModemManager1/Modem/0".to_string(),
            manufacturer: Some("QUALCOMM INCORPORATED".to_string()),
            model: Some("Simulated SDM845".to_string()),
            state: "registered".to_string(),
            own_numbers: vec!["+14155550100".to_string()],
            emergency_numbers: Vec::new(),
            voice_capable: true,
            sim_id: None,
            sim_home_mcc: None,
            network_operator_code: None,
            registration_state: None,
        }])
    }

    /// The simulated network carries data and no calls.
    #[cfg(any(test, feature = "test-support"))]
    pub fn simulate_data_only_network(&self) {
        self.lock().network_only_data = true;
    }

    /// The simulated modem starts no call from now on.
    #[cfg(any(test, feature = "test-support"))]
    pub fn simulate_refused_dials(&self) {
        self.lock().refuses_dials = true;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn simulate_network_context(
        &self,
        own_numbers: Vec<String>,
        sim_home_mcc: Option<&str>,
        network_operator_code: Option<&str>,
        registration_state: Option<&str>,
    ) {
        let mut state = self.lock();
        if let Some(modem) = state.modems.first_mut() {
            modem.own_numbers = own_numbers;
            modem.sim_home_mcc = sim_home_mcc.map(str::to_owned);
            modem.network_operator_code = network_operator_code.map(str::to_owned);
            modem.registration_state = registration_state.map(str::to_owned);
        }
    }

    pub fn with_modems(modems: Vec<ModemInfo>) -> Self {
        Self {
            state: Mutex::new(MockModemState {
                unanswered_lists: 0,
                modems,
                calls: BTreeMap::new(),
                next_call_id: 1,
                dtmf_log: Vec::new(),
                hangup_log: Vec::new(),
                hangup_noop_remaining: BTreeMap::new(),
                hangup_error_remaining: BTreeMap::new(),
                accept_log: Vec::new(),
                accept_refusals: std::collections::VecDeque::new(),
                #[cfg(test)]
                next_hangup_pause: None,
                accept_delay: Duration::ZERO,
                network_only_data: false,
                refuses_dials: false,
            }),
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn simulate_service_state(&self, state: &str) {
        self.lock().modems[0].state = state.to_owned();
    }

    /// The next `count` requests for the modems get no answer.
    #[cfg(any(test, feature = "test-support"))]
    pub fn simulate_unanswered_lists(&self, count: u32) {
        self.lock().unanswered_lists = count;
    }

    /// ModemManager stopped or the modem is gone: its calls cannot be read any more.
    #[cfg(any(test, feature = "test-support"))]
    pub fn simulate_modem_gone(&self) {
        self.lock().modems.clear();
    }

    fn lock(&self) -> MutexGuard<'_, MockModemState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn ensure_modem_exists(state: &MockModemState, modem_id: &str) -> Result<(), DaemonError> {
        if state.modems.iter().any(|modem| modem.id == modem_id) {
            Ok(())
        } else {
            Err(super::refuse(
                "calls_modem_not_found",
                format!("Modem `{modem_id}` was not found."),
                false,
            ))
        }
    }

    /// Simulates an incoming cellular call arriving on `modem_id`.
    pub fn simulate_incoming_call(
        &self,
        modem_id: &str,
        raw_number: &str,
    ) -> Result<ModemCall, DaemonError> {
        validate_modem_id(modem_id)?;
        let mut state = self.lock();
        Self::ensure_modem_exists(&state, modem_id)?;
        Ok(Self::list_incoming(&mut state, modem_id, raw_number))
    }

    /// Refuses the next answers, one per entry.
    pub fn refuse_accepts(&self, refusals: impl IntoIterator<Item = AcceptRefusal>) {
        self.lock().accept_refusals.extend(refusals);
    }

    /// Delays returning from a successful `accept_call` so tests can exercise a caller hang-up
    /// while the answer action is still in flight (`tracked.acting == true`).
    #[cfg(any(test, feature = "test-support"))]
    pub fn delay_accepts(&self, delay: Duration) {
        self.lock().accept_delay = delay;
    }

    /// ModemManager learns the number of a call it already listed.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_call_number(&self, modem_id: &str, call_id: &str, number: &str) {
        let key = (modem_id.to_string(), call_id.to_string());
        if let Some(call) = self.lock().calls.get_mut(&key) {
            call.number = number.to_string();
        }
    }

    /// Every modem call id passed to `accept_call`, in order.
    pub fn accept_history(&self) -> Vec<String> {
        self.lock().accept_log.clone()
    }

    fn list_incoming(state: &mut MockModemState, modem_id: &str, raw_number: &str) -> ModemCall {
        let call_id = state.next_call_id.to_string();
        state.next_call_id += 1;
        let record = ModemCall {
            id: call_id.clone(),
            modem_id: modem_id.to_string(),
            dbus_path: format!("/org/freedesktop/ModemManager1/Call/{call_id}"),
            number: raw_number.to_string(),
            direction: ModemCallDirection::Incoming,
            state: ModemCallState::RingingIn,
            state_reason: Some("incoming-new".to_string()),
            audio_port: Some("pcm".to_string()),
            audio_format: Some("pcm/s16le/16000".to_string()),
            started_at_ms: None,
        };
        state
            .calls
            .insert((modem_id.to_string(), call_id), record.clone());
        record
    }

    /// Simulates the remote party answering an outgoing call.
    pub fn remote_answer(&self, modem_id: &str, call_id: &str) -> Result<ModemCall, DaemonError> {
        validate_modem_id(modem_id)?;
        validate_call_id(call_id)?;
        let mut state = self.lock();
        let record = state
            .calls
            .get_mut(&(modem_id.to_string(), call_id.to_string()))
            .ok_or_else(|| {
                super::refuse(
                    "calls_not_found",
                    format!("Call `{call_id}` on modem `{modem_id}` was not found."),
                    false,
                )
            })?;
        if record.direction != ModemCallDirection::Outgoing {
            return Err(super::refuse(
                "calls_invalid_state",
                format!("Call `{call_id}` is not an outgoing call."),
                false,
            ));
        }
        if !matches!(
            record.state,
            ModemCallState::Dialing | ModemCallState::RingingOut
        ) {
            return Err(super::refuse(
                "calls_invalid_state",
                format!(
                    "Call `{call_id}` cannot be remotely answered from state {:?}.",
                    record.state
                ),
                false,
            ));
        }
        record.state = ModemCallState::Active;
        record.state_reason = Some("accepted".to_string());
        Ok(record.clone())
    }

    /// Simulates the remote party hanging up a call.
    pub fn remote_hangup(&self, modem_id: &str, call_id: &str) -> Result<ModemCall, DaemonError> {
        validate_modem_id(modem_id)?;
        validate_call_id(call_id)?;
        let mut state = self.lock();
        let record = state
            .calls
            .get_mut(&(modem_id.to_string(), call_id.to_string()))
            .ok_or_else(|| {
                super::refuse(
                    "calls_not_found",
                    format!("Call `{call_id}` on modem `{modem_id}` was not found."),
                    false,
                )
            })?;
        record.state = ModemCallState::Terminated;
        record.state_reason = Some("terminated".to_string());
        Ok(record.clone())
    }

    /// Returns all DTMF tone sequences sent on `call_id` in order.
    pub fn dtmf_history(&self, call_id: &str) -> Vec<String> {
        self.lock()
            .dtmf_log
            .iter()
            .filter(|(_, logged_call_id, _)| logged_call_id == call_id)
            .map(|(_, _, tones)| tones.clone())
            .collect()
    }

    pub fn get_call(&self, modem_id: &str, call_id: &str) -> Option<ModemCall> {
        self.lock()
            .calls
            .get(&(modem_id.to_string(), call_id.to_string()))
            .cloned()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_call_state(
        &self,
        modem_id: &str,
        call_id: &str,
        new_state: ModemCallState,
    ) -> Result<ModemCall, DaemonError> {
        validate_modem_id(modem_id)?;
        validate_call_id(call_id)?;
        let mut state = self.lock();
        let record = state
            .calls
            .get_mut(&(modem_id.to_string(), call_id.to_string()))
            .ok_or_else(|| {
                super::refuse(
                    "calls_not_found",
                    format!("Call `{call_id}` on modem `{modem_id}` was not found."),
                    false,
                )
            })?;
        record.state = new_state;
        Ok(record.clone())
    }

    /// Configures `count` upcoming `hangup_call` calls on `(modem_id, call_id)` to return `Ok(())`
    /// without terminating the call on the modem (simulating a modem that acknowledges hangup while
    /// keeping the incoming line ringing).
    pub fn set_hangup_noop_count(&self, modem_id: &str, call_id: &str, count: usize) {
        let key = (modem_id.to_string(), call_id.to_string());
        let mut state = self.lock();
        if count == 0 {
            state.hangup_noop_remaining.remove(&key);
        } else {
            state.hangup_noop_remaining.insert(key, count);
        }
    }

    /// Configures `count` upcoming `hangup_call` calls on `(modem_id, call_id)` to fail with a
    /// retryable ModemManager command error without terminating the call.
    pub fn set_hangup_error_count(&self, modem_id: &str, call_id: &str, count: usize) {
        let key = (modem_id.to_string(), call_id.to_string());
        let mut state = self.lock();
        if count == 0 {
            state.hangup_error_remaining.remove(&key);
        } else {
            state.hangup_error_remaining.insert(key, count);
        }
    }

    /// Returns every `(modem_id, call_id)` passed to `hangup_call` in call order.
    pub fn hangup_history(&self) -> Vec<(String, String)> {
        self.lock().hangup_log.clone()
    }

    /// Pauses the next `hangup_call` before it completes on the simulated modem until the returned
    /// sender fires; the receiver fires once `hangup_call` has entered.
    #[cfg(test)]
    pub fn pause_next_hangup(
        &self,
    ) -> (
        tokio::sync::oneshot::Receiver<()>,
        tokio::sync::oneshot::Sender<()>,
    ) {
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        self.lock().next_hangup_pause = Some((entered_tx, release_rx));
        (entered_rx, release_tx)
    }
}

impl ModemBackend for MockModemBackend {
    fn list_modems(&self) -> ModemFuture<'_, Vec<ModemInfo>> {
        let mut state = self.lock();
        let listed = match state.unanswered_lists.checked_sub(1) {
            Some(left) => {
                state.unanswered_lists = left;
                Err(modem_unavailable())
            }
            None => Ok(state.modems.clone()),
        };
        Box::pin(async move { listed })
    }

    fn list_calls(&self, modem_id: &str) -> ModemFuture<'_, Vec<ModemCall>> {
        let modem_id = modem_id.to_string();
        Box::pin(async move {
            validate_modem_id(&modem_id)?;
            let state = self.lock();
            Self::ensure_modem_exists(&state, &modem_id)?;
            let calls = state
                .calls
                .iter()
                .filter(|((entry_modem, _), _)| entry_modem == &modem_id)
                .map(|(_, record)| record.clone())
                .collect();
            Ok(calls)
        })
    }

    fn list_call_ids(&self, modem_id: &str) -> ModemFuture<'_, Vec<String>> {
        let modem_id = modem_id.to_string();
        Box::pin(async move {
            validate_modem_id(&modem_id)?;
            let state = self.lock();
            Self::ensure_modem_exists(&state, &modem_id)?;
            Ok(state
                .calls
                .keys()
                .filter(|(entry_modem, _)| entry_modem == &modem_id)
                .map(|(_, call_id)| call_id.clone())
                .collect())
        })
    }

    fn read_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ModemCall> {
        let modem_id = modem_id.to_string();
        let call_id = call_id.to_string();
        Box::pin(async move {
            validate_modem_id(&modem_id)?;
            validate_call_id(&call_id)?;
            let state = self.lock();
            Self::ensure_modem_exists(&state, &modem_id)?;
            state
                .calls
                .get(&(modem_id.clone(), call_id.clone()))
                .cloned()
                .ok_or_else(|| {
                    super::refuse(
                        "calls_not_found",
                        format!("Call `{call_id}` on modem `{modem_id}` was not found."),
                        false,
                    )
                })
        })
    }

    fn delete_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ()> {
        let modem_id = modem_id.to_string();
        let call_id = call_id.to_string();
        Box::pin(async move {
            validate_modem_id(&modem_id)?;
            validate_call_id(&call_id)?;
            let mut state = self.lock();
            Self::ensure_modem_exists(&state, &modem_id)?;
            state
                .calls
                .remove(&(modem_id.clone(), call_id.clone()))
                .map(|_| ())
                .ok_or_else(|| {
                    super::refuse(
                        "calls_not_found",
                        format!("Call `{call_id}` on modem `{modem_id}` was not found."),
                        false,
                    )
                })
        })
    }

    fn get_call_detail(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, Option<ModemCall>> {
        let modem_id = modem_id.to_string();
        let call_id = call_id.to_string();
        Box::pin(async move {
            validate_modem_id(&modem_id)?;
            validate_call_id(&call_id)?;
            let state = self.lock();
            Self::ensure_modem_exists(&state, &modem_id)?;
            Ok(state.calls.get(&(modem_id, call_id)).cloned())
        })
    }

    fn network_carries_only_data(&self, _modem_id: &str) -> ModemFuture<'_, bool> {
        let only_data = self.lock().network_only_data;
        Box::pin(async move { Ok(only_data) })
    }

    fn create_and_start_call(&self, modem_id: &str, number: &str) -> ModemFuture<'_, ModemCall> {
        let modem_id = modem_id.to_string();
        let number = number.to_string();
        Box::pin(async move {
            validate_modem_id(&modem_id)?;
            let normalized = normalize_dial_number(&number).map_err(|error| {
                super::refuse(
                    "calls_invalid_number",
                    format!("Invalid phone number: {error}."),
                    false,
                )
            })?;
            let mut state = self.lock();
            Self::ensure_modem_exists(&state, &modem_id)?;
            if state.refuses_dials {
                return Err(dial_failure(super::refuse(
                    "calls_modem_command_failed",
                    "The simulated modem did not start the call.",
                    true,
                )));
            }
            let call_id = state.next_call_id.to_string();
            state.next_call_id += 1;
            let record = ModemCall {
                id: call_id.clone(),
                modem_id: modem_id.clone(),
                dbus_path: format!("/org/freedesktop/ModemManager1/Call/{call_id}"),
                number: normalized,
                direction: ModemCallDirection::Outgoing,
                state: ModemCallState::Dialing,
                state_reason: Some("outgoing-started".to_string()),
                audio_port: Some("pcm".to_string()),
                audio_format: Some("pcm/s16le/16000".to_string()),
                started_at_ms: Some(crate::session::unix_epoch_ms()),
            };
            state.calls.insert((modem_id, call_id), record.clone());
            Ok(record)
        })
    }

    fn accept_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ModemCall> {
        let modem_id = modem_id.to_string();
        let call_id = call_id.to_string();
        Box::pin(async move {
            validate_modem_id(&modem_id)?;
            validate_call_id(&call_id)?;
            let (accepted, delay) = {
                let mut state = self.lock();
                Self::ensure_modem_exists(&state, &modem_id)?;
                state.accept_log.push(call_id.clone());
                let refusal = state.accept_refusals.pop_front();
                let record = state
                    .calls
                    .get_mut(&(modem_id.clone(), call_id.clone()))
                    .ok_or_else(|| {
                        super::refuse(
                            "calls_not_found",
                            format!("Call `{call_id}` on modem `{modem_id}` was not found."),
                            false,
                        )
                    })?;
                if record.direction != ModemCallDirection::Incoming
                    || !matches!(
                        record.state,
                        ModemCallState::RingingIn | ModemCallState::Waiting
                    )
                {
                    return Err(super::refuse(
                        "calls_invalid_state",
                        format!(
                            "Call `{call_id}` cannot be accepted from state {:?}.",
                            record.state
                        ),
                        false,
                    ));
                }
                if let Some(refusal) = refusal {
                    if refusal.ends_entry {
                        record.state = ModemCallState::Terminated;
                        record.state_reason = Some("error".to_string());
                    }
                    for number in &refusal.lists {
                        Self::list_incoming(&mut state, &modem_id, number);
                    }
                    return Err(super::refuse(
                        "calls_modem_command_failed",
                        "The phone couldn’t do that. Check your SIM and mobile service, then try again.",
                        true,
                    ));
                }
                record.state = ModemCallState::Active;
                record.state_reason = Some("accepted".to_string());
                record.started_at_ms = Some(crate::session::unix_epoch_ms());
                (record.clone(), state.accept_delay)
            };
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            Ok(accepted)
        })
    }

    fn hangup_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ()> {
        let modem_id = modem_id.to_string();
        let call_id = call_id.to_string();
        Box::pin(async move {
            validate_modem_id(&modem_id)?;
            validate_call_id(&call_id)?;
            #[cfg(test)]
            let pause = self.lock().next_hangup_pause.take();
            #[cfg(test)]
            if let Some((entered_tx, release_rx)) = pause {
                let _ = entered_tx.send(());
                let _ = release_rx.await;
            }
            let mut state = self.lock();
            Self::ensure_modem_exists(&state, &modem_id)?;
            let key = (modem_id.clone(), call_id.clone());
            state.hangup_log.push(key.clone());
            if let Some(remaining) = state.hangup_error_remaining.get_mut(&key) {
                if *remaining > 0 {
                    *remaining -= 1;
                    return Err(super::refuse(
                        "calls_modem_command_failed",
                        "ModemManager command failed: QMI voice end call timed out.",
                        true,
                    ));
                }
            }
            if let Some(remaining) = state.hangup_noop_remaining.get_mut(&key) {
                if *remaining > 0 {
                    *remaining -= 1;
                    return Ok(());
                }
            }
            let record = state.calls.get_mut(&key).ok_or_else(|| {
                super::refuse(
                    "calls_not_found",
                    format!("Call `{call_id}` on modem `{modem_id}` was not found."),
                    false,
                )
            })?;
            record.state = ModemCallState::Terminated;
            record.state_reason = Some("terminated".to_string());
            Ok(())
        })
    }

    fn send_dtmf(&self, modem_id: &str, call_id: &str, tones: &str) -> ModemFuture<'_, ()> {
        let modem_id = modem_id.to_string();
        let call_id = call_id.to_string();
        let tones = tones.to_string();
        Box::pin(async move {
            validate_modem_id(&modem_id)?;
            validate_call_id(&call_id)?;
            validate_dtmf_tones(&tones)?;
            let mut state = self.lock();
            Self::ensure_modem_exists(&state, &modem_id)?;
            let record = state
                .calls
                .get(&(modem_id.clone(), call_id.clone()))
                .ok_or_else(|| {
                    super::refuse(
                        "calls_not_found",
                        format!("Call `{call_id}` on modem `{modem_id}` was not found."),
                        false,
                    )
                })?;
            if record.state != ModemCallState::Active {
                return Err(super::refuse(
                    "calls_invalid_state",
                    format!(
                        "Cannot send DTMF on call `{call_id}` while in state {:?}.",
                        record.state
                    ),
                    false,
                ));
            }
            state.dtmf_log.push((modem_id, call_id, tones));
            Ok(())
        })
    }
}
