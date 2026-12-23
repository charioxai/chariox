import { normalizeRuntimeSessionWithAgentActivity, type RuntimeSession } from "../cli-types.js"
import { LocalIpcClient } from "../ipc.js"
import {
  getSessionStateRequest,
  respondToInteractionRequest,
} from "../ipc-requests.js"

export async function resolveActiveNativePermissionInteraction(
  client: LocalIpcClient,
  sessionId: string,
  agentId: string,
  choiceId: string,
  expectedInteractionId?: string,
): Promise<boolean> {
  const response = await client.send<Record<string, unknown>>(getSessionStateRequest(sessionId))
  const session = normalizeRuntimeSessionWithAgentActivity(
    expectVariant<{
      session: RuntimeSession
      agent_activity?: RuntimeSession["agent_activity"] | null
      agent_activity_revision?: number | null
    }>(response, "SessionState"),
  )
  const interaction = session.active_interactions?.find((entry) =>
    Boolean(entry) && typeof entry === "object"
      && entry.agent_id === agentId && entry.kind === "permission"
      && (expectedInteractionId === undefined || entry.id === expectedInteractionId))
  if (!interaction) return false
  await client.send<Record<string, unknown>>(
    respondToInteractionRequest(sessionId, interaction.id, choiceId),
  )
  return true
}

function expectVariant<T>(response: unknown, variant: string): T {
  if (!response || typeof response !== "object" || Array.isArray(response) || !Object.hasOwn(response, variant)) {
    throw new Error(`expected ${variant} response, received ${JSON.stringify(response)}`)
  }
  const value = (response as Record<string, unknown>)[variant]
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    throw new Error(`expected ${variant} response, received ${JSON.stringify(response)}`)
  }
  return value as T
}
