import type { RuntimeSession } from "./kernel-types.js"
import { attachToSessionRequest } from "./ipc-requests.js"
import { normalizeRuntimeSessionWithAgentActivity } from "./runtime-session-normalization.js"
import type { ShellContext } from "./shell-core.js"

type ShellSessionAttachmentDeps = {
  client: {
    send: (request: Record<string, unknown>) => Promise<Record<string, unknown>>
  }
  clientId?: string | undefined
}

export function resolveShellAttachmentId(
  context: ShellContext,
): { ok: true; attachmentId: string } | { ok: false; message: string } {
  if (context.attachmentId) {
    return { ok: true, attachmentId: context.attachmentId }
  }
  return { ok: false, message: "open the Room with `session use <ref>` before running this command" }
}

export async function attachShellSession(sessionId: string, deps: ShellSessionAttachmentDeps): Promise<string | undefined> {
  if (!deps.clientId) {
    return undefined
  }
  const response = await deps.client.send(attachToSessionRequest(sessionId, deps.clientId))
  const payload = expectVariant<Record<string, unknown>>(response, "SessionAttached")
  const attachment = Object.hasOwn(payload, "attachment") ? payload.attachment : undefined
  const id = isPlainRecord(attachment) && Object.hasOwn(attachment, "id") && typeof attachment.id === "string" && attachment.id.length > 0
    ? attachment.id
    : undefined
  if (!id) {
    throw new Error("unexpected response payload: malformed SessionAttached")
  }
  return id
}

export function expectSessionState(response: Record<string, unknown>): RuntimeSession {
  if (isPlainRecord(response) && Object.hasOwn(response, "SessionState") && isPlainRecord(response.SessionState)) {
    const payload = response.SessionState as {
      session: RuntimeSession
      agent_activity?: RuntimeSession["agent_activity"] | null
      agent_activity_revision?: number | null
    }
    return normalizeRuntimeSessionWithAgentActivity(payload)
  }
  const payload = expectVariant<{
    session: RuntimeSession
    agent_activity?: RuntimeSession["agent_activity"] | null
    agent_activity_revision?: number | null
  }>(response, "SessionStateLoaded")
  return normalizeRuntimeSessionWithAgentActivity(payload)
}

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function expectVariant<T>(response: Record<string, unknown>, variant: string): T {
  if (!isPlainRecord(response) || !Object.hasOwn(response, variant) || !isPlainRecord(response[variant])) {
    throw new Error(`unexpected response variant: expected ${variant}`)
  }
  return response[variant] as T
}
