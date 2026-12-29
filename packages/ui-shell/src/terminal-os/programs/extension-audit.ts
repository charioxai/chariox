// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The kernel's record of what happened to an agent's extensions: grants and
// revocations, and each MCP tool call: a local agent's through the kernel's MCP
// proxy, a worker agent's through the home kernel. Calls carry the tool and the
// outcome, never the arguments or the output.
import { compactLocalDateTime, type RoomBanner } from "@chariox/terminal-domain"

export interface AuditEntry {
  readonly at: string
  readonly atMs?: number | undefined
  readonly kind: string
  readonly label: string
  /** The extension the event is about, `mcp:docs`, or empty. */
  readonly subject: string
  readonly detail: string
  /** A tool call's tool, and how it ended (allowed, denied, error) with the kernel's reason; empty for other events. */
  readonly tool: string
  readonly status: string
  readonly error: string
}

const labels: Record<string, string> = {
  "agent.extension_granted": "Granted an extension",
  "agent.extension_revoked": "Revoked an extension",
  "agent.mcp_granted": "Granted an MCP server",
  "agent.mcp_revoked": "Revoked an MCP server",
  "agent.skill_granted": "Granted a skill",
  "agent.skill_revoked": "Revoked a skill",
  "agent.mcp_tool_call": "MCP tool call",
  "home_extension.grant.created": "Home grant created",
  "home_extension.grant.revoked": "Home grant revoked",
  "home_extension.invoke.accepted": "Tool call accepted",
  "home_extension.invoke.completed": "Tool call completed",
  "home_extension.invoke.denied": "Tool call denied",
  "home_extension.invoke.cancelled": "Tool call cancelled",
  "home_extension.invoke.replayed": "Tool call replayed",
  "home_extension.manifest.synced": "Tools synced to the worker",
  "home_extension.manifest.failed": "Syncing tools to the worker failed",
}

const record = (value: unknown): Record<string, unknown> | null => (typeof value === "object" && value !== null && !Array.isArray(value) ? value as Record<string, unknown> : null)
const text = (value: unknown): string => (typeof value === "string" ? value : "")

const AGENT_CAPABILITY_KIND = /^agent\.(mcp|skill)_/
const REVOKED_RE = /revoked/
const GRANTED_RE = /granted|created/

function joinNonEmpty(a: string, b: string, c: string): string {
  let out = a
  if (b) out = out ? `${out} · ${b}` : b
  if (c) out = out ? `${out} · ${c}` : c
  return out
}

export function auditEntries(events: readonly Record<string, unknown>[]): AuditEntry[] {
  const out: AuditEntry[] = new Array(events.length)
  for (let i = 0; i < events.length; i++) {
    const event = events[i]!
    const kind = text(event.kind) || "event"
    const payload = record(event.payload)
    const grant = record(payload?.grant)
    const tool = record(payload?.tool)
    const named = grant ?? tool ?? payload
    // `agent.mcp_granted` names its extension in `capability_name`; the kind is in the event's own name.
    const namedKind = text(named?.kind)
    const namedName = text(named?.name)
    let subject: string
    if (namedKind && namedName) {
      subject = `${namedKind}:${namedName}`
    } else {
      const capName = text(payload?.capability_name)
      if (capName) {
        const eventKind = AGENT_CAPABILITY_KIND.exec(kind)?.[1]
        subject = `${eventKind ?? "extension"}:${capName}`
      } else {
        subject = text(payload?.name)
      }
    }
    const toolName = text(tool?.tool_name)
    const status = text(payload?.status)
    const error = text(payload?.error)
    out[i] = {
      at: typeof event.timestamp_ms === "number" ? compactLocalDateTime(event.timestamp_ms) : "",
      ...(typeof event.timestamp_ms === "number" ? { atMs: event.timestamp_ms } : {}),
      kind,
      label: labels[kind] ?? kind,
      subject,
      detail: joinNonEmpty(toolName ? `tool ${toolName}` : "", status ? `status ${status}` : "", error),
      tool: toolName,
      status,
      error,
    }
  }
  return out
}

/** The extension an event is about, as its kind (`mcp`, `script`, ...) and name; the kernel writes `extension:script:fmt` for a grant it names as one string. */
function extensionOf(subject: string): { readonly kind: string; readonly name: string } {
  const first = subject.indexOf(":")
  if (first === -1) return { kind: "", name: subject }
  if (first === 9 && subject.startsWith("extension:")) {
    const second = subject.indexOf(":", 10)
    if (second !== -1) return { kind: subject.slice(10, second), name: subject.slice(second + 1) }
  }
  return { kind: subject.slice(0, first), name: subject.slice(first + 1) }
}

/** Whether an event is about an App, which the kernel names by its installation id. */
export const isAppEntry = (entry: AuditEntry): boolean => extensionOf(entry.subject).kind === "app"

/**
 * What an agent's pane shows of its audit: the latest entries of the last few minutes, as the stripes of its
 * work stack. The kernel records a grant twice (the agent's event and the home grant); one stripe says it.
 * It names an App by its installation id: the stripe says the App's name from `appNames`, or just "App" while that is not known.
 */
export function auditBanners(entries: readonly AuditEntry[], nowMs: number, options: { readonly withinMs: number; readonly max: number; readonly appNames?: ReadonlyMap<string, string> }): RoomBanner[] {
  const seen: { readonly key: string; readonly at: number }[] = []
  const banners: RoomBanner[] = []
  const recent: { readonly entry: AuditEntry; readonly at: number }[] = []
  for (let i = 0; i < entries.length; i++) {
    const entry = entries[i]!
    if (entry.at === "" && entry.atMs === undefined) continue
    const at = entry.atMs ?? Date.parse(entry.at)
    if (nowMs - at <= options.withinMs) recent.push({ entry, at })
  }
  recent.sort((a, b) => b.at - a.at)
  for (let i = 0; i < recent.length; i++) {
    const { entry, at } = recent[i]!
    const { kind, name } = extensionOf(entry.subject)
    const verb = entry.tool ? "Tool call" : REVOKED_RE.test(entry.kind) ? "Revoked" : GRANTED_RE.test(entry.kind) ? "Granted" : entry.label
    const key = `${verb}|${kind}|${name}|${entry.tool}|${entry.status}`
    if (!entry.tool) {
      let dup = false
      for (let j = 0; j < seen.length; j++) {
        const other = seen[j]!
        if (other.key === key && Math.abs(other.at - at) <= 2_000) { dup = true; break }
      }
      if (dup) continue
    }
    seen.push({ key, at })
    banners.push({
      id: `audit:${entry.at}:${banners.length}`,
      label: name ? `${verb} · ${kind === "app" ? options.appNames?.get(name) ?? "App" : name}` : verb,
      text: entry.tool ? joinNonEmpty(entry.tool, entry.status, entry.error) : kind || entry.detail,
    })
    if (banners.length === options.max) break
  }
  return banners
}
