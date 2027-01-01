import { forwardGateEntry } from "./publication-http-response.js"
import { LocalIpcClient } from "@chariox/kernel-client/ipc"
import { getWorkflowRunRequest } from "@chariox/kernel-client/ipc-requests"

import { defaultKernelEndpoint } from "./kernel-publication-client.js"
import {
  authorizePublicationCallerRequest,
  publicationCallerForRequest,
  type VerifiedPublicationCallerClaims,
  PublicationCallerClaimsError,
  publicationCallerAuthorizationFailure,
} from "./publication-caller-claims.js"
import {
  publicationForAgentAppInvocation,
  registerAgentAppWorkflowRunEffects,
} from "./publication-agent-app-effects.js"
import { releaseAgentAppReplicaInvocation } from "./publication-agent-app-replicas.js"
import { findWorkflowRunByInvocationRequestId } from "./publication-run-correlation.js"
import { publicationRunAccessibleToCaller, resolvePublicationRunScope } from "./publication-run-access.js"
import { pumpPublicationRuntime } from "./publication-runtime-pump.js"
import {
  collectPublicationTraceEvents,
  createPublicationTraceStreamState,
  type PublicationTraceStreamState,
} from "./publication-trace-events.js"
import type {
  GatewayRequest,
  WorkflowInvocationResult,
  WorkflowPublicationConfig,
  WorkflowRun,
} from "./publication-types.js"
import {
  PUBLICATION_VIEWER_FORM_INVOKE_PATH,
  PUBLICATION_VIEWER_INVOCATION_PATH,
  publicationViewerResultPage,
} from "./publication-viewer.js"
import { publicationWaitTimeoutMs } from "./publication-timeouts.js"
import {
  visibleWorkflowInvocationResult,
  visibleWorkflowRun,
} from "./publication-workflow-run-visibility.js"
import { isTerminalWorkflowRunStatus } from "./workflow-run-status.js"

type HumanHttpApp = {
  addHook: (
    name: "preHandler",
    handler: (request: HumanHttpRequest, reply: HumanHttpReply) => unknown,
  ) => unknown
  get: (path: string, handler: (request: HumanHttpRequest, reply: HumanHttpReply) => unknown) => unknown
}

type HumanHttpRequest = {
  readonly headers: Record<string, string | string[] | undefined>
  readonly method: string
  readonly params?: unknown
  readonly url: string
}

type HumanHttpReply = {
  code: (code: number) => HumanHttpReply
  headers: (headers: Record<string, string>) => HumanHttpReply
  send: (payload: unknown) => unknown
  type: (contentType: string) => HumanHttpReply
  hijack: () => void
  raw: {
    destroyed?: boolean
    writeHead: (statusCode: number, headers: Record<string, string>) => unknown
    write: (chunk: string) => unknown
    end: () => unknown
  }
}

type HumanHttpStreamState = {
  partialIds: Set<string>
  traces: PublicationTraceStreamState
}

export const HUMAN_HTTP_FORM_INVOKE_PATH = PUBLICATION_VIEWER_FORM_INVOKE_PATH

export function installHumanHttpRoutes(app: HumanHttpApp, publication: WorkflowPublicationConfig) {
  app.addHook("preHandler", async (request, reply) => {
    if (isPublicationControlRequest(request)) return
    try {
      authorizePublicationCallerRequest(request, publication)
    } catch (error) {
      if (!(error instanceof PublicationCallerClaimsError)) throw error
      const failure = publicationCallerAuthorizationFailure(error)
      return reply
        .code(failure.statusCode)
        .headers({
          "cache-control": "no-store",
          "content-type": "application/json; charset=utf-8",
        })
        .send(failure.body)
    }
  })

  app.get("/.well-known/chariox/publication/runs/:workflowRunId/events", async (request, reply) => {
    const params = request.params as { workflowRunId?: string }
    const workflowRunId = params.workflowRunId
    if (!workflowRunId) {
      reply.code(400)
      return { error: "workflow run id is required" }
    }
    await streamWorkflowRunEvents(reply, publication, workflowRunId, publicationCallerForRequest(request))
  })

  app.get("/.well-known/chariox/publication/invocations/:requestId/events", async (request, reply) => {
    const params = request.params as { requestId?: string }
    const requestId = params.requestId
    if (!requestId) {
      reply.code(400)
      return { error: "invocation request id is required" }
    }
    await streamInvocationEvents(reply, publication, requestId, publicationCallerForRequest(request))
  })

  app.get(`${PUBLICATION_VIEWER_INVOCATION_PATH}/:requestId`, async (request, reply) => {
    const params = request.params as { requestId?: string }
    const requestId = params.requestId
    if (!requestId) {
      reply.code(400)
      return { error: "invocation request id is required" }
    }
    const client = new LocalIpcClient(publication.kernel_endpoint ?? defaultKernelEndpoint())
    try {
      const runtimePublication = publicationForAgentAppInvocation(publication, requestId)
      const workflowRun = await findWorkflowRunByInvocationRequestId(client, runtimePublication, requestId, publicationCallerForRequest(request))
      const result = visibleWorkflowInvocationResult(publication, {
        accepted: true,
        queued: !workflowRun,
        ...(workflowRun ? { workflow_run: workflowRun } : {}),
      })
      reply.code(200).type("text/html; charset=utf-8")
      return publicationViewerResultPage(publication, result, requestId)
    } finally {
      await client.close().catch(() => {})
    }
  })
}

function isPublicationControlRequest(request: HumanHttpRequest): boolean {
  const queryIdx = request.url.indexOf("?")
  const pathname = queryIdx === -1 ? request.url : request.url.slice(0, queryIdx)
  return pathname === "/health"
    || pathname === "/.well-known/chariox/publication/status"
    || pathname === "/.well-known/chariox/agent-app/status"
    || pathname === "/.well-known/chariox/agent-app/audit-log"
}

function normalizePollMs(value: number | null | undefined): number {
  return typeof value === "number" && Number.isFinite(value) && value >= 1
    ? Math.min(value, 60_000)
    : 500
}

type HeadRouteApp = {
  route: (options: { method: "HEAD"; url: string; handler: (request: unknown, reply: { send: () => unknown }) => unknown }) => unknown
}

/** HEAD asks whether an address is there. Fastify would answer it by running the GET handler, which starts the workflow. */
export function installHeadWithoutStart(app: HeadRouteApp, url: string) {
  app.route({ method: "HEAD", url, handler: async (_request, reply) => reply.send() })
}

export function shouldReturnHumanHtml(
  request: GatewayRequest,
  publication: WorkflowPublicationConfig,
) {
  if (!isHumanHttpPublication(publication)) return false
  if (request.method.toUpperCase() !== "GET") return false
  const accept = request.headers.accept
  const values = Array.isArray(accept) ? accept : [accept]
  return values.some((value) => typeof value === "string" && value.includes("text/html"))
}

export function forwardHumanHttpResult(
  reply: Pick<HumanHttpReply, "code" | "type">,
  publication: WorkflowPublicationConfig,
  result: WorkflowInvocationResult,
  invocationRequestId?: string,
  preserveRequestUrl = false,
  invocationInput?: unknown,
) {
  if (result.gate_entry) { reply.type("application/json; charset=utf-8"); return forwardGateEntry(reply,result.gate_entry) }
  registerAgentAppWorkflowRunEffects(publication, result.workflow_run, invocationRequestId)
  result = visibleWorkflowInvocationResult(publication, result)
  reply.code(200).type("text/html; charset=utf-8")
  return publicationViewerResultPage(publication, result, invocationRequestId, preserveRequestUrl, invocationInput)
}

function isHumanHttpPublication(publication: WorkflowPublicationConfig) {
  return !publication.transport || publication.transport === "human_http"
}

async function streamInvocationEvents(
  reply: HumanHttpReply,
  publication: WorkflowPublicationConfig,
  requestId: string,
  caller: VerifiedPublicationCallerClaims | null,
) {
  reply.hijack()
  reply.raw.writeHead(200, {
    "content-type": "text/event-stream; charset=utf-8",
    "cache-control": "no-cache, no-transform",
    connection: "keep-alive",
  })
  const client = new LocalIpcClient(publication.kernel_endpoint ?? defaultKernelEndpoint())
  try {
    writeSse(reply, "queued", { invocation_id: requestId })
    const workflowRun = await waitForAgentAppWorkflowRunByInvocationRequestId(client, publication, requestId, {
      shouldContinue: () => !reply.raw.destroyed,
      caller,
    })
    if (!workflowRun) {
      if (!reply.raw.destroyed) writeSse(reply, "timeout", { invocation_id: requestId })
      return
    }
    const runtimePublication = publicationForAgentAppInvocation(publication, requestId)
    writeSse(reply, "status", { workflow_run: visibleWorkflowRun(publication, workflowRun) })
    const state: HumanHttpStreamState = { partialIds: new Set(), traces: createPublicationTraceStreamState() }
    emitPartialOutputs(reply, workflowRun, state)
    emitTraceOutputs(reply, publication, workflowRun, state)
    if (isTerminalWorkflowRunStatus(workflowRun.status)) {
      registerAgentAppWorkflowRunEffects(runtimePublication, workflowRun, requestId)
      releaseAgentAppReplicaInvocation(publication, requestId)
      writeSse(reply, "final", { workflow_run: visibleWorkflowRun(publication, workflowRun) })
      return
    }
    await streamWorkflowRunEventsWithClient(reply, runtimePublication, workflowRun.id, client, state, caller, requestId)
  } catch (error) {
    writeSse(reply, "error", { error: error instanceof Error ? error.message : String(error) })
  } finally {
    await client.close().catch(() => { /* Teardown after stream completion. */ })
    if (!reply.raw.destroyed) reply.raw.end()
  }
}

async function streamWorkflowRunEvents(
  reply: HumanHttpReply,
  publication: WorkflowPublicationConfig,
  workflowRunId: string,
  caller: VerifiedPublicationCallerClaims | null,
) {
  reply.hijack()
  reply.raw.writeHead(200, {
    "content-type": "text/event-stream; charset=utf-8",
    "cache-control": "no-cache, no-transform",
    connection: "keep-alive",
  })
  const client = new LocalIpcClient(publication.kernel_endpoint ?? defaultKernelEndpoint())
  try {
    await streamWorkflowRunEventsWithClient(reply, publication, workflowRunId, client, {
      partialIds: new Set(),
      traces: createPublicationTraceStreamState(),
    }, caller)
  } catch (error) {
    writeSse(reply, "error", { error: error instanceof Error ? error.message : String(error) })
  } finally {
    await client.close().catch(() => { /* Teardown after stream completion. */ })
    if (!reply.raw.destroyed) reply.raw.end()
  }
}

async function streamWorkflowRunEventsWithClient(
  reply: HumanHttpReply,
  publication: WorkflowPublicationConfig,
  workflowRunId: string,
  client: LocalIpcClient,
  state: HumanHttpStreamState,
  caller: VerifiedPublicationCallerClaims | null,
  invocationRequestId?: string | null,
) {
  const timeoutMs = publicationWaitTimeoutMs(publication)
  const pollMs = normalizePollMs(publication.poll_ms)
  const deadline = Date.now() + timeoutMs
  let lastStatus: string | null = null
  while (Date.now() < deadline && !reply.raw.destroyed) {
    await pumpPublicationRuntime(client, publication)
    const response = await client.send<Record<string, unknown>>(
      getWorkflowRunRequest(publication.session_id, workflowRunId),
    )
    const workflowRun = (response.WorkflowRun as { workflow_run?: WorkflowRun } | undefined)?.workflow_run ?? null
    if (workflowRun && !publicationRunAccessibleToCaller(
      await resolvePublicationRunScope(client, publication, [workflowRun]), workflowRun, caller)) {
      writeSse(reply, "error", { error: "workflow run not found" })
      return
    }
    if (workflowRun && workflowRun.status !== lastStatus) {
      lastStatus = workflowRun.status
      writeSse(reply, "status", { workflow_run: visibleWorkflowRun(publication, workflowRun) })
    }
    if (workflowRun) {
      emitPartialOutputs(reply, workflowRun, state)
      emitTraceOutputs(reply, publication, workflowRun, state)
    }
    if (workflowRun && isTerminalWorkflowRunStatus(workflowRun.status)) {
      registerAgentAppWorkflowRunEffects(publication, workflowRun, invocationRequestId)
      releaseAgentAppReplicaInvocation(publication, invocationRequestId)
      writeSse(reply, "final", { workflow_run: visibleWorkflowRun(publication, workflowRun) })
      return
    }
    await sleep(pollMs)
  }
  if (!reply.raw.destroyed) writeSse(reply, "timeout", { workflow_run_id: workflowRunId })
}

function emitTraceOutputs(
  reply: HumanHttpReply,
  publication: WorkflowPublicationConfig,
  workflowRun: WorkflowRun,
  state: HumanHttpStreamState,
) {
  for (const trace of collectPublicationTraceEvents(publication, workflowRun, state.traces)) {
    writeSse(reply, "trace", trace)
  }
}

function emitPartialOutputs(
  reply: HumanHttpReply,
  workflowRun: WorkflowRun,
  state: HumanHttpStreamState,
) {
  for (const output of workflowRun.intermediate_outputs ?? []) {
    if (state.partialIds.has(output.id)) continue
    state.partialIds.add(output.id)
    writeSse(reply, "partial", {
      id: output.id,
      workflow_run_id: workflowRun.id,
      message: output.output.message,
      valid: output.valid,
      warning: output.warning ?? null,
    })
  }
}

function writeSse(reply: HumanHttpReply, event: string, payload: unknown) {
  if (reply.raw.destroyed) return
  reply.raw.write(`event: ${event}\n`)
  reply.raw.write(`data: ${JSON.stringify(payload)}\n\n`)
}

async function sleep(ms: number) {
  await new Promise((resolve) => setTimeout(resolve, ms))
}

async function waitForAgentAppWorkflowRunByInvocationRequestId(
  client: LocalIpcClient,
  publication: WorkflowPublicationConfig,
  requestId: string,
  options: { timeoutMs?: number; pollMs?: number; shouldContinue?: () => boolean; caller?: VerifiedPublicationCallerClaims | null } = {},
): Promise<WorkflowRun | null> {
  const timeoutMs = options.timeoutMs ?? publicationWaitTimeoutMs(publication)
  const pollMs = normalizePollMs(options.pollMs ?? publication.poll_ms)
  const deadline = Date.now() + timeoutMs
  while (Date.now() < deadline && (options.shouldContinue?.() ?? true)) {
    const workflowRun = await findWorkflowRunByInvocationRequestId(
      client,
      publicationForAgentAppInvocation(publication, requestId),
      requestId,
      options.caller ?? null,
    )
    if (workflowRun) return workflowRun
    await sleep(pollMs)
  }
  return null
}
