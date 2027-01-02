// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! `room list` and `slice list`: what `--room` and `--slice` accept for the calling agent;
//! `trigger list`: the calling agent's own triggers.
use super::*;

impl CommandRouter {
    /// The read-only lists of the room surface; `None` for any other command. Outside the room
    /// surface `slice list` stays the Meta-mode command.
    pub(super) fn reach_list_result(
        &self,
        session: &crate::session::RuntimeSession,
        caller: &crate::agent::AgentInstance,
        command: &str,
        tokens: &[String],
    ) -> Option<RuntimeToolResult> {
        let room_surface = self.runtime_state.room_agent_tools_enabled();
        let response = match tokens {
            [first, second] if first == "room" && second == "list" => {
                serde_json::json!({"rooms": self.runtime_state.reachable_rooms(session, caller)})
            }
            [first, second] if first == "room" && second == "cards" => {
                match self.runtime_state.owner_kernel_decisions(session, caller) {
                    Ok(response) => response,
                    Err(error) => {
                        return Some(super::result::meta_command_failure_result(command, error))
                    }
                }
            }
            [first, second, args @ ..] if first == "room" && second == "agents" => {
                let result = match args {
                    [] => self.runtime_state.owner_agent_page(session, caller, None),
                    [flag, after] if flag == "--after" => {
                        self.runtime_state
                            .owner_agent_page(session, caller, Some(after))
                    }
                    [room] if room != "--after" => {
                        self.runtime_state.owner_room_agents(caller.id(), room)
                    }
                    _ => Err(super::result::meta_command_error(
                        "usage: room agents [<room-id> | --after <cursor>]",
                    )),
                };
                match result {
                    Ok(response) => response,
                    Err(error) => {
                        return Some(super::result::meta_command_failure_result(command, error));
                    }
                }
            }
            [first, second, room, cursor @ ..] if first == "room" && second == "cards" => {
                let result = match cursor {
                    [] => self.runtime_state.owner_room_cards(caller.id(), room, None),
                    [flag, after] if flag == "--after" => {
                        self.runtime_state
                            .owner_room_cards(caller.id(), room, Some(after))
                    }
                    _ => Err(super::result::meta_command_error(
                        "usage: room cards <room-id> [--after <card-id>]",
                    )),
                };
                match result {
                    Ok(response) => response,
                    Err(error) => {
                        return Some(super::result::meta_command_failure_result(command, error));
                    }
                }
            }
            [first, second, card] | [first, second, card, _]
                if first == "room" && second == "card" =>
            {
                match self.runtime_state.owner_room_card(
                    caller.id(),
                    card,
                    tokens.get(3).map(String::as_str),
                ) {
                    Ok(response) => response,
                    Err(error) => {
                        return Some(super::result::meta_command_failure_result(command, error))
                    }
                }
            }
            [first, second]
                if room_surface && first == "slice" && matches!(second.as_str(), "list" | "ls") =>
            {
                let slices = self
                    .runtime_state
                    .slices_usable_by_room(session.id(), &self.runtime_state.acting_user_of(caller))
                    .into_iter()
                    .map(|slice| {
                        serde_json::json!({
                            "id": slice.id,
                            "name": slice.name,
                            "status": slice.status,
                            "backend": slice.backend,
                            "os": slice.os,
                            "display_mode": slice.display_mode,
                        })
                    })
                    .collect::<Vec<_>>();
                serde_json::json!({"slices": slices})
            }
            [first, second] if room_surface && first == "trigger" && second == "list" => {
                let triggers = session
                    .agent_triggers()
                    .iter()
                    .filter(|trigger| {
                        trigger.agent_id() == caller.id() && trigger.responsible_for().is_none()
                    })
                    .map(super::own_schedule::own_trigger_row)
                    .collect::<Vec<_>>();
                serde_json::json!({"triggers": triggers})
            }
            _ => return None,
        };
        Some(RuntimeToolResult {
            ok: true,
            payload: serde_json::json!({"command": command, "response": response}),
        })
    }
}
