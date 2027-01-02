import type {
  RuntimeSession,
  SessionConfigState,
  SessionInvite,
  SessionMember,
  SliceRecord,
} from "./kernel-types.js"
import {
  createSessionInviteRequest,
  createSessionRequest,
  getSessionStateRequest,
  joinSessionInviteRequest,
  listFinishedRoomWorkRequest,
  listSlicesRequest,
  listSessionMembersRequest,
  listSessionsRequest,
  resolveSessionRequest,
  revokeSessionInviteRequest,
  updateSessionConfigRequest,
} from "./ipc-requests.js"
import type { ParsedShellCommand, ShellCommandResult, ShellContext } from "./shell-core.js"
import {
  parseExecutionMode,
  parsePermissionLevel,
} from "./shell-agent-policy.js"
import {
  parsePlacementOptions,
  resolveShellPlacement,
  shellGitWorktreePlacement,
  type ShellPlacementDeps,
} from "./shell-placement.js"
import { resolveShellSliceRef } from "./shell-slice-placement.js"
import {
  formatSessionInvite,
  formatSessionInvites,
  formatSessionList,
  formatSessionMembers,
} from "./shell-session-format.js"
import { formatSessionRuntimeStatus } from "./shell-session-status-format.js"
import {
  attachShellSession,
  resolveShellAttachmentId,
} from "./shell-session-attachment.js"
import { sessionContextAgentId } from "./shell-session-context.js"
import { formatWorkspaceLiveSyncModeLabel } from "./workspace-live-sync-mode.js"

const sessionCreateUsage = "usage: session new [directory] [--dir <directory>] [--worktree <directory> --branch <branch>] [--slice off|new:headless|new:headed|<slice-ref>]"

type ShellKernelClient = {
  send: (request: Record<string, unknown>) => Promise<Record<string, unknown>>
}

export type ShellSessionCommandDeps = ShellPlacementDeps & {
  client: ShellKernelClient
  clientId?: string | undefined
}

export async function executeSessionCommand(
  parsed: ParsedShellCommand,
  context: ShellContext,
  deps: ShellSessionCommandDeps,
): Promise<ShellCommandResult> {
  const [action, ...args] = parsed.args
  switch (action) {
    case "list":
    case "ls": {
      const response = await deps.client.send(listSessionsRequest())
      const sessions = expectVariant<{ sessions: RuntimeSession[] }>(response, "SessionsListed").sessions
      return {
        ok: true,
        message: formatSessionList(sessions, context.sessionId),
        data: { sessions },
      }
    }
    case "work": {
      if (!context.sessionId) {
        return { ok: false, message: "open the Room with `session use <ref>` first" }
      }
      const cursor = args.length === 0 ? null : Number(args[0])
      if (args.length > 1 || (cursor !== null && (!Number.isSafeInteger(cursor) || cursor < 1))) {
        return { ok: false, message: "usage: session work [before]" }
      }
      const response = await deps.client.send(listFinishedRoomWorkRequest(context.sessionId, cursor))
      // Each entry is the Room's agent work as the session state carries it, named by `work_id`.
      const page = expectVariant<{
        work: NonNullable<RuntimeSession["agent_work"]>
        next_before: number | null
      }>(response, "FinishedRoomWork")
      return { ok: true, format: "json", message: JSON.stringify(page, null, 2), data: page }
    }
    case "status":
    case "info":
    case "inspect": {
      const sessionRef = args[0]
      if (args.length > 1) {
        return { ok: false, message: "usage: session status [session-ref]" }
      }
      if (sessionRef) {
        const resolved = await deps.client.send(resolveSessionRequest(sessionRef, context.workspace))
        const resolvedSession = expectVariant<{ session: RuntimeSession }>(resolved, "SessionResolved").session
        const stateResponse = await deps.client.send(getSessionStateRequest(resolvedSession.id))
        const session = expectVariant<{ session: RuntimeSession }>(stateResponse, "SessionState").session
        return sessionStatusResult(session, deps)
      }
      if (!context.sessionId) {
        return { ok: false, message: "usage: session status [session-ref]" }
      }
      const response = await deps.client.send(getSessionStateRequest(context.sessionId))
      const session = expectVariant<{ session: RuntimeSession }>(response, "SessionState").session
      return sessionStatusResult(session, deps)
    }
    case "new":
    case "create": {
      const { metaagent, rest } = parseSessionCreateMetaagent(args)
      if (metaagent) {
        return { ok: false, message: "creating separate metaagents is deprecated; create a regular session and send /meta <task> to enter meta mode" }
      }
      const placement = parsePlacementOptions(rest, true)
      if (placement.error) {
        return { ok: false, message: placement.error }
      }
      if (placement.options.kernelRef) {
        return { ok: false, message: sessionCreateUsage }
      }
      if (placement.options.positional.length > 1) {
        return { ok: false, message: sessionCreateUsage }
      }
      const worktree = (await resolveShellPlacement(placement.options, context.worktree, "session working directory", deps))
        ?? context.worktree
      const worktreePlacement = shellGitWorktreePlacement(placement.options)
      const sliceRef = await resolveShellSliceRef(placement.options.sliceRef, context, worktree, deps, placement.options.sliceDisplayMode)
      const response = await deps.client.send(createSessionRequest(context.workspace, worktree, undefined, undefined, sliceRef ?? null, undefined, undefined, worktreePlacement))
      const payload = expectVariant<{ session: RuntimeSession }>(response, "SessionCreated")
      const session = payload.session
      const attachmentId = await attachShellSession(session.id, deps)
      const contextUpdates = {
        sessionId: session.id,
        ...(attachmentId ? { attachmentId } : {}),
        agentId: sessionContextAgentId(session),
        workspace: session.workspace_id,
        worktree: session.worktree_id,
      }
      return resourceResult(
        `created session ${session.alias ?? session.id} in ${session.worktree_id}`,
        parsed.assignment,
        session.id,
        contextUpdates,
        { session },
      )
    }
    case "attach":
    case "use": {
      const sessionRef = args[0]
      if (!sessionRef) {
        return { ok: false, message: `usage: session ${action} <ref>` }
      }
      const response = await deps.client.send(resolveSessionRequest(sessionRef, context.workspace))
      const session = expectVariant<{ session: RuntimeSession }>(response, "SessionResolved").session
      const attachmentId = await attachShellSession(session.id, deps)
      const contextUpdates = {
        sessionId: session.id,
        ...(attachmentId ? { attachmentId } : context.attachmentId ? { attachmentId: context.attachmentId } : {}),
        agentId: sessionContextAgentId(session),
        workspace: session.workspace_id,
        worktree: session.worktree_id,
      }
      return resourceResult(
        `current session = ${session.alias ?? session.id}`,
        parsed.assignment,
        session.id,
        contextUpdates,
        { session },
      )
    }
    case "mode": {
      if (!context.sessionId) {
        return { ok: false, message: "no current session; run `session new` or `session use <ref>` first" }
      }
      const nextMode = parseExecutionMode(args[0])
      if (!args[0]) {
        const response = await deps.client.send(getSessionStateRequest(context.sessionId))
        const session = expectVariant<{ session: RuntimeSession }>(response, "SessionState").session
        return {
          ok: true,
          message: `session mode = ${parseExecutionMode(session.config_state?.values?.["agents.mode"]) ?? "build"}`,
          data: { session },
        }
      }
      if (!nextMode) {
        return { ok: false, message: "usage: session mode <build|plan>" }
      }
      const attachmentId = resolveShellAttachmentId(context)
      if (!attachmentId.ok) {
        return { ok: false, message: attachmentId.message }
      }
      const response = await deps.client.send(
        updateSessionConfigRequest(context.sessionId, attachmentId.attachmentId, { "agents.mode": nextMode }, false),
      )
      const payload = expectVariant<{ session: RuntimeSession; config: SessionConfigState }>(response, "SessionConfigUpdated")
      return {
        ok: true,
        message: `session mode = ${nextMode}`,
        data: payload,
      }
    }
    case "permissions": {
      if (!context.sessionId) {
        return { ok: false, message: "no current session; run `session new` or `session use <ref>` first" }
      }
      const nextLevel = parsePermissionLevel(args[0])
      if (!args[0]) {
        const response = await deps.client.send(getSessionStateRequest(context.sessionId))
        const session = expectVariant<{ session: RuntimeSession }>(response, "SessionState").session
        return {
          ok: true,
          message: `session permissions = ${parsePermissionLevel(session.config_state?.values?.["agents.permissions"]) ?? "yolo"}`,
          data: { session },
        }
      }
      if (!nextLevel) {
        return { ok: false, message: "usage: session permissions <required|yolo>" }
      }
      const attachmentId = resolveShellAttachmentId(context)
      if (!attachmentId.ok) {
        return { ok: false, message: attachmentId.message }
      }
      const response = await deps.client.send(
        updateSessionConfigRequest(context.sessionId, attachmentId.attachmentId, { "agents.permissions": nextLevel }, false),
      )
      const payload = expectVariant<{ session: RuntimeSession; config: SessionConfigState }>(response, "SessionConfigUpdated")
      return {
        ok: true,
        message: `session permissions = ${nextLevel}`,
        data: payload,
      }
    }
    case "members": {
      const sessionId = args[0] ?? context.sessionId
      if (!sessionId) {
        return { ok: false, message: "usage: session members [session-ref]" }
      }
      const response = await deps.client.send(listSessionMembersRequest(sessionId))
      const payload = expectVariant<{ members: SessionMember[]; invites: SessionInvite[] }>(response, "SessionMembersListed")
      return { ok: true, message: formatSessionMembers(payload.members, payload.invites), data: payload }
    }
    case "invites": {
      const sessionId = args[0] ?? context.sessionId
      if (!sessionId) {
        return { ok: false, message: "usage: session invites [session-ref]" }
      }
      const response = await deps.client.send(listSessionMembersRequest(sessionId))
      const payload = expectVariant<{ members: SessionMember[]; invites: SessionInvite[] }>(response, "SessionMembersListed")
      return { ok: true, message: formatSessionInvites(payload.invites), data: payload }
    }
    case "invite": {
      const [inviteAction, maxUsesRaw] = args
      if (inviteAction !== "create") {
        return { ok: false, message: "usage: session invite create [max-uses]" }
      }
      if (!context.sessionId) {
        return { ok: false, message: "no current session; run `session new` or `session use <ref>` first" }
      }
      const maxUses = maxUsesRaw ? Number.parseInt(maxUsesRaw, 10) : 1
      if (!Number.isFinite(maxUses) || maxUses <= 0) {
        return { ok: false, message: "usage: session invite create [max-uses]" }
      }
      const response = await deps.client.send(createSessionInviteRequest(context.sessionId, null, maxUses))
      const payload = expectVariant<{ invite: { invite: SessionInvite; invite_token: string }; session: RuntimeSession }>(response, "SessionInviteCreated")
      return {
        ok: true,
        message: formatSessionInvite(payload.invite.invite, payload.invite.invite_token),
        data: payload,
        contextUpdates: { sessionId: payload.session.id, agentId: sessionContextAgentId(payload.session) },
      }
    }
    case "join": {
      const [inviteToken, userId] = args
      if (!inviteToken || !userId) {
        return { ok: false, message: "usage: session join <invite-token> <user-id>" }
      }
      const response = await deps.client.send(joinSessionInviteRequest(inviteToken, userId))
      const payload = expectVariant<{ member: SessionMember; session: RuntimeSession }>(response, "SessionInviteJoined")
      const attachmentId = await attachShellSession(payload.session.id, deps)
      return {
        ok: true,
        message: `joined session ${payload.session.alias ?? payload.session.id} as ${payload.member.user_id}`,
        data: payload,
        contextUpdates: {
          sessionId: payload.session.id,
          ...(attachmentId ? { attachmentId } : {}),
          agentId: sessionContextAgentId(payload.session),
          workspace: payload.session.workspace_id,
          worktree: payload.session.worktree_id,
        },
      }
    }
    case "revoke-invite": {
      const inviteRef = args[0]
      if (!context.sessionId || !inviteRef) {
        return { ok: false, message: "usage: session revoke-invite <invite-id>" }
      }
      const response = await deps.client.send(revokeSessionInviteRequest(context.sessionId, inviteRef))
      const payload = expectVariant<{ invite: SessionInvite; session: RuntimeSession }>(response, "SessionInviteRevoked")
      return {
        ok: true,
        message: `revoked session invite ${payload.invite.invite_id}`,
        data: payload,
        contextUpdates: { sessionId: payload.session.id, agentId: sessionContextAgentId(payload.session) },
      }
    }
    default:
      return { ok: false, message: "usage: session list|status|work|new|attach|use|members|invites|invite|join|revoke-invite|mode|permissions" }
  }
}

function parseSessionCreateMetaagent(args: string[]): { metaagent: boolean; rest: string[] } {
  let metaagent = false
  const rest: string[] = []
  for (const arg of args) {
    if (arg === "--meta" || arg === "--metaagent") {
      metaagent = true
    } else {
      rest.push(arg)
    }
  }
  return { metaagent, rest }
}

async function sessionStatusResult(
  session: RuntimeSession,
  deps: ShellSessionCommandDeps,
): Promise<ShellCommandResult> {
  const { slices, sliceLookupError } = await loadSessionStatusSlices(session, deps)
  return {
    ok: true,
    message: formatSessionRuntimeStatus(session, { slices, sliceLookupError }),
    data: { session, slices },
  }
}

async function loadSessionStatusSlices(
  session: RuntimeSession,
  deps: ShellSessionCommandDeps,
): Promise<{ slices: readonly SliceRecord[]; sliceLookupError: string | null }> {
  if (!Array.isArray(session.agents) || !session.agents.some((agent) => agent.remote_execution)) {
    return { slices: [], sliceLookupError: null }
  }
  try {
    const response = await deps.client.send(listSlicesRequest())
    return {
      slices: expectVariant<{ slices: SliceRecord[] }>(response, "SlicesListed").slices,
      sliceLookupError: null,
    }
  } catch (error) {
    return {
      slices: [],
      sliceLookupError: error instanceof Error ? error.message : "slice lookup failed",
    }
  }
}

function resourceResult(
  message: string,
  assignment: string | undefined,
  value: string,
  contextUpdates: ShellCommandResult["contextUpdates"],
  data: unknown,
): ShellCommandResult {
  return {
    ok: true,
    message,
    data,
    bindings: assignment ? { [assignment]: value } : undefined,
    contextUpdates,
  }
}

function expectVariant<T>(response: Record<string, unknown>, variant: string): T {
  if (!(variant in response)) {
    throw new Error(`unexpected response variant: expected ${variant}`)
  }
  return response[variant] as T
}

function formatCreatedSessionWorkspaceLiveSync(session: RuntimeSession): string {
  const mode = session.workspace_live_sync_mode
  if (!mode || mode === "unrestricted") {
    return `workspace live sync: ${formatWorkspaceLiveSyncModeLabel(mode)}; use \`workspace sync managed\`, \`workspace sync tracked\`, or \`workspace sync off\` to change`
  }
  return `workspace live sync: ${formatWorkspaceLiveSyncModeLabel(mode)}; use \`workspace sync off\` to disable`
}
