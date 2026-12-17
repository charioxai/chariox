//! Row 1134: what every client shows of an assistant, read from the hidden Room of its thread.
use crate::local::{AssistantActivity, AssistantThread, AssistantView};
use crate::session::RuntimeSession;

/// The view of the assistant whose thread `room` hosts; none for any other Room.
pub(crate) fn assistant_view_of(
    room: &RuntimeSession,
    machine_alias: &str,
) -> Option<AssistantView> {
    let assistant = room.assistant()?;
    let agent = room.agents().first()?;
    let waiting = !room.active_interactions().is_empty();
    let working = room
        .prompt_states()
        .get(agent.id())
        .is_some_and(|state| state.active_prompt().is_some());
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

/// The assistants of the Rooms `owner` may see, oldest first.
pub(crate) fn assistant_views<'a>(
    rooms: impl Iterator<Item = &'a RuntimeSession>,
    include: impl Fn(&RuntimeSession) -> bool,
    machine_alias: &str,
) -> Vec<AssistantView> {
    let mut views: Vec<(u64, AssistantView)> = rooms
        .filter(|room| room.status() != crate::session::SessionStatus::Ended && include(room))
        .filter_map(|room| {
            Some((
                room.created_at_ms(),
                assistant_view_of(room, machine_alias)?,
            ))
        })
        .collect();
    views.sort_by_key(|(created, _)| *created);
    views.into_iter().map(|(_, view)| view).collect()
}
