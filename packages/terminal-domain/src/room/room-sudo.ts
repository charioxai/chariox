// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { record, records, text, type RoomAgent } from "./room-state.js"

/** Finite, agent-bound task windows only. Whole-kernel grants are never attributed to a pane. */
export function roomSudoBanners(agents: readonly RoomAgent[], response: unknown, roomId: string): readonly RoomAgent[] {
  const listed = record(record(response)?.KernelAccessGrantsListed)
  if (!listed || !Array.isArray(listed.sudo_turns)) throw new Error("The machine did not return its task access windows. Reconnect this Room before changing access.")
  const turns = records(listed.sudo_turns).filter(turn => turn.session_id === roomId && text(turn.entry_id) && typeof turn.expires_at_ms === "number" && Number.isFinite(turn.expires_at_ms))
  return agents.map(agent => ({ ...agent, banners: [...agent.banners.filter(banner => !banner.revokeId), ...turns.filter(turn => turn.agent_id === agent.id).map(turn => ({ id: `sudo:${turn.entry_id}`, label: "/sudo", text: "Machine access for this task", revokeId: text(turn.entry_id), expiresAtMs: turn.expires_at_ms as number }))] }))
}
