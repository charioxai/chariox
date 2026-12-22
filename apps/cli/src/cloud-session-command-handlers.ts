import type { CollaborationLevel, RuntimeSession } from "./cli-types.js"
import type { RelayCloudProfile } from "./preferences.js"

type CloudSessionInvitePayload = {
  invite: { invite_token: string; invite: { invite_id: string } }
  session: RuntimeSession
}

type CloudSessionJoinPayload = {
  member: { user_id: string }
  session: RuntimeSession
}

export type CloudSessionCommandHandlerDeps = {
  isAttached: () => boolean
  sessionState: () => RuntimeSession
  applySessionState: (session: RuntimeSession) => void
  attachBinding: (session: Pick<RuntimeSession, "id">, createdSession: boolean) => Promise<void>
  flashFooter: (message: string, tone: "info" | "error") => void
  appendNotice: (message: string) => void
  isRelayConnection?: () => boolean
  openExternalUrl?: (url: string) => Promise<boolean>
  createSessionInvite?: (
    sessionId: string,
    expiresInMs: number | null,
    maxUses: number | null,
    collaborationLevel?: CollaborationLevel,
  ) => Promise<CloudSessionInvitePayload>
  joinSessionInvite?: (
    inviteToken: string,
    userId: string,
  ) => Promise<CloudSessionJoinPayload>
  createCloudSessionInvite?: (
    sessionId: string,
    options: {
      displayName?: string | null
      expiresInMs?: number | null
      maxUses?: number | null
      collaborationLevel?: CollaborationLevel
    },
  ) => Promise<Record<string, unknown>>
  acceptCloudSessionInvite?: (inviteToken: string) => Promise<Record<string, unknown>>
  listCloudSessionMembers?: (sessionId: string) => Promise<Record<string, unknown>>
  listCloudCollaborators?: () => Promise<Record<string, unknown>[]>
}

export async function handleCloudSessionCommand(
  deps: CloudSessionCommandHandlerDeps,
  profile: RelayCloudProfile,
  area: string,
  action: string | undefined,
  args: string[],
): Promise<boolean> {
  if (area === "invite" && action === "create") {
    await createCloudInvite(deps, profile, args)
    return true
  }
  if (area === "invite" && action === "accept") {
    await acceptCloudInvite(deps, profile, args)
    return true
  }
  if ((area === "members" && !action) || (area === "members" && action === "list")) {
    await listCloudMembers(deps)
    return true
  }
  if ((area === "collaborators" && !action) || (area === "collaborators" && action === "list")) {
    await listCloudCollaborators(deps)
    return true
  }
  return false
}

async function createCloudInvite(
  deps: CloudSessionCommandHandlerDeps,
  profile: RelayCloudProfile,
  args: string[],
): Promise<void> {
  if (!deps.isAttached()) {
    deps.flashFooter("attach to a session before creating a cloud invite", "error")
    return
  }
  if (!deps.createCloudSessionInvite || !deps.createSessionInvite) {
    deps.flashFooter("cloud invite creation is unavailable in this build", "error")
    return
  }
  const parsedArgs = parseCloudInviteCreateArgs(args)
  if (!parsedArgs) {
    deps.flashFooter("usage: /cloud invite create [max-uses|--max-uses n] [--level private|transparent|full]", "error")
    return
  }
  const { maxUses, collaborationLevel } = parsedArgs
  const session = deps.sessionState()
  const local = await deps.createSessionInvite(session.id, null, maxUses, collaborationLevel)
  if (!deps.isAttached() || deps.sessionState().id !== session.id) {
    return
  }
  deps.applySessionState(local.session)
  const cloud = await deps.createCloudSessionInvite(session.id, {
    displayName: session.alias ?? session.id,
    maxUses,
    collaborationLevel,
  })
  const cloudInvite = cloud && typeof cloud === "object" && !Array.isArray(cloud)
    && Object.prototype.hasOwnProperty.call(cloud, "invite")
    && cloud.invite && typeof cloud.invite === "object"
    ? (cloud.invite as { invite_id?: string; invite_token?: string })
    : null
  if (!cloudInvite || typeof cloudInvite.invite_token !== "string" || !cloudInvite.invite_token.trim()) {
    deps.flashFooter("cloud invite response was incomplete", "error")
    return
  }
  const inviteUrl = buildCloudInviteUrl(profile.apiUrl, cloudInvite.invite_token, local.invite.invite_token)
  const opened = await deps.openExternalUrl?.(inviteUrl)
  deps.appendNotice(
    [
      "cloud session invite",
      `url=${inviteUrl}`,
      `cloud_invite=${cloudInvite.invite_token}`,
      `local_invite=${local.invite.invite_token}`,
      `level=${collaborationLevel}`,
      `cloud_invite_id=${cloudInvite.invite_id ?? "-"}`,
      opened ? "browser=opened" : "browser=manual",
    ].join("\n"),
  )
  deps.flashFooter(opened ? "opened cloud invite link" : "cloud invite created", "info")
}

async function acceptCloudInvite(
  deps: CloudSessionCommandHandlerDeps,
  profile: RelayCloudProfile,
  args: string[],
): Promise<void> {
  if (!deps.acceptCloudSessionInvite || !deps.joinSessionInvite) {
    deps.flashFooter("cloud invite acceptance is unavailable in this build", "error")
    return
  }
  const inviteRef = args[0]
  if (!inviteRef) {
    deps.flashFooter("usage: /cloud invite accept <invite-token-or-url>", "error")
    return
  }
  const parsed = parseCloudInviteReference(inviteRef)
  if (parsed.localInviteToken && deps.isRelayConnection?.() === false && profile.userId !== "local") {
    deps.flashFooter("cloud invite accepted only through relay identity; reconnect with the relay invite link", "error")
    return
  }
  const accepted = await deps.acceptCloudSessionInvite(parsed.cloudInviteToken)
  const acceptance = accepted && typeof accepted === "object" && !Array.isArray(accepted)
    && Object.prototype.hasOwnProperty.call(accepted, "acceptance")
    && accepted.acceptance && typeof accepted.acceptance === "object"
    ? (accepted.acceptance as { user_id?: string })
    : null
  const userId = (typeof acceptance?.user_id === "string" && acceptance.user_id.trim())
    ? acceptance.user_id
    : profile.userId
  if (!parsed.localInviteToken) {
    deps.appendNotice("cloud invite accepted, but no local_invite token was present; use the local session invite token to join the kernel session")
    deps.flashFooter(`cloud invite accepted as ${userId}`, "info")
    return
  }
  const joined = await deps.joinSessionInvite(parsed.localInviteToken, userId)
  deps.applySessionState(joined.session)
  await deps.attachBinding(joined.session, false)
  deps.flashFooter(`joined cloud session as ${joined.member.user_id}`, "info")
}

async function listCloudMembers(deps: CloudSessionCommandHandlerDeps): Promise<void> {
  if (!deps.isAttached()) {
    deps.flashFooter("attach to a session before listing cloud members", "error")
    return
  }
  if (!deps.listCloudSessionMembers) {
    deps.flashFooter("cloud member listing is unavailable in this build", "error")
    return
  }
  const listed = await deps.listCloudSessionMembers(deps.sessionState().id)
  const rawMembers = listed && typeof listed === "object" && Object.prototype.hasOwnProperty.call(listed, "members")
    ? listed.members
    : undefined
  const members = Array.isArray(rawMembers)
    ? (rawMembers as Array<{ user_id: string; email: string; display_name?: string | null }>)
    : []
  deps.appendNotice(members.length === 0
    ? "No cloud members in this session."
    : members.map((member) => `${member.user_id} ${member.email}${member.display_name ? ` (${member.display_name})` : ""}`).join("\n"))
  deps.flashFooter(`listed ${members.length} cloud member${members.length === 1 ? "" : "s"}`, "info")
}

async function listCloudCollaborators(deps: CloudSessionCommandHandlerDeps): Promise<void> {
  if (!deps.listCloudCollaborators) {
    deps.flashFooter("cloud collaborator listing is unavailable in this build", "error")
    return
  }
  const rawCollaborators = await deps.listCloudCollaborators()
  const collaborators = Array.isArray(rawCollaborators) ? rawCollaborators : []
  deps.appendNotice(collaborators.length === 0
    ? "No recent cloud collaborators."
    : collaborators.map((collaborator) => {
      const email = typeof collaborator.email === "string" ? collaborator.email : "-"
      const userId = typeof collaborator.user_id === "string" ? collaborator.user_id : "-"
      const count = typeof collaborator.shared_session_count === "number" ? collaborator.shared_session_count : 0
      return `${userId} ${email} shared_sessions=${count}`
    }).join("\n"))
  deps.flashFooter(`listed ${collaborators.length} cloud collaborator${collaborators.length === 1 ? "" : "s"}`, "info")
}

export function buildCloudInviteUrl(apiUrl: string, cloudInviteToken: string, localInviteToken: string): string {
  const url = new URL("/sessions/invites", apiUrl)
  url.searchParams.set("cloud_invite", cloudInviteToken)
  url.searchParams.set("local_invite", localInviteToken)
  return url.toString()
}

export function parseCloudInviteReference(value: string): { cloudInviteToken: string; localInviteToken?: string } {
  try {
    const url = new URL(value)
    const cloudInviteToken = url.searchParams.get("cloud_invite")
      ?? url.searchParams.get("invite")
      ?? url.pathname.split("/").filter(Boolean).at(-1)
      ?? ""
    const localInviteToken = url.searchParams.get("local_invite") ?? undefined
    if (cloudInviteToken) {
      return { cloudInviteToken, ...(localInviteToken ? { localInviteToken } : {}) }
    }
  } catch {
    // Plain token fallback below.
  }
  return { cloudInviteToken: value }
}

function parsePositiveInt(value: string | undefined): number | null | undefined {
  if (value === undefined) return undefined
  if (!/^[1-9]\d*$/.test(value)) return null
  const parsed = Number(value)
  return Number.isSafeInteger(parsed) && parsed > 0 ? parsed : null
}

function parseCloudInviteCreateArgs(args: readonly string[]): {
  maxUses: number
  collaborationLevel: CollaborationLevel
} | null {
  let maxUses: number | undefined
  let collaborationLevel: CollaborationLevel | undefined
  for (let i = 0; i < args.length; i += 1) {
    const arg = args[i]!
    if (arg === "--max-uses") {
      if (maxUses !== undefined) return null
      const parsed = parsePositiveInt(args[i + 1])
      if (parsed == null) return null
      maxUses = parsed
      i += 1
    } else if (arg === "--level") {
      if (collaborationLevel !== undefined) return null
      const raw = args[i + 1]
      if (raw !== "private" && raw !== "transparent" && raw !== "full") return null
      collaborationLevel = raw
      i += 1
    } else if (arg.startsWith("-")) {
      return null
    } else {
      if (maxUses !== undefined) return null
      const parsed = parsePositiveInt(arg)
      if (parsed == null) return null
      maxUses = parsed
    }
  }
  return {
    maxUses: maxUses ?? 1,
    collaborationLevel: collaborationLevel ?? "private",
  }
}

export function parseCollaborationLevel(args: readonly string[]): CollaborationLevel | null {
  const levelIndex = args.findIndex((value) => value === "--level")
  if (levelIndex < 0) return "private"
  const raw = args[levelIndex + 1]
  if (raw === "private" || raw === "transparent" || raw === "full") return raw
  return null
}
