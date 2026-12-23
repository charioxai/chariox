import type {
  WorkflowInvocationResult,
  WorkflowPublicationConfig,
} from "./publication-types.js"
import { normalizeFinalOutput } from "./publication-final-output.js"
import { visibleWorkflowInvocationResult } from "./publication-workflow-run-visibility.js"
import { isTerminalWorkflowRunStatus } from "./workflow-run-status.js"

type GatewayReply = {
  code: (code: number) => unknown
  headers: (headers: Record<string, string>) => unknown
}

export function forwardWorkflowResult(
  reply: GatewayReply,
  publication: WorkflowPublicationConfig,
  result: WorkflowInvocationResult,
) {
  result = visibleWorkflowInvocationResult(publication, result)
  if (result.gate_entry) return forwardGateEntry(reply,result.gate_entry)
  const workflowRun = result.workflow_run
  const finalMessage = workflowRun?.final_output ? normalizeFinalOutput(workflowRun.final_output).text : ""
  const transportResponse = parseTransportResponse(finalMessage)
  if (transportResponse) {
    reply.code(transportResponse.status)
    reply.headers(transportResponse.headers)
    return transportResponse.body ?? ""
  }
  if (result.queued) {
    reply.code(202)
    return { accepted: true, queued: true, result: result.response }
  }
  if (workflowRun && !isTerminalWorkflowRunStatus(workflowRun.status)) {
    reply.code(202)
    return { accepted: true, workflow_run: workflowRun }
  }
  reply.code(200)
  return {
    accepted: result.accepted,
    workflow_run: workflowRun ?? null,
    final_output: workflowRun?.final_output ?? null,
  }
}

const VALID_HTTP_HEADER_NAME = /^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/

function parseTransportResponse(message: string | undefined | null): { status: number; headers: Record<string, string>; body: unknown } | null {
  if (!message) return null
  try {
    const parsed = JSON.parse(message) as unknown
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return null
    const record = parsed as Record<string, unknown>
    if (record.kind !== "http_response") return null
    const status = record.status === undefined ? 200 : record.status
    if (typeof status !== "number" || !Number.isInteger(status) || status < 100 || status > 599) return null
    const rawHeaders = record.headers === undefined ? {} : record.headers
    if (!rawHeaders || typeof rawHeaders !== "object" || Array.isArray(rawHeaders)) return null
    const headers: Record<string, string> = {}
    for (const [name, value] of Object.entries(rawHeaders as Record<string, unknown>)) {
      if (!VALID_HTTP_HEADER_NAME.test(name) || typeof value !== "string" || /[\r\n\0]/.test(value)) return null
      Object.defineProperty(headers, name, { value, enumerable: true, configurable: true, writable: true })
    }
    return {
      status,
      headers,
      body: record.body ?? "",
    }
  } catch {
    return null
  }
}

export function forwardGateEntry(reply:Pick<GatewayReply,"code">,entry:import("@chariox/kernel-client").WorkflowGateEntry) {
    const status = entry.disposition === "failed" ? 422 : entry.disposition === "expired" ? 410 : entry.disposition === "cancelled" ? 409 : entry.disposition === "dropped" ? 200 : 202
    reply.code(status)
    return { accepted: status < 400, gate_entry: {entry_id:entry.entry_id,disposition:entry.disposition,next_due_at_ms:entry.next_due_at_ms,deadline_ms:entry.deadline_ms} }
}
