import { runCommandRequest } from "@chariox/kernel-client/ipc-requests"
import type { SendRequest } from "./kernel-files.js"
import { CommandFailure } from "./agent-command-table.js"

export type ExecPlaceOptions = { session: string; execId: string; kernel: string; directory?: string | undefined }

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function ownRecord(value: unknown, key: string): Record<string, unknown> | undefined {
  if (!isPlainRecord(value) || !Object.hasOwn(value, key)) return undefined
  const child = value[key]
  return isPlainRecord(child) ? child : undefined
}

/** Runs a launch that is still held on this kernel on another of the owner's kernels. */
export async function runExecPlace(options: ExecPlaceOptions, send: SendRequest): Promise<{ exec_id: string }> {
  if (
    !options.session.trim()
    || !options.execId.trim()
    || !options.kernel.trim()
    || (options.directory !== undefined && !options.directory.trim())
  ) {
    throw new CommandFailure("usage", "exec place requires non-empty session, exec id, and kernel")
  }
  const response = await send(runCommandRequest(
    { kind: "room_workspace", session_id: options.session },
    { operation: "exec_place", exec_id: options.execId, kernel: options.kernel, ...(options.directory ? { directory: options.directory } : {}) },
  ))
  const runCommand = ownRecord(response, "RunCommand")
  const result = ownRecord(runCommand, "result")
  const execId = result && Object.hasOwn(result, "exec_id") && typeof result.exec_id === "string" ? result.exec_id : ""
  if (!result || result.result !== "exec_opened" || !execId.trim()) {
    throw new CommandFailure("exec_place_unreadable", "the kernel did not confirm the placement; read the launch with exec_list before placing it again")
  }
  return { exec_id: execId }
}
