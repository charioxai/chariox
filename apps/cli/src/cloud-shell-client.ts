// MP-08 / MP-11: shared-shell human controls use this terminal's private login.
import type { CloudClient } from "./cloud-client.js"
import type { LocalIpcClient } from "./ipc.js"
import { createCloudClientInvite } from "./cloud-client-invite.js"
import type { ShellExecutorDeps } from "@chariox/kernel-client/shell-executor"
function isPlainRecord(value: unknown): value is Record<string, any> {
  return value !== null && typeof value === "object" && !Array.isArray(value)
}

export function cloudShellClient(client: CloudClient | undefined, kernel: LocalIpcClient): ShellExecutorDeps["cloudAccountClient"] {
  if (!client) return undefined
  return {ensureAuthenticated: () => client.ensureAuthenticated(), async send(request) {
    if (!isPlainRecord(request)) throw new Error("Unsupported client Cloud account command")
    const value = request
    if (Object.prototype.hasOwnProperty.call(value, "CreateCloudSessionInvite")) {
      const r = value.CreateCloudSessionInvite
      if (!isPlainRecord(r) || typeof r.session_id !== "string" || !r.session_id.trim()) {
        throw new Error("CreateCloudSessionInvite requires a session_id")
      }
      return {CloudSessionInviteCreated:await createCloudClientInvite(client, kernel, r.session_id, {displayName:r.display_name, expiresInMs:r.expires_in_ms, maxUses:r.max_uses, collaborationLevel:r.collaboration_level})}
    }
    if (Object.prototype.hasOwnProperty.call(value, "AcceptCloudSessionInvite")) {
      const r = value.AcceptCloudSessionInvite
      if (!isPlainRecord(r) || typeof r.invite_token !== "string" || !r.invite_token.trim()) {
        throw new Error("AcceptCloudSessionInvite requires an invite_token")
      }
      return {CloudSessionInviteAccepted:await client.collaboration.acceptSessionInvite(r.invite_token)}
    }
    if (Object.prototype.hasOwnProperty.call(value, "ListCloudSessionMembers")) {
      const r = value.ListCloudSessionMembers
      if (!isPlainRecord(r) || typeof r.session_id !== "string" || !r.session_id.trim()) {
        throw new Error("ListCloudSessionMembers requires a session_id")
      }
      return {CloudSessionMembersListed:await client.collaboration.sessionMembers(r.session_id)}
    }
    if (Object.prototype.hasOwnProperty.call(value, "ListCloudCollaborators")) return {CloudCollaboratorsListed:{collaborators:await client.collaboration.collaborators()}}
    if (Object.prototype.hasOwnProperty.call(value, "CloudRelayStatus")) {
      const profile = await client.profile()
      return {CloudRelayStatus:{profile:profile ? {account_slug:profile.accountSlug, email:profile.email} : null}}
    }
    throw new Error("Unsupported client Cloud account command")
  }}
}
