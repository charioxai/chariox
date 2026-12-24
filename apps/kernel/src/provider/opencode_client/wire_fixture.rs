//! What OpenCode 2 answers when it is asked for its conversations, made from the kernel's own form
//! of statuses (`{"session": {"type": "busy"}}`) and messages (`[{"info": …, "parts": …}]`).

use serde_json::{json, Map, Value};

/// The answer to one of the reads of a conversation, or nothing for another request.
pub(crate) fn answer(request_line: &str, statuses: &Value, messages: &Value) -> Option<String> {
    let path = request_line.strip_prefix("GET ")?.split(' ').next()?;
    if path == "/api/session/active" {
        return Some(active(statuses));
    }
    let (session, rest) = path.strip_prefix("/api/session/")?.split_once('/')?;
    if !rest.starts_with("message?") {
        return None;
    }
    let mut listed = listed(messages);
    if rest.contains("limit=1&") {
        listed.truncate(1);
        let status = &statuses[session];
        if status["type"] == "retry" {
            if listed.is_empty() {
                listed.push(json!({"id": "retrying", "type": "assistant"}));
            }
            let free = status.pointer("/action/reason") == Some(&json!("free_tier_limit"));
            listed[0]["time"] = json!({});
            listed[0]["retry"] = json!({"attempt": status["attempt"], "at": status["next"], "error": {
                "type": if free { "FreeUsageLimitError" } else { "api_error" },
                "message": status["message"],
            }});
        }
    }
    Some(json!({ "data": listed }).to_string())
}

/// The answers to the reads of the model list: every named provider with its models, the first model
/// being OpenCode's own choice.
pub(crate) fn models(request_line: &str, providers: &[(&str, &[&str])]) -> Option<String> {
    let path = request_line.strip_prefix("GET ")?.split(' ').next()?;
    let mut models = providers.iter().flat_map(|(provider, models)| {
        models.iter().map(move |model| {
            json!({"id": model, "modelID": model, "providerID": provider, "name": model,
                "status": "active", "enabled": true, "variants": []})
        })
    });
    if path == "/api/config" {
        return Some("[]".into());
    }
    let data = match path {
        "/api/model" => models.collect(),
        "/api/model/default" => models.next().unwrap_or_default(),
        "/api/provider" => providers
            .iter()
            .map(|(provider, _)| json!({"id": provider, "name": provider}))
            .chain([json!({"id": crate::provider::opencode::MODEL_LIST_END, "name": "Chariox"})])
            .collect(),
        _ => return None,
    };
    Some(json!({ "data": data }).to_string())
}

/// OpenCode lists only the conversations at work.
fn active(statuses: &Value) -> String {
    let at_work: Map<String, Value> = statuses
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, status)| status["type"] != "idle")
        .map(|(session, _)| (session.clone(), json!({})))
        .collect();
    json!({ "data": at_work }).to_string()
}

/// Newest first. A reply names no message of the person; it stands behind the one it answers.
fn listed(messages: &Value) -> Vec<Value> {
    let mut listed = Vec::new();
    let mut asked = None;
    for message in messages.as_array().into_iter().flatten() {
        let info = &message["info"];
        if info["role"] == "user" {
            asked = info["id"].as_str().map(str::to_string);
        } else if info["parentID"].as_str() != asked.as_deref() {
            asked = info["parentID"].as_str().map(str::to_string);
            listed.push(json!({"id": asked, "type": "user"}));
        }
        let mut entry = json!({"id": info["id"], "type": info["role"], "time": info["time"]});
        for name in ["finish", "tokens"] {
            if !info[name].is_null() {
                entry[name] = info[name].clone();
            }
        }
        if info["modelID"].is_string() {
            entry["model"] = json!({"id": info["modelID"], "providerID": info["providerID"]});
        }
        if info["error"].is_object() {
            let data = &info["error"]["data"];
            entry["error"] = json!({"type": match info["error"]["name"].as_str() {
                Some("MessageAbortedError") => "aborted",
                Some("ContextOverflowError") => "context_overflow",
                _ => "api_error",
            }, "message": data["message"]});
            if data["statusCode"].is_u64() {
                entry["error"]["status"] = data["statusCode"].clone();
            }
        }
        entry["content"] = message["parts"]
            .as_array()
            .into_iter()
            .flatten()
            .map(content)
            .collect();
        listed.push(entry);
    }
    listed.reverse();
    listed
}

fn content(part: &Value) -> Value {
    if part["type"] != "tool" {
        return json!({"type": part["type"], "text": part["text"]});
    }
    let state = &part["state"];
    let mut told = json!({"status": state["status"], "input": state["input"],
        "metadata": state["metadata"], "content": [{"type": "text", "text": state["output"]}]});
    if state["error"].is_string() {
        told["error"] = json!({"message": state["error"]});
    }
    let id = part["id"].as_str().unwrap_or_default();
    let id = id.rsplit(':').next();
    json!({"type": "tool", "id": id, "name": part["tool"], "state": told,
        "time": {"ran": state["time"]["start"], "completed": state["time"]["end"]}})
}
