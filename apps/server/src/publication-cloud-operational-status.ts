import type { LocalIpcClient } from "@chariox/kernel-client/ipc"
import { listWorkflowRunsRequest } from "@chariox/kernel-client/ipc-requests"

import { lookupPublicationQueueDepth } from "./publication-status.js"
import type { WorkflowPublicationConfig } from "./publication-types.js"

export async function readConnectedPublicationOperationalStatus(
  client: Pick<LocalIpcClient, "send">,
  publication: WorkflowPublicationConfig,
): Promise<Record<string, unknown>> {
  let timer: ReturnType<typeof setTimeout> | undefined
  try {
    return await Promise.race([
      collectConnectedPublicationStatus(client, publication),
      new Promise<Record<string, unknown>>((resolve) => {
        timer = setTimeout(() => resolve({}), 5_000)
        timer.unref?.()
      }),
    ])
  } catch {
    // Registration can remain available without inventing a zero queue or
    // reporting stale run data when the owner's kernel cannot be inspected.
    return {}
  } finally {
    if (timer) clearTimeout(timer)
  }
}

async function collectConnectedPublicationStatus(
  client: Pick<LocalIpcClient, "send">,
  publication: WorkflowPublicationConfig,
): Promise<Record<string, unknown>> {
  const [queueDepth, response] = await Promise.all([
    lookupPublicationQueueDepth(client, publication),
    client.send<Record<string, unknown>>(
      listWorkflowRunsRequest(publication.session_id, publication.workflow_ref, { limit: 100 }),
    ),
  ])
  const runs = record(response.WorkflowRunsListed)?.workflow_runs
  if (!Array.isArray(runs)) return { queue_depth: queueDepth }
  return {
    queue_depth: queueDepth,
    recent_runs: runs.filter((value) => {
      const run = record(value)
      return run?.workflow_id === publication.workflow_ref
        && run.endpoint_id === publication.endpoint_ref
        && record(run.publication_invocation)?.publication_id === publication.publication_id
    }).sort((left, right) => runTime(right) - runTime(left)).slice(0, 5),
  }
}

function own(obj: Record<string, unknown> | null, key: string): unknown {
  return obj && Object.hasOwn(obj, key) ? obj[key] : undefined
}

function runTime(value: unknown): number {
  const time = own(record(value), "created_at_ms")
  return typeof time === "number" && Number.isFinite(time) ? time : 0
}

// Only operational scalars may leave the owner's kernel for Cloud. Never spread
// workflow runs or their invocation envelopes into a backend registration.
export function publicationCloudOperationalFields(value: unknown): Record<string, unknown> {
  const status = record(value)
  if (!status) return {}
  const queueDepth = own(status, "queue_depth")
  const recentRuns = own(status, "recent_runs")
  return {
    ...(typeof queueDepth === "number" && Number.isFinite(queueDepth) && queueDepth >= 0
      ? { queueDepth }
      : {}),
    ...(Array.isArray(recentRuns) ? {
      runs: recentRuns.flatMap((value) => {
        const run = record(value)
        const id = own(run, "id")
        if (!run || typeof id !== "string" || !id.trim()) return []
        const runStatus = own(run, "status")
        const invocation = record(own(run, "publication_invocation"))
        const invocationId = own(invocation, "invocation_id")
        return [{
          id,
          ...(typeof runStatus === "string" ? { status: runStatus } : {}),
          ...timestamp(run, "created_at_ms"),
          ...timestamp(run, "completed_at_ms"),
          ...(typeof invocationId === "string" ? {
            publication_invocation: { invocation_id: invocationId },
          } : {}),
        }]
      }),
    } : {}),
  }
}

function record(value: unknown): Record<string, unknown> | null {
  return value && typeof value === "object" && !Array.isArray(value)
    ? value as Record<string, unknown>
    : null
}

function timestamp(run: Record<string, unknown>, key: string): Record<string, number> {
  const value = own(run, key)
  return typeof value === "number" && Number.isFinite(value) && value >= 0 ? { [key]: value } : {}
}
