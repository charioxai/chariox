// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use crate::app::{DaemonApp, KernelSessionService};
use crate::config::DaemonConfig;
use crate::durable_prompt_state::{
    DurablePromptStateEventPayload, DURABLE_PROMPT_STATE_EVENT_KIND,
};
use crate::runtime::prompt_state::PromptStateOwner;
use crate::session::{CreateSessionRequest, PromptQueueItem, PromptStatus, SessionStatus};
use serde_json::json;

#[test]
fn pin_then_message() {
    restart("room_pin_changed", false);
}

#[test]
fn missed_schedule_then_message() {
    restart("agent_trigger_fired", false);
}

#[test]
fn closed_again_stays_closed() {
    restart("room_pin_changed", true);
}

fn restart(reason: &str, close_again: bool) {
    let config = DaemonConfig::for_tests();
    let (room_id, agent_id, reopen) = {
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let mut service = KernelSessionService::new(&mut app);
        let (room, agent) = service
            .create_session(CreateSessionRequest::new("garden", "garden"))
            .unwrap();
        let mut restored = service.end_session(room.id()).unwrap();
        assert!(restored.transition_to(SessionStatus::Parked));
        restored.set_agents(vec![agent.clone()]);
        let store = app.durable_state_store();
        // Recreate the existing on-disk order. A write-side change cannot fix this database.
        let reopen = store
            .append_event(
                "session.updated",
                Some(room.id().into()),
                json!({"session": restored, "reason": "runtime_restore_session"}),
            )
            .unwrap();
        store
            .append_event(
                "agent.updated",
                Some(agent.id().into()),
                json!({"agent": agent, "source": "runtime_restore_session"}),
            )
            .unwrap();
        restored.set_pinned(reason == "room_pin_changed");
        store
            .append_event(
                "session.updated",
                Some(room.id().into()),
                json!({"session": restored, "reason": reason}),
            )
            .unwrap();
        let mut work = DurablePromptStateEventPayload::capture(
            &restored,
            agent.id(),
            &PromptStateOwner::default(),
        );
        work.queued_prompts.push_back(PromptQueueItem::new(
            "next",
            "garden",
            agent.id(),
            "Water the garden",
            PromptStatus::Queued,
        ));
        store
            .append_event(
                DURABLE_PROMPT_STATE_EVENT_KIND,
                Some(room.id().into()),
                serde_json::to_value(work).unwrap(),
            )
            .unwrap();
        if close_again {
            assert!(restored.transition_to(SessionStatus::Ended));
            store
                .append_event(
                    "session.ended",
                    Some(room.id().into()),
                    json!({"session": restored}),
                )
                .unwrap();
        }
        (room.id().to_owned(), agent.id().to_owned(), reopen.sequence)
    };

    for _ in 0..2 {
        let app = DaemonApp::bootstrap(config.clone()).expect("restart after Room restore");
        let room = app.sessions().get_session(&room_id).unwrap();
        if close_again {
            assert_eq!(room.status(), SessionStatus::Ended);
            assert!(!app.sessions().has_session(&room_id));
            assert!(app.agents.get_agent(&agent_id).is_err());
        } else {
            assert_ne!(room.status(), SessionStatus::Ended);
            assert_eq!(room.pinned(), reason == "room_pin_changed");
            assert_eq!(
                app.agents.get_agent(&agent_id).unwrap().session_id(),
                room_id
            );
            let queue = room.queued_prompts_for_agent(&agent_id).unwrap();
            assert_eq!(queue.len(), 1);
            assert_eq!(queue[0].id(), "next");
        }
        // The reopen must survive even when the previous batch ended on the close.
        let first = app
            .durable_state_store()
            .load_restore_events_after_batch(reopen - 1, 1)
            .unwrap();
        assert_eq!(first[0].sequence, reopen);
    }
}

#[test]
fn a_room_never_reopened_stays_closed_across_two_starts() {
    let config = DaemonConfig::for_tests();
    let (room_id, agent_id) = {
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let mut service = KernelSessionService::new(&mut app);
        let (room, agent) = service
            .create_session(CreateSessionRequest::new("orchard", "orchard"))
            .unwrap();
        service.end_session(room.id()).unwrap();
        (room.id().to_owned(), agent.id().to_owned())
    };

    for _ in 0..2 {
        let app = DaemonApp::bootstrap(config.clone()).expect("restart after permanent close");
        let closed = app.sessions().get_session(&room_id).unwrap();
        assert_eq!(closed.status(), SessionStatus::Ended);
        assert!(!app.sessions().has_session(&room_id));
        assert!(app.agents.get_agent(&agent_id).is_err());
    }
}
