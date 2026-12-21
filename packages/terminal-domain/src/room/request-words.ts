// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// How a request the kernel holds for the person reads on its stripe: what it is (a question, a stopped
// task, a permission) and how long it has waited. The kernel owns the request; this only words it.
import type { RoomInteraction } from "./room-state.js"

/** Blocked work's decision: the kernel raises it for work that needs its owner, and names the work in its id. */
export const BLOCKED_WORK_DECISION_PREFIX = "work-blocked-"
export const isBlockedWorkDecision = (interaction: Pick<RoomInteraction, "id">): boolean => interaction.id.startsWith(BLOCKED_WORK_DECISION_PREFIX)

/** Work the kernel stopped (a restart, a failed turn) and offers to resume; the agent asked nothing. */
export const isStoppedWork = (interaction: Pick<RoomInteraction, "id" | "choices">): boolean => isBlockedWorkDecision(interaction) && interaction.choices.some(choice => choice.id === "resume")

/** A question waits this long before its age shows: a fresh one needs no clock. */
export const QUESTION_AGE_AFTER_MS = 15 * 60_000

/** "3h": how long a request has waited, once that is long enough to matter; null before. */
export function requestAge(requestedAtMs: number, nowMs: number): string | null {
  const waited = nowMs - requestedAtMs
  if (requestedAtMs <= 0 || waited < QUESTION_AGE_AFTER_MS) return null
  const minutes = Math.floor(waited / 60_000)
  if (minutes < 60) return `${minutes}m`
  const hours = Math.floor(minutes / 60)
  return hours < 24 ? `${hours}h` : `${Math.floor(hours / 24)}d`
}
