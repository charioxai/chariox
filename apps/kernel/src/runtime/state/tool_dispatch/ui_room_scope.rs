//! Rows 883/908: an agent's shell action may change only its own Room, on this kernel. Input keys alone do not
//! show where an action lands: many act on a window, or on the focused one, whichever Room it shows. So the
//! kernel checks the keys (`room`, `target_room`, `machine`, `target_machine`) and also the Room the screen
//! reports for the window the action acts on, in the call's queue turn once the screen reported what every earlier
//! call changed (`ViewScope`).

use super::*;
use crate::local::UiActionRoomScope;

/// Actions that only arrange the person's screen (windows, tabs, Desks, dock, panel, bars) and change no Room.
const LAYOUT_PREFIXES: [&str; 10] = [
    "window.",
    "tab.",
    "desk.",
    "dock.",
    "panel.",
    "shell.",
    "bar.",
    "headers.",
    "notice.",
    "shortcuts.",
];
/// Actions that act inside a Room's window: with no `room` key they act on the focused window.
const ROOM_PREFIXES: [&str; 4] = ["room.", "workflow.", "agent.", "pane."];

/// The window an action acts on, whose Room the kernel checks: the one the input names, else the focused one.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct WindowTarget {
    window: Option<String>,
    /// The action acts in a Room, so a window that shows no Room is refused too.
    room_bound: bool,
}

/// Which window `action` acts on, or `None` when it acts on no Room's window: layout, Room views anyone may open,
/// a new Room, and actions that name their Room by key.
pub(super) fn window_target(action: &str, input: &Value) -> Option<WindowTarget> {
    if LAYOUT_PREFIXES
        .iter()
        .any(|prefix| action.starts_with(prefix))
        || CROSS_ROOM_VIEW_ACTIONS.contains(&action)
        || action == "room.new"
    {
        return None;
    }
    let room_bound = ROOM_PREFIXES
        .iter()
        .any(|prefix| action.starts_with(prefix));
    let window = input
        .get("window")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let takes_window = declared_actions::find_declared(ui_surface::catalogue(), action)
        .ok()
        .and_then(|declared| declared.input_schema.get("properties"))
        .is_some_and(|properties| properties.get("window").is_some());
    let acts_on_window =
        window.is_some() || takes_window || (room_bound && input.get("room").is_none());
    acts_on_window.then_some(WindowTarget { window, room_bound })
}

fn other_room(action: &str) -> UiSurfaceError {
    refusal(
        "other_room_refused",
        format!("action {action:?} may only act on this turn's own Room on this machine"),
    )
}

fn unverified(action: &str, why: &str) -> UiSurfaceError {
    refusal(
        "room_unverified",
        format!("action {action:?} was not sent: {why}; focus a window of your own Room, then run it in a later call"),
    )
}

/// The window's Room in the screen's last reported state: refused unless it is `own_room`.
/// Returns the Room scope pushed to the screen so it re-verifies the window right before running.
pub(super) fn checked_window(
    state: &Value,
    own_kernel: &str,
    own_room: &str,
    action: &str,
    target: &WindowTarget,
) -> Result<UiActionRoomScope, UiSurfaceError> {
    let windows = state
        .get("windows")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let window = windows.iter().find(|each| match &target.window {
        Some(id) => each["id"] == id.as_str(),
        None => each["focused"] == true,
    });
    let window_id = window
        .and_then(|each| each.get("id"))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| target.window.clone());
    let room = window
        .and_then(|each| each.pointer("/room/id"))
        .and_then(Value::as_str);
    match (window, room) {
        (_, Some(room)) if room == own_room => Ok(UiActionRoomScope {
            kernel: own_kernel.to_owned(),
            id: own_room.to_owned(),
            window: window_id,
            check_window: true,
            room_bound: target.room_bound,
        }),
        (_, Some(_)) => Err(other_room(action)),
        (None, None) if target.window.is_some() => {
            Err(unverified(action, "the screen does not report that window"))
        }
        (_, None) if target.room_bound => {
            Err(unverified(action, "the window it acts on shows no Room"))
        }
        (_, None) => Ok(UiActionRoomScope {
            kernel: own_kernel.to_owned(),
            id: own_room.to_owned(),
            window: window_id,
            check_window: true,
            room_bound: false,
        }),
    }
}

/// For non-window resource-targeted mutations (`notifications.subscription`, `notifications.card`),
/// returns the Room scope pushed to the screen so the client also enforces the turn's own Room.
pub(super) fn resource_room_scope(
    own_kernel: &str,
    own_room: &str,
    action: &str,
    input: &Value,
) -> Option<UiActionRoomScope> {
    let what = input.get("action").and_then(Value::as_str);
    let scoped = match action {
        "notifications.subscription" => {
            !matches!(what, Some("inspect" | "close_inspector" | "open_turn"))
        }
        "notifications.card" => {
            !matches!(what, Some("read_detail" | "close_detail" | "open_in_room"))
        }
        _ => false,
    };
    scoped.then(|| UiActionRoomScope {
        kernel: own_kernel.to_owned(),
        id: own_room.to_owned(),
        window: None,
        check_window: false,
        room_bound: false,
    })
}

/// In a batch: a step that acts on a window after a step that may change what the screen shows.
pub(super) fn moved_view(action: &str) -> UiSurfaceError {
    unverified(
        action,
        "an earlier step of this batch changes what the screen shows, so the window it acts on is not known yet",
    )
}

impl KernelRuntimeState {
    /// The Room and machine keys of the input name this turn's Room on this kernel. Views of another Room
    /// (`CROSS_ROOM_VIEW_ACTIONS`) may name it, but never another machine.
    pub(super) fn checked_room_keys(
        &self,
        turn: &UiTurn,
        action: &str,
        input: &Value,
    ) -> Result<(), UiSurfaceError> {
        let config = self.owned.config_projection.snapshot();
        let machine_name = config.machine_name();
        let this_kernel = |candidate: &str| {
            let candidate = candidate.trim();
            candidate == config.daemon_id
                || machine_name
                    .as_deref()
                    .is_some_and(|name| name.eq_ignore_ascii_case(candidate))
        };
        for key in ["machine", "target_machine"] {
            if let Some(machine) = input.get(key).and_then(Value::as_str) {
                if !this_kernel(machine) {
                    return Err(refusal(
                        "other_machine_refused",
                        format!("action {action:?} may only act on this machine; omit {key:?} or name this machine"),
                    ));
                }
            }
        }
        if CROSS_ROOM_VIEW_ACTIONS.contains(&action) {
            return Ok(());
        }
        let alias = self
            .owned
            .session_store
            .get_session(&turn.session_id)
            .ok()
            .and_then(|session| session.alias().map(str::to_owned));
        for key in ["room", "target_room"] {
            if let Some(room) = input.get(key).and_then(Value::as_str) {
                let room = room.trim();
                if room != turn.session_id
                    && !alias
                        .as_deref()
                        .is_some_and(|name| name.eq_ignore_ascii_case(room))
                {
                    return Err(other_room(action));
                }
            }
        }
        self.checked_id_targeted_action(turn, &config.daemon_id, action, input)?;
        Ok(())
    }

    /// Actions that target a subscription or inbox card by id without a Room key: verify in the
    /// kernel that the referenced subscription or card belongs to `turn.session_id` on this kernel.
    fn checked_id_targeted_action(
        &self,
        turn: &UiTurn,
        daemon_id: &str,
        action: &str,
        input: &Value,
    ) -> Result<(), UiSurfaceError> {
        let what = input.get("action").and_then(Value::as_str);
        match action {
            "notifications.subscription" => {
                if matches!(what, Some("inspect" | "close_inspector" | "open_turn")) {
                    return Ok(());
                }
                let Some(subscription_id) = input
                    .get("subscription_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                else {
                    return Err(other_room(action));
                };
                let owner = self
                    .owned
                    .session_store
                    .get_session(&turn.session_id)
                    .ok()
                    .map(|session| session.owner_user_id().to_owned());
                let caller = turn
                    .person
                    .as_deref()
                    .or(owner.as_deref())
                    .unwrap_or("local");
                let owns_subscription = self
                    .notification_subscription_rows(caller)
                    .ok()
                    .is_some_and(|rows| {
                        rows.iter().any(|row| {
                            row.subscription.subscription_id == subscription_id
                                && row.subscription.session_id == turn.session_id
                                && row.subscription.target_kernel_id == daemon_id
                        })
                    });
                if !owns_subscription {
                    return Err(other_room(action));
                }
                Ok(())
            }
            "notifications.card" => {
                if matches!(what, Some("read_detail" | "close_detail" | "open_in_room")) {
                    return Ok(());
                }
                if what == Some("mark_all_read") {
                    return Err(other_room(action));
                }
                if matches!(what, Some("mute" | "unmute"))
                    && input.get("room").and_then(Value::as_str).is_some()
                {
                    return Ok(());
                }
                let Some(card_id) = input
                    .get("card_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                else {
                    return Err(other_room(action));
                };
                let mut caller = crate::runtime::command::KernelCaller::default();
                caller.user_id = turn.person.clone().or_else(|| {
                    self.owned
                        .session_store
                        .get_session(&turn.session_id)
                        .ok()
                        .map(|session| session.owner_user_id().to_owned())
                });
                let owns_card = matches!(
                    crate::runtime::person_inbox::execute_person_inbox_request(self, &caller),
                    Ok(crate::local::LocalDaemonResponse::PersonInbox { cards, .. })
                        if cards
                            .iter()
                            .any(|card| card.card_id == card_id && card.session_id == turn.session_id)
                );
                if !owns_card {
                    return Err(other_room(action));
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
}
