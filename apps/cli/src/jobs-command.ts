import type { RunCommandOperation, RunCommandResult } from "@chariox/kernel-client/kernel-types"
import { ownerJobsMinimumProtocolVersion, runCommandRequest } from "@chariox/kernel-client/ipc-requests"
import { KernelProtocolMinimumError, withProtocolMinimum } from "./protocol-minimum-diagnostic.js"
import { CommandFailure } from "./agent-command-table.js"
import type { SendRequest } from "./kernel-files.js"

export const JOBS_VERBS = ["run", "list", "show"] as const
export type JobsVerb = typeof JOBS_VERBS[number]

export type JobsOptions =
  | { verb: "run"; command: readonly string[]; directory?: string | undefined; timeoutSeconds?: number | undefined }
  | { verb: "list" }
  | { verb: "show"; jobId: string }

/**
 * The owner's jobs on a kernel. They run on the job driver agents use (`chariox.jobs.run`) and
 * outlive the call that starts them; the kernel keeps their record and output.
 */
export async function runJobsVerb(options: JobsOptions, send: SendRequest): Promise<Record<string, unknown>> {
  const operation: RunCommandOperation = options.verb === "run"
    ? {
        operation: "job_run", command: options.command,
        ...(options.directory !== undefined ? { directory: options.directory } : {}),
        ...(options.timeoutSeconds !== undefined ? { timeout_s: options.timeoutSeconds } : {}),
      }
    : options.verb === "list" ? { operation: "job_list" } : { operation: "job_show", job_id: options.jobId }
  let response: { RunCommand: { result: RunCommandResult } }
  try {
    response = await withProtocolMinimum(() => send(runCommandRequest({ kind: "kernel" }, operation)), {
      capability: "Owner jobs", requestVariant: "RunCommand", nestedVariant: operation.operation,
      minimumProtocolVersion: ownerJobsMinimumProtocolVersion,
    }) as typeof response
  } catch (error) {
    if (error instanceof KernelProtocolMinimumError) throw new CommandFailure("kernel_incompatible", error.message)
    throw error
  }
  const { result: kind, ...answer } = response.RunCommand.result
  const expected = { run: "job_started", list: "jobs_listed", show: "job_shown" }[options.verb]
  if (kind !== expected) throw new CommandFailure("jobs_unreadable", `the kernel answered ${kind} to jobs ${options.verb}; read the jobs with chariox jobs list`)
  return answer
}
