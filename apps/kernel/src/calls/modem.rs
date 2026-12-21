//! ModemManager voice call abstraction, `mmcli -J` implementation, and mock backend.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::emergency::normalize_dial_number;
use crate::error::DaemonError;
use crate::runtime::bounded_process::BoundedCommandExt as _;

const DEFAULT_MMCLI_TIMEOUT: Duration = Duration::from_secs(10);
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
    pub voice_capable: bool,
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

pub trait ModemBackend: Send + Sync {
    fn list_modems(&self) -> ModemFuture<'_, Vec<ModemInfo>>;
    fn list_calls(&self, modem_id: &str) -> ModemFuture<'_, Vec<ModemCall>>;
    /// The ids of every call object the modem keeps, ended ones included, without reading any of them.
    fn list_call_ids(&self, modem_id: &str) -> ModemFuture<'_, Vec<String>>;
    /// One call as the modem reports it now.
    fn read_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ModemCall>;
    /// Removes a call object from the modem. ModemManager keeps every ended call until it is deleted.
    fn delete_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ()>;
    fn create_and_start_call(&self, modem_id: &str, number: &str) -> ModemFuture<'_, ModemCall>;
    fn accept_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ModemCall>;
    fn hangup_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ()>;
    fn send_dtmf(&self, modem_id: &str, call_id: &str, tones: &str) -> ModemFuture<'_, ()>;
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

/// ModemManager backend executing `mmcli -J` through `bounded_process`.
#[derive(Debug, Clone)]
pub struct MmcliModemBackend {
    mmcli_binary: String,
    timeout: Duration,
}

impl Default for MmcliModemBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl MmcliModemBackend {
    pub fn new() -> Self {
        Self {
            mmcli_binary: "mmcli".to_string(),
            timeout: DEFAULT_MMCLI_TIMEOUT,
        }
    }

    pub fn with_binary(mmcli_binary: impl Into<String>, timeout: Duration) -> Self {
        Self {
            mmcli_binary: mmcli_binary.into(),
            timeout,
        }
    }

    async fn run_mmcli(&self, args: Vec<String>) -> Result<String, DaemonError> {
        let binary = self.mmcli_binary.clone();
        let timeout = self.timeout;
        let output = tokio::task::spawn_blocking(move || {
            let mut command = crate::process_spawn::command(&binary);
            // Match the service's known refusal consistently on localized handsets.
            command.env("LC_ALL", "C").args(&args);
            command.output_with_deadline(timeout)
        })
        .await
        .map_err(|_| {
            super::refuse(
                "calls_modem_exec_failed",
                "The phone service stopped responding. Try again.",
                true,
            )
        })?
        .map_err(|_| {
            super::refuse(
                "calls_modem_unavailable",
                "Phone service is unavailable. Wait a moment, then try again.",
                true,
            )
        })?;

        if !output.status.success() {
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
        let stdout = self
            .run_mmcli(vec![
                "-J".to_string(),
                "-m".to_string(),
                modem_id.to_string(),
                "-o".to_string(),
                call_id.to_string(),
            ])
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
                let mut info = parse_modem_detail_json(&detail_stdout)?;
                if !info.voice_capable {
                    // ModemManager 1.22+ (`mmcli -J -m <id>`) omits the top-level `voice` object even on
                    // voice-capable modems (the OnePlus 6 does). Listing its calls succeeds exactly on a modem
                    // with voice, also when there are no calls and whatever the idle list prints.
                    info.voice_capable = self
                        .run_mmcli(vec![
                            "-J".to_string(),
                            "-m".to_string(),
                            modem_id,
                            "--voice-list-calls".to_string(),
                        ])
                        .await
                        .is_ok();
                }
                modems.push(info);
            }
            Ok(modems)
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
                    Err(error)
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
    let voice_capable = modem.get("voice").is_some_and(|node| !node.is_null());

    Ok(ModemInfo {
        id,
        dbus_path,
        manufacturer,
        model,
        state,
        own_numbers,
        voice_capable,
    })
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
    modems: Vec<ModemInfo>,
    calls: BTreeMap<(String, String), ModemCall>,
    next_call_id: u64,
    dtmf_log: Vec<(String, String, String)>,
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
            voice_capable: true,
        }])
    }

    pub fn with_modems(modems: Vec<ModemInfo>) -> Self {
        Self {
            state: Mutex::new(MockModemState {
                modems,
                calls: BTreeMap::new(),
                next_call_id: 1,
                dtmf_log: Vec::new(),
            }),
        }
    }

    #[cfg(test)]
    pub(super) fn simulate_service_state(&self, state: &str) {
        self.lock().modems[0].state = state.to_owned();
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
        Ok(record)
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

    #[cfg(test)]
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
}

impl ModemBackend for MockModemBackend {
    fn list_modems(&self) -> ModemFuture<'_, Vec<ModemInfo>> {
        let modems = self.lock().modems.clone();
        Box::pin(async move { Ok(modems) })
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
            let mut state = self.lock();
            Self::ensure_modem_exists(&state, &modem_id)?;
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
            record.state = ModemCallState::Active;
            record.state_reason = Some("accepted".to_string());
            record.started_at_ms = Some(crate::session::unix_epoch_ms());
            Ok(record.clone())
        })
    }

    fn hangup_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ()> {
        let modem_id = modem_id.to_string();
        let call_id = call_id.to_string();
        Box::pin(async move {
            validate_modem_id(&modem_id)?;
            validate_call_id(&call_id)?;
            let mut state = self.lock();
            Self::ensure_modem_exists(&state, &modem_id)?;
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
