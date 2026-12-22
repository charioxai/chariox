// MP-08 / MP-10 / MP-11: small scoped inventory revisions; older kernels retain full reads.
import { getClientCatalogRevisionsRequest, clientCatalogRevisionsMinimumProtocolVersion, type ClientCatalogRevisions } from "./ipc-requests.js"
import type { LocalIpcClient } from "./ipc.js"
import { expectVariant } from "./ipc-response.js"
import { KernelProtocolMinimumError, sendWithProtocolMinimum } from "./protocol-minimum-diagnostic.js"
export async function getClientCatalogRevisions(client: LocalIpcClient, options: Parameters<typeof getClientCatalogRevisionsRequest>[0] = {}): Promise<ClientCatalogRevisions | null> {
  try {
    const response = await sendWithProtocolMinimum<Record<string, unknown>>(client.send.bind(client), getClientCatalogRevisionsRequest(options), {
      capability: "catalog revisions", requestVariant: "GetClientCatalogRevisions", minimumProtocolVersion: clientCatalogRevisionsMinimumProtocolVersion,
    })
    const payload = expectVariant<{ revisions?: unknown }>(response, "ClientCatalogRevisions")
    const revisions = payload && typeof payload === "object" && !Array.isArray(payload) ? payload.revisions : undefined
    if (!revisions || typeof revisions !== "object" || Array.isArray(revisions)) {
      throw new Error("malformed client catalog revisions")
    }
    const typed = revisions as ClientCatalogRevisions
    if (typeof typed.terminal_commands !== "string" || !/^sha256:[a-f0-9]{64}$/.test(typed.terminal_commands)
      || ![typed.provider_accounts, typed.provider_catalog, typed.provider_commands].every(value => typeof value === "string" && /^[a-f0-9]{64}$/.test(value))) {
      throw new Error("malformed client catalog revisions")
    }
    return typed
  } catch (error) { if (error instanceof KernelProtocolMinimumError) return null; throw error }
}
