// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1134: what every client shows of an assistant, read from the hidden Room of its thread.
use crate::local::{AssistantActivity, AssistantThread, AssistantView};
use crate::session::{AgentLiveStatus, RuntimeSession};

/// The view of the assistant whose thread `room` hosts; none for any other Room.
pub fn assistant_view_of(room: &RuntimeSession, machine_alias: &str) -> Option<AssistantView> {
    let assistant = room.assistant()?;
    let agent = room
        .agents()
        .iter()
        .find(|agent| room.is_assistant_agent(agent))?;
    // One rule for Room agents and Assistants. `agent_live_status` already suppresses held
    // pending wakes on `AgentState::Error` while preserving real live waits (cards, timers,
    // running children, watched processes), matching `origin/main` because `AssistantActivity`
    // has no `Error` variant.
    let activity = match room.agent_live_status(agent.id()) {
        AgentLiveStatus::Working => AssistantActivity::Working,
        AgentLiveStatus::Waiting => AssistantActivity::Waiting,
        AgentLiveStatus::Inactive => AssistantActivity::Idle,
    };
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
        activity,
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
    fn row2995_assistant_working_wins_over_open_card_and_waits_once_turn_ends() {
        let mut room = assistant_room_with_agent();
        let question = crate::session::RuntimeInteraction::for_kernel_operation(
            "work-blocked-asst-1",
            "work-blocked-asst-1",
            "Question",
            "Which branch should I use?",
            vec![],
        )
        .with_card_type("Question")
        .with_related_agent_id("agent-asst".to_string());
        room.add_interaction_fixture(question);
        room.activate_prompt(crate::session::PromptQueueItem::new(
            "prompt-1",
            "attachment-1",
            "agent-asst",
            "Continue working",
            crate::session::PromptStatus::Running,
        ));
        assert_eq!(
            assistant_view_of(&room, "mac").unwrap().activity,
            AssistantActivity::Working,
            "working must win while the assistant turn is running, even with an open question card"
        );

        // Ending the turn while the question card stays open switches the assistant to Waiting.
        assert!(room.complete_active_prompt_only("agent-asst").is_some());
        assert_eq!(
            assistant_view_of(&room, "mac").unwrap().activity,
            AssistantActivity::Waiting,
            "an open question card keeps the assistant Waiting once its turn ends"
        );

        // Answering/removing the card returns the assistant to Idle; non-card pane status/hidden
        // interactions do not mark it Waiting (matching Room agents).
        assert!(room
            .remove_active_interaction("work-blocked-asst-1")
            .is_some());
        room.add_interaction_fixture(
            crate::session::RuntimeInteraction::for_kernel_operation(
                "usage-limit-agent-asst-1",
                "usage-limit-agent-asst-1",
                "Usage limit reached",
                "Paused until reset.",
                vec![],
            )
            .hidden()
            .with_related_agent_id("agent-asst".to_string()),
        );
        assert_eq!(
            assistant_view_of(&room, "mac").unwrap().activity,
            AssistantActivity::Idle
        );

        // A helper's own card in the shared hidden Room must not mark an idle root assistant Waiting.
        room.add_interaction_fixture(
            crate::session::RuntimeInteraction::for_kernel_operation(
                "work-blocked-helper-1",
                "work-blocked-helper-1",
                "Question",
                "Helper question",
                vec![],
            )
            .with_card_type("Question")
            .with_related_agent_id("agent-helper".to_string()),
        );
        assert_eq!(
            assistant_view_of(&room, "mac").unwrap().activity,
            AssistantActivity::Idle,
            "a card related only to a helper in the shared Room must not mark an idle root assistant Waiting"
        );
    }

    #[test]
    fn non_card_interaction_does_not_mark_assistant_as_waiting() {
        use crate::session::{RuntimeInteraction, RuntimeInteractionKind, RuntimeInteractionLevel};
        let mut room = assistant_room_with_agent();
        let pane_status = RuntimeInteraction::new(
            "pane-status-1",
            "agent-asst",
            RuntimeInteractionKind::Choice,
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
            RuntimeInteractionKind::Choice,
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

    #[test]
    fn errored_assistant_with_queued_prompt_or_pending_wake_stays_idle() {
        let mut room = assistant_room_with_agent();
        let mut agents = room.agents().to_vec();
        agents[0].set_state(crate::agent::AgentState::Error);
        room.set_agents(agents);
        room.mirror_agent_prompt_state(
            "agent-asst",
            None,
            std::collections::VecDeque::from([crate::session::PromptQueueItem::new(
                "queued-after-err",
                "att-1",
                "agent-asst",
                "follow-up",
                crate::session::PromptStatus::Queued,
            )]),
        );
        room.set_inbox_delivery_agents(
            std::collections::BTreeSet::from(["agent-asst".to_string()]),
            std::collections::BTreeSet::new(),
        );
        assert_eq!(
            assistant_view_of(&room, "mac").unwrap().activity,
            AssistantActivity::Idle,
            "failed assistant with queued prompt or pending wake must not show Working or Waiting"
        );

        // A real live wait (open question card) on an errored Assistant must still report Waiting.
        room.add_interaction_fixture(
            crate::session::RuntimeInteraction::new(
                "card-err-1",
                "agent-asst",
                crate::session::RuntimeInteractionKind::Choice,
                crate::session::RuntimeInteractionLevel::Warning,
                Some("Approve?".into()),
                "Need your answer",
                Vec::new(),
                None,
                None,
                None,
            )
            .with_card_type("question"),
        );
        assert_eq!(
            assistant_view_of(&room, "mac").unwrap().activity,
            AssistantActivity::Waiting,
            "errored assistant with a live question card must still report Waiting"
        );
    }
}
