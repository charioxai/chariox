// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1134: what every client shows of an assistant, read from the hidden Room of its thread.
use crate::local::{AssistantActivity, AssistantThread, AssistantView};
use crate::session::RuntimeSession;

/// The view of the assistant whose thread `room` hosts; none for any other Room.
pub fn assistant_view_of(room: &RuntimeSession, machine_alias: &str) -> Option<AssistantView> {
    let assistant = room.assistant()?;
    let agent = room
        .agents()
        .iter()
        .find(|agent| room.is_assistant_agent(agent))?;
    let working = room
        .prompt_states()
        .get(agent.id())
        .is_some_and(|state| state.active_prompt().is_some());
    let has_card = room
        .active_interactions()
        .iter()
        .any(|interaction| interaction.is_card());
    let waiting = has_card || (!working && room.agent_is_waiting(agent.id()));
    Some(AssistantView {
        assistant_id: assistant.assistant_id.clone(),
        name: assistant.name.clone(),
        provider: agent.provider().to_owned(),
        model: agent.model().map(str::to_owned),
        account_profile: agent.account_profile().map(str::to_owned),
        effort: agent.effort().map(str::to_owned),
        is_default: assistant.is_default(),
        default_since_ms: assistant.default_since_ms,
        thread: AssistantThread {
            session_id: room.id().to_owned(),
            agent_id: agent.id().to_owned(),
        },
        machine_alias: machine_alias.to_owned(),
        activity: if waiting {
            AssistantActivity::Waiting
        } else if working {
            AssistantActivity::Working
        } else {
            AssistantActivity::Idle
        },
        created_at_ms: room.created_at_ms(),
    })
}

#[cfg(test)]
mod tests {
    use super::assistant_view_of;
    use crate::agent::{AgentInstance, GridPosition};
    use crate::local::AssistantActivity;
    use crate::session::{ProjectId, RuntimeSession, SessionAssistant};

    fn assistant_room_with_agent() -> RuntimeSession {
        let mut room = RuntimeSession::new(
            "asst-room-1",
            ProjectId::test(),
            None,
            "workspace",
            "worktree",
            "machine",
            "daemon",
        );
        room.set_assistant(Some(SessionAssistant {
            assistant_id: "asst-1".into(),
            name: "Assistant".into(),
            default_since_ms: Some(1),
        }));
        room.set_agents(vec![AgentInstance::new(
            "agent-asst",
            "agent-asst",
            "asst-room-1",
            None,
            "claude",
            None,
            None,
            None,
            GridPosition::new(0, 0, 1, 1),
        )]);
        room
    }

    #[test]
    fn assistant_waiting_on_durable_wake_reports_waiting_activity() {
        let mut room = assistant_room_with_agent();
        assert_eq!(
            assistant_view_of(&room, "mac").unwrap().activity,
            AssistantActivity::Idle
        );

        room.set_agent_wakes(vec![serde_json::from_value(serde_json::json!({
            "id": "wake-timer-1",
            "task_id": "task-1",
            "room_id": "asst-room-1",
            "agent_id": "agent-asst",
            "registration_id": "reg-1",
            "kind": "timer",
            "label": "wait timer",
            "state": "scheduled",
            "created_at_ms": 1,
            "verified_at_ms": 1,
            "next_due_ms": 9_999_999,
            "interval_ms": null,
            "command": [],
            "match_text": null,
            "matched_at_ms": null,
            "pid": null,
            "exit_code": null,
            "fire_count": 0,
            "missed_fires": 0,
            "last_fired_at_ms": null,
            "last_sequence": null,
            "last_delivery": null,
            "last_delivered_at_ms": null,
            "last_acknowledged_at_ms": null,
            "alerted_sequence": null,
        }))
        .unwrap()]);
        assert_eq!(
            assistant_view_of(&room, "mac").unwrap().activity,
            AssistantActivity::Waiting
        );
    }

    #[test]
    fn non_card_interaction_does_not_mark_assistant_as_waiting() {
        use crate::session::{RuntimeInteraction, RuntimeInteractionKind, RuntimeInteractionLevel};
        let mut room = assistant_room_with_agent();
        let pane_status = RuntimeInteraction::new(
            "pane-status-1",
            "agent-asst",
            RuntimeInteractionKind::Confirmation,
            RuntimeInteractionLevel::Info,
            Some("Status".into()),
            "Background status only",
            Vec::new(),
            None,
            None,
            None,
        )
        .with_pane_status();
        room.add_interaction_fixture(pane_status);
        assert_eq!(
            assistant_view_of(&room, "mac").unwrap().activity,
            AssistantActivity::Idle,
            "pane-status interactions are not user-blocking cards"
        );

        let card = RuntimeInteraction::new(
            "card-1",
            "agent-asst",
            RuntimeInteractionKind::Confirmation,
            RuntimeInteractionLevel::Warning,
            Some("Approve?".into()),
            "Need your answer",
            Vec::new(),
            None,
            None,
            None,
        )
        .with_card_type("question");
        room.add_interaction_fixture(card);
        assert_eq!(
            assistant_view_of(&room, "mac").unwrap().activity,
            AssistantActivity::Waiting,
            "card interactions mark the Assistant as Waiting"
        );
    }
}
