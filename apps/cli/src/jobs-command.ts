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

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function ownRecord(value: unknown, key: string): Record<string, unknown> | undefined {
  if (!isPlainRecord(value) || !Object.hasOwn(value, key)) return undefined
  const child = value[key]
  return isPlainRecord(child) ? child : undefined
}

/**
 * The owner's jobs on a kernel. They run on the job driver agents use (`chariox.jobs.run`) and
 * outlive the call that starts them; the kernel keeps their record and output.
 */
export async function runJobsVerb(options: JobsOptions, send: SendRequest): Promise<Record<string, unknown>> {
  if (options.verb === "run") {
    if (options.command.length === 0 || !options.command[0]?.trim()) {
      throw new CommandFailure("usage", "jobs run requires a command")
    }
    if (options.directory !== undefined && !options.directory.trim()) {
      throw new CommandFailure("usage", "jobs run directory must not be empty")
    }
    if (options.timeoutSeconds !== undefined && (!Number.isSafeInteger(options.timeoutSeconds) || options.timeoutSeconds < 1)) {
      throw new CommandFailure("usage", "jobs run timeout must be a positive whole number")
    }
  } else if (options.verb === "show" && !options.jobId.trim()) {
    throw new CommandFailure("usage", "jobs show requires a job id")
  }
  const operation: RunCommandOperation = options.verb === "run"
    ? {
        operation: "job_run", command: options.command,
        ...(options.directory !== undefined ? { directory: options.directory } : {}),
        ...(options.timeoutSeconds !== undefined ? { timeout_s: options.timeoutSeconds } : {}),
      }
    : options.verb === "list" ? { operation: "job_list" } : { operation: "job_show", job_id: options.jobId }
  let rawResponse: unknown
  try {
    rawResponse = await withProtocolMinimum(() => send(runCommandRequest({ kind: "kernel" }, operation)), {
      capability: "Owner jobs", requestVariant: "RunCommand", nestedVariant: operation.operation,
      minimumProtocolVersion: ownerJobsMinimumProtocolVersion,
    })
  } catch (error) {
    if (error instanceof KernelProtocolMinimumError) throw new CommandFailure("kernel_incompatible", error.message)
    throw error
  }
  const runCommand = ownRecord(rawResponse, "RunCommand")
  const result = ownRecord(runCommand, "result")
  if (!result || !Object.hasOwn(result, "result") || typeof result.result !== "string") {
    throw new CommandFailure("jobs_unreadable", `the kernel returned an unexpected answer to jobs ${options.verb}; read the jobs with chariox jobs list`)
  }
  const { result: kind, ...answer } = result as RunCommandResult & Record<string, unknown>
  const expected = { run: "job_started", list: "jobs_listed", show: "job_shown" }[options.verb]
  if (kind !== expected) throw new CommandFailure("jobs_unreadable", `the kernel answered ${kind} to jobs ${options.verb}; read the jobs with chariox jobs list`)
  return answer
}
