use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use super::*;
use crate::provider::opencode::server_access;

/// Answers like OpenCode 2.6.7: a password on everything under `/api`, and its
/// web page for every path it does not know. Ends with the test.
struct Server {
    endpoint: String,
    requests: Arc<Mutex<Vec<(String, Value)>>>,
}

const MODELS: &str = r#"{"location":{"directory":"/w"},"data":[
 {"id":"big-pickle","modelID":"big-pickle","providerID":"opencode","name":"Big Pickle","status":"active","enabled":true,
  "limit":{"context":200000,"output":32000},"variants":[{"id":"high"},{"id":"low"}],"cost":[],"time":{"released":0}},
 {"id":"old","modelID":"old","providerID":"opencode","name":"Old","status":"deprecated","enabled":false,
  "limit":{"context":1,"output":1},"variants":[]},
 {"id":"sonnet","modelID":"sonnet","providerID":"anthropic","name":"Sonnet","status":"active","enabled":true,
  "limit":{"context":200000,"input":180000,"output":64000},"variants":[]}]}"#;

fn answer(line: &str, look: usize) -> (u16, String) {
    let (code, body) = match line.split('?').next().unwrap_or(line) {
        "GET /api/info" => (200, r#"{"version":"2.6.7","pid":1}"#),
        "GET /api/model" if look < 2 => (200, r#"{"data":[]}"#),
        "GET /api/model" => (200, MODELS),
        "GET /api/model/default" => (
            200,
            r#"{"data":{"id":"big-pickle","providerID":"opencode"}}"#,
        ),
        "GET /api/provider" => (
            200,
            r#"{"data":[{"id":"opencode","name":"OpenCode"},{"id":"anthropic","name":"Anthropic"},{"id":"chariox-model-list-end"}]}"#,
        ),
        "GET /api/config" => (
            200,
            r#"[{"type":"directory","path":"/h"},
              {"type":"document","info":{"model":"anthropic/sonnet","default_agent":"plan"}},
              {"type":"document","info":{"model":{"providerID":"opencode","model":"big-pickle"},"default_agent":"build",
                "agents":{"build":{"model":"anthropic/sonnet#high"}}}}]"#,
        ),
        "GET /api/agent" => (
            200,
            r#"{"data":[{"id":"build","name":"Build","mode":"primary","hidden":false,"permissions":[
              {"action":"skill","resource":"*","effect":"allow"},{"action":"skill","resource":"secret*","effect":"deny"}]}]}"#,
        ),
        "GET /api/skill" => (
            200,
            r#"{"data":[{"id":"opencode","name":"opencode","description":"About","path":"skill://opencode/SKILL.md","content":"text"},
              {"id":"mine","name":"mine","path":"/w/.opencode/skill/mine/SKILL.md","content":"body"},
              {"id":"secret-one","name":"secret-one","path":"/w/s/SKILL.md","content":"body"},
              {"id":"late","name":"late","path":"/w/l/SKILL.md","content":""}]}"#,
        ),
        "GET /api/mcp" if look < 1 => (
            200,
            r#"{"data":[{"name":"chariox","status":{"status":"pending"}}]}"#,
        ),
        "GET /api/mcp" => (
            200,
            r#"{"data":[{"name":"chariox","status":{"status":"connected"}},{"name":"broken","status":{"status":"failed","error":"no such program"}}]}"#,
        ),
        "POST /api/session" => (200, r#"{"data":{"id":"ses_1"}}"#),
        "GET /api/session/active" => (200, r#"{"data":{"ses_1":{"type":"running"}}}"#),
        "POST /api/experimental/mcp/chariox/connect"
        | "POST /api/session/ses_1/agent"
        | "POST /api/session/ses_1/model"
        | "PATCH /api/session/ses_1"
        | "POST /api/session/ses_1/permission/per_1/reply"
        | "PUT /api/experimental/session/ses_1/instructions/entries/chariox"
        | "DELETE /api/experimental/session/ses_1/instructions/entries/chariox" => (204, ""),
        "POST /api/session/ses_1/prompt" => (200, r#"{"data":{"id":"msg_1"}}"#),
        "POST /api/session/ses_1/interrupt" => (200, r#"{"data":null}"#),
        "POST /api/session/ses_2/prompt" => (404, r#"{"message":"Session not found: ses_2"}"#),
        _ if line.contains("/session/ses_2") => (204, ""),
        "GET /api/session/ses_1/message" => (
            200,
            r#"{"data":[{"id":"a1","type":"assistant","time":{"created":1},"content":[],
              "retry":{"attempt":2,"at":9.5,"error":{"type":"api_error","status":503,"message":"Busy"}}},
              {"id":"m1","type":"user","text":"Hi"}]}"#,
        ),
        _ => (200, "<!doctype html><title>OpenCode</title>"),
    };
    (code, body.to_string())
}

impl Server {
    fn start() -> Self {
        Self::start_with(answer)
    }

    fn start_with(answer: fn(&str, usize) -> (u16, String)) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        server_access::remember_password(&endpoint, "made-up");
        let requests = Arc::new(Mutex::new(Vec::<(String, Value)>::new()));
        let log = requests.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut bytes = Vec::new();
                let (head, body) = loop {
                    let mut buffer = [0; 4096];
                    let count = stream.read(&mut buffer).unwrap();
                    bytes.extend_from_slice(&buffer[..count]);
                    let text = String::from_utf8_lossy(&bytes).into_owned();
                    let Some((head, body)) = text.split_once("\r\n\r\n") else {
                        continue;
                    };
                    let length = head
                        .lines()
                        .find_map(|line| line.strip_prefix("Content-Length: "))
                        .map_or(0, |value| value.parse().unwrap());
                    if body.len() >= length {
                        break (head.to_string(), body.to_string());
                    }
                };
                let line = head
                    .lines()
                    .next()
                    .unwrap()
                    .trim_end_matches(" HTTP/1.1")
                    .to_string();
                let allowed = head.contains("Authorization: Basic b3BlbmNvZGU6bWFkZS11cA==");
                let (code, reply) = if line.contains(" /api/") && !allowed {
                    (401, r#"{"message":"Unauthorized"}"#.to_string())
                } else {
                    let mut log = log.lock().unwrap();
                    let look = log.iter().filter(|(earlier, _)| *earlier == line).count();
                    log.push((
                        line.clone(),
                        serde_json::from_str(&body).unwrap_or(Value::Null),
                    ));
                    answer(&line, look)
                };
                write!(
                    stream,
                    "HTTP/1.1 {code} Reply\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                )
                .unwrap();
            }
        });
        Self { endpoint, requests }
    }

    fn healthy_client(&self) -> OpenCodeClient {
        let client = OpenCodeClient::new("run", &self.endpoint).unwrap();
        client.check_health().unwrap();
        client
    }

    fn sent(&self, line: &str) -> Vec<Value> {
        let requests = self.requests.lock().unwrap();
        requests
            .iter()
            .filter(|(sent, _)| sent == line)
            .map(|(_, body)| body.clone())
            .collect()
    }
}

#[test]
fn the_server_names_its_version_and_needs_its_password() {
    let server = Server::start();
    assert_eq!(
        server
            .healthy_client()
            .native_skill_server_version()
            .unwrap(),
        "2.6.7"
    );
    server_access::remember_password(&server.endpoint, "another");
    let client = OpenCodeClient::new("run", &server.endpoint).unwrap();
    assert!(client
        .check_health()
        .unwrap_err()
        .to_string()
        .contains("401"));
}

#[test]
fn the_model_list_waits_until_it_is_loaded_and_leaves_out_switched_off_models() {
    let server = Server::start();
    let catalog = server.healthy_client().provider_catalog().unwrap();
    assert_eq!(catalog.connected, ["anthropic", "opencode"]);
    assert_eq!(catalog.default["opencode"], "big-pickle");
    let opencode = &catalog.all[1];
    assert_eq!(opencode.name, "OpenCode");
    assert_eq!(
        opencode.models.keys().collect::<Vec<_>>(),
        ["big-pickle"],
        "a switched-off model cannot be chosen"
    );
    let model = &opencode.models["big-pickle"];
    assert_eq!(model.limit.as_ref().unwrap().context, 200_000);
    assert_eq!(model.variants.keys().collect::<Vec<_>>(), ["high", "low"]);
}

/// OpenCode 2.6.7 with a key and a provider in its settings: one model, the same one again for
/// 1 s, then all three.
fn in_steps(line: &str, look: usize) -> (u16, String) {
    let first =
        r#"{"data":[{"id":"sonnet","providerID":"anthropic","name":"Sonnet","enabled":true}]}"#;
    match line {
        "GET /api/model" if look < 5 => (200, first.to_string()),
        "GET /api/model" => (200, MODELS.to_string()),
        "GET /api/provider" if look < 5 => (200, r#"{"data":[{"id":"anthropic"}]}"#.to_string()),
        _ => answer(line, look),
    }
}

/// The same from a server whose settings allow no other provider, so it never shows the end mark.
fn in_steps_without_an_end(line: &str, look: usize) -> (u16, String) {
    match line {
        "GET /api/provider" => (200, r#"{"data":[{"id":"anthropic"}]}"#.to_string()),
        _ => in_steps(line, look),
    }
}

#[test]
fn a_model_list_that_stands_still_for_a_moment_is_not_taken_for_whole() {
    for (answer, looks) in [
        (in_steps as fn(&str, usize) -> (u16, String), 6..=6),
        (in_steps_without_an_end, 7..=30),
    ] {
        let server = Server::start_with(answer);
        let catalog = server.healthy_client().provider_catalog().unwrap();
        assert_eq!(catalog.connected, ["anthropic", "opencode"]);
        assert!(
            catalog
                .all
                .iter()
                .all(|provider| provider.id != crate::provider::opencode::MODEL_LIST_END),
            "the end mark is no provider to choose"
        );
        let asked = server.sent("GET /api/model").len();
        assert!(looks.contains(&asked), "{asked} looks");
    }
}

/// The end mark is there from the first look; a gateway of the settings answers 1 s later.
fn with_a_slow_gateway(line: &str, look: usize) -> (u16, String) {
    let gate = r#"{"id":"one","providerID":"gate","name":"One","enabled":true}"#;
    match line {
        "GET /api/model" if look < 4 => (200, MODELS.to_string()),
        "GET /api/model" => (200, MODELS.replace("\"data\":[", &format!("\"data\":[{gate},"))),
        "GET /api/config" => (
            200,
            r#"[{"type":"document","info":{"providers":{"gate":{"discovery":true}}}},
              {"type":"document","info":{"providers":{"chariox-model-list-end":{"name":"Chariox"}}}}]"#
                .to_string(),
        ),
        _ => answer(line, look),
    }
}

#[test]
fn models_a_gateway_adds_after_the_end_mark_are_not_missed() {
    let server = Server::start_with(with_a_slow_gateway);
    let catalog = server.healthy_client().provider_catalog().unwrap();
    assert_eq!(catalog.connected, ["anthropic", "gate", "opencode"]);

    // An agent waits for its own model only.
    for (model, looks) in [("opencode/big-pickle", 1), ("gate/one", 5)] {
        let server = Server::start_with(with_a_slow_gateway);
        let found = server.healthy_client().validated_model(Some(model));
        assert_eq!(found.unwrap().as_deref(), Some(model));
        assert_eq!(server.sent("GET /api/model").len(), looks, "{model}");
    }
}

#[test]
fn the_most_specific_settings_choose_the_default_model() {
    let defaults = Server::start()
        .healthy_client()
        .configured_defaults()
        .unwrap();
    assert_eq!(defaults.selected_agent.as_deref(), Some("build"));
    assert_eq!(defaults.model.as_deref(), Some("anthropic/sonnet"));
    assert_eq!(defaults.variant.as_deref(), Some("high"));
    assert_eq!(
        defaults.top_level_model.as_deref(),
        Some("opencode/big-pickle")
    );
}

#[test]
fn skills_keep_their_exposure_and_a_working_conversation_keeps_them_loaded() {
    use crate::skill::v2::NativeSkillExposure;
    let server = Server::start();
    let client = server.healthy_client();
    let skills = client
        .native_skill_candidates(Path::new("/w"), "build")
        .unwrap();
    let exposure = |name: &str| {
        let skill = skills.iter().find(|skill| skill.name == name).unwrap();
        (skill.exposure.clone(), skill.built_in_body.is_some())
    };
    assert_eq!(exposure("opencode"), (NativeSkillExposure::Confirmed, true));
    assert_eq!(exposure("mine"), (NativeSkillExposure::Confirmed, false));
    assert_eq!(
        exposure("secret-one"),
        (NativeSkillExposure::Disabled, false)
    );
    assert_eq!(exposure("late"), (NativeSkillExposure::Unverified, false));
    assert_eq!(
        server
            .sent("GET /api/skill?location%5Bdirectory%5D=%2Fw")
            .len(),
        1
    );
    assert!(!client
        .reload_stale_skills(Path::new("/w"), &skills, &[])
        .unwrap());
    assert!(server
        .sent("POST /api/location/reload?location%5Bdirectory%5D=%2Fw")
        .is_empty());
}

#[test]
fn an_agent_starts_with_its_tool_server_and_its_rules() {
    let server = Server::start();
    let client = server.healthy_client();
    client.connect_mcp_server("chariox").unwrap();
    let wait = |name| {
        client.wait_until_mcp_server_connected(
            name,
            Duration::from_secs(2),
            Duration::from_millis(5),
        )
    };
    wait("chariox").unwrap();
    assert!(wait("broken")
        .unwrap_err()
        .to_string()
        .contains("no such program"));
    let rules = json!([
        {"permission": "edit", "pattern": "*", "action": "ask"},
        {"permission": "write", "pattern": "*", "action": "ask"},
        {"permission": "bash", "pattern": "*", "action": "ask"},
        {"permission": "doom_loop", "pattern": "*", "action": "ask"},
        {"permission": "external_directory", "pattern": "*", "action": "ask"},
        {"permission": "task", "pattern": "*", "action": "deny"},
    ]);
    assert_eq!(client.create_session(Some(rules)).unwrap(), "ses_1");
    assert_eq!(
        server.sent("POST /api/session"),
        [json!({"permissions": [
            {"action": "edit", "resource": "*", "effect": "ask"},
            {"action": "shell", "resource": "*", "effect": "ask"},
            {"action": "external_directory", "resource": "*", "effect": "ask"},
            {"action": "subagent", "resource": "*", "effect": "deny"},
        ]})]
    );
}

#[test]
fn a_prompt_sets_agent_model_and_context_before_the_message() {
    let server = Server::start();
    let client = server.healthy_client();
    let submit = |session: &str, context: Option<&str>, steering: bool| {
        client.v2_submit_prompt(
            session,
            "msg_1",
            "Hello",
            &[],
            context,
            Some(("opencode", "big-pickle")),
            Some("high"),
            crate::provider::AgentExecutionMode::Plan,
            steering,
        )
    };
    submit("ses_1", Some("Hidden"), false).unwrap();
    assert_eq!(
        server.sent("POST /api/session/ses_1/agent"),
        [json!({"agent": "plan"})]
    );
    assert_eq!(
        server.sent("POST /api/session/ses_1/model"),
        [json!({"model": {"providerID": "opencode", "id": "big-pickle", "variant": "high"}})]
    );
    let entry = "/api/experimental/session/ses_1/instructions/entries/chariox";
    assert_eq!(
        server.sent(&format!("PUT {entry}")),
        [json!({"value": "Hidden"})]
    );
    submit("ses_1", None, false).unwrap();
    assert_eq!(
        server.sent(&format!("DELETE {entry}")).len(),
        1,
        "an earlier context does not stay"
    );
    submit("ses_1", None, true).unwrap();
    let sent = server.sent("POST /api/session/ses_1/prompt");
    assert_eq!(
        sent[0],
        json!({"id": "msg_1", "text": "Hello", "delivery": "queue"})
    );
    assert_eq!(sent[2]["delivery"], "steer");
    assert_eq!(
        server.sent("POST /api/session/ses_1/agent").len(),
        2,
        "words added to a turn change nothing about it"
    );
    assert!(matches!(
        submit("ses_2", None, true),
        Err(DaemonError::OpenCodeSteerConflict)
    ));
    assert!(submit("ses_2", None, false)
        .unwrap_err()
        .to_string()
        .contains("Session not found"));
}

#[test]
fn rules_answers_and_stop_use_the_new_form() {
    let server = Server::start();
    let client = server.healthy_client();
    client
        .update_session_permissions(
            "ses_1",
            json!([{"permission": "bash", "pattern": "cat *", "action": "allow"}]),
        )
        .unwrap();
    assert_eq!(
        server.sent("PATCH /api/session/ses_1"),
        [json!({"permissions": [{"action": "shell", "resource": "cat *", "effect": "allow"}]})]
    );
    client.reply_permission("ses_1", "per_1", "once").unwrap();
    assert_eq!(
        server.sent("POST /api/session/ses_1/permission/per_1/reply"),
        [json!({"decision": "once"})]
    );
    client.abort_session("ses_1").unwrap();
    assert_eq!(server.sent("POST /api/session/ses_1/interrupt").len(), 1);
    assert_eq!(client.session_status("ses_1").unwrap().kind, "retry");
    assert_eq!(client.session_status("ses_2").unwrap().kind, "idle");
    let listed = client.recent_messages("ses_1").unwrap();
    assert_eq!(listed[0].info.id, "m1", "oldest first");
}
