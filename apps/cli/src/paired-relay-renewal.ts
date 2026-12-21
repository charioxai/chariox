import type { LocalIpcClient, RelayClientIdentity } from "./ipc.js"
import { isKernelIssuedRelayToken, issueKernelCloudRelayClientToken, issueKernelRelayClientToken, requireRelayTokenKeyBinding } from "./relay-api.js"

// Read only scheduling/binding metadata. The relay verifies the signature.
function grantMetadata(token: string, identity: RelayClientIdentity, target: string) {
  requireRelayTokenKeyBinding(token, identity.publicKeyThumbprint, "paired terminal renewal")
  const parts = token.split(".")
  if (parts.length < 2 || !parts[1]) {
    throw new Error("paired terminal grant has invalid expiry, subject or target")
  }
  let parsed: unknown
  try {
    parsed = JSON.parse(Buffer.from(parts[1], "base64url").toString("utf8"))
  } catch {
    throw new Error("paired terminal grant has invalid expiry, subject or target")
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    throw new Error("paired terminal grant has invalid expiry, subject or target")
  }
  const claims = parsed as Record<string, unknown>
  const own = (key: string) => (Object.hasOwn(claims, key) ? claims[key] : undefined)
  const rawExpiry = parts[0] === "chariox-scoped-v1" ? own("expires_at_ms") : own("exp")
  const expiry = parts[0] === "chariox-scoped-v1"
    ? (typeof rawExpiry === "number" ? rawExpiry : Number.NaN)
    : (typeof rawExpiry === "number" ? rawExpiry * 1_000 : Number.NaN)
  const subject = own("sub") ?? own("subject")
  const allowedTargets = own("allowed_targets")
  if (!Number.isFinite(expiry) || expiry <= Date.now() || typeof subject !== "string" || !subject.trim()
      || !Array.isArray(allowedTargets) || !allowedTargets.includes(target)) {
    throw new Error("paired terminal grant has invalid expiry, subject or target")
  }
  return {expiry, subject}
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
      const fresh = isKernelIssuedRelayToken(token)
        ? await issueKernelRelayClientToken(issuer, initial.subject, input.identity.publicKeyThumbprint)
        : await issueKernelCloudRelayClientToken(issuer, input.target, input.terminalId, null, input.identity.publicKeyThumbprint)
      const metadata = grantMetadata(fresh.relayToken, input.identity, input.target)
      if (metadata.subject !== initial.subject || fresh.relayUrl !== input.endpoint) throw new Error("paired terminal renewal changed its subject or relay")
      if (!Number.isFinite(fresh.tokenExpiresAtMs) || fresh.tokenExpiresAtMs <= Date.now()) {
        throw new Error("paired terminal renewal returned an invalid expiry")
      }
      token = fresh.relayToken
      expiry = Math.min(metadata.expiry, fresh.tokenExpiresAtMs)
      return {token, expiresAtMs: expiry}
    } finally { await issuer.close() }
  })
}
