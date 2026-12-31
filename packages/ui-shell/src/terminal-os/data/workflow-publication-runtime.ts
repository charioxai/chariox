// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { type WorkflowPublicationRuntimeControlAction } from "@chariox/terminal-domain"
import { controlWorkflowPublicationRuntimeRequest } from "@chariox/terminal-domain/workflows"

const busyPort = (error: unknown, port: number) => new RegExp(`publication runtime port ${port} is not available on .+: .*address already in use`, "i").test(error instanceof Error ? error.message : String(error))

export async function controlPublicationRuntime(
  send: (request: Record<string, unknown>) => Promise<Record<string, unknown>>,
  roomId: string,
  publicationRef: string,
  action: WorkflowPublicationRuntimeControlAction,
  port: number | null,
): Promise<Record<string, unknown>> {
  const request = (launchPort: number | null) => send(controlWorkflowPublicationRuntimeRequest(roomId, publicationRef, action, { port: launchPort }))
  // Both the fixed kernel and its predecessor report protocol 567 with no allocation capability.
  // Let the kernel allocate first; only the predecessor's busy-default refusal needs client retries.
  try { return await request(port) } catch (error) {
    if (port !== null || !["start", "restart"].includes(action) || !busyPort(error, 3000)) throw error
  }
  for (let candidate = 3001; candidate <= 3099; candidate++) {
    try { return await request(candidate) } catch (error) {
      if (!busyPort(error, candidate)) throw error
    }
  }
  throw new Error("No free trigger port in 3000–3099. Stop another trigger or service, then try Start again.")
}
