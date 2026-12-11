//! SMS messaging through ModemManager (`org.freedesktop.ModemManager1.Modem.Messaging` and
//! `org.freedesktop.ModemManager1.Sms`), the system service the phone's own apps use.
//!
//! SMS numbers and message text are the person's personal data. Logs record only error names and
//! object ids, never phone numbers or message bodies.
use super::{error_name, log_debug, log_warn, timed_out};
use crate::error::DaemonError;
use crate::local::{MessagingCommand, MessagingResult, SmsDirection, SmsMessage, SmsState};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::time::Duration;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};
use zbus::Connection;

const MODEM_MANAGER: &str = "org.freedesktop.ModemManager1";
const MODEM_MANAGER_PATH: &str = "/org/freedesktop/ModemManager1";
const MODEM_MESSAGING: &str = "org.freedesktop.ModemManager1.Modem.Messaging";
const SMS_INTERFACE: &str = "org.freedesktop.ModemManager1.Sms";
const SMS_PATH_PREFIX: &str = "/org/freedesktop/ModemManager1/SMS/";
const MODEM_MANAGER_ERROR: &str = "org.freedesktop.ModemManager1.Error.";

// MMSmsPduType
const PDU_TYPE_DELIVER: u32 = 1;
const PDU_TYPE_SUBMIT: u32 = 2;
const PDU_TYPE_STATUS_REPORT: u32 = 3;

// MMSmsState
const STATE_STORED: u32 = 1;
const STATE_RECEIVING: u32 = 2;
const STATE_RECEIVED: u32 = 3;
const STATE_SENDING: u32 = 4;
const STATE_SENT: u32 = 5;

const MAX_NUMBER_CHARS: usize = 64;
const MAX_TEXT_CHARS: usize = 4096;
const SNIPPET_MAX_CHARS: usize = 180;
const RECEIVING_POLL_ATTEMPTS: usize = 15;
const RECEIVING_POLL_STEP: Duration = Duration::from_millis(200);

type Properties = HashMap<String, OwnedValue>;
type ManagedObjects = HashMap<OwnedObjectPath, HashMap<String, Properties>>;

#[zbus::proxy(
    interface = "org.freedesktop.DBus.ObjectManager",
    default_service = "org.freedesktop.ModemManager1",
    default_path = "/org/freedesktop/ModemManager1"
)]
trait ModemObjects {
    fn get_managed_objects(&self) -> zbus::Result<ManagedObjects>;
}

#[zbus::proxy(
    interface = "org.freedesktop.ModemManager1.Modem.Messaging",
    default_service = "org.freedesktop.ModemManager1"
)]
trait ModemMessaging {
    fn list(&self) -> zbus::Result<Vec<OwnedObjectPath>>;
    fn create(&self, properties: HashMap<&str, Value<'_>>) -> zbus::Result<OwnedObjectPath>;
    fn delete(&self, path: &ObjectPath<'_>) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "org.freedesktop.ModemManager1.Sms",
    default_service = "org.freedesktop.ModemManager1"
)]
trait Sms {
    fn send(&self) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "org.freedesktop.DBus.Properties",
    default_service = "org.freedesktop.ModemManager1"
)]
trait SmsProperties {
    fn get_all(&self, interface_name: &str) -> zbus::Result<Properties>;
}

pub(super) struct Messaging<'a> {
    system: &'a Connection,
}

impl<'a> Messaging<'a> {
    pub(super) fn new(system: &'a Connection) -> Self {
        Self { system }
    }

    pub(super) async fn run(
        &self,
        command: MessagingCommand,
    ) -> Result<MessagingResult, DaemonError> {
        match command {
            MessagingCommand::List => self.list().await,
            MessagingCommand::Send { number, text } => self.send(&number, &text).await,
            MessagingCommand::Delete { id } => self.delete(&id).await,
        }
    }

    async fn list(&self) -> Result<MessagingResult, DaemonError> {
        let modem_path = self.find_modem_path().await?;
        let proxy = ModemMessagingProxy::builder(self.system)
            .path(modem_path.as_ref())
            .map_err(|error| messaging_error("list", &error))?
            .build()
            .await
            .map_err(|error| messaging_error("list", &error))?;
        let paths = proxy
            .list()
            .await
            .map_err(|error| messaging_error("list", &error))?;
        let mut messages = Vec::with_capacity(paths.len());
        for sms_path in paths {
            match read_sms_properties(self.system, sms_path.as_str()).await {
                Ok(message) => messages.push(message),
                Err(error) if is_gone_error(&error) => {
                    // Another SMS client (e.g. chatty) may delete a delivered SMS while we read.
                    log_debug(
                        "SMS disappeared while listing",
                        serde_json::json!({"id": sms_path.as_str()}),
                    );
                }
                Err(error) => return Err(messaging_error("read_sms", &error)),
            }
        }
        messages.sort_by(|a, b| a.timestamp.cmp(&b.timestamp).then_with(|| a.id.cmp(&b.id)));
        Ok(MessagingResult::List { messages })
    }

    async fn send(&self, raw_number: &str, text: &str) -> Result<MessagingResult, DaemonError> {
        let number = validate_number(raw_number)?;
        let body = validate_text(text)?;
        let modem_path = self.find_modem_path().await?;
        let proxy = ModemMessagingProxy::builder(self.system)
            .path(modem_path.as_ref())
            .map_err(|error| messaging_error("send", &error))?
            .build()
            .await
            .map_err(|error| messaging_error("send", &error))?;

        let mut props: HashMap<&str, Value<'_>> = HashMap::new();
        props.insert("number", Value::from(number.as_str()));
        props.insert("text", Value::from(body));
        let sms_path = proxy
            .create(props)
            .await
            .map_err(|error| messaging_error("create", &error))?;

        let sms_proxy = SmsProxy::builder(self.system)
            .path(sms_path.as_ref())
            .map_err(|error| messaging_error("send", &error))?
            .build()
            .await
            .map_err(|error| messaging_error("send", &error))?;
        if let Err(error) = sms_proxy.send().await {
            // Remove the unsent draft from modem storage if send failed so storage does not leak.
            let _ = proxy.delete(&sms_path.as_ref()).await;
            return Err(messaging_error("send", &error));
        }

        let message = match read_sms_properties(self.system, sms_path.as_str()).await {
            Ok(mut msg) => {
                if msg.direction == SmsDirection::Unknown {
                    msg.direction = SmsDirection::Outgoing;
                }
                if msg.state == SmsState::Unknown {
                    msg.state = SmsState::Sent;
                }
                msg
            }
            Err(_) => SmsMessage {
                id: sms_path.as_str().to_owned(),
                number,
                text: body.to_owned(),
                direction: SmsDirection::Outgoing,
                state: SmsState::Sent,
                timestamp: None,
            },
        };
        Ok(MessagingResult::Sent { message })
    }

    async fn delete(&self, id: &str) -> Result<MessagingResult, DaemonError> {
        let sms_path = validate_sms_id(id)?;
        let modem_path = self.find_modem_path().await?;
        let proxy = ModemMessagingProxy::builder(self.system)
            .path(modem_path.as_ref())
            .map_err(|error| messaging_error("delete", &error))?
            .build()
            .await
            .map_err(|error| messaging_error("delete", &error))?;
        proxy
            .delete(&sms_path)
            .await
            .map_err(|error| messaging_error("delete", &error))?;
        Ok(MessagingResult::Deleted { id: id.to_owned() })
    }

    async fn find_modem_path(&self) -> Result<OwnedObjectPath, DaemonError> {
        let manager = ModemObjectsProxy::new(self.system)
            .await
            .map_err(|error| messaging_error("discover_modem", &error))?;
        let objects = manager
            .get_managed_objects()
            .await
            .map_err(|error| messaging_error("discover_modem", &error))?;
        let mut modem_paths: Vec<OwnedObjectPath> = objects
            .into_iter()
            .filter(|(_, interfaces)| interfaces.contains_key(MODEM_MESSAGING))
            .map(|(path, _)| path)
            .collect();
        modem_paths.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        modem_paths
            .into_iter()
            .next()
            .ok_or_else(|| DaemonError::MachineRequest {
                code: "device_modem_unavailable".into(),
                message: "No cellular modem with SMS messaging is available on this device.".into(),
            })
    }
}

/// Reads an incoming SMS object announced by `Modem.Messaging::Added`. Waits briefly if
/// ModemManager reports `Receiving` (multipart SMS still assembling).
pub(super) async fn read_received_sms(system: &Connection, sms_path: &str) -> Option<SmsMessage> {
    if !sms_path.starts_with(SMS_PATH_PREFIX) {
        return None;
    }
    for attempt in 0..RECEIVING_POLL_ATTEMPTS {
        match read_sms_properties(system, sms_path).await {
            Ok(message) => {
                if message.state == SmsState::Receiving && attempt + 1 < RECEIVING_POLL_ATTEMPTS {
                    tokio::time::sleep(RECEIVING_POLL_STEP).await;
                    continue;
                }
                if message.direction == SmsDirection::Incoming
                    || message.state == SmsState::Received
                {
                    return Some(message);
                }
                return None;
            }
            Err(error) => {
                log_debug(
                    "could not read incoming SMS properties",
                    serde_json::json!({"id": sms_path, "error": error_name(&error)}),
                );
                return None;
            }
        }
    }
    None
}

async fn read_sms_properties(system: &Connection, sms_path: &str) -> zbus::Result<SmsMessage> {
    let path = ObjectPath::try_from(sms_path)?;
    let proxy = SmsPropertiesProxy::builder(system)
        .path(path)?
        .build()
        .await?;
    let props = proxy.get_all(SMS_INTERFACE).await?;
    Ok(parse_sms_properties(sms_path, &props))
}

fn parse_sms_properties(id: &str, props: &Properties) -> SmsMessage {
    let number = prop_string(props, "Number").unwrap_or_default();
    let text = prop_string(props, "Text").unwrap_or_default();
    let pdu_type = prop_u32(props, "PduType").unwrap_or(0);
    let state_code = prop_u32(props, "State").unwrap_or(0);
    let timestamp = prop_string(props, "Timestamp")
        .filter(|s| !s.trim().is_empty())
        .or_else(|| prop_string(props, "DischargeTimestamp").filter(|s| !s.trim().is_empty()));

    let direction = match pdu_type {
        PDU_TYPE_DELIVER => SmsDirection::Incoming,
        PDU_TYPE_SUBMIT => SmsDirection::Outgoing,
        PDU_TYPE_STATUS_REPORT => SmsDirection::StatusReport,
        _ => SmsDirection::Unknown,
    };
    let state = match state_code {
        STATE_STORED => SmsState::Stored,
        STATE_RECEIVING => SmsState::Receiving,
        STATE_RECEIVED => SmsState::Received,
        STATE_SENDING => SmsState::Sending,
        STATE_SENT => SmsState::Sent,
        _ => SmsState::Unknown,
    };
    SmsMessage {
        id: id.to_owned(),
        number,
        text,
        direction,
        state,
        timestamp,
    }
}

fn prop_string(props: &Properties, key: &str) -> Option<String> {
    props
        .get(key)
        .and_then(|v| <&str>::try_from(v).ok())
        .map(str::to_owned)
}

fn prop_u32(props: &Properties, key: &str) -> Option<u32> {
    props.get(key).and_then(|v| u32::try_from(v).ok())
}

fn validate_number(raw: &str) -> Result<String, DaemonError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > MAX_NUMBER_CHARS {
        return Err(DaemonError::MachineRequest {
            code: "device_invalid_input".into(),
            message: "Recipient phone number must be 1 to 64 characters.".into(),
        });
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err(DaemonError::MachineRequest {
            code: "device_invalid_input".into(),
            message: "Recipient phone number contains invalid control characters.".into(),
        });
    }
    Ok(trimmed.to_owned())
}

fn validate_text(text: &str) -> Result<&str, DaemonError> {
    if text.trim().is_empty() {
        return Err(DaemonError::MachineRequest {
            code: "device_invalid_input".into(),
            message: "SMS text must not be empty.".into(),
        });
    }
    if text.chars().count() > MAX_TEXT_CHARS {
        return Err(DaemonError::MachineRequest {
            code: "device_invalid_input".into(),
            message: format!("SMS text exceeds the {MAX_TEXT_CHARS}-character limit."),
        });
    }
    Ok(text)
}

fn validate_sms_id(id: &str) -> Result<ObjectPath<'_>, DaemonError> {
    if !id.starts_with(SMS_PATH_PREFIX) {
        return Err(DaemonError::MachineRequest {
            code: "device_invalid_input".into(),
            message: "SMS id must be a ModemManager SMS object path.".into(),
        });
    }
    ObjectPath::try_from(id).map_err(|_| DaemonError::MachineRequest {
        code: "device_invalid_input".into(),
        message: "SMS id is not a valid D-Bus object path.".into(),
    })
}

fn is_gone_error(error: &zbus::Error) -> bool {
    matches!(
        error_name(error).as_str(),
        "org.freedesktop.DBus.Error.UnknownObject"
            | "org.freedesktop.DBus.Error.UnknownInterface"
            | "org.freedesktop.DBus.Error.UnknownMethod"
            | "org.freedesktop.ModemManager1.Error.Core.NotFound"
    )
}

fn messaging_error(step: &str, error: &zbus::Error) -> DaemonError {
    if timed_out(error) {
        log_warn(
            "ModemManager SMS call timed out",
            serde_json::json!({"step": step}),
        );
        return DaemonError::MachineRequest {
            code: "device_timed_out".into(),
            message: "ModemManager did not answer in time. Try again.".into(),
        };
    }
    let name = error_name(error);
    // Privacy: log only the D-Bus error name, never the error body which could echo SMS data.
    log_warn(
        "ModemManager SMS call failed",
        serde_json::json!({"step": step, "error": name}),
    );
    let short = name
        .strip_prefix(MODEM_MANAGER_ERROR)
        .unwrap_or(name.as_str());
    let (code, message) = match name.as_str() {
        "org.freedesktop.DBus.Error.ServiceUnknown" | "org.freedesktop.DBus.Error.NameHasNoOwner" => {
            (
                "device_service_unavailable",
                "ModemManager is not running on this device.",
            )
        }
        "org.freedesktop.DBus.Error.AccessDenied"
        | "org.freedesktop.ModemManager1.Error.Core.Unauthorized" => (
            "device_permission_denied",
            "ModemManager refused SMS access. Ensure the Chariox polkit rule allows org.freedesktop.ModemManager1.Messaging.",
        ),
        "org.freedesktop.ModemManager1.Error.MobileEquipment.SimPinRequired"
        | "org.freedesktop.ModemManager1.Error.MobileEquipment.SimPukRequired" => (
            "device_sim_locked",
            "The SIM card is locked. Unlock the SIM before sending or reading SMS.",
        ),
        "org.freedesktop.ModemManager1.Error.MobileEquipment.SimNotInserted" => (
            "device_sim_missing",
            "No SIM card is inserted in the modem.",
        ),
        "org.freedesktop.ModemManager1.Error.Core.NotFound" => (
            "device_not_found",
            "That SMS message is no longer on the modem.",
        ),
        _ => (
            "device_messaging_failed",
            match short {
                "Core.WrongState" => "The modem is not ready to send SMS right now.",
                "Core.Retry" => "The cellular network asked to retry sending the SMS.",
                _ => "ModemManager could not complete the SMS operation.",
            },
        ),
    };
    DaemonError::MachineRequest {
        code: code.into(),
        message: message.into(),
    }
}

/// Deterministic fingerprint for deduplicating incoming SMS across kernel restarts (AP-02).
pub(crate) fn sms_fingerprint(number: &str, timestamp: Option<&str>, text: &str) -> String {
    let normalized: String = number
        .chars()
        .filter(|c| c.is_ascii_digit() || *c == '+')
        .collect();
    let mut hasher = Sha256::new();
    hasher.update(normalized.as_bytes());
    hasher.update([0]);
    hasher.update(timestamp.unwrap_or("").as_bytes());
    hasher.update([0]);
    hasher.update(text.as_bytes());
    let digest = hasher.finalize();
    format!(
        "{:016x}",
        u64::from_be_bytes(digest[..8].try_into().unwrap())
    )
}

/// Bounded single-line snippet for Inbox / phosh notifications.
pub(crate) fn sms_snippet(text: &str) -> String {
    let cleaned: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = collapsed.chars();
    let head: String = chars.by_ref().take(SNIPPET_MAX_CHARS).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

/// D-Bus match rule for `org.freedesktop.ModemManager1.Modem.Messaging::Added`.
pub(super) fn added_match_rule() -> zbus::MatchRule<'static> {
    zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(MODEM_MANAGER)
        .expect("ModemManager bus name is valid")
        .interface(MODEM_MESSAGING)
        .expect("Modem.Messaging interface is valid")
        .member("Added")
        .expect("Added member is valid")
        .build()
}

pub(super) const MODEM_MANAGER_SERVICE: &str = MODEM_MANAGER;
pub(super) const MODEM_MANAGER_ROOT: &str = MODEM_MANAGER_PATH;
