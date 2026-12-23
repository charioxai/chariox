import type {
  CollaborationLevel,
  CloudCollaborator,
  CloudSessionMember,
  RuntimeSession,
  SessionInvite,
  SessionMember,
} from "./kernel-types.js"
import {
  acceptCloudSessionInviteRequest,
  cloudRelayStatusRequest,
  createCloudSessionInviteRequest,
  createSessionInviteRequest,
  joinSessionInviteRequest,
  listCloudCollaboratorsRequest,
  listCloudSessionMembersRequest,
} from "./ipc-requests.js"
import type { ParsedShellCommand, ShellCommandResult, ShellContext } from "./shell-core.js"
import { attachShellSession } from "./shell-session-attachment.js"
import { sessionContextAgentId } from "./shell-session-context.js"
import {
  formatCloudCollaborators,
  formatCloudMembers,
} from "./shell-session-format.js"

type ShellKernelClient = {
  send: (request: Record<string, unknown>) => Promise<Record<string, unknown>>
  ensureAuthenticated?: (() => Promise<boolean>) | undefined
}

export type ShellCloudCommandDeps = {
  client: ShellKernelClient
  cloudAccountClient?: ShellKernelClient | undefined
  clientId?: string | undefined
}

export async function executeCloudCommand(
  parsed: ParsedShellCommand,
  context: ShellContext,
  deps: ShellCloudCommandDeps,
): Promise<ShellCommandResult> {
  const [area, action, ...args] = parsed.args
  // MP-08 / MP-11: without a private client adapter, status stays the kernel's owner-authorized enrollment view.
  const cloudClient = deps.cloudAccountClient ?? (!area || area === "status" ? deps.client : undefined)
  if (!cloudClient || (cloudClient.ensureAuthenticated && !await cloudClient.ensureAuthenticated())) return {ok:false, message:"Sign in the client Cloud account before using cloud commands; kernel enrollment does not grant human account authority"}
  if (area === "invite" && action === "create") {
    if (!context.sessionId) {
      return { ok: false, message: "no current session; run `session new` or `session use <ref>` first" }
    }
    const collaborationLevel = parseCollaborationLevel(args)
    if (!collaborationLevel) {
      return { ok: false, message: "usage: cloud invite create [max-uses|--max-uses n] [--level private|transparent|full]" }
    }
    const maxUsesIndex = args.findIndex((value) => value === "--max-uses")
    const hasPositionalMaxUses = maxUsesIndex < 0 && args[0] !== undefined && !args[0].startsWith("--")
    const rawMaxUses = maxUsesIndex >= 0 ? args[maxUsesIndex + 1] : (hasPositionalMaxUses ? args[0] : undefined)
    const maxUses = maxUsesIndex >= 0 || hasPositionalMaxUses
      ? parsePositiveInt(rawMaxUses)
      : 1
    if (maxUses === null || !Number.isFinite(maxUses) || maxUses <= 0) {
      return { ok: false, message: "usage: cloud invite create [max-uses|--max-uses n] [--level private|transparent|full]" }
    }
    const localResponse = await deps.client.send(createSessionInviteRequest(context.sessionId, null, maxUses, collaborationLevel))
    const local = expectVariant<{ invite: { invite: SessionInvite; invite_token: string }; session: RuntimeSession }>(
      localResponse,
      "SessionInviteCreated",
    )
    const cloudResponse = await cloudClient.send(createCloudSessionInviteRequest(context.sessionId, {
      displayName: local.session.alias ?? local.session.id,
      maxUses,
      collaborationLevel,
    }))
    const cloud = expectVariant<{ invite: { invite_token: string; invite_id: string } }>(
      cloudResponse,
      "CloudSessionInviteCreated",
    )
    return {
      ok: true,
      message: [
        `cloud invite ${cloud.invite.invite_id}`,
        `cloud_invite=${cloud.invite.invite_token}`,
        `local_invite=${local.invite.invite_token}`,
        `level=${collaborationLevel}`,
      ].join("\n"),
      data: { cloud, local },
      contextUpdates: { sessionId: local.session.id, agentId: sessionContextAgentId(local.session) },
    }
  }
  if (area === "invite" && action === "accept") {
    const inviteToken = args[0]
    const localInviteToken = args[1]
    if (!inviteToken) {
      return { ok: false, message: "usage: cloud invite accept <cloud-invite-token> [local-invite-token]" }
    }
    const cloudResponse = await cloudClient.send(acceptCloudSessionInviteRequest(inviteToken))
    const cloud = expectVariant<{ acceptance: { user_id: string } }>(cloudResponse, "CloudSessionInviteAccepted")
    if (!localInviteToken) {
      return {
        ok: true,
        message: `accepted cloud invite as ${cloud.acceptance.user_id}; provide local invite token to join the kernel session`,
        data: cloud,
      }
    }
    const joinResponse = await deps.client.send(joinSessionInviteRequest(localInviteToken, cloud.acceptance.user_id))
    const joined = expectVariant<{ member: SessionMember; session: RuntimeSession }>(joinResponse, "SessionInviteJoined")
    const attachmentId = await attachShellSession(joined.session.id, deps)
    return {
      ok: true,
      message: `joined session ${joined.session.alias ?? joined.session.id} as ${joined.member.user_id}`,
      data: { cloud, joined },
      contextUpdates: {
        sessionId: joined.session.id,
        ...(attachmentId ? { attachmentId } : {}),
        agentId: sessionContextAgentId(joined.session),
        workspace: joined.session.workspace_id,
        worktree: joined.session.worktree_id,
      },
    }
  }
  if ((area === "members" && !action) || (area === "members" && action === "list")) {
    const sessionId = context.sessionId
    if (!sessionId) {
      return { ok: false, message: "usage: cloud members [list]" }
    }
    const response = await cloudClient.send(listCloudSessionMembersRequest(sessionId))
    const payload = expectVariant<{ members: CloudSessionMember[] }>(response, "CloudSessionMembersListed")
    return { ok: true, message: formatCloudMembers(payload.members), data: payload }
  }
  if ((area === "collaborators" && !action) || (area === "collaborators" && action === "list")) {
    const response = await cloudClient.send(listCloudCollaboratorsRequest())
    const payload = expectVariant<{ collaborators: CloudCollaborator[] }>(response, "CloudCollaboratorsListed")
    return { ok: true, message: formatCloudCollaborators(payload.collaborators), data: payload }
  }
  if (!area || area === "status") {
    const response = await cloudClient.send(cloudRelayStatusRequest())
    const payload = expectVariant<{ profile: { account_slug?: string; email?: string } | null }>(response, "CloudRelayStatus")
    return {
      ok: true,
      message: payload.profile ? `cloud profile ${payload.profile.account_slug ?? payload.profile.email ?? "configured"}` : "cloud profile not configured",
      data: payload,
    }
  }
  return { ok: false, message: "usage: cloud invite create|accept | cloud members | cloud collaborators | cloud status" }
}

function parsePositiveInt(value: string | undefined): number | null {
  if (typeof value !== "string" || !/^[1-9][0-9]*$/.test(value)) return null
  const parsed = Number(value)
  return Number.isSafeInteger(parsed) && parsed > 0 && parsed <= 2_147_483_647 ? parsed : null
}

export function parseCollaborationLevel(args: readonly string[]): CollaborationLevel | null {
  const levelIndex = args.findIndex((value) => value === "--level")
  if (levelIndex < 0) return "private"
  const raw = args[levelIndex + 1]
  if (raw === "private" || raw === "transparent" || raw === "full") return raw
  return null
}

function expectVariant<T>(response: Record<string, unknown>, variant: string): T {
  if (!response || typeof response !== "object" || Array.isArray(response) || !Object.hasOwn(response, variant)) {
    throw new Error(`unexpected response variant: expected ${variant}`)
  }
  return response[variant] as T
}
