import { LocalIpcClient } from "../ipc.js"
import { resolveActiveNativePermissionInteraction } from "./native-permission-interaction.js"

export async function resolveActiveOpenCodePermissionInteraction(
  client: LocalIpcClient,
  sessionId: string,
  agentId: string,
  choiceId: string,
  requestId?: string,
): Promise<boolean> {
  return resolveActiveNativePermissionInteraction(client, sessionId, agentId, choiceId,
    requestId === undefined ? undefined : `opencode-permission-${requestId}`)
}

export function openCodeNativePermissionChoice(body: Record<string, unknown>): string | null {
  if (!body || typeof body !== "object" || Array.isArray(body)) return null
  const value = typeof body.decision === "string" ? body.decision.trim().toLowerCase() : ""
  if (value === "always") return "allow_session"
  if (value === "reject") return "deny"
  if (value === "once") return "allow_once"
  return null
}
