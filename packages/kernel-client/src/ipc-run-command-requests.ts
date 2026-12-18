import type { CommandTarget, RunCommandOperation, RunCommandRequest } from "./kernel-types-run-command.js"

export const runCommandMinimumProtocolVersion = 1017
/** `job_run`, `job_list` and `job_show`: the owner's jobs. */
export const ownerJobsMinimumProtocolVersion = 1040

export function runCommandRequest(target: CommandTarget, operation: RunCommandOperation, actingAgent?: string): { RunCommand: RunCommandRequest } {
  return { RunCommand: { target, operation, ...(actingAgent ? { acting_agent: actingAgent } : {}) } }
}
