// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type {
  TerminalOutputRole,
} from "./runtime-state.js"

export function terminalOutputEntryText(role: TerminalOutputRole, text: string): string {
  return role === "user" ? trimSingleTrailingNewline(text) : text
}

function trimSingleTrailingNewline(text: string): string {
  if (text.endsWith("\r\n")) return text.slice(0, -2)
  return text.endsWith("\n") ? text.slice(0, -1) : text
}
