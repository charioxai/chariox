// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { ToolDisplay } from "@chariox/tool-display"

const WHITESPACE_RUN = /\s+/g
const RAN_PREFIX = /^((?:.* · )?)(Ran|Running) (?!a command$)/
const CWD_PREFIX = /^cwd /
const CLIPPED_TITLE = /^(.*)…( \(\+\d+ −\d+\))?$/
const LINE_SPLIT = /\r?\n/

const record = (value: unknown): Record<string, unknown> | undefined => value && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : undefined
const text = (value: unknown): string | undefined => {
  if (typeof value !== "string") return undefined
  const trimmed = value.trim()
  return trimmed ? trimmed : undefined
}
const clip = (value: string, max = 80) => { const line = value.replace(WHITESPACE_RUN, " ").trim(); return line.length > max ? `${line.slice(0, max - 1)}…` : line }

/**
 * What the call did, in words. A shell call the provider gave no description is titled by its command line (the stored text the
 * opened call shows), as "Ran npm test".
 */
export function toolCallTitle(display: ToolDisplay, raw: Record<string, unknown>, wait: WaitEnding = waitEnding(raw, "running")): string {
  return raw.tool === "chariox.wait" ? waitTitle(raw, wait) : shellCallTitle(display, raw, commandTitle(raw))
}

/** How an agent's wait ended: `null` while it lasts, `broken` when nothing it waited for came (it was stopped, or what it waited on was lost). */
export type WaitEnding = "normal" | "broken" | null

const BROKEN_WAIT = new Set(["cancelled", "source_lost", "connection_lost", "machine_removed"])

/** The kernel stores every ended wait as completed and names its ending in `woken_by`; a record without one tells it by its status alone. */
export function waitEnding(raw: Record<string, unknown>, status: "running" | "failed" | "stopped" | "done"): WaitEnding {
  const by = text(record(raw.woken_by)?.kind)
  if (by) return BROKEN_WAIT.has(by) ? "broken" : "normal"
  if (status === "failed" || status === "stopped") return "broken"
  return status === "done" || typeof raw.finished_at_ms === "number" ? "normal" : null
}

/** The kernel's row for an agent's wait: what would wake it while it lasts (the row words that from the kernel's list of its events); how long it lasted and what ended it once the agent woke. The agent's own words about it are not shown. */
function waitTitle(raw: Record<string, unknown>, ending: WaitEnding): string {
  if (ending === null) return "Waiting"
  const seconds = typeof raw.started_at_ms === "number" && typeof raw.finished_at_ms === "number" ? Math.max(0, Math.round((raw.finished_at_ms - raw.started_at_ms) / 1000)) : undefined
  const waited = seconds === undefined ? "" : seconds < 60 ? ` ${seconds} s` : ` ${Math.floor(seconds / 60)} min ${seconds % 60} s`
  const woken = record(raw.woken_by)
  const by = text(woken?.kind) ?? (raw.status === "cancelled" || raw.status === "canceled" ? "cancelled" : undefined)
  const label = text(woken?.label)
  // Its deadline ended it: its own, or the kernel's default wait timeout.
  if (by === "deadline_reached") return `Timed out after${waited}`
  if (by === "cancelled") return `Waited${waited} · cancelled`
  if (by === "machine_removed") return `Waited${waited} · machine removed`
  if (by === "connection_lost") return `Waited${waited} · ${label ? `connection to ${label} lost` : "connection lost"}`
  if (by === "source_lost") return `Waited${waited} · ${label ? `${label} ended` : "wait ended"}`
  return `Waited${waited}${by ? ` · woken by ${wokenBy[by] ?? by.replace(/_/g, " ")}` : ""}`
}

const wokenBy: Readonly<Record<string, string>> = {
  wait_recheck: "a check-in", message: "a message", child_finished: "a sub-agent finishing",
  source_completed: "its source ending", peer_event: "another agent", output_matched: "matching output",
}

/** The call in words alone, for the run's line: a command is not named there. */
export function toolCallSummary(display: ToolDisplay, raw: Record<string, unknown>): string {
  return shellCallTitle(display, raw, undefined)
}

function shellCallTitle(display: ToolDisplay, raw: Record<string, unknown>, command: string | undefined): string {
  const title = fullPathTitle(display.title, raw)
  const ran = RAN_PREFIX.exec(title)
  if (!ran) return title
  const description = text(record(raw.input)?.description) ?? text(raw.description)
  const what = description && !CWD_PREFIX.test(description) ? clip(description) : command ? `${ran[2]} ${command}` : ran[2] === "Running" ? "Running a command" : "Ran a command"
  return `${ran[1]}${what}`
}

/** What the call does in the agent's own words: its description, when it has one. */
export function toolCallWords(raw: Record<string, unknown>): string | undefined {
  const description = text(record(raw.input)?.description) ?? text(raw.description)
  return description && !CWD_PREFIX.test(description) ? clip(description) : undefined
}

// What leads a command line without being the call: "cd app &&", "set -e;", "export CI=1;".
const PROLOGUE = /^(?:cd\s+\S+|set(?:\s+[-+][^\s;&]*)+(?:\s+pipefail)?|export\s+\S+)(?:\s*(?:&&|;)\s*|\s*$)/
const SHELL_WRAPPER = /^(?:\S*\/)?(?:bash|sh|zsh)\s+-l?c\s+(['"])([\s\S]*)\1$/

/** The first line of the call's command that says something, without its prologue and the `bash -lc` Codex wraps it in. */
function commandTitle(raw: Record<string, unknown>): string | undefined {
  const input = record(raw.input)
  const field = input?.command ?? input?.cmd
  let command: string | undefined
  if (Array.isArray(field)) {
    let joined = ""
    for (let i = 0; i < field.length; i++) {
      const part = field[i]
      if (typeof part === "string") joined = joined ? `${joined} ${part}` : part
    }
    command = joined
  } else {
    command = text(field)
  }
  if (!command) return undefined
  const script = command.trim().replace(SHELL_WRAPPER, (_, quote: string, body: string) => quote === "'" ? body.replace(/'\\''/g, "'") : body.replace(/\\(["\\$`])/g, "$1")).trim()
  const rawLines = script.split(LINE_SPLIT)
  let firstLine: string | undefined
  for (let i = 0; i < rawLines.length; i++) {
    const normalized = rawLines[i]!.replace(WHITESPACE_RUN, " ").trim()
    if (!normalized) continue
    if (firstLine === undefined) firstLine = normalized
    const stripped = withoutPrologue(normalized)
    if (stripped) return clip(stripped)
  }
  return firstLine ? clip(firstLine) : undefined
}

function withoutPrologue(line: string): string {
  let rest = line
  while (PROLOGUE.test(rest)) rest = rest.replace(PROLOGUE, "")
  return rest
}

/**
 * The display clips a long title at its end, which cuts a path's file name off; the call's own path is put back whole,
 * so the pane can write it relative to the workspace (and clip what is left at its start, where the folders are).
 */
function fullPathTitle(title: string, raw: Record<string, unknown>): string {
  const input = record(raw.input)
  const path = text(input?.file_path) ?? text(input?.filePath) ?? text(input?.path) ?? text(input?.notebook_path)
  // an edit's line counts follow the clipped path: "Edited /long/pa… (+1 −0)"
  const clipped = CLIPPED_TITLE.exec(title)
  if (!path || !clipped || title.includes(path)) return title
  const at = clipped[1]!.indexOf(path.slice(0, Math.min(path.length, clipped[1]!.length, 24)))
  return at < 0 ? title : `${title.slice(0, at)}${path}${clipped[2] ?? ""}`
}

/** The row's tooltip: the call's own summary, except a command line. */
export function toolCallHint(display: ToolDisplay): string | undefined {
  const summary: string | undefined = display.summary
  return summary && !summary.startsWith("$ ") ? summary : undefined
}
