// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type {
  TerminalOutputEntry,
} from "./runtime-state.js"

type RenderableEntry = Pick<TerminalOutputEntry, "role" | "noticeKind" | "noticeReason" | "source" | "externalObservation" | "key" | "text">

export function terminalOutputEntryShouldRenderInAgentPane(
  entry: RenderableEntry,
): boolean {
  if (!entry || typeof entry !== "object") {
    return false
  }
  if (entry.noticeKind !== undefined) {
    return entry.noticeKind !== "internal"
  }
  return entry.role !== "status" || entry.noticeReason !== undefined
}

export function terminalOutputEntryShouldRenderInTurn(
  entry: RenderableEntry,
): boolean {
  return terminalOutputEntryShouldRenderInAgentPane(entry)
}
