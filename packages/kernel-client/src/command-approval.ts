// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// Reads the text of a command approval, so that every client and card can show the command once and name the folder, reason, and differing session patterns.
// The machine writes a heading, the command as it is, and then its own fields: each a paragraph of its own, in a fixed order. A command may
// hold lines that look like such a field. So only the fields of the known format count, and only when the text can be read in one way;
// otherwise nothing is taken apart and the card shows the whole text in its order.
import { withoutRepeats } from "./command-approval-repeats.js"

export interface ParsedCommandApproval {
  readonly command: string
  readonly folder: string | null
  readonly reason: string | null
  readonly extra: string | null
}

interface Format {
  readonly head: RegExp
  /** The labels of the fields after the command, in the order in which they are written. */
  readonly fields: readonly string[]
}

const formats: readonly Format[] = [
  // Codex: approval_bodies.rs
  { head: /^Approve command execution\?\n\n/, fields: ["cwd: ", "reason: ", "parsed:\n"] },
  // OpenCode: opencode_runtime/permission.rs
  { head: /^Approve OpenCode [^\n]+ request\?\n\n(?:tool: [^\n]*\n\n)?command: /, fields: ["cwd: ", "reason: ", "patterns: "] },
  // Claude: provider_output_claude_native/permission.rs, with the session rule of claude_permission_rules.rs
  { head: /^(?:(?:[^\n]+\n)+\n)?Command:\n+/, fields: ["Allow for this session grants: "] },
]

/** A process that Chariox watches: the command is a list on one line (agent_process_permission.rs). */
const watched = /^Command: (\[[^\n]*\])\nDirectory: ([^\n]+)(?:\n([\s\S]+))?$/

const isJson = (text: string) => {
  try { JSON.parse(text); return true } catch { return false }
}

/** Whether a field's value can be the machine's own, and not a part of the command that only looks like a field. */
const plausible = (label: string, value: string) =>
  label === "patterns: " ? true
    : label === "parsed:\n" ? isJson(value)
      : !value.includes("\n") && (label !== "cwd: " || /^(?:[/~]|[A-Za-z]:[\\/])/.test(value))

/** Whether the text asks for a command, also when it can't be taken apart: its card gets the room to show the command. */
export const asksForCommand = (message: string) => watched.test(message.trim()) || formats.some(({ head }) => head.test(message.trim()))

export function parseCommandApproval(message: string): ParsedCommandApproval | null {
  const text = message.trim()
  const process = watched.exec(text)
  if (process) return { command: process[1]!, folder: process[2]!.trim(), reason: null, extra: process[3]?.trim() || null }

  for (const { head, fields } of formats) {
    const start = head.exec(text)
    if (!start) continue
    const body = text.slice(start[0].length)
    const found: { label: string; at: number }[] = []
    for (const label of fields) {
      const at = body.indexOf(`\n\n${label}`)
      if (at < 0) continue
      if (body.includes(`\n\n${label}`, at + 1) || at < (found.at(-1)?.at ?? 0)) return null
      found.push({ label, at })
    }
    const values = new Map(found.map(({ label, at }, index) => [label, body.slice(at + 2 + label.length, found[index + 1]?.at).trim()]))
    for (const [label, value] of values) if (!plausible(label, value)) return null
    const command = body.slice(0, found[0]?.at).trim()
    if (!command) return null

    const intro = start[0].replace(/(?:^|\n)command:\s*$/i, "").replace(/^Approve command execution\?\s*$/, "").trim()
    const rest = fields.filter(label => label !== "cwd: " && label !== "reason: " && values.has(label)).map(label => `${label}${values.get(label)}`)
    const extra = withoutRepeats(command, [intro, ...rest].filter(Boolean).join("\n\n"))
    const patterns = values.get("patterns: ")
    if (patterns?.includes("\n") && extra?.includes(`patterns: ${patterns}`)) return null
    return { command, folder: values.get("cwd: ") ?? null, reason: values.get("reason: ") ?? null, extra }
  }
  return null
}

/** Concise one-line text for compact rows, tooltips, banners, and Inbox list previews. */
export function formatCommandApprovalSummary(approval: ParsedCommandApproval): string {
  const parts = [approval.command]
  if (approval.folder) parts.push(`Folder: ${approval.folder}`)
  if (approval.reason) parts.push(approval.reason)
  if (approval.extra) parts.push(approval.extra)
  return parts.join(" · ")
}

/** Multi-line text for terminal clients that show the full command without HTML markup. */
export function formatCommandApprovalLines(approval: ParsedCommandApproval): string {
  const lines = [approval.command]
  if (approval.folder) lines.push(`Folder: ${approval.folder}`)
  if (approval.reason) lines.push(`Reason: ${approval.reason}`)
  if (approval.extra) lines.push(approval.extra)
  return lines.join("\n")
}
