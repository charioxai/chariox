// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! OpenCode native `question` / `Form.ask` bridging into kernel interaction cards.

use std::sync::Arc;

use crate::error::DaemonError;
use crate::provider::opencode_client::{
    OpenCodeQuestionFieldType, OpenCodeQuestionInfo, OpenCodeQuestionRequest,
};
use crate::provider::run_actor::ProviderNativeInteractionBridge;
use crate::provider::{OpenCodeClient, RuntimeProviderRun};
use crate::session::{
    NativeInteractionOrigin, RuntimeInteraction, RuntimeInteractionChoice,
    RuntimeInteractionChoiceStyle, RuntimeInteractionCustomChoice, RuntimeInteractionKind,
    RuntimeInteractionLevel,
};

use super::OpenCodeRuntimeState;

const OTHER_ANSWER_ID: &str = "other";
const OTHER_ANSWER_MAX_CHARS: usize = 4000;
const DONE_CHOICE_ID: &str = "done";
const CANCEL_CHOICE_ID: &str = "cancel";

pub fn handle_question_request(
    run: &RuntimeProviderRun,
    state: &OpenCodeRuntimeState,
    provider_run_id: &str,
    native_interaction_bridge: Option<Arc<dyn ProviderNativeInteractionBridge>>,
    request: &OpenCodeQuestionRequest,
) -> Result<(), DaemonError> {
    crate::logging::debug_with_fields(
        "provider.opencode.question",
        "received opencode question request",
        serde_json::json!({
            "provider_run_id": provider_run_id,
            "session_id": state.session_id(),
            "request_id": request.id,
            "question_count": request.questions.len(),
        }),
    );
    let client = OpenCodeClient::new(provider_run_id, state.base_url())?;
    let Some(bridge) = native_interaction_bridge else {
        return reject_if_still_pending(&client, state.session_id(), &request.id);
    };
    let Some(agent_id) = run.agent_instance_id() else {
        return reject_if_still_pending(&client, state.session_id(), &request.id);
    };
    if request.questions.is_empty() {
        return reject_if_still_pending(&client, state.session_id(), &request.id);
    }

    let origin = question_origin(run, state, request);
    let total = request.questions.len();
    let mut answer_map = serde_json::Map::with_capacity(total);
    for (index, question) in request.questions.iter().enumerate() {
        let card_prefix = format!("opencode-question-{}-{index}", request.id);
        let outcome = ask_single_question(
            bridge.as_ref(),
            run.session_id(),
            &card_prefix,
            agent_id,
            origin.clone(),
            question,
            index,
            total,
            provider_run_id,
            state.base_url(),
            state.session_id(),
            &request.id,
        );
        match outcome {
            Ok(QuestionOutcome::Answered(values)) => match encode_field_answer(question, values) {
                Some(entry) => {
                    answer_map.insert(question.key.clone(), entry);
                }
                None => {
                    let _ = reject_if_still_pending(&client, state.session_id(), &request.id);
                    return Ok(());
                }
            },
            Ok(QuestionOutcome::Cancelled) => {
                crate::logging::debug_with_fields(
                    "provider.opencode.question",
                    "cancelling opencode form request",
                    serde_json::json!({
                        "provider_run_id": provider_run_id,
                        "session_id": state.session_id(),
                        "form_id": request.id,
                    }),
                );
                let _ = reject_if_still_pending(&client, state.session_id(), &request.id);
                return Ok(());
            }
            Ok(QuestionOutcome::SettledElsewhere) => {
                crate::logging::debug_with_fields(
                    "provider.opencode.question",
                    "opencode form already settled elsewhere",
                    serde_json::json!({
                        "provider_run_id": provider_run_id,
                        "session_id": state.session_id(),
                        "form_id": request.id,
                    }),
                );
                return Ok(());
            }
            Err(error) => {
                let _ = reject_if_still_pending(&client, state.session_id(), &request.id);
                return Err(error);
            }
        }
    }

    crate::logging::debug_with_fields(
        "provider.opencode.question",
        "replying to opencode form request",
        serde_json::json!({
            "provider_run_id": provider_run_id,
            "session_id": state.session_id(),
            "form_id": request.id,
            "answer_count": answer_map.len(),
        }),
    );
    match client.reply_question(state.session_id(), &request.id, &answer_map) {
        Ok(()) => Ok(()),
        Err(error) => {
            if !form_is_still_pending(&client, state.session_id(), &request.id) {
                return Ok(());
            }
            let _ = client.reject_question(state.session_id(), &request.id);
            Err(error)
        }
    }
}

enum QuestionOutcome {
    Answered(Vec<String>),
    Cancelled,
    SettledElsewhere,
}

fn form_is_still_pending(client: &OpenCodeClient, session_id: &str, form_id: &str) -> bool {
    match client.list_questions(session_id) {
        Ok(forms) => forms.iter().any(|form| form.id == form_id),
        // Treat a transient read failure as still pending so we do not prematurely withdraw a card.
        Err(_) => true,
    }
}

fn reject_if_still_pending(
    client: &OpenCodeClient,
    session_id: &str,
    form_id: &str,
) -> Result<(), DaemonError> {
    if !form_is_still_pending(client, session_id, form_id) {
        return Ok(());
    }
    client.reject_question(session_id, form_id)
}

fn encode_field_answer(
    question: &OpenCodeQuestionInfo,
    values: Vec<String>,
) -> Option<serde_json::Value> {
    match question.field_type {
        OpenCodeQuestionFieldType::MultiSelect => Some(serde_json::Value::Array(
            values.into_iter().map(serde_json::Value::String).collect(),
        )),
        OpenCodeQuestionFieldType::Boolean => {
            let raw = values.into_iter().next().unwrap_or_default();
            let normalized = raw.trim().to_ascii_lowercase();
            match normalized.as_str() {
                "true" | "yes" | "y" | "1" => Some(serde_json::Value::Bool(true)),
                "false" | "no" | "n" | "0" => Some(serde_json::Value::Bool(false)),
                _ => None,
            }
        }
        OpenCodeQuestionFieldType::Number => {
            let raw = values.into_iter().next().unwrap_or_default();
            let trimmed = raw.trim();
            if let Ok(integer) = trimmed.parse::<i64>() {
                Some(serde_json::Value::Number(integer.into()))
            } else if let Ok(float) = trimmed.parse::<f64>() {
                serde_json::Number::from_f64(float).map(serde_json::Value::Number)
            } else {
                None
            }
        }
        OpenCodeQuestionFieldType::String => Some(serde_json::Value::String(
            values.into_iter().next().unwrap_or_default(),
        )),
    }
}

fn question_origin(
    run: &RuntimeProviderRun,
    state: &OpenCodeRuntimeState,
    request: &OpenCodeQuestionRequest,
) -> Option<NativeInteractionOrigin> {
    let Some(message_id) = request.message_id.as_deref() else {
        return state
            .active_user_message_id
            .as_deref()
            .and_then(|_| state.native_approval_origin.clone());
    };
    let Some(parent) = state
        .message_parent_ids
        .get(message_id)
        .and_then(Option::as_deref)
    else {
        return state
            .active_user_message_id
            .as_deref()
            .and_then(|_| state.native_approval_origin.clone());
    };
    match state.active_user_message_id.as_deref() {
        Some(active) if state.matches_prompt_parent(Some(active), Some(parent)) => {
            state.native_approval_origin.clone()
        }
        Some(_) => None,
        None => Some(NativeInteractionOrigin::NativeTurn {
            provider_run_id: run.id().into(),
            native_turn_id: parent.into(),
        }),
    }
}

#[allow(clippy::too_many_arguments)]
fn ask_single_question(
    bridge: &dyn ProviderNativeInteractionBridge,
    session_id: &str,
    card_prefix: &str,
    agent_id: &str,
    origin: Option<NativeInteractionOrigin>,
    question: &OpenCodeQuestionInfo,
    index: usize,
    total: usize,
    provider_run_id: &str,
    base_url: &str,
    provider_session_id: &str,
    form_id: &str,
) -> Result<QuestionOutcome, DaemonError> {
    let mut chosen = Vec::<String>::new();
    for round in 0.. {
        let interaction = build_question_interaction(
            format!("{card_prefix}-{round}"),
            agent_id,
            question,
            index,
            total,
            &chosen,
        )
        .with_native_origin(origin.clone());
        let watch_run_id = provider_run_id.to_string();
        let watch_base_url = base_url.to_string();
        let watch_session_id = provider_session_id.to_string();
        let watch_form_id = form_id.to_string();
        let still_pending: Box<dyn Fn() -> bool + Send + Sync> = Box::new(move || {
            let Ok(client) = OpenCodeClient::new(&watch_run_id, &watch_base_url) else {
                return true;
            };
            form_is_still_pending(&client, &watch_session_id, &watch_form_id)
        });
        let resolution = bridge.request_blocking_while(session_id, interaction, still_pending)?;
        if resolution.withdrawn {
            let Ok(client) = OpenCodeClient::new(provider_run_id, base_url) else {
                return Ok(QuestionOutcome::Cancelled);
            };
            if !form_is_still_pending(&client, provider_session_id, form_id) {
                return Ok(QuestionOutcome::SettledElsewhere);
            }
            return Ok(QuestionOutcome::Cancelled);
        }
        let reply = resolution
            .reply
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        match (resolution.explicit_choice(), reply) {
            (Some(CANCEL_CHOICE_ID), _) => return Ok(QuestionOutcome::Cancelled),
            (Some(DONE_CHOICE_ID), _) => break,
            (Some(choice_id), Some(reply)) => {
                if question.field_type == OpenCodeQuestionFieldType::Number
                    && encode_field_answer(question, vec![reply.to_string()]).is_none()
                {
                    continue;
                }
                chosen.push(reply.to_string());
                if !question.multiple
                    || choice_id == OTHER_ANSWER_ID
                    || chosen.len() == question.options.len()
                {
                    break;
                }
            }
            _ => return Ok(QuestionOutcome::Cancelled),
        }
    }
    Ok(QuestionOutcome::Answered(chosen))
}

fn distinct_option_description(label: &str, description: Option<&str>) -> Option<String> {
    let trimmed = description?.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case(label.trim()) {
        return None;
    }
    Some(trimmed.to_string())
}

pub fn build_question_interaction(
    id: String,
    agent_id: &str,
    question: &OpenCodeQuestionInfo,
    index: usize,
    total: usize,
    chosen: &[String],
) -> RuntimeInteraction {
    let title = match (question.header.as_deref(), total > 1) {
        (Some(header), true) => Some(format!("{header} ({}/{})", index + 1, total)),
        (Some(header), false) => Some(header.to_string()),
        (None, true) => Some(format!("Question {} of {}", index + 1, total)),
        (None, false) => None,
    };
    let mut message = question.question.clone();
    if !chosen.is_empty() {
        message.push_str(&format!("\n\nChosen: {}", chosen.join(", ")));
    }
    let mut choices = question
        .options
        .iter()
        .enumerate()
        .filter(|(_, option)| !chosen.contains(&option.value))
        .map(|(option_index, option)| {
            let choice = RuntimeInteractionChoice::new(
                format!("option-{option_index}"),
                option.label.clone(),
                option.value.clone(),
                None,
            );
            match distinct_option_description(&option.label, option.description.as_deref()) {
                Some(description) => choice.with_description(description),
                None => choice,
            }
        })
        .collect::<Vec<_>>();
    if !chosen.is_empty() {
        choices.push(RuntimeInteractionChoice::new(
            DONE_CHOICE_ID,
            "Done",
            "Done",
            Some(RuntimeInteractionChoiceStyle::Primary),
        ));
    }
    choices.push(RuntimeInteractionChoice::new(
        CANCEL_CHOICE_ID,
        "Cancel",
        CANCEL_CHOICE_ID,
        Some(RuntimeInteractionChoiceStyle::Secondary),
    ));
    let allow_free_text = question.custom || question.options.is_empty();
    let custom_choice = if allow_free_text {
        let placeholder = if question.field_type == OpenCodeQuestionFieldType::Number {
            Some("Enter a number".to_string())
        } else {
            None
        };
        Some(RuntimeInteractionCustomChoice::new(
            OTHER_ANSWER_ID,
            "Other",
            placeholder,
            Some(1),
            Some(OTHER_ANSWER_MAX_CHARS),
        ))
    } else {
        None
    };
    // Registered card rule: `Question` cards always carry a free-text reply box; closed-choice
    // forms (`custom: false` with options, such as OpenCode's web-search consent) use `card_action`
    // so card_registry admits them cleanly without adding a free-text box or sudo auto-approval.
    let card_type = if allow_free_text {
        "Question"
    } else {
        "card_action"
    };
    RuntimeInteraction::new(
        id,
        agent_id,
        RuntimeInteractionKind::Choice,
        RuntimeInteractionLevel::Info,
        title,
        message,
        choices,
        custom_choice,
        None,
        None,
    )
    .with_card_type(card_type)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::opencode_client::OpenCodeQuestionOption;
    use crate::provider::run_actor::ProviderNativeInteractionResolution;
    use std::collections::VecDeque;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Mutex;

    struct ScriptedBridge {
        replies: Mutex<VecDeque<Result<ProviderNativeInteractionResolution, DaemonError>>>,
        seen: Mutex<Vec<RuntimeInteraction>>,
    }

    impl ProviderNativeInteractionBridge for ScriptedBridge {
        fn request_blocking(
            &self,
            _session_id: &str,
            interaction: RuntimeInteraction,
        ) -> Result<ProviderNativeInteractionResolution, DaemonError> {
            self.seen.lock().unwrap().push(interaction);
            self.replies.lock().unwrap().pop_front().unwrap_or_else(|| {
                Ok(ProviderNativeInteractionResolution {
                    status: "timed_out".into(),
                    choice_id: None,
                    reply: None,
                    files: Vec::new(),
                    withdrawn: true,
                })
            })
        }

        fn request_blocking_while(
            &self,
            session_id: &str,
            interaction: RuntimeInteraction,
            still_pending: Box<dyn Fn() -> bool + Send + Sync>,
        ) -> Result<ProviderNativeInteractionResolution, DaemonError> {
            if !still_pending() {
                self.seen.lock().unwrap().push(interaction);
                return Ok(ProviderNativeInteractionResolution {
                    status: "timed_out".into(),
                    choice_id: None,
                    reply: None,
                    files: Vec::new(),
                    withdrawn: true,
                });
            }
            self.request_blocking(session_id, interaction)
        }
    }

    fn read_http_request(stream: &mut std::net::TcpStream) -> (String, String) {
        let mut raw = Vec::new();
        let mut chunk = [0u8; 4096];
        let header_end = loop {
            let n = stream.read(&mut chunk).unwrap();
            if n == 0 {
                break raw.len();
            }
            raw.extend_from_slice(&chunk[..n]);
            if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };
        let header_text = String::from_utf8_lossy(&raw[..header_end]).into_owned();
        let content_len = header_text
            .lines()
            .find_map(|line| {
                let (k, v) = line.split_once(':')?;
                if k.eq_ignore_ascii_case("content-length") {
                    v.trim().parse::<usize>().ok()
                } else {
                    None
                }
            })
            .unwrap_or(0);
        while raw.len() < header_end + content_len {
            let n = stream.read(&mut chunk).unwrap();
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&chunk[..n]);
        }
        let first_line = header_text.lines().next().unwrap_or_default().to_string();
        let body =
            String::from_utf8_lossy(&raw[header_end..raw.len().min(header_end + content_len)])
                .into_owned();
        (first_line, body)
    }

    type FormServerHandle = (
        String,
        Arc<Mutex<Vec<(String, String)>>>,
        Arc<AtomicBool>,
        std::thread::JoinHandle<()>,
    );

    /// Mock OpenCode server that serves `GET /api/session/{id}/form` (reporting `form_id` while
    /// `pending` is true) and records all non-GET mutations (`POST .../reply`, `DELETE ...`).
    fn spawn_form_server(form_id: &'static str, pending: Arc<AtomicBool>) -> FormServerHandle {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_loop = Arc::clone(&stop);
        let mutations = Arc::new(Mutex::new(Vec::new()));
        let mutations_loop = Arc::clone(&mutations);
        let handle = std::thread::spawn(move || {
            while !stop_loop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream.set_nonblocking(false).unwrap();
                        let (first_line, body) = read_http_request(&mut stream);
                        if first_line.starts_with("GET /api/session/") {
                            let json = if pending.load(Ordering::Relaxed) {
                                format!(
                                    r#"{{"data":[{{"id":"{form_id}","sessionID":"ses_1","fields":[{{"key":"q0","title":"Q","type":"string"}}]}}]}}"#
                                )
                            } else {
                                r#"{"data":[]}"#.to_string()
                            };
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                                json.len(),
                                json
                            );
                            let _ = stream.write_all(resp.as_bytes());
                        } else {
                            mutations_loop.lock().unwrap().push((first_line, body));
                            let _ = stream
                                .write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n");
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        (format!("http://{addr}"), mutations, stop, handle)
    }

    fn test_run_and_state(base_url: String) -> (RuntimeProviderRun, OpenCodeRuntimeState) {
        let (_, rx) = std::sync::mpsc::channel();
        let request = crate::provider::LaunchProviderRequest::new(
            "session-q",
            "opencode",
            "opencode",
            "default",
            "opencode/big-pickle",
        )
        .with_agent_id("agent-q");
        let mut run = RuntimeProviderRun::new(
            "run-q",
            &request,
            crate::provider::ProviderLaunchResult {
                endpoint_mode: crate::provider::AgentEndpointMode::Managed,
                process_label: "opencode:test".into(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: std::collections::BTreeMap::new(),
                pty_env_remove: Vec::new(),
                structured_endpoint: Some(base_url.clone()),
                working_directory: None,
            },
        );
        run.mark_running();
        let state = OpenCodeRuntimeState::new(
            base_url,
            "ses_1".into(),
            crate::provider::opencode_client::OpenCodeEventSubscription::for_tests(rx),
        );
        (run, state)
    }

    fn sample_request(id: &str) -> OpenCodeQuestionRequest {
        OpenCodeQuestionRequest {
            id: id.into(),
            session_id: "ses_1".into(),
            title: Some("Questions".into()),
            message_id: None,
            call_id: None,
            questions: vec![
                OpenCodeQuestionInfo {
                    key: "q0".into(),
                    question: "Pick a color?".into(),
                    header: Some("Color".into()),
                    options: vec![
                        OpenCodeQuestionOption {
                            value: "Crimson".into(),
                            label: "Crimson".into(),
                            description: Some("Warm".into()),
                        },
                        OpenCodeQuestionOption {
                            value: "Cobalt".into(),
                            label: "Cobalt".into(),
                            description: None,
                        },
                    ],
                    field_type: OpenCodeQuestionFieldType::String,
                    multiple: false,
                    custom: true,
                },
                OpenCodeQuestionInfo {
                    key: "q1".into(),
                    question: "Pick fruits?".into(),
                    header: Some("Fruits".into()),
                    options: vec![
                        OpenCodeQuestionOption {
                            value: "Mango".into(),
                            label: "Mango".into(),
                            description: None,
                        },
                        OpenCodeQuestionOption {
                            value: "Pear".into(),
                            label: "Pear".into(),
                            description: None,
                        },
                        OpenCodeQuestionOption {
                            value: "Plum".into(),
                            label: "Plum".into(),
                            description: None,
                        },
                    ],
                    field_type: OpenCodeQuestionFieldType::MultiSelect,
                    multiple: true,
                    custom: true,
                },
            ],
        }
    }

    fn answered(
        choice_id: &str,
        reply: &str,
    ) -> Result<ProviderNativeInteractionResolution, DaemonError> {
        Ok(ProviderNativeInteractionResolution {
            status: "answered".into(),
            choice_id: Some(choice_id.into()),
            reply: Some(reply.into()),
            files: Vec::new(),
            withdrawn: false,
        })
    }

    #[test]
    fn multi_question_and_multiselect_replies_with_opencode_form_answer_map() {
        let pending = Arc::new(AtomicBool::new(true));
        let (base_url, mutations, stop, server) = spawn_form_server("frm_1", pending);
        let (run, state) = test_run_and_state(base_url);
        let bridge = Arc::new(ScriptedBridge {
            replies: Mutex::new(VecDeque::from([
                answered("option-1", "Cobalt"),
                answered("option-0", "Mango"),
                answered("option-2", "Plum"),
                answered("done", "Done"),
            ])),
            seen: Mutex::new(Vec::new()),
        });

        handle_question_request(
            &run,
            &state,
            "run-q",
            Some(bridge.clone()),
            &sample_request("frm_1"),
        )
        .expect("question request should reply cleanly");
        stop.store(true, Ordering::Relaxed);
        server.join().unwrap();

        let seen = bridge.seen.lock().unwrap();
        assert_eq!(seen.len(), 4);
        assert_eq!(seen[0].card_type(), "Question");
        assert_eq!(seen[0].title(), Some("Color (1/2)"));
        assert_eq!(seen[1].title(), Some("Fruits (2/2)"));
        assert!(seen[2].message().contains("Chosen: Mango"));

        let recorded = mutations.lock().unwrap();
        assert_eq!(recorded.len(), 1);
        assert!(
            recorded[0]
                .0
                .starts_with("POST /api/session/ses_1/form/frm_1/reply "),
            "unexpected request line: {}",
            recorded[0].0
        );
        let parsed: serde_json::Value = serde_json::from_str(&recorded[0].1).unwrap();
        assert_eq!(
            parsed,
            serde_json::json!({
                "answer": {
                    "q0": "Cobalt",
                    "q1": ["Mango", "Plum"]
                }
            })
        );
    }

    #[test]
    fn cancelling_question_card_cancels_opencode_form() {
        let pending = Arc::new(AtomicBool::new(true));
        let (base_url, mutations, stop, server) = spawn_form_server("frm_cancel", pending);
        let (run, state) = test_run_and_state(base_url);
        let bridge = Arc::new(ScriptedBridge {
            replies: Mutex::new(VecDeque::from([answered("cancel", "cancel")])),
            seen: Mutex::new(Vec::new()),
        });

        handle_question_request(
            &run,
            &state,
            "run-q",
            Some(bridge),
            &sample_request("frm_cancel"),
        )
        .expect("cancel should finish cleanly");
        stop.store(true, Ordering::Relaxed);
        server.join().unwrap();

        let recorded = mutations.lock().unwrap();
        assert_eq!(recorded.len(), 1);
        assert!(
            recorded[0]
                .0
                .starts_with("DELETE /api/session/ses_1/form/frm_cancel "),
            "unexpected cancel request line: {}",
            recorded[0].0
        );
    }

    #[test]
    fn closed_boolean_and_number_forms_use_card_action_and_send_typed_json_values() {
        let pending = Arc::new(AtomicBool::new(true));
        let (base_url, mutations, stop, server) = spawn_form_server("frm_typed", pending);
        let (run, state) = test_run_and_state(base_url);
        let bridge = Arc::new(ScriptedBridge {
            replies: Mutex::new(VecDeque::from([
                answered("option-0", "true"),
                answered("other", "42"),
            ])),
            seen: Mutex::new(Vec::new()),
        });
        let request = OpenCodeQuestionRequest {
            id: "frm_typed".into(),
            session_id: "ses_1".into(),
            title: Some("Web search".into()),
            message_id: None,
            call_id: None,
            questions: vec![
                OpenCodeQuestionInfo {
                    key: "allow".into(),
                    question: "Allow OpenCode to search the web?".into(),
                    header: Some("Web search".into()),
                    options: vec![
                        OpenCodeQuestionOption {
                            value: "true".into(),
                            label: "Yes".into(),
                            description: None,
                        },
                        OpenCodeQuestionOption {
                            value: "false".into(),
                            label: "No".into(),
                            description: None,
                        },
                    ],
                    field_type: OpenCodeQuestionFieldType::Boolean,
                    multiple: false,
                    custom: false,
                },
                OpenCodeQuestionInfo {
                    key: "limit".into(),
                    question: "Max results?".into(),
                    header: Some("Limit".into()),
                    options: Vec::new(),
                    field_type: OpenCodeQuestionFieldType::Number,
                    multiple: false,
                    custom: false,
                },
            ],
        };

        handle_question_request(&run, &state, "run-q", Some(bridge.clone()), &request)
            .expect("typed boolean + number form should succeed");
        stop.store(true, Ordering::Relaxed);
        server.join().unwrap();

        let seen = bridge.seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        // Closed-choice form uses card_action with no custom_choice so card_registry admits it.
        assert_eq!(seen[0].card_type(), "card_action");
        assert!(seen[0].custom_choice().is_none());
        // Number form with no preset options keeps a free-text input under Question.
        assert_eq!(seen[1].card_type(), "Question");
        assert!(seen[1].custom_choice().is_some());

        let recorded = mutations.lock().unwrap();
        assert_eq!(recorded.len(), 1);
        let parsed: serde_json::Value = serde_json::from_str(&recorded[0].1).unwrap();
        assert_eq!(
            parsed,
            serde_json::json!({
                "answer": {
                    "allow": true,
                    "limit": 42
                }
            })
        );
    }

    #[test]
    fn bridge_error_cancels_pending_opencode_form_instead_of_hanging() {
        let pending = Arc::new(AtomicBool::new(true));
        let (base_url, mutations, stop, server) = spawn_form_server("frm_err", pending);
        let (run, state) = test_run_and_state(base_url);
        let bridge = Arc::new(ScriptedBridge {
            replies: Mutex::new(VecDeque::from([Err(DaemonError::LocalTransport {
                operation: "test",
                message: "simulated card admission refusal".into(),
            })])),
            seen: Mutex::new(Vec::new()),
        });

        let err = handle_question_request(
            &run,
            &state,
            "run-q",
            Some(bridge),
            &sample_request("frm_err"),
        )
        .expect_err("bridge error should propagate");
        assert!(err.to_string().contains("simulated card admission refusal"));
        stop.store(true, Ordering::Relaxed);
        server.join().unwrap();

        let recorded = mutations.lock().unwrap();
        assert_eq!(recorded.len(), 1);
        assert!(recorded[0]
            .0
            .starts_with("DELETE /api/session/ses_1/form/frm_err "));
    }

    #[test]
    fn form_settled_elsewhere_closes_cleanly_without_sending_late_reply_or_cancel() {
        let pending = Arc::new(AtomicBool::new(false));
        let (base_url, mutations, stop, server) = spawn_form_server("frm_settled", pending);
        let (run, state) = test_run_and_state(base_url);
        let bridge = Arc::new(ScriptedBridge {
            replies: Mutex::new(VecDeque::new()),
            seen: Mutex::new(Vec::new()),
        });

        handle_question_request(
            &run,
            &state,
            "run-q",
            Some(bridge),
            &sample_request("frm_settled"),
        )
        .expect("already-settled form should return Ok without error");
        stop.store(true, Ordering::Relaxed);
        server.join().unwrap();

        assert!(
            mutations.lock().unwrap().is_empty(),
            "must not send a late POST or DELETE to an already-settled OpenCode form"
        );
    }

    #[test]
    fn question_card_keeps_option_descriptions_off_message_and_on_distinct_choices() {
        let question = OpenCodeQuestionInfo {
            key: "q0".into(),
            question: "Which address should I use?".into(),
            header: Some("Which address?".into()),
            options: vec![
                OpenCodeQuestionOption {
                    value: "sami.korhonen@example.invalid".into(),
                    label: "Sami Korhonen Test".into(),
                    description: Some("sami.korhonen@example.invalid".into()),
                },
                OpenCodeQuestionOption {
                    value: "Sani Korhonen Test".into(),
                    label: "Sani Korhonen Test".into(),
                    description: Some("  Sani Korhonen Test  ".into()),
                },
                OpenCodeQuestionOption {
                    value: "nora.work@example.invalid".into(),
                    label: "Work".into(),
                    description: None,
                },
            ],
            field_type: OpenCodeQuestionFieldType::String,
            multiple: false,
            custom: true,
        };

        let card = build_question_interaction("q-1".into(), "agent-q", &question, 0, 1, &[]);
        assert_eq!(
            card.message(),
            "Which address should I use?",
            "card message must carry only the question, not a paragraph of choice descriptions"
        );
        assert_eq!(
            card.choices()[0].description(),
            Some("sami.korhonen@example.invalid"),
            "distinct option description stays attached to the choice"
        );
        assert_eq!(
            card.choices()[1].description(),
            None,
            "description identical to the choice label is omitted"
        );
        assert_eq!(card.choices()[2].description(), None);
    }
}
