//! Broker methods for App-originated person notifications (`host.notify_person`)
//! and agent listing/prompting (`agents.list`, `agents.prompt`) (Row 1403).
//!
//! - `host.notify_person {title, body?, tag?}` -> `{ok: true, noticeId}`
//! - `agents.list {}` -> `{items: [{id, kind, name, roomId, roomName, machineName, status}]}`
//! - `agents.prompt {targetId, kind?, roomId?, machineId?, text, idempotencyKey?}` -> `{ok: true, promptId}`, or
//!   `{ok: true, promptId: null, awaiting: "person"}` while the person's first-use card for this
//!   App and agent is open (row 1473); `PERMISSION_DENIED` once the person denied it. A repeat
//!   under the same `idempotencyKey` sends nothing and gets the first answer. With another
//!   machine's `machineId`: `MACHINE_UNREACHABLE` (retryable) while it is off, and
//!   `PERMISSION_REQUIRED` when the person has not allowed it in the picker.
//!
//! `agents.*` requires signed manifest `capabilities.agents` (`read`/`select`/`activate`
//! to list; `activate` to prompt). App identity (`displayName`, `appId`) always comes
//! from the verified signed manifest, never from request fields.
use super::app_event_routing_broker::RoutingHostSlot;
use super::app_operation_budget::AppOperationBudget;
use super::state::app_agent_prompt_card::{AppPromptAnswer, AppPromptFailure, AppPromptSender};
use super::state::app_agent_remote_prompt::RemotePromptTarget;
use crate::agent::AgentState;
use crate::durable_state::{StoredNotice, APP_NOTIFY_NOTICE_PREFIX};
use crate::local::PersonInboxPriority;
use crate::session::SessionStatus;
use chariox_app_package::AssetAccess;
use chariox_app_runtime::{wire::RemoteError, worker_peer::BrokerRequest};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const MAX_NOTICE_TITLE_BYTES: usize = 256;
const MAX_NOTICE_BODY_BYTES: usize = 4 * 1024;
const MAX_NOTICE_TAG_BYTES: usize = 128;
const MAX_IDEMPOTENCY_KEY_BYTES: usize = 256;
const MAX_AGENT_PROMPT_BYTES: usize = 32 * 1024;

#[derive(Clone)]
pub(crate) struct AppAgentsBroker {
    owner: String,
    installation: String,
    app_id: String,
    app_display_name: String,
    declared: Vec<AssetAccess>,
    host: RoutingHostSlot,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct NotifyPersonParams {
    title: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    tag: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListAgentsParams {}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PromptAgentParams {
    target_id: String,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    room_id: Option<String>,
    /// The machine the agent is on, as `chariox.ui.pickAgent` gave it. Absent: this one.
    #[serde(default)]
    machine_id: Option<String>,
    text: String,
    #[serde(default)]
    idempotency_key: Option<String>,
}

impl AppAgentsBroker {
    pub(crate) fn new(
        owner: String,
        installation: String,
        app_id: String,
        app_display_name: String,
        declared: Vec<AssetAccess>,
        host: RoutingHostSlot,
    ) -> Self {
        Self {
            owner,
            installation,
            app_id,
            app_display_name,
            declared,
            host,
        }
    }

    fn allows_list(&self) -> bool {
        self.declared.iter().any(|access| {
            matches!(
                access,
                AssetAccess::Read | AssetAccess::Select | AssetAccess::Activate
            )
        })
    }

    fn allows_prompt(&self) -> bool {
        self.declared.contains(&AssetAccess::Activate)
    }

    pub(crate) async fn dispatch(&self, request: BrokerRequest) -> Result<Value, RemoteError> {
        let budget = AppOperationBudget::from_broker(&request);
        budget
            .check()
            .map_err(|_| error("APP_OPERATION_STOPPED", "App operation stopped", false))?;
        let host = self.host.get().ok_or_else(|| {
            error(
                "HOST_UNAVAILABLE",
                "Kernel runtime host is unavailable",
                true,
            )
        })?;
        match request.method.as_str() {
            "host.notify_person" => self.notify_person(&host.state, request.params),
            "agents.list" => self.list_agents(&host.state, request.params),
            "agents.prompt" => {
                self.prompt_agent(&host.state, request.params, request.deadline)
                    .await
            }
            _ => Err(error(
                "METHOD_UNAVAILABLE",
                "App capability is unavailable",
                false,
            )),
        }
    }

    fn notify_person(
        &self,
        state: &super::state::KernelRuntimeState,
        params: Value,
    ) -> Result<Value, RemoteError> {
        let input: NotifyPersonParams = serde_json::from_value(params)
            .map_err(|_| error("INVALID_ARGUMENT", "Invalid notify_person arguments", false))?;
        let title = input.title.trim();
        if title.is_empty() || title.contains('\n') || title.contains('\r') {
            return Err(error(
                "INVALID_ARGUMENT",
                "Notification title must be a single non-empty line",
                false,
            ));
        }
        if title.len() > MAX_NOTICE_TITLE_BYTES {
            return Err(error(
                "LIMIT_EXCEEDED",
                "Notification title exceeds length limit",
                false,
            ));
        }
        let body = match input.body {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.len() > MAX_NOTICE_BODY_BYTES {
                    return Err(error(
                        "LIMIT_EXCEEDED",
                        "Notification body exceeds length limit",
                        false,
                    ));
                }
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            }
            None => None,
        };
        let tag = match input.tag {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.len() > MAX_NOTICE_TAG_BYTES || trimmed.chars().any(char::is_control) {
                    return Err(error(
                        "INVALID_ARGUMENT",
                        "Notification tag is invalid or exceeds length limit",
                        false,
                    ));
                }
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            }
            None => None,
        };

        let created_at_ms = crate::session::unix_epoch_ms();
        let stamped_title = stamp_app_title(&self.app_display_name, title);
        let agent_id = format!("{APP_NOTIFY_NOTICE_PREFIX}{}", self.installation);
        let notice_id = if let Some(tag) = tag {
            let digest = format!("{:x}", Sha256::digest(tag.as_bytes()));
            let card_id = format!(
                "{APP_NOTIFY_NOTICE_PREFIX}{}:{}",
                self.installation,
                &digest[..16]
            );
            state
                .durable_state_store()
                .replace_person_notice(StoredNotice {
                    card_id: card_id.clone(),
                    owner_user_id: self.owner.clone(),
                    session_id: String::new(),
                    agent_id,
                    title: stamped_title,
                    body,
                    link: None,
                    priority: PersonInboxPriority::Normal,
                    created_at_ms,
                    read: false,
                    seen_at_ms: None,
                    folded: 0,
                })
                .map_err(|_| {
                    error(
                        "STORAGE_UNAVAILABLE",
                        "Could not store person notification",
                        true,
                    )
                })?;
            card_id
        } else {
            let card_id = format!(
                "{APP_NOTIFY_NOTICE_PREFIX}{created_at_ms}_{:016x}",
                rand::random::<u64>()
            );
            let stored = state
                .durable_state_store()
                .record_person_notice(StoredNotice {
                    card_id,
                    owner_user_id: self.owner.clone(),
                    session_id: String::new(),
                    agent_id,
                    title: stamped_title,
                    body,
                    link: None,
                    priority: PersonInboxPriority::Normal,
                    created_at_ms,
                    read: false,
                    seen_at_ms: None,
                    folded: 0,
                })
                .map_err(|_| {
                    error(
                        "STORAGE_UNAVAILABLE",
                        "Could not store person notification",
                        true,
                    )
                })?;
            stored.card_id
        };
        state.record_person_inbox_change();
        Ok(json!({
            "ok": true,
            "noticeId": notice_id,
        }))
    }

    fn list_agents(
        &self,
        state: &super::state::KernelRuntimeState,
        params: Value,
    ) -> Result<Value, RemoteError> {
        if !self.allows_list() {
            return Err(error(
                "CAPABILITY_DENIED",
                "Only an App from Chariox that declares capabilities.agents may list agents",
                false,
            ));
        }
        let _input: ListAgentsParams = serde_json::from_value(params)
            .map_err(|_| error("INVALID_ARGUMENT", "Invalid agents.list arguments", false))?;

        let sessions = state
            .list_inbox_session_snapshots()
            .into_iter()
            .filter(|session| {
                session.status() != SessionStatus::Ended
                    && state.acts_for_room_owner(session, &self.owner)
            })
            .collect::<Vec<_>>();

        let machine_name = state
            .machine_name()
            .map(|name| name.trim().to_owned())
            .unwrap_or_default();

        let mut items = Vec::new();
        for session in sessions {
            if let Some(assistant) = session.assistant() {
                let Some(agent) = session.agents().iter().find(|agent| {
                    !agent.archived() && !agent.hidden() && agent.parent_agent_id().is_none()
                }) else {
                    continue;
                };
                let name = match assistant.name.trim() {
                    "" => "Assistant".to_owned(),
                    trimmed => trimmed.to_owned(),
                };
                let status = if session.active_prompt_for_agent(agent.id()).is_some() {
                    "working"
                } else if agent.state() == AgentState::Error {
                    "error"
                } else if session.agent_is_waiting(agent.id())
                    || !session.active_interactions().is_empty()
                {
                    "waiting"
                } else {
                    "idle"
                };
                let sort_tier: u8 = if assistant.is_default() { 0 } else { 1 };
                items.push((
                    sort_tier,
                    String::new(),
                    name.to_ascii_lowercase(),
                    agent.id().to_owned(),
                    json!({
                        "id": agent.id(),
                        "kind": "assistant",
                        "name": name,
                        "roomId": session.id(),
                        "roomName": "",
                        "machineName": machine_name,
                        "status": status,
                    }),
                ));
                continue;
            }

            let room_name = session.alias().unwrap_or(session.id()).to_owned();
            for agent in session.agents() {
                if agent.archived() || agent.hidden() || agent.parent_agent_id().is_some() {
                    continue;
                }
                let name = agent
                    .alias()
                    .map(str::to_owned)
                    .unwrap_or_else(|| agent.agent_ref().to_owned());
                let status = if session.active_prompt_for_agent(agent.id()).is_some() {
                    "working"
                } else if agent.state() == AgentState::Error {
                    "error"
                } else if session.agent_is_waiting(agent.id()) {
                    "waiting"
                } else {
                    "idle"
                };
                items.push((
                    2u8,
                    room_name.to_ascii_lowercase(),
                    name.to_ascii_lowercase(),
                    agent.id().to_owned(),
                    json!({
                        "id": agent.id(),
                        "kind": "agent",
                        "name": name,
                        "roomId": session.id(),
                        "roomName": room_name,
                        "machineName": machine_name,
                        "status": status,
                    }),
                ));
            }
        }
        items.sort_by(|left, right| {
            left.0
                .cmp(&right.0)
                .then_with(|| left.1.cmp(&right.1))
                .then_with(|| left.2.cmp(&right.2))
                .then_with(|| left.3.cmp(&right.3))
        });
        let items = items.into_iter().map(|entry| entry.4).collect::<Vec<_>>();
        Ok(json!({ "items": items }))
    }

    async fn prompt_agent(
        &self,
        state: &super::state::KernelRuntimeState,
        params: Value,
        deadline: tokio::time::Instant,
    ) -> Result<Value, RemoteError> {
        if !self.allows_prompt() {
            return Err(error(
                "CAPABILITY_DENIED",
                "Only an App from Chariox that declares capabilities.agents with \"activate\" may prompt agents",
                false,
            ));
        }
        let input: PromptAgentParams = serde_json::from_value(params)
            .map_err(|_| error("INVALID_ARGUMENT", "Invalid agents.prompt arguments", false))?;
        let target_id = input.target_id.trim();
        let text = input.text.trim();
        if target_id.is_empty() || text.is_empty() {
            return Err(error(
                "INVALID_ARGUMENT",
                "targetId and text must be non-empty",
                false,
            ));
        }
        if text.len() > MAX_AGENT_PROMPT_BYTES {
            return Err(error(
                "LIMIT_EXCEEDED",
                "Prompt text exceeds length limit",
                false,
            ));
        }
        if input
            .idempotency_key
            .as_deref()
            .is_some_and(|key| key.is_empty() || key.len() > MAX_IDEMPOTENCY_KEY_BYTES)
        {
            return Err(error(
                "INVALID_ARGUMENT",
                "idempotencyKey must be 1 to 256 bytes",
                false,
            ));
        }
        if let Some(kind) = input.kind.as_deref() {
            if !matches!(kind, "assistant" | "agent") {
                return Err(error(
                    "INVALID_ARGUMENT",
                    "kind must be \"assistant\" or \"agent\"",
                    false,
                ));
            }
        }

        let sender = AppPromptSender {
            owner: self.owner.clone(),
            installation: self.installation.clone(),
            app_id: self.app_id.clone(),
            app_display_name: self.app_display_name.clone(),
        };
        if let Some(machine) = input
            .machine_id
            .as_deref()
            .map(str::trim)
            .filter(|machine| !machine.is_empty() && !state.is_this_machine(machine))
        {
            let room = input.room_id.as_deref().map(str::trim).unwrap_or_default();
            if room.is_empty() {
                return Err(error(
                    "INVALID_ARGUMENT",
                    "roomId is required for an agent on another machine",
                    false,
                ));
            }
            let sent = state.prompt_agent_on_machine(
                sender,
                RemotePromptTarget {
                    kernel: machine.to_owned(),
                    room: room.to_owned(),
                    agent: target_id.to_owned(),
                },
                text.to_owned(),
                input.idempotency_key,
            );
            return match tokio::time::timeout_at(deadline, sent).await {
                Ok(Ok(prompt_id)) => Ok(json!({ "ok": true, "promptId": prompt_id })),
                Ok(Err(failure)) => Err(error(
                    failure.code(),
                    failure.message(),
                    failure.retryable(),
                )),
                Err(_) => Err(error(
                    "APP_OPERATION_STOPPED",
                    "App operation timed out",
                    true,
                )),
            };
        }
        let prompt = state
            .app_agent_prompt(
                sender,
                target_id,
                input.room_id.as_deref(),
                text,
                input.idempotency_key,
            )
            .map_err(|(code, message)| error(code, message, false))?;

        // Row 1473: the person decides, once per App and agent, whether this App may message it.
        let answer = tokio::time::timeout_at(deadline, state.prompt_agent_for_app(prompt))
            .await
            .map_err(|_| error("APP_OPERATION_STOPPED", "App operation timed out", false))?
            .map_err(|failure| match failure {
                AppPromptFailure::Gate("LIMIT_EXCEEDED") => error(
                    "LIMIT_EXCEEDED",
                    "Too many messages to this agent are waiting for the person's answer",
                    true,
                ),
                AppPromptFailure::Gate(code) => error(
                    code,
                    "The message could not be held for the person's answer",
                    true,
                ),
                AppPromptFailure::Send(err) => error("PROMPT_FAILED", &err.to_string(), true),
            })?;
        match answer {
            AppPromptAnswer::Sent(prompt_id) => Ok(json!({ "ok": true, "promptId": prompt_id })),
            AppPromptAnswer::Held => {
                Ok(json!({ "ok": true, "promptId": null, "awaiting": "person" }))
            }
            AppPromptAnswer::Denied => Err(error(
                "PERMISSION_DENIED",
                "The person doesn't let this App message this agent; they can change it in Settings > Apps",
                false,
            )),
        }
    }
}

fn stamp_app_title(app_display_name: &str, title: &str) -> String {
    let prefix = format!("{app_display_name}: ");
    if title.starts_with(&prefix) {
        title.to_owned()
    } else {
        format!("{prefix}{title}")
    }
}

fn error(code: &str, message: &str, retryable: bool) -> RemoteError {
    RemoteError {
        code: code.into(),
        message: message.into(),
        retryable: Some(retryable),
    }
}

#[cfg(test)]
mod tests {
    use super::super::app_event_routing_broker::RoutingHost;
    use super::*;
    use crate::local::{LocalDaemonResponse, PersonInboxCardBody, PersonInboxNoticeOrigin};
    use crate::runtime::command::{KernelCaller, KernelCommandSource};
    use crate::runtime::event_catalog_control::AegsManagementHttpClient;
    use crate::session::{PromptOrigin, PromptQueueItem};
    use chariox_app_runtime::worker_peer::BrokerCancellation;
    use std::sync::Arc;
    use std::time::Duration;

    fn broker_for(
        state: &crate::runtime::state::KernelRuntimeState,
        owner: &str,
        declared: Vec<AssetAccess>,
    ) -> (AppAgentsBroker, Arc<RoutingHost>) {
        let host = Arc::new(RoutingHost {
            state: state.clone(),
            management: AegsManagementHttpClient::default(),
        });
        let slot = RoutingHostSlot::default();
        slot.attach(&host);
        let broker = AppAgentsBroker::new(
            owner.to_owned(),
            "inst-todo-1".into(),
            "com.chariox.todo".into(),
            "ToDo".into(),
            declared,
            slot,
        );
        (broker, host)
    }

    fn request(method: &str, params: Value) -> (impl Drop, BrokerRequest) {
        let (signal, cancellation) = BrokerCancellation::fixture();
        (
            signal,
            BrokerRequest {
                id: "req-1".into(),
                method: method.into(),
                params,
                deadline: tokio::time::Instant::now() + Duration::from_secs(5),
                cancellation,
                callers: vec![],
                open_calls: vec![],
            },
        )
    }

    async fn runtime_with_agent() -> (
        crate::test_support::TestTempDir,
        crate::runtime::state::KernelRuntimeState,
        crate::session::RuntimeSession,
        crate::agent::AgentInstance,
    ) {
        let (dir, _config, state, room, agent) = restartable_runtime_with_agent().await;
        (dir, state, room, agent)
    }

    async fn restartable_runtime_with_agent() -> (
        crate::test_support::TestTempDir,
        crate::DaemonConfig,
        crate::runtime::state::KernelRuntimeState,
        crate::session::RuntimeSession,
        crate::agent::AgentInstance,
    ) {
        let dir = crate::test_support::TestTempDir::new("app-agents-broker");
        let worktree = dir.path().to_string_lossy().into_owned();
        let mut config = crate::DaemonConfig::for_tests();
        config.machine_name_for_tests = Some("mobian".into());
        let mut app = crate::DaemonApp::bootstrap(config.clone()).expect("the kernel should boot");
        let mut sessions = crate::app::KernelSessionService::new(&mut app);
        sessions
            .create_session(crate::session::CreateSessionRequest::new(
                worktree.clone(),
                worktree,
            ))
            .expect("the Room should be created");
        let state = crate::runtime::router::CommandRouter::with_interactive_capacity(
            Arc::new(tokio::sync::Mutex::new(app)),
            1,
        )
        .runtime_state();
        let room = state.list_session_health_snapshots().pop().unwrap();
        let agent = state
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(room.id(), "dev-stub")
                    .with_alias("todo-assistant"),
            )
            .await
            .unwrap();
        (dir, config, state, room, agent)
    }

    #[tokio::test]
    async fn manifest_without_agents_capability_is_refused_for_list_and_prompt() {
        let (_dir, state, room, agent) = runtime_with_agent().await;
        let owner = room.owner_user_id().to_owned();

        // Empty capabilities.agents refuses both list and prompt.
        let (no_cap, _host1) = broker_for(&state, &owner, Vec::new());
        let (_s1, req1) = request("agents.list", json!({}));
        let list_err = no_cap.dispatch(req1).await.unwrap_err();
        assert_eq!(list_err.code, "CAPABILITY_DENIED");

        let (_s2, req2) = request(
            "agents.prompt",
            json!({
                "targetId": agent.id(),
                "kind": "assistant",
                "roomId": room.id(),
                "text": "Remind me to buy milk",
            }),
        );
        let prompt_err = no_cap.dispatch(req2).await.unwrap_err();
        assert_eq!(prompt_err.code, "CAPABILITY_DENIED");

        // Read-only capabilities.agents allows list, still refuses prompt.
        let (read_only, _host2) = broker_for(&state, &owner, vec![AssetAccess::Read]);
        let (_s3, req3) = request("agents.list", json!({}));
        let listed = read_only.dispatch(req3).await.unwrap();
        assert!(listed["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == agent.id()));
        let (_s4, req4) = request(
            "agents.prompt",
            json!({
                "targetId": agent.id(),
                "text": "Should fail without activate",
            }),
        );
        let prompt_err_read_only = read_only.dispatch(req4).await.unwrap_err();
        assert_eq!(prompt_err_read_only.code, "CAPABILITY_DENIED");
    }

    #[tokio::test]
    async fn manifest_with_agents_capability_lists_and_prompts_with_verified_app_origin() {
        let (_dir, state, room, agent) = runtime_with_agent().await;
        let owner = room.owner_user_id().to_owned();

        let (broker, _host) = broker_for(
            &state,
            &owner,
            vec![AssetAccess::Read, AssetAccess::Activate],
        );

        let (_s1, req1) = request("agents.list", json!({}));
        let listed = broker.dispatch(req1).await.unwrap();
        let items = listed["items"].as_array().unwrap();
        let target_entry = items
            .iter()
            .find(|item| item["id"] == agent.id())
            .expect("spawned dev-stub agent must appear in agents.list");
        assert_eq!(target_entry["roomId"], room.id());
        assert_eq!(target_entry["kind"], "agent");
        assert_eq!(target_entry["name"], "todo-assistant");

        let (_s2, req2) = request(
            "agents.prompt",
            json!({
                "targetId": agent.id(),
                "kind": "agent",
                "roomId": room.id(),
                "text": "Task due: Prepare investor demo slides",
            }),
        );
        let prompted = broker.dispatch(req2).await.unwrap();
        assert_eq!(prompted["ok"], true);
        // Row 1473: the App's first message to this agent waits on the person's card.
        assert_eq!(prompted["awaiting"], "person");
        let cards = open_cards(&state, room.id()).await;
        let [card] = cards.as_slice() else {
            panic!("one first-use card");
        };
        state
            .answer_app_agent_prompt_card(room.id(), card, "allow_once", &owner)
            .unwrap();

        // Verify the submitted prompt carries the kernel-stamped App origin label and Notification origin.
        let item = sent_prompts(&state, room.id(), agent.id(), 1)
            .await
            .remove(0);
        assert_eq!(item.prompt_origin(), PromptOrigin::Notification);
        assert!(
            item.prompt()
                .starts_with("[App: ToDo (com.chariox.todo)]\n"),
            "prompt must carry verified App origin label: {:?}",
            item.prompt()
        );
        assert!(item.prompt().contains("Prepare investor demo slides"));

        // Foreign owner cannot prompt this owner's agent.
        let (other_owner_broker, _host_other) = broker_for(
            &state,
            "other-user",
            vec![AssetAccess::Read, AssetAccess::Activate],
        );
        let (_s3, req3) = request(
            "agents.prompt",
            json!({
                "targetId": agent.id(),
                "text": "Unauthorized prompt",
            }),
        );
        let err = other_owner_broker.dispatch(req3).await.unwrap_err();
        assert_eq!(err.code, "AGENT_NOT_FOUND");
    }

    #[tokio::test]
    async fn host_notify_person_posts_fyi_notice_visible_in_person_inbox_and_supports_tag_dedupe() {
        let state = crate::test_support::allocation::runtime_with_rooms(1);
        let room = state.list_session_health_snapshots().pop().unwrap();
        let owner = room.owner_user_id().to_owned();

        // Notice works even without capabilities.agents.
        let (broker, _host) = broker_for(&state, &owner, Vec::new());

        // Multiline title is rejected.
        let (_s1, req1) = request("host.notify_person", json!({ "title": "Line 1\nLine 2" }));
        let bad = broker.dispatch(req1).await.unwrap_err();
        assert_eq!(bad.code, "INVALID_ARGUMENT");

        // Post tagged notice, then update with same tag (must deduplicate to 1 noticeId).
        let (_s2, req2) = request(
            "host.notify_person",
            json!({
                "title": "Buy coffee beans",
                "body": "Due at 10:00",
                "tag": "task-42",
            }),
        );
        let first = broker.dispatch(req2).await.unwrap();
        assert_eq!(first["ok"], true);
        let notice_id = first["noticeId"].as_str().unwrap().to_owned();

        let (_s3, req3) = request(
            "host.notify_person",
            json!({
                "title": "Buy coffee beans (updated)",
                "body": "Due at 10:15",
                "tag": "task-42",
            }),
        );
        let second = broker.dispatch(req3).await.unwrap();
        assert_eq!(second["noticeId"], notice_id);

        // Verify notice projects into PersonInbox (Notification Center) stamped with App display name.
        let caller = KernelCaller {
            user_id: Some(owner),
            ..KernelCaller::for_source(&KernelCommandSource::DaemonBackground)
        };
        let LocalDaemonResponse::PersonInbox { cards, .. } =
            crate::runtime::person_inbox::execute_person_inbox_request(&state, &caller).unwrap()
        else {
            panic!("expected PersonInbox response");
        };
        let matching: Vec<_> = cards
            .iter()
            .filter(|card| card.card_id == notice_id)
            .collect();
        assert_eq!(
            matching.len(),
            1,
            "tagged notice should appear once: {cards:?}"
        );
        let PersonInboxCardBody::Notice(notice) = &matching[0].body else {
            panic!("expected Notice card body");
        };
        assert_eq!(notice.origin, PersonInboxNoticeOrigin::Kernel);
        assert_eq!(notice.title, "ToDo: Buy coffee beans (updated)");
        assert_eq!(notice.body.as_deref(), Some("Due at 10:15"));
    }

    #[tokio::test]
    async fn agents_list_and_prompt_expose_real_assistants_by_name_and_exclude_non_assistant_hidden_rooms(
    ) {
        let dir = crate::test_support::TestTempDir::new("app-agents-real-assistants");
        let worktree = dir.path().to_string_lossy().into_owned();
        let mut config = crate::DaemonConfig::for_tests();
        config.machine_name_for_tests = Some("mobian".into());
        let mut app = crate::DaemonApp::bootstrap(config).expect("the kernel should boot");

        let dev_stub_defaults = crate::session::SessionAgentDefaults {
            provider: "dev-stub".into(),
            ..crate::session::SessionAgentDefaults::default()
        };

        // 1. Regular visible Room in the default project: must be listed as kind="agent", NOT "assistant".
        let (regular_room, regular_agent) = app
            .create_session(
                crate::session::CreateSessionRequest::new(worktree.clone(), worktree.clone())
                    .with_alias("mobian-6")
                    .with_agent_defaults(dev_stub_defaults.clone()),
            )
            .expect("regular room should be created");

        // 2. Non-default real Row 1134 Assistant (hidden backing Room with assistant metadata).
        let mut planner_req =
            crate::session::CreateSessionRequest::new(worktree.clone(), worktree.clone())
                .with_hidden(true)
                .with_agent_defaults(dev_stub_defaults.clone());
        planner_req.assistant = Some(crate::session::SessionAssistant::new("Planner".into()));
        let (planner_room, planner_agent) = app
            .create_session(planner_req)
            .expect("planner assistant room should be created");

        // 3. Default real Row 1134 Assistant (must sort first, using its Assistant name, not agent-1).
        let mut chief_meta = crate::session::SessionAssistant::new("Chief of Staff".into());
        chief_meta.default_since_ms = Some(1_000);
        let mut chief_req =
            crate::session::CreateSessionRequest::new(worktree.clone(), worktree.clone())
                .with_hidden(true)
                .with_agent_defaults(dev_stub_defaults.clone());
        chief_req.assistant = Some(chief_meta);
        let (chief_room, chief_agent) = app
            .create_session(chief_req)
            .expect("chief assistant room should be created");

        // 4. Internal non-assistant hidden Room: must stay excluded from list AND refused by prompt.
        let (hidden_room, hidden_agent) = app
            .create_session(
                crate::session::CreateSessionRequest::new(worktree.clone(), worktree)
                    .with_hidden(true)
                    .with_agent_defaults(dev_stub_defaults),
            )
            .expect("internal hidden room should be created");

        let owner = regular_room.owner_user_id().to_owned();
        let state = crate::runtime::router::CommandRouter::with_interactive_capacity(
            Arc::new(tokio::sync::Mutex::new(app)),
            1,
        )
        .runtime_state();
        let (broker, _host) = broker_for(
            &state,
            &owner,
            vec![AssetAccess::Read, AssetAccess::Activate],
        );

        let (_s1, list_req) = request("agents.list", json!({}));
        let listed = broker.dispatch(list_req).await.unwrap();
        let items = listed["items"].as_array().unwrap();

        // Exact ordering: default real Assistant -> other real Assistant -> regular Room agent.
        assert_eq!(items.len(), 3, "unexpected listed targets: {items:#?}");

        assert_eq!(items[0]["id"], chief_agent.id());
        assert_eq!(items[0]["kind"], "assistant");
        assert_eq!(items[0]["name"], "Chief of Staff");
        assert_eq!(items[0]["roomId"], chief_room.id());
        assert_eq!(items[0]["roomName"], "");
        assert_eq!(items[0]["machineName"], "mobian");

        assert_eq!(items[1]["id"], planner_agent.id());
        assert_eq!(items[1]["kind"], "assistant");
        assert_eq!(items[1]["name"], "Planner");
        assert_eq!(items[1]["roomId"], planner_room.id());
        assert_eq!(items[1]["roomName"], "");
        assert_eq!(items[1]["machineName"], "mobian");

        assert_eq!(items[2]["id"], regular_agent.id());
        assert_eq!(items[2]["kind"], "agent");
        assert_eq!(items[2]["roomId"], regular_room.id());
        assert_eq!(items[2]["roomName"], "mobian-6");
        assert_eq!(items[2]["machineName"], "mobian");

        assert!(
            items.iter().all(|item| item["id"] != hidden_agent.id()),
            "internal non-assistant hidden room must not appear in agents.list: {items:#?}"
        );

        // Prompting a real Assistant succeeds and delivers to its hidden backing Room.
        let (_s2, prompt_chief) = request(
            "agents.prompt",
            json!({
                "targetId": chief_agent.id(),
                "kind": "assistant",
                "roomId": chief_room.id(),
                "text": "Todo due now: \"Review launch checklist\"",
            }),
        );
        let prompted = broker.dispatch(prompt_chief).await.unwrap();
        assert_eq!(prompted["ok"], true);
        // Row 1473: the person allows the App's first message to this Assistant on its card.
        assert_eq!(prompted["awaiting"], "person");
        let cards = open_cards(&state, chief_room.id()).await;
        let [card] = cards.as_slice() else {
            panic!("one first-use card in the Assistant's Room");
        };
        state
            .answer_app_agent_prompt_card(chief_room.id(), card, "allow_once", &owner)
            .unwrap();
        let admitted = sent_prompts(&state, chief_room.id(), chief_agent.id(), 1)
            .await
            .remove(0);
        assert_eq!(admitted.prompt_origin(), PromptOrigin::Notification);
        assert!(admitted
            .prompt()
            .contains("Todo due now: \"Review launch checklist\""));

        // Prompting an internal non-assistant hidden Room is refused with AGENT_NOT_FOUND.
        let (_s3, prompt_hidden) = request(
            "agents.prompt",
            json!({
                "targetId": hidden_agent.id(),
                "roomId": hidden_room.id(),
                "text": "Should never reach internal hidden worker",
            }),
        );
        let hidden_err = broker.dispatch(prompt_hidden).await.unwrap_err();
        assert_eq!(hidden_err.code, "AGENT_NOT_FOUND");
    }

    /// The first-use cards open in the Room.
    async fn open_cards(
        state: &crate::runtime::state::KernelRuntimeState,
        room: &str,
    ) -> Vec<String> {
        state
            .session_snapshot(room)
            .await
            .unwrap()
            .active_interactions()
            .iter()
            .filter(|card| card.card_type() == "app_agent_prompt")
            .map(|card| card.id().to_owned())
            .collect()
    }

    /// The agent's prompts once `count` of them arrived (the answer is applied off the card's thread).
    async fn sent_prompts(
        state: &crate::runtime::state::KernelRuntimeState,
        room: &str,
        agent: &str,
        count: usize,
    ) -> Vec<PromptQueueItem> {
        for _ in 0..200 {
            let snapshot = state.session_snapshot(room).await.unwrap();
            let mut items: Vec<PromptQueueItem> = snapshot
                .active_prompt_for_agent(agent)
                .into_iter()
                .cloned()
                .collect();
            items.extend(
                snapshot
                    .queued_prompts_for_agent(agent)
                    .into_iter()
                    .flatten()
                    .cloned(),
            );
            if items.len() >= count {
                return items;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("{count} prompts never reached the agent");
    }

    fn prompt_request(agent: &str, text: &str) -> (impl Drop, BrokerRequest) {
        request("agents.prompt", json!({"targetId": agent, "text": text}))
    }

    #[tokio::test]
    async fn an_apps_first_message_waits_on_one_person_only_card_and_allow_once_keeps_nothing() {
        let (_dir, state, room, agent) = runtime_with_agent().await;
        let owner = room.owner_user_id().to_owned();
        let (broker, _host) = broker_for(&state, &owner, vec![AssetAccess::Activate]);

        let (_s1, first) = prompt_request(agent.id(), "Todo due now: \"Buy milk\"");
        let held = broker.dispatch(first).await.unwrap();
        assert_eq!(
            held,
            json!({"ok": true, "promptId": null, "awaiting": "person"})
        );
        let (_s2, second) = prompt_request(agent.id(), "Todo due now: \"Call Ana\"");
        assert_eq!(broker.dispatch(second).await.unwrap()["awaiting"], "person");
        let cards = open_cards(&state, room.id()).await;
        assert_eq!(cards.len(), 1, "a later message waits on the open card");
        let snapshot = state.session_snapshot(room.id()).await.unwrap();
        assert!(snapshot.active_prompt_for_agent(agent.id()).is_none());
        let card = snapshot
            .active_interactions()
            .iter()
            .find(|card| card.id() == cards[0])
            .unwrap();
        assert!(
            card.title()
                .is_some_and(|title| title.starts_with("Let ToDo message todo-assistant")),
            "{:?}",
            card.title()
        );
        assert!(card.message().contains("Buy milk"), "{:?}", card.message());
        let choices: Vec<_> = card.choices().iter().map(|choice| choice.id()).collect();
        assert_eq!(choices, ["allow_once", "always", "deny"]);
        // Only the person answers it: no agent, also not one reaching the Room.
        let answer = crate::local::LocalDaemonRequest::RespondToInteraction(
            crate::local::RespondToInteractionRequest {
                session_id: room.id().to_owned(),
                interaction_id: cards[0].clone(),
                choice_id: "always".into(),
                custom_reply: None,
                passkey: None,
                passkey_remember_minutes: None,
            },
        );
        assert!(state.answers_a_person_only_card(&answer));

        state
            .answer_app_agent_prompt_card(room.id(), &cards[0], "allow_once", &owner)
            .unwrap();
        let sent = sent_prompts(&state, room.id(), agent.id(), 2).await;
        assert!(sent[0].prompt().contains("Buy milk") && sent[1].prompt().contains("Call Ana"));
        assert!(open_cards(&state, room.id()).await.is_empty());

        // Allow once kept nothing: the next message asks again.
        let (_s3, third) = prompt_request(agent.id(), "Todo due now: \"Water plants\"");
        assert_eq!(broker.dispatch(third).await.unwrap()["awaiting"], "person");
        assert_eq!(open_cards(&state, room.id()).await.len(), 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn uninstalling_the_app_retires_its_open_card_so_a_late_answer_keeps_and_sends_nothing() {
        use crate::runtime::app_scheduled_events_runtime::tests::{
            install_scheduled_test_app, owner_command,
        };
        let (_dir, state, room, agent) = runtime_with_agent().await;
        let owner = room.owner_user_id().to_owned();
        install_scheduled_test_app(state.durable_state_store(), &owner, "inst-todo-1");
        let (broker, _host) = broker_for(&state, &owner, vec![AssetAccess::Activate]);
        let (_s1, first) = prompt_request(agent.id(), "Todo due now: \"Old message\"");
        assert_eq!(broker.dispatch(first).await.unwrap()["awaiting"], "person");
        let cards = open_cards(&state, room.id()).await;
        let [old_card] = cards.as_slice() else {
            panic!("one first-use card");
        };

        // The person uninstalls the App through the normal entry point while its card is open.
        let uninstall =
            crate::local::LocalDaemonRequest::UninstallApp(crate::local::UninstallAppRequest {
                installation_id: "inst-todo-1".into(),
                expected_generation: "1".into(),
                delete_data: false,
            });
        let uninstalled = state
            .execute_app_control_request(
                &owner_command(&owner, "cmd-uninstall-1473", &uninstall),
                &uninstall,
            )
            .await
            .expect("handled");
        assert!(
            matches!(uninstalled, LocalDaemonResponse::AppInstallation { .. }),
            "{uninstalled:?}"
        );

        // The card is gone on every screen; answering it late applies to nothing.
        assert!(open_cards(&state, room.id()).await.is_empty());
        assert!(state
            .answer_app_agent_prompt_card(room.id(), old_card, "always", &owner)
            .is_err());

        // The App's next message (as after a reinstall) asks afresh on a new card.
        let (_s2, second) = prompt_request(agent.id(), "Todo due now: \"New message\"");
        assert_eq!(broker.dispatch(second).await.unwrap()["awaiting"], "person");
        let cards = open_cards(&state, room.id()).await;
        assert_eq!(cards.len(), 1);
        assert_ne!(&cards[0], old_card);
        tokio::time::sleep(Duration::from_millis(200)).await;
        let kept = state
            .app_agent_permission_request(
                owner.clone(),
                "inst-todo-1".into(),
                crate::local::LocalDaemonRequest::ListAppAgentPermissions(
                    crate::local::AppWorkerRequest {
                        installation_id: "inst-todo-1".into(),
                    },
                ),
            )
            .await
            .unwrap();
        assert!(
            matches!(&kept, LocalDaemonResponse::AppAgentPermissions { permissions, .. } if permissions.is_empty()),
            "{kept:?}"
        );
        let snapshot = state.session_snapshot(room.id()).await.unwrap();
        assert!(snapshot.active_prompt_for_agent(agent.id()).is_none());
        assert!(snapshot
            .queued_prompts_for_agent(agent.id())
            .into_iter()
            .flatten()
            .all(|item| !item.prompt().contains("Old message")));
    }

    #[tokio::test]
    async fn a_message_repeated_under_its_key_reaches_the_agent_once() {
        let (_dir, state, room, agent) = runtime_with_agent().await;
        let owner = room.owner_user_id().to_owned();
        let (broker, _host) = broker_for(&state, &owner, vec![AssetAccess::Activate]);
        let keyed = |key: &str| {
            request(
                "agents.prompt",
                json!({"targetId": agent.id(), "text": "Todo due now", "idempotencyKey": key}),
            )
        };

        // Repeated while the person is still being asked: one card, one message.
        for _ in 0..2 {
            let (_signal, repeated) = keyed("todo-1:1");
            let answer = broker.dispatch(repeated).await.unwrap();
            assert_eq!(answer["awaiting"], "person");
        }
        let cards = open_cards(&state, room.id()).await;
        assert_eq!(cards.len(), 1);
        state
            .answer_app_agent_prompt_card(room.id(), &cards[0], "always", &owner)
            .unwrap();
        let first = sent_prompts(&state, room.id(), agent.id(), 1).await;
        assert_eq!(first.len(), 1);

        // Repeated after it was sent: the first answer again, from a new start of the App too.
        let (restarted, _host) = broker_for(&state, &owner, vec![AssetAccess::Activate]);
        let (_signal, repeated) = keyed("todo-1:1");
        let answer = restarted.dispatch(repeated).await.unwrap();
        assert_eq!(answer, json!({"ok": true, "promptId": first[0].id()}));

        // The App stops while its message is on the way, and sends it again once it is back.
        let (_signal, interrupted) = keyed("todo-2:1");
        let mut on_the_way = Box::pin(broker.dispatch(interrupted));
        assert!(futures_util::poll!(&mut on_the_way).is_pending());
        drop(on_the_way);
        let (_signal, repeated) = keyed("todo-2:1");
        let answer = restarted.dispatch(repeated).await.unwrap();
        let sent = sent_prompts(&state, room.id(), agent.id(), 2).await;
        assert_eq!(sent.len(), 2, "one message for each key");
        assert!(sent.iter().any(|prompt| answer["promptId"] == prompt.id()));

        let (_signal, empty) = keyed("");
        let refused = broker.dispatch(empty).await.unwrap_err();
        assert_eq!(refused.code, "INVALID_ARGUMENT");
    }

    #[tokio::test]
    async fn a_message_waiting_on_the_person_is_asked_again_after_a_restart() {
        use crate::durable_state::app_agent_permissions::{AgentPermissionCommand, HeldAppPrompt};
        let (_dir, config, state, room, agent) = restartable_runtime_with_agent().await;
        let owner = room.owner_user_id().to_owned();
        let (broker, host) = broker_for(&state, &owner, vec![AssetAccess::Activate]);
        let keyed = || {
            request(
                "agents.prompt",
                json!({"targetId": agent.id(), "text": "Buy milk", "idempotencyKey": "todo-1:1"}),
            )
        };
        let (_s1, first) = keyed();
        assert_eq!(broker.dispatch(first).await.unwrap()["awaiting"], "person");
        let (_s2, second) = prompt_request(agent.id(), "Call Ana");
        assert_eq!(broker.dispatch(second).await.unwrap()["awaiting"], "person");
        let before = open_cards(&state, room.id()).await;
        assert_eq!(before.len(), 1);
        // Beside them, one whose time ends while Chariox is off, and one whose agent is gone.
        let waiting = state
            .durable_state_store()
            .app_agent_held_prompts()
            .unwrap();
        assert_eq!(waiting.len(), 2);
        for (id, agent_id, answer_by_ms) in [
            ("expired", agent.id(), 1),
            ("agent-gone", "agent-gone", waiting[0].answer_by_ms),
        ] {
            state
                .durable_state_store()
                .app_agent_permission_command(AgentPermissionCommand::Hold(HeldAppPrompt {
                    id: id.into(),
                    agent_id: agent_id.into(),
                    text: "Too late".into(),
                    key: None,
                    answer_by_ms,
                    ..waiting[0].clone()
                }))
                .unwrap();
        }

        // Chariox stops, which closes the card, and starts again.
        state.close_decisions_for_shutdown();
        assert!(open_cards(&state, room.id()).await.is_empty());
        tokio::time::sleep(Duration::from_millis(100)).await;
        drop((broker, host, state));
        let app = crate::test_support::bootstrap_after_test_owner_exit(config).await;
        let state = crate::runtime::router::CommandRouter::with_interactive_capacity(
            Arc::new(tokio::sync::Mutex::new(app)),
            1,
        )
        .runtime_state();
        state.restore_held_app_agent_prompts().await.unwrap();

        let cards = open_cards(&state, room.id()).await;
        assert_eq!(cards.len(), 1, "the person is asked again");
        assert_ne!(cards, before);
        assert_eq!(
            state
                .durable_state_store()
                .app_agent_held_prompts()
                .unwrap(),
            waiting,
            "only what can still be answered waits on"
        );
        // The App repeats its message after the start: still one card and one message.
        let (broker, _host) = broker_for(&state, &owner, vec![AssetAccess::Activate]);
        let (_s3, repeated) = keyed();
        assert_eq!(
            broker.dispatch(repeated).await.unwrap()["awaiting"],
            "person"
        );
        assert_eq!(open_cards(&state, room.id()).await, cards);

        state
            .answer_app_agent_prompt_card(room.id(), &cards[0], "allow_once", &owner)
            .unwrap();
        let sent = sent_prompts(&state, room.id(), agent.id(), 2).await;
        assert_eq!(sent.len(), 2);
        assert!(sent[0].prompt().contains("Buy milk") && sent[1].prompt().contains("Call Ana"));
        assert!(sent.iter().all(|prompt| prompt
            .prompt()
            .starts_with("[App: ToDo (com.chariox.todo)]")));
        for _ in 0..200 {
            if state
                .durable_state_store()
                .app_agent_held_prompts()
                .unwrap()
                .is_empty()
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("an answered message still waits");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_answer_given_while_choosing_the_agent_is_kept_and_frees_waiting_messages() {
        use crate::local::{
            AppAgentPromptDecision, AppRequestErrorCode, LocalDaemonRequest,
            SetAppAgentPermissionRequest,
        };
        use crate::runtime::app_scheduled_events_runtime::tests::install_scheduled_test_app;
        let (_dir, state, room, agent) = runtime_with_agent().await;
        let owner = room.owner_user_id().to_owned();
        let (broker, _host) = broker_for(&state, &owner, vec![AssetAccess::Activate]);
        let answer = |agent_id: &str, decision| {
            let request = LocalDaemonRequest::SetAppAgentPermission(SetAppAgentPermissionRequest {
                installation_id: "inst-todo-1".into(),
                agent_id: agent_id.to_owned(),
                decision,
                machine: None,
            });
            state.app_agent_permission_request(owner.clone(), "inst-todo-1".into(), request)
        };
        assert!(matches!(
            answer(agent.id(), AppAgentPromptDecision::Always).await,
            Err(AppRequestErrorCode::NotFound)
        ));
        install_scheduled_test_app(state.durable_state_store(), &owner, "inst-todo-1");
        assert!(matches!(
            answer("agent-gone", AppAgentPromptDecision::Always).await,
            Err(AppRequestErrorCode::NotFound)
        ));

        // A message waits on the card; the person then chooses the agent and allows it there.
        let (_s1, waiting) = prompt_request(agent.id(), "Buy milk");
        assert_eq!(
            broker.dispatch(waiting).await.unwrap()["awaiting"],
            "person"
        );
        let kept = answer(agent.id(), AppAgentPromptDecision::Always)
            .await
            .unwrap();
        assert!(
            matches!(&kept, LocalDaemonResponse::AppAgentPermissions { permissions, .. }
                if permissions.len() == 1 && permissions[0].decision == AppAgentPromptDecision::Always),
            "{kept:?}"
        );
        assert!(open_cards(&state, room.id()).await.is_empty());
        let sent = sent_prompts(&state, room.id(), agent.id(), 1).await;
        assert!(sent[0].prompt().contains("Buy milk"));

        // From then on nothing asks when the App has something to say.
        let (_s2, next) = prompt_request(agent.id(), "Call Ana");
        assert!(broker.dispatch(next).await.unwrap()["promptId"].is_string());
        assert!(open_cards(&state, room.id()).await.is_empty());

        answer(agent.id(), AppAgentPromptDecision::Deny)
            .await
            .unwrap();
        let (_s3, refused) = prompt_request(agent.id(), "Water plants");
        assert_eq!(
            broker.dispatch(refused).await.unwrap_err().code,
            "PERMISSION_DENIED"
        );
    }

    #[tokio::test]
    async fn always_and_deny_are_kept_per_app_and_agent_until_the_person_revokes_them() {
        use crate::local::{LocalDaemonRequest, LocalDaemonResponse};
        let (_dir, state, room, agent) = runtime_with_agent().await;
        let owner = room.owner_user_id().to_owned();
        let (broker, _host) = broker_for(&state, &owner, vec![AssetAccess::Activate]);
        let list = |state: crate::runtime::state::KernelRuntimeState, owner: String| async move {
            match state
                .app_agent_permission_request(
                    owner,
                    "inst-todo-1".into(),
                    LocalDaemonRequest::ListAppAgentPermissions(crate::local::AppWorkerRequest {
                        installation_id: "inst-todo-1".into(),
                    }),
                )
                .await
                .unwrap()
            {
                LocalDaemonResponse::AppAgentPermissions { permissions, .. } => permissions,
                other => panic!("{other:?}"),
            }
        };

        let (_s1, first) = prompt_request(agent.id(), "first");
        broker.dispatch(first).await.unwrap();
        let cards = open_cards(&state, room.id()).await;
        let [card] = cards.as_slice() else {
            panic!("one card");
        };
        state
            .answer_app_agent_prompt_card(room.id(), card, "always", &owner)
            .unwrap();
        sent_prompts(&state, room.id(), agent.id(), 1).await;
        let kept = list(state.clone(), owner.clone()).await;
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].agent_id, agent.id());
        assert!(
            kept[0].agent_name.starts_with("todo-assistant"),
            "{}",
            kept[0].agent_name
        );
        assert_eq!(
            kept[0].decision,
            crate::local::AppAgentPromptDecision::Always
        );

        // Always: later messages go straight through, with a prompt id and no card.
        let (_s2, second) = prompt_request(agent.id(), "second");
        let sent = broker.dispatch(second).await.unwrap();
        assert!(
            sent["promptId"].as_str().is_some_and(|id| !id.is_empty()),
            "{sent}"
        );
        assert!(open_cards(&state, room.id()).await.is_empty());

        // The person revokes it in Settings > Apps: the next message asks again, and Deny is kept.
        state
            .app_agent_permission_request(
                owner.clone(),
                "inst-todo-1".into(),
                LocalDaemonRequest::RevokeAppAgentPermission(
                    crate::local::RevokeAppAgentPermissionRequest {
                        installation_id: "inst-todo-1".into(),
                        agent_id: agent.id().to_owned(),
                    },
                ),
            )
            .await
            .unwrap();
        assert!(list(state.clone(), owner.clone()).await.is_empty());
        let (_s3, third) = prompt_request(agent.id(), "third");
        assert_eq!(broker.dispatch(third).await.unwrap()["awaiting"], "person");
        let cards = open_cards(&state, room.id()).await;
        let [card] = cards.as_slice() else {
            panic!("the card is back");
        };
        state
            .answer_app_agent_prompt_card(room.id(), card, "deny", &owner)
            .unwrap();
        for _ in 0..200 {
            if !list(state.clone(), owner.clone()).await.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert_eq!(
            list(state.clone(), owner.clone()).await[0].decision,
            crate::local::AppAgentPromptDecision::Deny
        );
        let (_s4, fourth) = prompt_request(agent.id(), "fourth");
        let refused = broker.dispatch(fourth).await.unwrap_err();
        assert_eq!(refused.code, "PERMISSION_DENIED");
        let snapshot = state.session_snapshot(room.id()).await.unwrap();
        let delivered: Vec<_> = snapshot
            .active_prompt_for_agent(agent.id())
            .into_iter()
            .chain(
                snapshot
                    .queued_prompts_for_agent(agent.id())
                    .into_iter()
                    .flatten(),
            )
            .map(|item| item.prompt().to_owned())
            .collect();
        assert!(
            !delivered
                .iter()
                .any(|text| text.contains("third") || text.contains("fourth")),
            "{delivered:?}"
        );
    }
}
