// SPDX-License-Identifier: AGPL-3.0-only
import type { LocalIpcClient, RelayClientIdentity } from "./ipc.js"
import { issueKernelCloudRelayClientToken, issueKernelRelayClientToken, requireRelayTokenKeyBinding } from "./relay-api.js"

// Read only scheduling/binding metadata. The relay verifies the signature.
function grantMetadata(token: string, identity: RelayClientIdentity, target: string) {
  requireRelayTokenKeyBinding(token, identity.publicKeyThumbprint, "paired terminal renewal")
  const claims = JSON.parse(Buffer.from(token.split(".")[1]!, "base64url").toString("utf8"))
  const expiry = claims.exp * 1_000
  const subject = claims.sub
  // Both issuers sign with Ed25519. Only a standalone home issues a grant
  // for its own machine without an account relay audience.
  const standalone = claims.iss === `chariox-kernel:${target}` && claims.aud === undefined
  if (!Number.isFinite(expiry) || expiry <= Date.now() || typeof subject !== "string" || !subject
      || !Array.isArray(claims.allowed_targets) || !claims.allowed_targets.includes(target)) {
    throw new Error("paired terminal grant has invalid expiry, subject or target")
  }
  return {expiry, subject, standalone}
}

export function startPairedRelayRenewal(client: LocalIpcClient, input: {
  token: string; subject: string; endpoint: string; target: string; terminalId: string; identity: RelayClientIdentity
  createClient: (endpoint: string, options: {relayAuthToken: string; targetDaemonId: string; relayIdentity: RelayClientIdentity}) => LocalIpcClient
  bootstrapToken?: () => Promise<string>
}) {
  let token = input.token
  const initial = grantMetadata(token, input.identity, input.target)
  if (initial.subject !== input.subject) throw new Error("paired terminal grant changed its subject")
  let expiry = initial.expiry
  client.startRelayAuthRenewal(expiry, async () => {
    // A separate short-lived control client avoids asking this renewal to wait
    // on itself when the visible client's control socket needs reconnecting.
    // MP-08 / MP-10 / MP-11: every pivot is gated by the receiving CLIENT.
    // A kernel-issued grant must not keep renewing after that CLIENT is revoked.
    const authToken = input.bootstrapToken
      ? await input.bootstrapToken()
      : expiry > Date.now() ? token : undefined
    if (!authToken) throw new Error("paired terminal bootstrap authority has expired")
    const issuer = input.createClient(input.endpoint, {relayAuthToken: authToken, targetDaemonId: input.target, relayIdentity: input.identity})
    try {
      // A self-hosted home kernel renews its own grant for the paired subject.
      const fresh = initial.standalone
        ? await issueKernelRelayClientToken(issuer, initial.subject, input.identity.publicKeyThumbprint)
        : await issueKernelCloudRelayClientToken(issuer, input.target, input.terminalId, null, input.identity.publicKeyThumbprint)
      const metadata = grantMetadata(fresh.relayToken, input.identity, input.target)
      if (metadata.standalone !== initial.standalone || metadata.subject !== initial.subject || fresh.relayUrl !== input.endpoint) {
        throw new Error("paired terminal renewal changed its issuer type, subject or relay")
      }
      token = fresh.relayToken
      expiry = Math.min(metadata.expiry, fresh.tokenExpiresAtMs)
      return {token, expiresAtMs: expiry}
    } finally { await issuer.close() }
  })
}
