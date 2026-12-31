// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

export type TerminalRuntimeInteractionsChangedEventProjection = {
  readonly activeInteractions: Record<string, unknown>[]
  readonly activeInteractionCount: number
}

export function terminalRuntimeInteractionsChangedEventProjection(
  sessionId: string,
  event: object,
): TerminalRuntimeInteractionsChangedEventProjection {
  const payload = event as Record<string, unknown>
  const activeInteractions = Object.prototype.hasOwnProperty.call(payload, "active_interactions")
    ? payload.active_interactions
    : null
  if (!Array.isArray(activeInteractions) || activeInteractions.some((interaction) => !interaction || typeof interaction !== "object" || Array.isArray(interaction))) {
    throw new Error(`machine returned runtime interactions update for session ${sessionId} without active interactions`)
  }
  return {
    activeInteractions: [...activeInteractions] as Record<string, unknown>[],
    activeInteractionCount: activeInteractions.length,
  }
}
