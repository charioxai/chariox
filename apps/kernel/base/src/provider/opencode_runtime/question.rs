//! OpenCode native `question` tool bridging into kernel `Question` cards.

use std::sync::Arc;

use crate::error::DaemonError;
use crate::provider::opencode_client::{OpenCodeQuestionInfo, OpenCodeQuestionRequest};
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
        return client.reject_question(state.session_id(), &request.id);
    };
    let Some(agent_id) = run.agent_instance_id() else {
        return client.reject_question(state.session_id(), &request.id);
    };
    if request.questions.is_empty() {
        return client.reject_question(state.session_id(), &request.id);
    }

    let origin = question_origin(run, state, request);
    let total = request.questions.len();
    let mut answer_map = serde_json::Map::with_capacity(total);
    for (index, question) in request.questions.iter().enumerate() {
        let card_prefix = format!("opencode-question-{}-{index}", request.id);
        match ask_single_question(
            bridge.as_ref(),
            run.session_id(),
            &card_prefix,
            agent_id,
            origin.clone(),
            question,
            index,
            total,
        )? {
            Some(values) => {
                let entry = if question.multiple {
                    serde_json::Value::Array(
                        values.into_iter().map(serde_json::Value::String).collect(),
                    )
                } else {
                    serde_json::Value::String(values.into_iter().next().unwrap_or_default())
                };
                answer_map.insert(question.key.clone(), entry);
            }
            None => {
                crate::logging::debug_with_fields(
                    "provider.opencode.question",
                    "cancelling opencode form request",
                    serde_json::json!({
                        "provider_run_id": provider_run_id,
                        "session_id": state.session_id(),
                        "form_id": request.id,
                    }),
                );
                let _ = client.reject_question(state.session_id(), &request.id);
                return Ok(());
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
    client.reply_question(state.session_id(), &request.id, &answer_map)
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
) -> Result<Option<Vec<String>>, DaemonError> {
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
        let resolution = bridge.request_blocking(session_id, interaction)?;
        let reply = resolution
            .reply
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        match (resolution.explicit_choice(), reply) {
            (Some(CANCEL_CHOICE_ID), _) => return Ok(None),
            (Some(DONE_CHOICE_ID), _) => break,
            (Some(choice_id), Some(reply)) => {
                chosen.push(reply.to_string());
                if !question.multiple
                    || choice_id == OTHER_ANSWER_ID
                    || chosen.len() == question.options.len()
                {
                    break;
                }
            }
            _ => return Ok(None),
        }
    }
    Ok(Some(chosen))
}

fn build_question_interaction(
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
    for option in &question.options {
        if let Some(description) = &option.description {
            message.push_str(&format!("\n\n{}: {description}", option.label));
        }
    }
    if !chosen.is_empty() {
        message.push_str(&format!("\n\nChosen: {}", chosen.join(", ")));
    }
    let mut choices = question
        .options
        .iter()
        .enumerate()
        .filter(|(_, option)| !chosen.contains(&option.value))
        .map(|(option_index, option)| {
            RuntimeInteractionChoice::new(
                format!("option-{option_index}"),
                option.label.clone(),
                option.value.clone(),
                None,
            )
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
    RuntimeInteraction::new(
        id,
        agent_id,
        RuntimeInteractionKind::Choice,
        RuntimeInteractionLevel::Info,
        title,
        message,
        choices,
        if question.custom {
            Some(RuntimeInteractionCustomChoice::new(
                OTHER_ANSWER_ID,
                "Other",
                None,
                Some(1),
                Some(OTHER_ANSWER_MAX_CHARS),
            ))
        } else {
            None
        },
        None,
        None,
    )
    .with_card_type("Question")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::opencode_client::OpenCodeQuestionOption;
    use crate::provider::run_actor::ProviderNativeInteractionResolution;
    use std::collections::VecDeque;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Mutex;

    struct ScriptedBridge {
        replies: Mutex<VecDeque<ProviderNativeInteractionResolution>>,
        seen: Mutex<Vec<RuntimeInteraction>>,
    }

    impl ProviderNativeInteractionBridge for ScriptedBridge {
        fn request_blocking(
            &self,
            _session_id: &str,
            interaction: RuntimeInteraction,
        ) -> Result<ProviderNativeInteractionResolution, DaemonError> {
            self.seen.lock().unwrap().push(interaction);
            Ok(self.replies.lock().unwrap().pop_front().unwrap_or(
                ProviderNativeInteractionResolution {
                    status: "timed_out".into(),
                    choice_id: None,
                    reply: None,
                    withdrawn: true,
                },
            ))
        }
    }

    fn spawn_capture_server() -> (String, std::thread::JoinHandle<(String, String)>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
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
            let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n");
            (first_line, body)
        });
        (format!("http://{addr}"), handle)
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
                    multiple: true,
                    custom: true,
                },
            ],
        }
    }

    #[test]
    fn multi_question_and_multiselect_replies_with_opencode_form_answer_map() {
        let (base_url, server) = spawn_capture_server();
        let (run, state) = test_run_and_state(base_url);
        let bridge = Arc::new(ScriptedBridge {
            replies: Mutex::new(VecDeque::from([
                ProviderNativeInteractionResolution {
                    status: "answered".into(),
                    choice_id: Some("option-1".into()),
                    reply: Some("Cobalt".into()),
                    withdrawn: false,
                },
                ProviderNativeInteractionResolution {
                    status: "answered".into(),
                    choice_id: Some("option-0".into()),
                    reply: Some("Mango".into()),
                    withdrawn: false,
                },
                ProviderNativeInteractionResolution {
                    status: "answered".into(),
                    choice_id: Some("option-2".into()),
                    reply: Some("Plum".into()),
                    withdrawn: false,
                },
                ProviderNativeInteractionResolution {
                    status: "answered".into(),
                    choice_id: Some("done".into()),
                    reply: Some("Done".into()),
                    withdrawn: false,
                },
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

        let seen = bridge.seen.lock().unwrap();
        assert_eq!(seen.len(), 4);
        assert_eq!(seen[0].card_type(), "Question");
        assert_eq!(seen[0].title(), Some("Color (1/2)"));
        assert_eq!(seen[1].title(), Some("Fruits (2/2)"));
        assert!(seen[2].message().contains("Chosen: Mango"));

        let (request_line, body) = server.join().unwrap();
        assert!(
            request_line.starts_with("POST /api/session/ses_1/form/frm_1/reply "),
            "unexpected request line: {request_line}"
        );
        let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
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
        let (base_url, server) = spawn_capture_server();
        let (run, state) = test_run_and_state(base_url);
        let bridge = Arc::new(ScriptedBridge {
            replies: Mutex::new(VecDeque::from([ProviderNativeInteractionResolution {
                status: "answered".into(),
                choice_id: Some("cancel".into()),
                reply: Some("cancel".into()),
                withdrawn: false,
            }])),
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

        let (request_line, _) = server.join().unwrap();
        assert!(
            request_line.starts_with("DELETE /api/session/ses_1/form/frm_cancel "),
            "unexpected cancel request line: {request_line}"
        );
    }
}
