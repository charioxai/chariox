// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! A conversation with OpenCode 2: its messages and events, translated into
//! the kernel's own OpenCode types, and the requests of a turn.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::DaemonError;
use crate::provider::AgentExecutionMode;
use crate::session::PromptAttachment;

use super::events::{
    OpenCodeEvent, OpenCodePermissionRequest, OpenCodeQuestionInfo, OpenCodeQuestionOption,
    OpenCodeQuestionRequest,
};
use super::message::{OpenCodeMessage, OpenCodeMessageInfo, OpenCodePart};
use super::session::{OpenCodeSessionStatus, RECENT_MESSAGE_LIMIT};
use super::OpenCodeClient;

/// The kernel's hidden context of a conversation, under this name in OpenCode.
const CONTEXT_ENTRY: &str = "chariox";
/// OpenCode 2's own words for a tool call the person refused.
const DECLINED: &str = "The user declined this tool call";
/// Tool calls whose name and input are kept until they end; one turn has far fewer.
const MAX_OPEN_TOOLS: usize = 256;

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_string()
}

/// Version 2 renamed these tools; every screen of the kernel knows the older names.
fn tool_name(name: &str) -> &str {
    match name {
        "shell" => "bash",
        "subagent" => "task",
        other => other,
    }
}

fn tool_input(name: &str, input: &Value) -> Value {
    let mut input = input.clone();
    if matches!(name, "read" | "edit" | "write") {
        if let Some(fields) = input.as_object_mut() {
            if let Some(path) = fields.remove("path") {
                fields.insert("filePath".to_string(), path);
            }
        }
    }
    input
}

/// An error in the form whose names and codes the kernel classifies.
fn error_value(error: &Value) -> Value {
    let name = match error["type"].as_str().unwrap_or_default() {
        "aborted" => "MessageAbortedError",
        "context_overflow" => "ContextOverflowError",
        "compaction.failed" | "compaction_error" | "compaction_failed" => "CompactionError",
        _ if error["status"].is_u64() => "APIError",
        _ => "UnknownError",
    };
    let mut data = json!({"message": error["message"]});
    if error["status"].is_u64() {
        data["statusCode"] = error["status"].clone();
    }
    json!({"name": name, "data": data})
}

fn model_fields(info: &mut Value, model: &Value) {
    if model.is_object() {
        info["providerID"] = model["providerID"].clone();
        info["modelID"] = model["id"].clone();
        // "default" is OpenCode's word for no variant.
        if model["variant"]
            .as_str()
            .is_some_and(|variant| variant != "default")
        {
            info["variant"] = model["variant"].clone();
        }
    }
}

fn tool_state(name: &str, state: &Value, started: &Value, ended: &Value) -> Value {
    let status = match state["status"].as_str().unwrap_or_default() {
        "streaming" => "pending",
        other => other,
    };
    let content = state["content"].as_array().cloned().unwrap_or_default();
    let output = content
        .iter()
        .filter_map(|item| item["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let error = match state.pointer("/error/message").and_then(Value::as_str) {
        Some(DECLINED) => crate::provider::opencode_runtime::NATIVE_PERMISSION_DENIED,
        other => other.unwrap_or_default(),
    };
    json!({
        "status": status,
        // While it is still being written, the input is unfinished text.
        "input": if state["input"].is_object() { tool_input(name, &state["input"]) } else { Value::Null },
        "output": output,
        "metadata": state["metadata"],
        "error": error,
        "time": {"start": whole(started), "end": whole(ended)},
        "attachments": content.iter().filter(|item| item["type"] == "file").map(|item| json!({
            "type": "file", "mime": item["mime"], "url": item["uri"],
        })).collect::<Vec<_>>(),
    })
}

fn part(session: &str, message: &str, kind: &str, id: &str, fields: Value) -> Option<OpenCodePart> {
    let mut part = json!({
        "id": format!("{message}:{kind}:{id}"),
        "sessionID": session,
        "messageID": message,
        "type": kind,
    });
    for (name, value) in fields.as_object()? {
        part[name.as_str()] = value.clone();
    }
    serde_json::from_value(part).ok()
}

fn assistant_parts(session: &str, message: &Value) -> Vec<OpenCodePart> {
    let id = message["id"].as_str().unwrap_or_default();
    // OpenCode's events number the texts and the thoughts of a message each on their own.
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    message["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|content| {
            let kind = content["type"].as_str()?;
            if kind == "tool" {
                let name = tool_name(content["name"].as_str()?);
                let time = &content["time"];
                let state = tool_state(name, &content["state"], &time["ran"], &time["completed"]);
                return part(
                    session,
                    id,
                    kind,
                    content["id"].as_str()?,
                    json!({"tool": name, "state": state}),
                );
            }
            let ordinal = counts.entry(kind).or_default();
            let index = ordinal.to_string();
            *ordinal += 1;
            part(session, id, kind, &index, json!({"text": content["text"]}))
        })
        .collect()
}

/// OpenCode's messages, oldest first, in the kernel's form. A message no longer
/// names the one it answers: it belongs to the last one of the person before it.
fn messages(session: &str, listed: &[Value]) -> Vec<OpenCodeMessage> {
    let mut parent = None::<String>;
    listed
        .iter()
        .filter_map(|message| {
            let id = message["id"].as_str()?;
            let mut info = json!({"id": id, "sessionID": session, "role": message["type"]});
            match message["type"].as_str()? {
                "user" => parent = Some(id.to_string()),
                "assistant" => {
                    info["parentID"] = json!(parent);
                    model_fields(&mut info, &message["model"]);
                    for name in ["finish", "tokens"] {
                        if !message[name].is_null() {
                            info[name] = message[name].clone();
                        }
                    }
                    info["time"] = json!({"completed": whole(&message["time"]["completed"])});
                    let parts = assistant_parts(session, message);
                    if message["error"].is_object() {
                        // OpenCode stops a turn whose tool call was refused, and calls that an error too.
                        let refused = parts.iter().any(|part| {
                            part.state.as_ref().is_some_and(|state| {
                                state.error
                                    == crate::provider::opencode_runtime::NATIVE_PERMISSION_DENIED
                            })
                        });
                        if refused {
                            info["finish"] = json!("tool-calls");
                        } else {
                            info["error"] = error_value(&message["error"]);
                        }
                        if info["time"]["completed"].is_null() {
                            info["time"]["completed"] = json!(whole(&message["time"]["created"]));
                        }
                    }
                    return Some(OpenCodeMessage {
                        info: serde_json::from_value(info).ok()?,
                        parts,
                    });
                }
                _ => return None,
            }
            Some(OpenCodeMessage {
                info: serde_json::from_value(info).ok()?,
                parts: Vec::new(),
            })
        })
        .collect()
}

/// OpenCode's times may carry fractions; the kernel keeps whole milliseconds.
fn whole(time: &Value) -> Option<u64> {
    time.as_f64().map(|time| time as u64)
}

#[derive(Default)]
struct OpenTool {
    name: String,
    input: Value,
    started: Value,
}

/// Follows OpenCode 2's event stream; one per subscription.
#[derive(Default)]
pub struct EventTranslation {
    /// Conversation → the person's message its next reply answers.
    parents: BTreeMap<String, String>,
    /// Conversation → its current reply and that reply's model, named only when it begins.
    replies: BTreeMap<String, (String, Value)>,
    tools: BTreeMap<String, OpenTool>,
}

#[derive(Deserialize)]
struct Event {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    created: Value,
    #[serde(default)]
    data: Value,
}

impl EventTranslation {
    pub fn translate(&mut self, payload: &str) -> Vec<OpenCodeEvent> {
        let Ok(event) = serde_json::from_str::<Event>(payload) else {
            return Vec::new();
        };
        let data = &event.data;
        let Some(session) = data["sessionID"]
            .as_str()
            .or_else(|| data.pointer("/form/sessionID").and_then(Value::as_str))
        else {
            return Vec::new();
        };
        let reply = data["assistantMessageID"].as_str().unwrap_or_default();
        let ordinal = data["ordinal"].as_u64().unwrap_or(0).to_string();
        match event.kind.as_str() {
            "session.inbox.delivered" => {
                let id = text(&data["inboxID"]);
                self.parents.insert(session.to_string(), id.clone());
                self.message(session, &id, "user", json!({}))
            }
            "session.execution.started" => status(session, json!({"type": "busy"})),
            "session.execution.succeeded" | "session.execution.interrupted" => {
                self.replies.remove(session);
                status(session, json!({"type": "idle"}))
            }
            "session.execution.failed" => {
                let error = error_value(&data["error"]);
                let reply = self.replies.get(session).map(|(reply, _)| reply.clone());
                let mut events = match reply {
                    Some(reply) => self.message(
                        session,
                        &reply,
                        "assistant",
                        json!({"error": error, "time": {"completed": whole(&event.created)}}),
                    ),
                    None => vec![OpenCodeEvent::SessionError {
                        session_id: session.to_string(),
                        message: super::message::opencode_error_text(
                            &error,
                            data.pointer("/error/message")
                                .and_then(Value::as_str)
                                .unwrap_or("OpenCode could not finish this request."),
                        ),
                    }],
                };
                self.replies.remove(session);
                events.extend(status(session, json!({"type": "idle"})));
                events
            }
            "session.status" => status(session, data["status"].clone()),
            "session.retry.scheduled" => {
                let error = &data["error"];
                let mut retry = json!({"type": "retry", "attempt": data["attempt"],
                    "message": error["message"], "next": whole(&data["at"])});
                if error.to_string().contains("FreeUsageLimitError") {
                    retry["action"] = json!({"reason": "free_tier_limit"});
                }
                status(session, retry)
            }
            "session.step.started" => {
                let mut model = json!({});
                model_fields(&mut model, &data["model"]);
                self.replies
                    .insert(session.to_string(), (reply.to_string(), model));
                self.message(session, reply, "assistant", json!({}))
            }
            "session.step.ended" => self.message(
                session,
                reply,
                "assistant",
                json!({"finish": data["finish"], "tokens": data["tokens"],
                    "time": {"completed": whole(&event.created)}}),
            ),
            // What it used still counts; the end of the turn says why it stopped.
            "session.step.failed" => self.message(
                session,
                reply,
                "assistant",
                json!({"tokens": data["tokens"]}),
            ),
            "session.text.started" | "session.text.ended" => updated(part(
                session,
                reply,
                "text",
                &ordinal,
                json!({"text": text(&data["text"])}),
            )),
            "session.reasoning.started" | "session.reasoning.ended" => updated(part(
                session,
                reply,
                "reasoning",
                &ordinal,
                json!({"text": text(&data["text"])}),
            )),
            "session.text.delta" | "session.reasoning.delta" => {
                let kind = if event.kind == "session.text.delta" {
                    "text"
                } else {
                    "reasoning"
                };
                vec![OpenCodeEvent::MessagePartDelta {
                    session_id: session.to_string(),
                    message_id: reply.to_string(),
                    part_id: format!("{reply}:{kind}:{ordinal}"),
                    field: "text".to_string(),
                    delta: text(&data["delta"]),
                }]
            }
            kind if kind.starts_with("session.tool.") => {
                self.tool(kind, session, reply, data, &event.created)
            }
            "permission.asked" => vec![OpenCodeEvent::PermissionAsked {
                request: self.permission(session, data),
            }],
            "form.created" => parse_form_request(session, &data["form"])
                .map(|request| vec![OpenCodeEvent::QuestionAsked { request }])
                .unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    fn message(&self, session: &str, id: &str, role: &str, fields: Value) -> Vec<OpenCodeEvent> {
        let mut info = json!({"id": id, "sessionID": session, "role": role});
        let mut model = None;
        if role == "assistant" {
            info["parentID"] = json!(self.parents.get(session));
            model = self
                .replies
                .get(session)
                .filter(|(reply, _)| reply == id)
                .and_then(|(_, model)| model.as_object());
        }
        for (name, value) in model
            .into_iter()
            .flatten()
            .chain(fields.as_object().into_iter().flatten())
        {
            if !value.is_null() {
                info[name.as_str()] = value.clone();
            }
        }
        serde_json::from_value::<OpenCodeMessageInfo>(info)
            .map(|info| vec![OpenCodeEvent::MessageUpdated { info }])
            .unwrap_or_default()
    }

    fn tool(
        &mut self,
        kind: &str,
        session: &str,
        reply: &str,
        data: &Value,
        created: &Value,
    ) -> Vec<OpenCodeEvent> {
        let id = text(&data["id"]);
        let state = match kind {
            "session.tool.input.started" => {
                while self.tools.len() >= MAX_OPEN_TOOLS {
                    self.tools.pop_first();
                }
                self.tools.insert(
                    id.clone(),
                    OpenTool {
                        name: tool_name(data["name"].as_str().unwrap_or_default()).to_string(),
                        ..Default::default()
                    },
                );
                json!({"status": "streaming"})
            }
            "session.tool.called" => {
                if let Some(tool) = self.tools.get_mut(&id) {
                    tool.input = data["input"].clone();
                    tool.started = created.clone();
                }
                json!({"status": "running"})
            }
            "session.tool.progress" => {
                json!({"status": "running", "content": data["content"], "metadata": data["metadata"]})
            }
            "session.tool.success" => {
                json!({"status": "completed", "content": data["content"], "metadata": data["metadata"]})
            }
            "session.tool.failed" => json!({"status": "error", "content": data["content"],
                "metadata": data["metadata"], "error": data["error"]}),
            _ => return Vec::new(),
        };
        let ended = matches!(kind, "session.tool.success" | "session.tool.failed");
        // Called before this subscription began: the next look at the messages has it whole.
        let Some(tool) = self.tools.get(&id) else {
            return Vec::new();
        };
        let mut state = state;
        state["input"] = tool.input.clone();
        let end = if ended { created } else { &Value::Null };
        let event = updated(part(
            session,
            reply,
            "tool",
            &id,
            json!({"tool": tool.name, "state": tool_state(&tool.name, &state, &tool.started, end)}),
        ));
        if ended {
            self.tools.remove(&id);
        }
        event
    }

    fn permission(&self, session: &str, data: &Value) -> OpenCodePermissionRequest {
        let tool = data
            .pointer("/source/id")
            .and_then(Value::as_str)
            .and_then(|id| self.tools.get(id));
        let input = |name: &str| {
            tool.and_then(|tool| tool.input[name].as_str())
                .map(str::to_string)
        };
        let words = |name: &str| {
            data[name]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|value| value.as_str().map(str::to_string))
                .collect::<Vec<_>>()
        };
        OpenCodePermissionRequest {
            id: text(&data["id"]),
            session_id: session.to_string(),
            permission: tool_name(data["action"].as_str().unwrap_or_default()).to_string(),
            tool: None,
            message_id: data
                .pointer("/source/messageID")
                .and_then(Value::as_str)
                .map(str::to_string),
            command: input("command"),
            cwd: input("workdir"),
            reason: data["message"].as_str().map(str::to_string),
            patterns: words("resources"),
            session_patterns: words("save"),
        }
    }
}

fn parse_form_request(session: &str, form: &Value) -> Option<OpenCodeQuestionRequest> {
    let id = form["id"]
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty())?
        .to_string();
    let session_id = form["sessionID"]
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(session)
        .to_string();
    let title = form["title"]
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let questions = form["fields"]
        .as_array()?
        .iter()
        .enumerate()
        .filter_map(|(idx, field)| {
            let key = field["key"]
                .as_str()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("q{idx}"));
            let field_type = field["type"].as_str().unwrap_or("string");
            let header = field["title"]
                .as_str()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string);
            let question = field["description"]
                .as_str()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
                .or_else(|| header.clone())?;
            let mut options = field["options"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|option| {
                    let label = option["label"]
                        .as_str()
                        .or_else(|| option["value"].as_str())
                        .map(str::trim)
                        .filter(|value| !value.is_empty())?
                        .to_string();
                    let value = option["value"]
                        .as_str()
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| label.clone());
                    let description = option["description"]
                        .as_str()
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                        .map(str::to_string);
                    Some(OpenCodeQuestionOption {
                        value,
                        label,
                        description,
                    })
                })
                .collect::<Vec<_>>();
            if field_type == "boolean" && options.is_empty() {
                options.push(OpenCodeQuestionOption {
                    value: "true".into(),
                    label: "Yes".into(),
                    description: None,
                });
                options.push(OpenCodeQuestionOption {
                    value: "false".into(),
                    label: "No".into(),
                    description: None,
                });
            }
            let parsed_field_type = match field_type {
                "multiselect" => super::OpenCodeQuestionFieldType::MultiSelect,
                "boolean" => super::OpenCodeQuestionFieldType::Boolean,
                "number" => super::OpenCodeQuestionFieldType::Number,
                _ => super::OpenCodeQuestionFieldType::String,
            };
            Some(OpenCodeQuestionInfo {
                key,
                question,
                header,
                options,
                field_type: parsed_field_type,
                multiple: parsed_field_type == super::OpenCodeQuestionFieldType::MultiSelect,
                custom: field["custom"]
                    .as_bool()
                    .unwrap_or(parsed_field_type != super::OpenCodeQuestionFieldType::Boolean),
            })
        })
        .collect::<Vec<_>>();
    Some(OpenCodeQuestionRequest {
        id,
        session_id,
        title,
        questions,
        message_id: form
            .pointer("/metadata/tool/messageID")
            .and_then(Value::as_str)
            .map(str::to_string),
        call_id: form
            .pointer("/metadata/tool/id")
            .and_then(Value::as_str)
            .map(str::to_string),
    })
}

fn status(session: &str, status: Value) -> Vec<OpenCodeEvent> {
    serde_json::from_value::<OpenCodeSessionStatus>(status)
        .map(|status| {
            vec![OpenCodeEvent::SessionStatus {
                session_id: session.to_string(),
                status,
            }]
        })
        .unwrap_or_default()
}

fn updated(part: Option<OpenCodePart>) -> Vec<OpenCodeEvent> {
    part.map(|part| {
        vec![OpenCodeEvent::MessagePartUpdated {
            part: Box::new(part),
        }]
    })
    .unwrap_or_default()
}

impl OpenCodeClient {
    pub fn v2_recent_messages(
        &self,
        session_id: &str,
    ) -> Result<Vec<OpenCodeMessage>, DaemonError> {
        let mut listed: Vec<Value> = self.v2_data(&format!(
            "/api/session/{session_id}/message?limit={RECENT_MESSAGE_LIMIT}&order=desc"
        ))?;
        listed.reverse();
        Ok(messages(session_id, &listed))
    }

    pub fn v2_session_status(
        &self,
        session_id: &str,
    ) -> Result<OpenCodeSessionStatus, DaemonError> {
        // OpenCode lists the conversations at work and leaves out the idle ones.
        let active: BTreeMap<String, Value> = self.v2_data("/api/session/active")?;
        if !active.contains_key(session_id) {
            return Ok("idle".into());
        }
        let newest: Vec<Value> = self.v2_data(&format!(
            "/api/session/{session_id}/message?limit=1&order=desc"
        ))?;
        let Some(retry) = newest
            .first()
            .map(|message| &message["retry"])
            .filter(|retry| retry.is_object() && newest[0]["time"]["completed"].is_null())
        else {
            return Ok("busy".into());
        };
        let event = json!({"sessionID": session_id, "attempt": retry["attempt"],
            "at": retry["at"], "error": retry["error"]});
        let payload = json!({"type": "session.retry.scheduled", "data": event}).to_string();
        Ok(
            match EventTranslation::default().translate(&payload).pop() {
                Some(OpenCodeEvent::SessionStatus { status, .. }) => status,
                _ => "busy".into(),
            },
        )
    }

    pub fn v2_abort_session(&self, session_id: &str) -> Result<(), DaemonError> {
        self.v2_send(
            "POST",
            &format!("/api/session/{session_id}/interrupt"),
            None,
            "session_abort",
        )
    }

    pub fn v2_update_permissions(
        &self,
        session_id: &str,
        rules: &Value,
    ) -> Result<(), DaemonError> {
        self.v2_send(
            "PATCH",
            &format!("/api/session/{session_id}"),
            Some(&json!({"permissions": super::v2::permission_rules(rules)})),
            "session_permissions",
        )
    }

    pub fn v2_reply_permission(
        &self,
        session_id: &str,
        permission_id: &str,
        decision: &str,
    ) -> Result<(), DaemonError> {
        self.v2_send(
            "POST",
            &format!("/api/session/{session_id}/permission/{permission_id}/reply"),
            Some(&json!({"decision": decision})),
            "permission_reply",
        )
    }

    pub fn v2_list_questions(
        &self,
        session_id: &str,
    ) -> Result<Vec<OpenCodeQuestionRequest>, DaemonError> {
        let listed: Vec<Value> = self.v2_data(&format!("/api/session/{session_id}/form"))?;
        Ok(listed
            .iter()
            .filter_map(|item| parse_form_request(session_id, item))
            .collect())
    }

    pub fn v2_reply_question(
        &self,
        session_id: &str,
        form_id: &str,
        answer: &serde_json::Map<String, Value>,
    ) -> Result<(), DaemonError> {
        self.v2_send(
            "POST",
            &format!("/api/session/{session_id}/form/{form_id}/reply"),
            Some(&json!({ "answer": answer })),
            "form_reply",
        )
    }

    pub fn v2_reject_question(&self, session_id: &str, form_id: &str) -> Result<(), DaemonError> {
        self.v2_send(
            "DELETE",
            &format!("/api/session/{session_id}/form/{form_id}"),
            None,
            "form_cancel",
        )
    }

    /// The person's message; the conversation's agent, model and hidden context
    /// are set before it, because a message no longer carries them.
    #[allow(
        clippy::too_many_arguments,
        reason = "The values of one submitted prompt"
    )]
    pub fn v2_submit_prompt(
        &self,
        session_id: &str,
        message_id: &str,
        prompt: &str,
        attachments: &[PromptAttachment],
        hidden_system_context: Option<&str>,
        model: Option<(&str, &str)>,
        variant: Option<&str>,
        execution_mode: AgentExecutionMode,
        steering: bool,
        attachment_root: Option<&std::path::Path>,
    ) -> Result<(), DaemonError> {
        let session = format!("/api/session/{session_id}");
        if steering {
            // A turn that ended meanwhile takes no more words; they would start another one.
            if self.v2_session_status(session_id)?.kind == "idle" {
                return Err(DaemonError::OpenCodeSteerConflict);
            }
        } else {
            let agent = super::prompt_request::opencode_agent_for_execution_mode(execution_mode);
            self.v2_send(
                "POST",
                &format!("{session}/agent"),
                Some(&json!({"agent": agent})),
                "session_agent",
            )?;
            if let Some((provider, model)) = model {
                let mut selected = json!({"providerID": provider, "id": model});
                if let Some(variant) = variant.map(str::trim).filter(|value| !value.is_empty()) {
                    selected["variant"] = json!(variant);
                }
                self.v2_send(
                    "POST",
                    &format!("{session}/model"),
                    Some(&json!({"model": selected})),
                    "session_model",
                )?;
            }
        }
        let entry =
            format!("/api/experimental/session/{session_id}/instructions/entries/{CONTEXT_ENTRY}");
        match hidden_system_context
            .map(str::trim)
            .filter(|context| !context.is_empty())
        {
            Some(context) => self.v2_send(
                "PUT",
                &entry,
                Some(&json!({"value": context})),
                "session_context",
            )?,
            None if !steering => self.v2_send("DELETE", &entry, None, "session_context")?,
            None => {}
        }
        let prompt_text = crate::provider::prompt_attachments::append_file_attachment_references(
            prompt,
            attachments,
            attachment_root,
        );
        let mut body = json!({"id": message_id, "text": prompt_text,
            "delivery": if steering { "steer" } else { "queue" }});
        let picture_files: Vec<Value> = attachments
            .iter()
            .filter(|attachment| {
                crate::provider::prompt_attachments::is_picture_attachment(attachment)
            })
            .map(|attachment| json!({"uri": attachment.url(), "name": attachment.filename()}))
            .collect();
        if !picture_files.is_empty() {
            body["files"] = Value::Array(picture_files);
        }
        let (status, answer) =
            self.send_request("POST", &format!("{session}/prompt"), Some(&body))?;
        if status < 400 {
            return Ok(());
        }
        match super::http::provider_error_message(&answer) {
            Some(message) => Err(DaemonError::ProviderRefusal { message }),
            None => {
                Err(self
                    .protocol_error("session_prompt", format!("OpenCode returned HTTP {status}")))
            }
        }
    }
}

#[cfg(test)]
#[path = "v2_turn_tests.rs"]
mod tests;
