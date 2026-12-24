import type {AgentTriggerRelayBootstrap} from "@chariox/kernel-client/agent-trigger-ingress-client"
import type {VisitorTicket} from "@chariox/kernel-client/agent-trigger-visitor-client"
import type {TriggerDeployment} from "./agent-trigger-admission.js"

const refused = (statusCode: number, message: string) => Object.assign(Error(message), {statusCode})

/** The kind and key a relay ticket is for. Only the relay checks its signature; this only decides whether it may leave here. */
function ticketClaims(token: string): {subject_kind?: unknown; public_key_thumbprint?: unknown; user_id?: unknown} {
  try { return JSON.parse(Buffer.from(token.split(".")[1] ?? "", "base64url").toString("utf8")) ?? {} } catch { return {} }
}

/**
 * The relay ticket for a stranger's browser. It goes out only when it is a visitor's, for this browser's key: a service that
 * answered with a ticket of the owner would otherwise hand the owner's machine to whoever opened the page.
 */
export async function visitorTicket(body: unknown, row: TriggerDeployment, bootstrap: (thumbprint: string) => Promise<AgentTriggerRelayBootstrap | undefined>): Promise<VisitorTicket> {
  let thumbprint: unknown
  try { thumbprint = (JSON.parse(String(body)) as {publicKeyThumbprint?: unknown} | null)?.publicKeyThumbprint } catch { thumbprint = undefined }
  if (typeof thumbprint !== "string" || !/^[0-9a-f]{64}$/.test(thumbprint)) throw refused(400, "invalid browser key")
  const grant = await bootstrap(thumbprint)
  if (!grant || grant.target?.daemonId !== row.kernelId) throw refused(503, "admission returned no ticket for this address")
  const claims = ticketClaims(grant.relayToken)
  if (String(claims.subject_kind).toLowerCase() !== "visitor" || claims.user_id != null || claims.public_key_thumbprint !== thumbprint) throw refused(503, "admission returned a ticket that is not a visitor's")
  return {relayUrl: grant.relayUrl, relayToken: grant.relayToken, relayTokenExpiresAt: new Date(grant.relayTokenExpiresAt).toISOString(), kernelId: row.kernelId, sessionId: row.sessionId, triggerId: row.triggerId}
}
