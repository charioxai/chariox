// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/** Maximum Unicode scalar values permitted in person-editable call-agent prompt additions (row 1281). */
export const CALL_AGENT_PROMPT_ADDITIONS_MAX_CHARS = 4_000

/** Read-only versioned Chariox default system prompt for the call agent (row 1281). */
export interface CallDefaultSystemPrompt {
  readonly version: string
  readonly prompt: string
}

/** Validates and normalizes person-editable call-agent prompt additions to match the kernel's Row 1281 bounds. */
export function validateCallAgentPromptAdditions(raw: string):
  | { readonly ok: true; readonly value: string | null; readonly chars: number; readonly maxChars: number }
  | { readonly ok: false; readonly error: string; readonly chars: number; readonly maxChars: number } {
  const maxChars = 4_000
  const normalized = raw.replace(/\r\n/g, "\n").replace(/\r/g, "\n")
  const trimmed = normalized.trim()
  if (!trimmed) return { ok: true, value: null, chars: 0, maxChars }
  const scalarChars = [...trimmed]
  const chars = scalarChars.length
  for (const ch of scalarChars) {
    const code = ch.codePointAt(0)!
    if ((code < 0x20 && ch !== "\n" && ch !== "\t") || code === 0x7f || (code >= 0x80 && code <= 0x9f)) {
      return { ok: false, error: "Prompt additions cannot contain control characters.", chars, maxChars }
    }
  }
  if (chars > maxChars) {
    return { ok: false, error: `Prompt additions must be at most ${maxChars.toLocaleString("en-US")} characters.`, chars, maxChars }
  }
  return { ok: true, value: trimmed, chars, maxChars }
}
