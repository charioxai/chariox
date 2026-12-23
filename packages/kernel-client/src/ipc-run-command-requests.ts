// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import type { CommandTarget, RunCommandOperation, RunCommandRequest, RunCommandResult } from "./kernel-types-run-command.js"

export const runCommandMinimumProtocolVersion = 1017
/** `job_run`, `job_list` and `job_show`: the owner's jobs. */
export const ownerJobsMinimumProtocolVersion = 1040

export function runCommandRequest(target: CommandTarget, operation: RunCommandOperation, actingAgent?: string): { RunCommand: RunCommandRequest } {
  return { RunCommand: { target, operation, ...(actingAgent ? { acting_agent: actingAgent } : {}) } }
}

export type { ExecSummary } from "./kernel-types-run-command.js"

export function expectRunCommandResult<T extends RunCommandResult["result"]>(
  response: { RunCommand?: { result: RunCommandResult } },
  expected: T,
): Extract<RunCommandResult, { result: T }> {
  const result = response.RunCommand?.result
  if (!result || result.result !== expected) throw new Error(`Expected command result ${expected}`)
  return result as Extract<RunCommandResult, { result: T }>
}
