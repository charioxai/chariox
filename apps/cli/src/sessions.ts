import path from "node:path"

import { formatSessionHomeKernelLabel } from "@chariox/kernel-client/session-runtime-labels"
import { formatWorkspaceLiveSyncModeCompactLabel } from "@chariox/kernel-client/workspace-live-sync-mode"
import {
  roomListSessionActivityNextAction,
  roomListSessionRecencyMs,
  roomListSessionRemoteActivityLabel,
  roomListSessionStatusLabel,
  roomListTimestampLabel,
} from "@chariox/kernel-client/room-list-activity"
import {
  decideBootstrapAction,
  selectAttachableSession,
  type SessionBootstrapDecision,
} from "@chariox/kernel-client/session-bootstrap-policy"

import { HOTKEY_TOGGLE_LABEL } from "./hotkeys.js"

export const CHARIOX_ASCII_ART = [
  "  ____ _   _    _    ____  ___ _____  __",
  " / ___| | | |  / \\  |  _ \\|_ _/ _ \\ \\/ /",
  "| |   | |_| | / _ \\ | |_) || | | | \\  / ",
  "| |___|  _  |/ ___ \\|  _ < | | |_| /  \\ ",
  " \\____|_| |_/_/   \\_\\_| \\_\\___\\___/_/\\_\\",
].join("\n")

export const SESSION_NEW_HELP_TEXT = "Use arrows to choose a project, provider, model, variant, worktree, theme, or remote inventory. Enter on a project opens its sessions. E renames, R restores, A archives, and D deletes the selected project or session. Type / for commands, such as /credential vault unlock."
export const SESSION_NEW_PLACEHOLDER = "Use the waiting room arrows to choose your next session"
export const SESSION_NEW_FOOTER_HINT = `Waiting room • arrows move • Enter confirms • E rename • A archive • D delete • R restore • ${HOTKEY_TOGGLE_LABEL} hotkeys`
export const SESSION_NEW_ERROR_HINT = "No session attached. Use the waiting room to create or join a session."

export type SessionListEntry = {
  id: string
  project_id?: string
  alias?: string | null
  workspace_id?: string
  worktree_id: string
  workspace_live_sync_mode?: "managed" | "tracked" | "unrestricted" | null
  host_machine_id?: string | null
  host_daemon_id?: string | null
  kernel_id?: string | null
  machine_id?: string | null
  kernel_alias?: string | null
  machine_alias?: string | null
  workspace_label?: string | null
  directory?: string | null
  worktree_label?: string | null
  status: string
  created_at_ms?: number
  last_used_at_ms?: number | null
  last_activity_at_ms?: number | null
  last_prompt_sent_at_ms?: number | null
  connected_cli_count?: number
  joined_collaborator_count?: number
  pending_collaboration_invite_count?: number
  activity?: SessionActivitySummary
  agents?: Array<{
    id: string
    alias?: string | null
    provider: string
    model?: string | null
    variant?: string | null
    mode?: string | null
    permission?: string | null
    activity?: {
      working?: boolean
      error?: boolean
      unread_idle_output?: boolean
    }
  }>
  workflows?: Array<{
    id: string
    alias?: string | null
    activity?: { working?: boolean; error?: boolean }
  }>
}

export type SessionActivitySummary = {
  agent_count: number
  working_agent_count: number
  active_prompt_count: number
  queued_prompt_count: number
  error_agent_count: number
  unread_idle_agent_count?: number
  remote_agent_count?: number
  missing_worker_provider_run_count?: number
  home_proxy_agent_count?: number
  remote_extension_sync_issue_count?: number
  remote_extension_pending_revoke_count?: number
}

export {
  decideBootstrapAction,
  selectAttachableSession,
  type SessionBootstrapDecision,
}

function nonBlankAlias(alias?: string | null): string | null {
  return typeof alias === "string" && alias.trim().length > 0 ? alias : null
}

function normalizeAttachmentCount(value: unknown): number {
  if (typeof value !== "number" || !Number.isFinite(value) || value < 0) return 0
  return Math.floor(value)
}

export function formatSessionList(sessions: SessionListEntry[], currentSessionId?: string) {
  if (sessions.length === 0) {
    return "No sessions found."
  }

  return [
    "Sessions",
    ...sessions.map((session) => {
      const alias = nonBlankAlias(session.alias)
      const name = alias ? `\`${alias}\` (\`${session.id}\`)` : `\`${session.id}\``
      const worktree = typeof session.worktree_id === "string" ? session.worktree_id : ""
      const location = path.basename(worktree) || worktree
      const attachmentCount = normalizeAttachmentCount(session.connected_cli_count)
      const attachments = `${attachmentCount} ${attachmentCount === 1 ? "CLI" : "CLIs"}`
      const home = formatSessionHomeKernel(session)
      const liveSync = formatWorkspaceLiveSyncModeCompactLabel(session.workspace_live_sync_mode)
      const remote = formatSessionRemoteActivity(session)
      const next = formatSessionActivityNext(session)
      const current = session.id === currentSessionId ? " - current" : ""
      const status = typeof session.status === "string" ? session.status.toLowerCase() : "unknown"
      return `- ${name} - ${status} - ${attachments} - ${location}${home}${remote}${next}${current}`
    }),
  ].join("\n")
}

function formatSessionHomeKernel(session: SessionListEntry): string {
  const home = formatSessionHomeKernelLabel(session)
  return home === "-" ? "" : ` - home ${home}`
}

function formatSessionRemoteActivity(session: Pick<SessionListEntry, "activity">): string {
  const label = roomListSessionRemoteActivityLabel(session.activity)
  return label ? ` - ${label}` : ""
}

function formatSessionActivityNext(session: Pick<SessionListEntry, "activity">): string {
  const action = roomListSessionActivityNextAction(session)
  return action ? ` - next: ${action}` : ""
}

export function formatSessionDisplayLabel(session: { id: string; alias?: string | null }) {
  return nonBlankAlias(session.alias) ?? session.id
}

export function sessionBrowserTitle(session: { id: string; alias?: string | null }) {
  const alias = nonBlankAlias(session.alias)
  return (alias ? `${session.id} (${alias})` : session.id).slice(0, 30)
}

export function sessionBrowserStatus(session: Pick<SessionListEntry, "status" | "activity">) {
  return roomListSessionStatusLabel(session)
}

export function sessionBrowserTimestamp(value: number | null) {
  return roomListTimestampLabel(value)
}

export function sessionBrowserSortTime(session: {
  last_prompt_sent_at_ms?: number | null
  last_activity_at_ms?: number | null
  last_used_at_ms?: number | null
  created_at_ms?: number | null
}) {
  return roomListSessionRecencyMs(session)
}
