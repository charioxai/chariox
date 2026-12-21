// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelId } from "@chariox/terminal-domain"

export interface RoomLaunch {
  readonly kernelId: KernelId
  readonly sessionId: string
  readonly title: string
  readonly agentId?: string
  /** A conversation line to show once the Room is open on that agent (a search hit), revealed by the document that shows its window. */
  readonly revealHit?: RevealHit
}
/** `agentId` is the agent whose line it is (the Room may already be open on another one). `line` is dropped when the hit is stored (a pop-out's queue after an opener reload): conversation text is never stored. */
export interface RevealHit { readonly agentId: string; readonly sequence: number; readonly line?: string; readonly query: string }

/** A hit as a tab carries it (from a Room action, a pop-out's queue or memory): used only when it names its agent and history row. */
export function revealHitOf(value: unknown): RevealHit | null {
  const hit = value as Partial<Record<keyof RevealHit, unknown>> | null | undefined
  if (!hit || typeof hit.agentId !== "string" || typeof hit.sequence !== "number" || typeof hit.query !== "string") return null
  return { agentId: hit.agentId, sequence: hit.sequence, query: hit.query, ...(typeof hit.line === "string" ? { line: hit.line } : {}) }
}
