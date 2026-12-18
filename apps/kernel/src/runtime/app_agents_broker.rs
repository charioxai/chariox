//! Broker methods for App-originated person notifications (`host.notify_person`)
//! and agent listing/prompting (`agents.list`, `agents.prompt`) (Row 1403).
//!
//! - `host.notify_person {title, body?, tag?}` -> `{ok: true, noticeId}`
//! - `agents.list {}` -> `{items: [{id, kind, name, roomId, roomName, status}]}`
//! - `agents.prompt {targetId, kind?, roomId?, text}` -> `{ok: true, promptId}`
//!
//! `agents.*` requires signed manifest `capabilities.agents` (`read`/`select`/`activate`
//! to list; `activate` to prompt). App identity (`displayName`, `appId`) always comes
//! from the verified signed manifest, never from request fields.
use super::app_event_routing_broker::RoutingHostSlot;
use super::app_operation_budget::AppOperationBudget;
use crate::agent::AgentState;
use crate::durable_state::{StoredNotice, APP_NOTIFY_NOTICE_PREFIX};
use crate::local::PersonInboxPriority;
use crate::session::{PromptOrigin, PromptQueueItem, PromptStatus, SessionStatus};
use chariox_app_package::AssetAccess;
use chariox_app_runtime::{wire::RemoteError, worker_peer::BrokerRequest};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const MAX_NOTICE_TITLE_BYTES: usize = 256;
const MAX_NOTICE_BODY_BYTES: usize = 4 * 1024;
const MAX_NOTICE_TAG_BYTES: usize = 128;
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
    text: String,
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
                "App manifest must declare capabilities.agents to list agents",
                false,
            ));
        }
        let _input: ListAgentsParams = serde_json::from_value(params)
            .map_err(|_| error("INVALID_ARGUMENT", "Invalid agents.list arguments", false))?;

        let sessions = state
            .list_session_health_snapshots()
            .into_iter()
            .filter(|session| {
                session.status() != SessionStatus::Ended
                    && state.acts_for_room_owner(session, &self.owner)
            })
            .collect::<Vec<_>>();

        let mut items = Vec::new();
        for session in sessions {
            let is_assistant = session_is_assistant(state, &session);
            let kind = if is_assistant { "assistant" } else { "agent" };
            let room_name = session.alias().unwrap_or(session.id()).to_owned();
            for agent in session.agents() {
                if agent.archived() || agent.hidden() || agent.parent_agent_id().is_some() {
                    continue;
                }
                let name = agent.alias().map(str::to_owned).unwrap_or_else(|| {
                    if is_assistant {
                        session.alias().unwrap_or("Assistant").to_owned()
                    } else {
                        agent.agent_ref().to_owned()
                    }
                });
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
                    !is_assistant,
                    room_name.to_ascii_lowercase(),
                    name.to_ascii_lowercase(),
                    agent.id().to_owned(),
                    json!({
                        "id": agent.id(),
                        "kind": kind,
                        "name": name,
                        "roomId": session.id(),
                        "roomName": room_name,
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
                "App manifest must declare capabilities.agents with \"activate\" to prompt agents",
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
        if let Some(kind) = input.kind.as_deref() {
            if !matches!(kind, "assistant" | "agent") {
                return Err(error(
                    "INVALID_ARGUMENT",
                    "kind must be \"assistant\" or \"agent\"",
                    false,
                ));
            }
        }

        let (session_id, source_attachment_id, prompt_id) = state
            .resolve_app_prompt_target(&self.owner, target_id, input.room_id.as_deref())
            .map_err(|(code, message)| error(code, message, false))?;
        let labeled_text = format!("[App: {} ({})]\n{text}", self.app_display_name, self.app_id);
        let hidden_context = format!(
            "<chariox-app-origin app_id=\"{}\" display_name=\"{}\" installation_id=\"{}\">This prompt was submitted by the verified App {} ({}).</chariox-app-origin>",
            self.app_id, self.app_display_name, self.installation, self.app_display_name, self.app_id,
        );
        let prompt = PromptQueueItem::new(
            prompt_id,
            source_attachment_id,
            target_id,
            &labeled_text,
            PromptStatus::Queued,
        )
        .with_prompt_origin(PromptOrigin::Notification)
        .with_hidden_system_context(hidden_context);

        let submitted =
            tokio::time::timeout_at(deadline, state.submit_app_agent_prompt(session_id, prompt))
                .await
                .map_err(|_| error("APP_OPERATION_STOPPED", "App operation timed out", false))?
                .map_err(|err| error("PROMPT_FAILED", &err.to_string(), true))?;

        Ok(json!({
            "ok": true,
            "promptId": submitted,
        }))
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

fn session_is_assistant(
    state: &super::state::KernelRuntimeState,
    session: &crate::session::RuntimeSession,
) -> bool {
    if state.is_default_project(session.project_id()) {
        return true;
    }
    session.alias().is_some_and(|alias| {
        alias.eq_ignore_ascii_case("assistant")
            || alias.to_ascii_lowercase().starts_with("assistant ")
    })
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
        let dir = crate::test_support::TestTempDir::new("app-agents-broker");
        let worktree = dir.path().to_string_lossy().into_owned();
        let mut app = crate::DaemonApp::bootstrap(crate::DaemonConfig::for_tests())
            .expect("the kernel should boot");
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
        (dir, state, room, agent)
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
        assert_eq!(target_entry["kind"], "assistant");
        assert_eq!(target_entry["name"], "todo-assistant");

        let (_s2, req2) = request(
            "agents.prompt",
            json!({
                "targetId": agent.id(),
                "kind": "assistant",
                "roomId": room.id(),
                "text": "Task due: Prepare investor demo slides",
            }),
        );
        let prompted = broker.dispatch(req2).await.unwrap();
        assert_eq!(prompted["ok"], true);
        let prompt_id = prompted["promptId"].as_str().unwrap().to_owned();
        assert!(!prompt_id.is_empty());

        // Verify the submitted prompt carries the kernel-stamped App origin label and Notification origin.
        let snapshot = state.session_snapshot(room.id()).await.unwrap();
        let active = snapshot.active_prompt_for_agent(agent.id());
        let queued = snapshot
            .queued_prompts_for_agent(agent.id())
            .and_then(|q| q.front());
        let item = active
            .or(queued)
            .expect("prompt must be admitted to agent prompt state");
        assert_eq!(item.id(), prompt_id);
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
}
