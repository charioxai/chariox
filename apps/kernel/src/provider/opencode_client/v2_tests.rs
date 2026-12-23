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
            r#"{"data":[{"id":"opencode","name":"OpenCode"},{"id":"anthropic","name":"Anthropic"}]}"#,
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
        "POST /api/experimental/mcp/chariox/connect" => (204, ""),
        _ => (200, "<!doctype html><title>OpenCode</title>"),
    };
    (code, body.to_string())
}

impl Server {
    fn start() -> Self {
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
        assert!(client.is_version_2());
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
fn a_version_2_server_is_recognized_and_needs_its_password() {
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
    assert!(!client.is_version_2());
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
        .unwrap()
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
