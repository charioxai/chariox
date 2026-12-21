import { listWorkflowRunsRequest } from "@chariox/kernel-client/ipc-requests"

import type {
  KernelLookupClient,
  WorkflowPublicationConfig,
  WorkflowRun,
} from "./publication-types.js"
import type { VerifiedPublicationCallerClaims } from "./publication-caller-claims.js"
import { publicationRunAccessibleToCaller, resolvePublicationRunScope } from "./publication-run-access.js"
import { publicationWaitTimeoutMs } from "./publication-timeouts.js"

export async function findWorkflowRunByInvocationRequestId(
  client: KernelLookupClient,
  publication: WorkflowPublicationConfig,
  requestId: string,
  caller: VerifiedPublicationCallerClaims | null = null,
): Promise<WorkflowRun | null> {
  if (!requestId.trim()) return null
  const response = await client.send(
    listWorkflowRunsRequest(publication.session_id, publication.workflow_ref, { limit: 200 }),
  )
  const workflowRuns = (response.WorkflowRunsListed as { workflow_runs?: WorkflowRun[] } | undefined)?.workflow_runs ?? []
  const scope = await resolvePublicationRunScope(client, publication, workflowRuns)
  return workflowRuns.find((workflowRun) => publicationRunAccessibleToCaller(scope, workflowRun, caller)
    && workflowRunMatchesInvocationRequestId(workflowRun, requestId)) ?? null
}

function normalizePollMs(value: number | null | undefined): number {
  return typeof value === "number" && Number.isFinite(value) && value >= 1
    ? Math.min(value, 60_000)
    : 500
}

function normalizeTimeoutMs(value: number | undefined, fallback: number): number {
  return typeof value === "number" && Number.isFinite(value) && value >= 0
    ? value
    : fallback
}

export async function waitForWorkflowRunByInvocationRequestId(
  client: KernelLookupClient,
  publication: WorkflowPublicationConfig,
  requestId: string,
  options: { timeoutMs?: number; pollMs?: number; shouldContinue?: () => boolean; caller?: VerifiedPublicationCallerClaims | null } = {},
): Promise<WorkflowRun | null> {
  if (!requestId.trim()) return null
  const timeoutMs = normalizeTimeoutMs(options.timeoutMs, publicationWaitTimeoutMs(publication))
  const pollMs = normalizePollMs(options.pollMs ?? publication.poll_ms)
  const deadline = Date.now() + timeoutMs
  while (Date.now() < deadline && (options.shouldContinue?.() ?? true)) {
    const workflowRun = await findWorkflowRunByInvocationRequestId(client, publication, requestId, options.caller ?? null)
    if (workflowRun) return workflowRun
    await sleep(pollMs)
  }
  return null
}

function workflowRunMatchesInvocationRequestId(workflowRun: WorkflowRun, requestId: string) {
  if (workflowRun.publication_invocation?.invocation_id === requestId) return true
  const prompt = workflowRun.invocation_prompt
  if (!prompt) return false
  try {
    const envelope = JSON.parse(prompt) as { request_id?: unknown }
    return envelope.request_id === requestId
  } catch {
    return false
  }
}

async function sleep(ms: number) {
  await new Promise((resolve) => setTimeout(resolve, ms))
}
