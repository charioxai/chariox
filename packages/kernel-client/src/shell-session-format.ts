import { basename } from "node:path"

import type {
  CloudCollaborator,
  CloudSessionMember,
  RuntimeSession,
  SessionInvite,
  SessionMember,
} from "./kernel-types.js"
import {
  remoteWorkerProviderRunIsMissing,
  remoteWorkerProviderRunRecoveryAction,
} from "./provider-run-recovery.js"
import { formatSessionHomeKernelLabel } from "./session-runtime-labels.js"
import { sessionAgentBusyForProviderRunRecovery } from "./session-prompt-work.js"
import { formatWorkspaceLiveSyncModeLabel } from "./workspace-live-sync-mode.js"

function nonNegativeInt(value: unknown): number {
  return typeof value === "number" && Number.isFinite(value) && value > 0 ? Math.trunc(value) : 0
}

export function formatSessionList(sessions: RuntimeSession[], currentSessionId?: string): string {
  if (!Array.isArray(sessions) || sessions.length === 0) {
    return "No sessions found."
  }
  return [
    "Sessions",
    ...sessions.map((session) => {
      const name = session.alias ? `\`${session.alias}\` (\`${session.id}\`)` : `\`${session.id}\``
      const worktree = typeof session.worktree_id === "string" ? session.worktree_id : ""
      const location = basename(worktree) || worktree
      const cliCount = nonNegativeInt(session.connected_cli_count)
      const attachments = `${cliCount} ${cliCount === 1 ? "CLI" : "CLIs"}`
      const runtime = formatSessionRuntimeSummary(session)
      const remote = formatSessionRemoteRuntime(session)
      const current = session.id === currentSessionId ? " current" : ""
      const status = typeof session.status === "string" ? session.status.toLowerCase() : "unknown"
      return `- ${name} - ${status} - ${attachments} - ${location}${runtime}${remote}${current}`
    }),
  ].join("\n")
}

function formatSessionRuntimeSummary(session: RuntimeSession): string {
  const parts = [
    `home ${formatSessionHomeKernelLabel(session, "unknown")}`,
    session.owner_user_id?.trim() ? `owner ${session.owner_user_id.trim()}` : null,
    "authority home-owned",
  ].filter(Boolean)
  return ` - ${parts.join(" - ")}`
}

function formatSessionRemoteRuntime(session: RuntimeSession): string {
  const agents = Array.isArray(session.agents) ? session.agents : []
  const remoteAgents = agents.filter((agent) => agent?.remote_execution)
  if (remoteAgents.length === 0) return ""
  const workerRunGaps = remoteAgents.filter((agent) => remoteAgentHasWorkerRunGap(session, agent))
  const sliceAgents = remoteAgents.filter(remoteAgentIsSliceBacked)
  const remoteParts = [
    `${remoteAgents.length} agent${remoteAgents.length === 1 ? "" : "s"}`,
    sliceAgents.length > 0 ? `${sliceAgents.length} slice${sliceAgents.length === 1 ? "" : "s"}` : null,
  ].filter(Boolean)
  const remote = ` - remote ${remoteParts.join(", ")}`
  if (workerRunGaps.length === 0) return remote
  const target = workerRunGaps[0]
  const next = remoteWorkerProviderRunRecoveryAction(
    target?.agent_ref || target?.id,
    target?.remote_execution?.worker_machine_id,
  )
  return `${remote}, ${workerRunGaps.length} worker run gap${workerRunGaps.length === 1 ? "" : "s"} - next ${next}`
}

function remoteAgentHasWorkerRunGap(session: RuntimeSession, agent: RuntimeSession["agents"][number]): boolean {
  return remoteWorkerProviderRunIsMissing({
    agent,
    agentBusy: sessionAgentBusyForProviderRunRecovery(session, agent.id),
  })
}

function remoteAgentIsSliceBacked(agent: RuntimeSession["agents"][number]): boolean {
  return agent.remote_execution?.worker_kernel_id?.startsWith("slice:") ?? false
}

export function formatSessionMembers(members: SessionMember[], invites: SessionInvite[]): string {
  const lines = ["Session members"]
  const safeMembers = Array.isArray(members) ? members : []
  if (safeMembers.length === 0) {
    lines.push("- none")
  } else {
    for (const member of safeMembers) {
      const inviter = member.invited_by_user_id ? ` invited_by=${member.invited_by_user_id}` : ""
      lines.push(`- ${member.user_id}${inviter}`)
    }
  }
  lines.push(formatSessionInvites(invites))
  return lines.join("\n")
}

export function formatSessionInvites(invites: SessionInvite[], nowMs = Date.now()): string {
  const lines = ["Session invites"]
  const safeNow = typeof nowMs === "number" && Number.isFinite(nowMs) ? nowMs : Date.now()
  const safeInvites = Array.isArray(invites) ? invites : []
  const activeInvites = safeInvites.filter((invite) => (
    invite
    && invite.revoked_at_ms == null
    && (invite.expires_at_ms == null || (typeof invite.expires_at_ms === "number" && Number.isFinite(invite.expires_at_ms) && invite.expires_at_ms > safeNow))
    && (invite.max_uses == null || (typeof invite.max_uses === "number" && Number.isFinite(invite.max_uses) && typeof invite.used_count === "number" && Number.isFinite(invite.used_count) && invite.used_count < invite.max_uses))
  ))
  if (activeInvites.length === 0) {
    lines.push("- none")
  } else {
    for (const invite of activeInvites) {
      const maxUses = invite.max_uses ?? "unlimited"
      lines.push(`- ${invite.invite_id} uses=${nonNegativeInt(invite.used_count)}/${maxUses}`)
    }
  }
  return lines.join("\n")
}

export function formatSessionInvite(invite: SessionInvite, inviteToken: string): string {
  const maxUses = invite.max_uses ?? "unlimited"
  const expires = invite.expires_at_ms ? ` expires_at=${invite.expires_at_ms}` : ""
  return `session invite ${invite.invite_id} uses=0/${maxUses}${expires}\n${inviteToken}`
}

export function formatCloudMembers(members: CloudSessionMember[]): string {
  if (!Array.isArray(members) || members.length === 0) {
    return "no cloud members in session"
  }
  return members.map((member) => (
    `${member.user_id} ${member.email}${member.display_name ? ` (${member.display_name})` : ""}`
  )).join("\n")
}

export function formatCloudCollaborators(collaborators: CloudCollaborator[]): string {
  if (!Array.isArray(collaborators) || collaborators.length === 0) {
    return "no recent cloud collaborators"
  }
  return collaborators.map((collaborator) => (
    `${collaborator.user_id} ${collaborator.email} shared_sessions=${nonNegativeInt(collaborator.shared_session_count)}`
  )).join("\n")
}
