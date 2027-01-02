// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1370: translate contained on-demand phone-surface room commands (`calls`/`recents`,
//! `contacts`, `notifications`/`inbox`, `settings`/`device`) into typed `chariox_kernel_request`
//! payloads. Adding room commands here keeps `agent_context_budget.json` at zero growth while
//! giving Assistants and Room agents full parity with the person's phone surfaces.
use crate::error::DaemonError;
use crate::local::{
    CallCommand, CallRequest, DeviceCommand, DeviceRequest, GetPersonInboxRequest, InboxCardChange,
    LocalDaemonRequest, LockCommand, PersonContactsCommand, PersonContactsRequest,
    SetInboxCardStateRequest, SetInboxMuteRequest, CALL_HISTORY_MAX_LIMIT,
};
use crate::transport::runtime_tools::RuntimeToolResult;
use serde_json::{json, Map, Value};

const DEFAULT_CALL_HISTORY_LIMIT: u32 = 20;

/// Redact sensitive phone-surface arguments (`contacts` queries/bodies and `settings`/`device`
/// Wi-Fi passwords, SIM PINs/PUKs, and lock PINs) from tokenized commands before echoing errors
/// or persisting durable audit events.
pub fn redact_command(tokens: &[String]) -> Option<String> {
    let first = tokens.first()?.to_lowercase();
    match first.as_str() {
        "contacts" => {
            if tokens.len() <= 1 {
                return Some(tokens[0].clone());
            }
            if tokens[1].trim_start().starts_with('{') {
                return Some(format!("{} <redacted>", tokens[0]));
            }
            let sub = tokens[1].to_lowercase();
            match sub.as_str() {
                "list" | "duplicates" if tokens.len() == 2 => {
                    Some(format!("{} {}", tokens[0], tokens[1]))
                }
                "get" | "delete"
                    if tokens.len() == 3 && !tokens[2].trim_start().starts_with('{') =>
                {
                    Some(format!("{} {} {}", tokens[0], tokens[1], tokens[2]))
                }
                "update" if tokens.len() >= 4 && !tokens[2].trim_start().starts_with('{') => Some(
                    format!("{} {} {} <redacted>", tokens[0], tokens[1], tokens[2]),
                ),
                _ => Some(format!("{} {} <redacted>", tokens[0], tokens[1])),
            }
        }
        "settings" | "device" => {
            if tokens.len() <= 1 {
                return None;
            }
            if tokens[1].trim_start().starts_with('{') {
                return Some(format!("{} <redacted>", tokens[0]));
            }
            let area = tokens[1].to_lowercase();
            if matches!(area.as_str(), "wifi" | "mobile" | "sim" | "lock") {
                if tokens.len() == 2 {
                    return None;
                }
                if tokens[2].trim_start().starts_with('{') {
                    return Some(format!("{} {} <redacted>", tokens[0], tokens[1]));
                }
                if tokens.len() == 3 {
                    return None;
                }
                let action = tokens[2].to_lowercase();
                let non_sensitive_action = matches!(
                    action.as_str(),
                    "status"
                        | "scan"
                        | "set_enabled"
                        | "forget"
                        | "set_data_enabled"
                        | "set_data_roaming"
                );
                if area == "lock"
                    || !non_sensitive_action
                    || tokens[3..].iter().any(|t| contains_sensitive_key(t))
                {
                    return Some(format!(
                        "{} {} {} <redacted>",
                        tokens[0], tokens[1], tokens[2]
                    ));
                }
                return None;
            }
            if tokens[2..].iter().any(|t| contains_sensitive_key(t)) {
                return Some(format!("{} {} <redacted>", tokens[0], tokens[1]));
            }
            None
        }
        _ => None,
    }
}

/// Redact unparseable (e.g. unclosed-quote) sensitive commands so raw secrets or contact
/// payloads are never echoed in syntax-error results or audit events.
pub fn redact_unparsed_command(command: &str) -> Option<String> {
    let first = command.split_whitespace().next()?;
    let lower = first.to_lowercase();
    if matches!(
        lower.as_str(),
        "credential" | "credentials" | "contacts" | "settings" | "device"
    ) {
        Some(format!("{first} <redacted>"))
    } else {
        None
    }
}

fn contains_sensitive_key(token: &str) -> bool {
    let lower = token.to_lowercase();
    lower.contains("password") || lower.contains("pin") || lower.contains("puk")
}

/// Build a redacted audit payload for durable `metaagent.command.executed` records.
/// Successful phone-surface calls omit raw contact records, call transcripts, notification
/// bodies, and device state so PII/secrets never hit durable audit history.
pub fn audit_payload(tokens: &[String], result: &RuntimeToolResult) -> Value {
    if !result.ok {
        return result.payload.clone();
    }
    let surface = tokens
        .first()
        .map(|s| s.to_lowercase())
        .unwrap_or_else(|| "phone".into());
    let action = tokens
        .get(1)
        .filter(|s| !s.trim_start().starts_with('{'))
        .map(|s| s.to_lowercase())
        .unwrap_or_else(|| "default".into());
    json!({
        "surface": surface,
        "action": action,
        "payload_omitted": true,
    })
}

/// Parse a phone-surface room command (`calls`, `recents`, `contacts`, `notifications`,
/// `inbox`, `settings`, `device`) into a `chariox_kernel_request` JSON payload (`request` +
/// optional `kernel`). Returns `None` for any other command family.
pub fn command_request(tokens: &[String]) -> Option<Result<Value, DaemonError>> {
    let first = tokens.first()?.to_lowercase();
    match first.as_str() {
        "calls" | "recents" => Some(parse_calls(&tokens[1..])),
        "contacts" => Some(parse_contacts(&tokens[1..])),
        "notifications" | "inbox" => Some(parse_notifications(&tokens[1..])),
        "settings" | "device" => Some(parse_settings(&tokens[1..])),
        _ => None,
    }
}

fn invalid(msg: &str) -> DaemonError {
    crate::runtime::kernel_access::error(msg)
}

fn parse_optional_json(raw: Option<&str>, usage: &str) -> Result<Map<String, Value>, DaemonError> {
    let Some(raw) = raw else {
        return Ok(Map::new());
    };
    serde_json::from_str::<Value>(raw)
        .ok()
        .and_then(|v| match v {
            Value::Object(map) => Some(map),
            _ => None,
        })
        .ok_or_else(|| invalid(usage))
}

fn wrap_kernel_request(
    request: LocalDaemonRequest,
    kernel: Option<Value>,
    usage: &str,
) -> Result<Value, DaemonError> {
    let mut args = json!({ "request": request });
    if let Some(value) = kernel {
        let name = value
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| invalid(usage))?;
        args["kernel"] = Value::String(name.into());
    }
    Ok(args)
}

fn parse_calls(rest: &[String]) -> Result<Value, DaemonError> {
    let usage = "Usage: calls <history|read|delete|status> [arg] ['<json>'] (optional kernel in JSON). Active call actions use chariox.call.* tools.";
    let action = rest.first().map(String::as_str).unwrap_or("history");
    match action {
        "status" => {
            if rest.len() > 2 {
                return Err(invalid(usage));
            }
            let mut obj = parse_optional_json(rest.get(1).map(String::as_str), usage)?;
            let kernel = obj.remove("kernel");
            if !obj.is_empty() {
                return Err(invalid(usage));
            }
            wrap_kernel_request(
                LocalDaemonRequest::Call(CallRequest {
                    command: CallCommand::Status,
                }),
                kernel,
                usage,
            )
        }
        "history" | "recents" | "list" => {
            if rest.len() > 2 {
                return Err(invalid(usage));
            }
            let mut obj = parse_optional_json(rest.get(1).map(String::as_str), usage)?;
            let kernel = obj.remove("kernel");
            let before_ms = match obj.remove("before_ms") {
                None | Some(Value::Null) => None,
                Some(Value::Number(n)) => Some(n.as_u64().ok_or_else(|| invalid(usage))?),
                Some(_) => return Err(invalid(usage)),
            };
            let limit = match obj.remove("limit") {
                None | Some(Value::Null) => DEFAULT_CALL_HISTORY_LIMIT,
                Some(Value::Number(n)) => {
                    let raw = n.as_u64().ok_or_else(|| invalid(usage))?;
                    u32::try_from(raw)
                        .ok()
                        .filter(|v| (1..=CALL_HISTORY_MAX_LIMIT).contains(v))
                        .ok_or_else(|| invalid(usage))?
                }
                Some(_) => return Err(invalid(usage)),
            };
            if !obj.is_empty() {
                return Err(invalid(usage));
            }
            wrap_kernel_request(
                LocalDaemonRequest::Call(CallRequest {
                    command: CallCommand::History { before_ms, limit },
                }),
                kernel,
                usage,
            )
        }
        "read" => {
            let (call_id, mut obj) = match rest.len() {
                2 if rest[1].trim_start().starts_with('{') => {
                    let mut obj = parse_optional_json(Some(&rest[1]), usage)?;
                    let id = obj
                        .remove("call_id")
                        .and_then(|v| v.as_str().map(str::to_owned))
                        .filter(|s| !s.trim().is_empty())
                        .ok_or_else(|| invalid(usage))?;
                    (id, obj)
                }
                2 => (rest[1].clone(), Map::new()),
                3 => (rest[1].clone(), parse_optional_json(Some(&rest[2]), usage)?),
                _ => return Err(invalid(usage)),
            };
            let kernel = obj.remove("kernel");
            let after_seq = match obj.remove("after_seq") {
                None | Some(Value::Null) => 0,
                Some(Value::Number(n)) => n.as_u64().ok_or_else(|| invalid(usage))?,
                Some(_) => return Err(invalid(usage)),
            };
            if !obj.is_empty() {
                return Err(invalid(usage));
            }
            wrap_kernel_request(
                LocalDaemonRequest::Call(CallRequest {
                    command: CallCommand::Read { call_id, after_seq },
                }),
                kernel,
                usage,
            )
        }
        "delete" => {
            let call_id = rest
                .get(1)
                .filter(|id| rest.len() <= 3 && !id.trim().is_empty() && !id.starts_with('{'))
                .ok_or_else(|| invalid(usage))?
                .clone();
            let mut obj = parse_optional_json(rest.get(2).map(String::as_str), usage)?;
            let kernel = obj.remove("kernel");
            if !obj.is_empty() {
                return Err(invalid(usage));
            }
            wrap_kernel_request(
                LocalDaemonRequest::Call(CallRequest {
                    command: CallCommand::Delete { call_id },
                }),
                kernel,
                usage,
            )
        }
        _ => Err(invalid(usage)),
    }
}

fn parse_contacts(rest: &[String]) -> Result<Value, DaemonError> {
    let usage = "Usage: contacts <list|search|number|get|create|add|update|delete|duplicates> [arg] ['<json>'] (optional kernel in JSON)";
    let action = rest.first().map(String::as_str).unwrap_or("list");
    let (canonical_action, mut obj) = match action {
        "list" => {
            if rest.len() > 2 {
                return Err(invalid(usage));
            }
            (
                "list",
                parse_optional_json(rest.get(1).map(String::as_str), usage)?,
            )
        }
        "search" => {
            if rest.len() < 2 {
                return Err(invalid(usage));
            }
            if rest.len() == 2 && rest[1].trim_start().starts_with('{') {
                ("list", parse_optional_json(Some(&rest[1]), usage)?)
            } else {
                let mut obj = if rest.len() > 2
                    && rest.last().is_some_and(|s| s.trim_start().starts_with('{'))
                {
                    let map = parse_optional_json(rest.last().map(String::as_str), usage)?;
                    let query = rest[1..rest.len() - 1].join(" ");
                    let mut map = map;
                    map.insert("query".into(), Value::String(query));
                    map
                } else {
                    let mut map = Map::new();
                    map.insert("query".into(), Value::String(rest[1..].join(" ")));
                    map
                };
                if obj
                    .get("query")
                    .and_then(Value::as_str)
                    .is_none_or(|q| q.trim().is_empty())
                {
                    return Err(invalid(usage));
                }
                obj.entry("action")
                    .or_insert_with(|| Value::String("list".into()));
                ("list", obj)
            }
        }
        "number" => {
            if rest.len() < 2 {
                return Err(invalid(usage));
            }
            let mut map = Map::new();
            map.insert("number".into(), Value::String(rest[1..].join(" ")));
            ("by_number", map)
        }
        "duplicates" => {
            if rest.len() > 2 {
                return Err(invalid(usage));
            }
            (
                "maybe_one",
                parse_optional_json(rest.get(1).map(String::as_str), usage)?,
            )
        }
        "get" | "delete" => {
            let obj = match rest.len() {
                2 if rest[1].trim_start().starts_with('{') => {
                    parse_optional_json(Some(&rest[1]), usage)?
                }
                2 => {
                    let mut map = Map::new();
                    map.insert("id".into(), Value::String(rest[1].clone()));
                    map
                }
                3 => {
                    let mut map = parse_optional_json(Some(&rest[2]), usage)?;
                    map.insert("id".into(), Value::String(rest[1].clone()));
                    map
                }
                _ => return Err(invalid(usage)),
            };
            if obj
                .get("id")
                .and_then(Value::as_str)
                .is_none_or(|id| id.trim().is_empty())
            {
                return Err(invalid(usage));
            }
            (action, obj)
        }
        "create" | "add" => {
            if rest.len() != 2 {
                return Err(invalid(usage));
            }
            let mut details = parse_optional_json(Some(&rest[1]), usage)?;
            let mut obj = Map::new();
            if let Some(kernel) = details.remove("kernel") {
                obj.insert("kernel".into(), kernel);
            }
            obj.insert("contact".into(), Value::Object(details));
            ("create", obj)
        }
        "update" => {
            let obj = match rest.len() {
                2 if rest[1].trim_start().starts_with('{') => {
                    parse_optional_json(Some(&rest[1]), usage)?
                }
                3 if !rest[1].trim_start().starts_with('{') => {
                    let mut map = parse_optional_json(Some(&rest[2]), usage)?;
                    map.insert("id".into(), Value::String(rest[1].clone()));
                    map
                }
                _ => return Err(invalid(usage)),
            };
            if obj
                .get("id")
                .and_then(Value::as_str)
                .is_none_or(|id| id.trim().is_empty())
            {
                return Err(invalid(usage));
            }
            // The contact as it is to be, or both ends of the change.
            let mut fields = obj;
            let mut obj = Map::new();
            for name in ["kernel", "id", "was", "now"] {
                if let Some(value) = fields.remove(name) {
                    obj.insert(name.into(), value);
                }
            }
            if obj.contains_key("now") {
                if !fields.is_empty() {
                    return Err(invalid(usage));
                }
            } else {
                obj.insert("now".into(), Value::Object(fields));
            }
            ("update", obj)
        }
        _ => return Err(invalid(usage)),
    };
    let kernel = obj.remove("kernel");
    obj.insert("action".into(), Value::String(canonical_action.into()));
    let command: PersonContactsCommand =
        serde_json::from_value(Value::Object(obj)).map_err(|_| invalid(usage))?;
    wrap_kernel_request(
        LocalDaemonRequest::PersonContacts(PersonContactsRequest { command }),
        kernel,
        usage,
    )
}

fn parse_card_ids(
    rest: &[String],
    usage: &str,
) -> Result<(Vec<String>, Map<String, Value>), DaemonError> {
    match rest.len() {
        2 if rest[1].trim_start().starts_with('{') => {
            let mut obj = parse_optional_json(Some(&rest[1]), usage)?;
            let ids = obj
                .remove("card_ids")
                .and_then(|v| serde_json::from_value::<Vec<String>>(v).ok())
                .filter(|v| !v.is_empty())
                .ok_or_else(|| invalid(usage))?;
            Ok((ids, obj))
        }
        2 => Ok((vec![rest[1].clone()], Map::new())),
        3 => Ok((
            vec![rest[1].clone()],
            parse_optional_json(Some(&rest[2]), usage)?,
        )),
        _ => Err(invalid(usage)),
    }
}

fn parse_notifications(rest: &[String]) -> Result<Value, DaemonError> {
    let usage = "Usage: notifications <list|mark_read|dismiss|snooze|mute> [card_id] ['<json>'] (optional kernel in JSON)";
    let action = rest.first().map(String::as_str).unwrap_or("list");
    match action {
        "list" | "status" => {
            if rest.len() > 2 {
                return Err(invalid(usage));
            }
            let mut obj = parse_optional_json(rest.get(1).map(String::as_str), usage)?;
            let kernel = obj.remove("kernel");
            if !obj.is_empty() {
                return Err(invalid(usage));
            }
            wrap_kernel_request(
                LocalDaemonRequest::GetPersonInbox(GetPersonInboxRequest),
                kernel,
                usage,
            )
        }
        "mark_read" | "read" => {
            let (card_ids, mut obj) = parse_card_ids(rest, usage)?;
            let kernel = obj.remove("kernel");
            let read = match obj.remove("read") {
                None => true,
                Some(Value::Bool(b)) => b,
                Some(_) => return Err(invalid(usage)),
            };
            if !obj.is_empty() {
                return Err(invalid(usage));
            }
            wrap_kernel_request(
                LocalDaemonRequest::SetInboxCardState(SetInboxCardStateRequest {
                    card_ids,
                    change: InboxCardChange::Read { read },
                }),
                kernel,
                usage,
            )
        }
        "dismiss" => {
            let (card_ids, mut obj) = parse_card_ids(rest, usage)?;
            let kernel = obj.remove("kernel");
            if !obj.is_empty() {
                return Err(invalid(usage));
            }
            wrap_kernel_request(
                LocalDaemonRequest::SetInboxCardState(SetInboxCardStateRequest {
                    card_ids,
                    change: InboxCardChange::Dismiss {},
                }),
                kernel,
                usage,
            )
        }
        "snooze" => {
            let (card_ids, mut obj) = parse_card_ids(rest, usage)?;
            let kernel = obj.remove("kernel");
            let until_ms = match obj.remove("until_ms") {
                None | Some(Value::Null) => None,
                Some(Value::Number(n)) => Some(n.as_u64().ok_or_else(|| invalid(usage))?),
                Some(_) => return Err(invalid(usage)),
            };
            if !obj.is_empty() {
                return Err(invalid(usage));
            }
            wrap_kernel_request(
                LocalDaemonRequest::SetInboxCardState(SetInboxCardStateRequest {
                    card_ids,
                    change: InboxCardChange::Snooze { until_ms },
                }),
                kernel,
                usage,
            )
        }
        "mute" => {
            if rest.len() != 2 {
                return Err(invalid(usage));
            }
            let mut obj = parse_optional_json(Some(&rest[1]), usage)?;
            let kernel = obj.remove("kernel");
            let mute: SetInboxMuteRequest =
                serde_json::from_value(Value::Object(obj)).map_err(|_| invalid(usage))?;
            wrap_kernel_request(LocalDaemonRequest::SetInboxMute(mute), kernel, usage)
        }
        _ => Err(invalid(usage)),
    }
}

fn parse_settings(rest: &[String]) -> Result<Value, DaemonError> {
    let usage = "Usage: settings <areas|power|sound|display|bluetooth|mobile|wifi|airplane|lock|dnd|notifications> [action] ['<json>'] (optional kernel in JSON)";
    let area = rest.first().map(String::as_str).unwrap_or("areas");
    if area == "areas" {
        if rest.len() > 2 {
            return Err(invalid(usage));
        }
        let mut obj = parse_optional_json(rest.get(1).map(String::as_str), usage)?;
        let kernel = obj.remove("kernel");
        if !obj.is_empty() {
            return Err(invalid(usage));
        }
        return wrap_kernel_request(
            LocalDaemonRequest::Device(DeviceRequest {
                command: DeviceCommand::Areas,
            }),
            kernel,
            usage,
        );
    }
    let op = match area {
        "power" | "battery" => "power",
        "sound" | "volume" | "audio" => "sound",
        "display" | "brightness" | "screen" => "display",
        "bluetooth" => "bluetooth",
        "mobile" | "sim" => "mobile",
        "wifi" => "wifi",
        "airplane" => "airplane",
        "lock" => "lock",
        "dnd" | "notifications" => "notifications",
        _ => return Err(invalid(usage)),
    };
    let (action, mut obj) = match rest.len() {
        1 => ("status".to_string(), Map::new()),
        2 if rest[1].trim_start().starts_with('{') => {
            let mut map = parse_optional_json(Some(&rest[1]), usage)?;
            let act = map
                .remove("action")
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_else(|| "status".into());
            (act, map)
        }
        2 => (rest[1].clone(), Map::new()),
        3 => (rest[1].clone(), parse_optional_json(Some(&rest[2]), usage)?),
        _ => return Err(invalid(usage)),
    };
    let kernel = obj.remove("kernel");
    obj.insert("op".into(), Value::String(op.into()));
    obj.insert("action".into(), Value::String(action));
    let cmd: DeviceCommand =
        serde_json::from_value(Value::Object(obj)).map_err(|_| invalid(usage))?;
    // Never allow human-only lock PIN operations through the agent settings command.
    if matches!(
        cmd,
        DeviceCommand::Lock(
            LockCommand::Unlock { .. }
                | LockCommand::SetPin { .. }
                | LockCommand::ClearPin { .. }
                | LockCommand::Talk { .. }
                | LockCommand::CancelTalk
                | LockCommand::TalkTo { .. }
                | LockCommand::SetTalkWhileLocked { .. }
                | LockCommand::SetHeyPhoneWhileLocked { .. }
        )
    ) {
        return Err(invalid(
            "Screen-lock PIN unlock, set_pin, clear_pin and talk are human-only.",
        ));
    }
    if matches!(cmd, DeviceCommand::SignIns(_)) {
        return Err(invalid(
            "Signing in other devices is human-only, on the phone's own screen.",
        ));
    }
    wrap_kernel_request(
        LocalDaemonRequest::Device(DeviceRequest { command: cmd }),
        kernel,
        usage,
    )
}
