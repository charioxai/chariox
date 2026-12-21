// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/** Where the agent working in a Tab has its pointer: the kernel's `display_actors` answer reduced to one actor and one Tab. */
export type AgentPointerPlace = { readonly x: number; readonly y: number; readonly color: string }

const finite = (value: unknown): value is number => typeof value === "number" && Number.isFinite(value) && value >= 0

/** Page CSS pixels of the actor's last pointer position in `tabId`, or null when it has none there. Another actor's pointer is never returned. */
export function agentPointerPlace(snapshot: unknown, actorId: string, tabId: string): AgentPointerPlace | null {
  if (!actorId || !tabId) return null
  const { pointers, pointer_tabs: tabs, actors } = (snapshot ?? {}) as { pointers?: unknown; pointer_tabs?: unknown; actors?: unknown }
  if (!Array.isArray(pointers) || !tabs || typeof tabs !== "object" || Array.isArray(tabs)
    || !Object.prototype.hasOwnProperty.call(tabs, actorId)
    || (tabs as Record<string, unknown>)[actorId] !== tabId) return null
  const pointer = pointers.find((item: { actor_id?: unknown }) => item?.actor_id === actorId) as { x?: unknown; y?: unknown } | undefined
  if (!pointer || !finite(pointer.x) || !finite(pointer.y)) return null
  const actor = Array.isArray(actors) ? actors.find((item: { actor_id?: unknown }) => item?.actor_id === actorId) as { presentation_color?: unknown } | undefined : undefined
  const color = typeof actor?.presentation_color === "string" ? actor.presentation_color.trim() : ""
  return { x: pointer.x, y: pointer.y, color: color || "rose" }
}
