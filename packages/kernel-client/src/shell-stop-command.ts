import { cancelActivePromptRequest, cancelAgentTaskRequest, cancelAgentWakeRequest } from "./ipc-requests.js"
import type { ParsedShellCommand, ShellCommandResult, ShellContext } from "./shell-core.js"
import { resolveShellAttachmentId } from "./shell-session-attachment.js"

type ShellKernelClient = {
  send: (request: Record<string, unknown>) => Promise<Record<string, unknown>>
}

export type ShellStopCommandDeps = {
  client: ShellKernelClient
}

export async function executeStopCommand(
  parsed: ParsedShellCommand,
  context: ShellContext,
  deps: ShellStopCommandDeps,
): Promise<ShellCommandResult> {
  const [kind, id, rawRevision] = parsed.args
  const revision = kind === "work" && rawRevision !== undefined && /^\d+$/u.test(rawRevision)
    ? Number(rawRevision) : undefined
  if (parsed.args.length > 0 && !(
    kind === "work" && parsed.args.length === 3 && id && revision !== undefined && Number.isSafeInteger(revision)
    || kind === "timer" && parsed.args.length === 2 && id
  )) {
    return { ok: false, message: "usage: stop [work <work-id> <revision> | timer <wake-id>]" }
  }
  if (!context.sessionId) {
    return { ok: false, message: "no current session; run `session new` or `session use <ref>` first" }
  }
  const attachmentId = resolveShellAttachmentId(context)
  if (!attachmentId.ok) {
    return { ok: false, message: attachmentId.message }
  }
  const request = kind === "work"
    ? cancelAgentTaskRequest(context.sessionId, attachmentId.attachmentId, id!, revision!)
    : kind === "timer"
      ? cancelAgentWakeRequest(context.sessionId, attachmentId.attachmentId, id!)
      : cancelActivePromptRequest(context.sessionId, attachmentId.attachmentId, context.agentId)
  const response = await deps.client.send(request)
  if (!isPlainRecord(response)) {
    throw new Error("unexpected response variant: expected object")
  }
  if (Object.hasOwn(response, "AgentWorkUpdated")) {
    const payload = response.AgentWorkUpdated
    if (!isPlainRecord(payload)) {
      throw new Error("unexpected response payload: malformed AgentWorkUpdated")
    }
    if (kind === "timer") {
      return { ok: true, message: `cancelled timer ${id}`, data: payload }
    }
    const work = Object.hasOwn(payload, "work") ? payload.work : undefined
    const workId = isPlainRecord(work) && Object.hasOwn(work, "work_id") && typeof work.work_id === "string" && work.work_id.length > 0
      ? work.work_id
      : undefined
    if (!workId) {
      throw new Error("unexpected response payload: malformed AgentWorkUpdated")
    }
    return { ok: true, message: `cancelled work ${workId}`, data: payload }
  }
  if (kind === "work" || kind === "timer") {
    throw new Error("unexpected response variant: expected AgentWorkUpdated")
  }
  if (Object.hasOwn(response, "NothingToStop")) {
    return { ok: true, message: "nothing to stop", data: response.NothingToStop }
  }
  const payload = expectVariant<Record<string, unknown>>(response, "PromptCancelled")
  const cancellation = isPlainRecord(payload) && Object.hasOwn(payload, "cancellation") ? payload.cancellation : undefined
  if (!isPlainRecord(cancellation)) {
    throw new Error("unexpected response payload: malformed PromptCancelled")
  }
  const prompt = Object.hasOwn(cancellation, "prompt") ? cancellation.prompt : undefined
  const promptId = isPlainRecord(prompt) && Object.hasOwn(prompt, "id") && typeof prompt.id === "string" && prompt.id.length > 0
    ? prompt.id
    : undefined
  return { ok: true, message: `cancellation requested${promptId ? ` for prompt ${promptId}` : ""}`, data: payload }
}

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function expectVariant<T>(response: Record<string, unknown>, variant: string): T {
  if (!Object.hasOwn(response, variant)) {
    throw new Error(`unexpected response variant: expected ${variant}`)
  }
  return response[variant] as T
}
