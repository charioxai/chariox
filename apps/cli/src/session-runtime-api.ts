import process from "node:process"

import type {
  RuntimeNoticeRecord,
  RuntimeSession,
  TerminalOutputRecord,
} from "./cli-types.js"
import type { LocalIpcClient } from "./ipc.js"
import type { CharioxLogger } from "./logging.js"
import {
  pollRuntimeNoticesRequest,
  pumpTerminalOutputRequest,
  resizeTerminalRequest,
} from "./ipc-requests.js"
import { expectVariant } from "./ipc-response.js"
import { describeCliError } from "./runtime.js"
import { sessionNeedsAttachedRuntimeCatchUp } from "@chariox/kernel-client/provider-run-recovery"

function requireNonBlankRuntimeArg(value: string, label: string): string {
  if (typeof value !== "string" || value.trim().length === 0) {
    throw new Error(`${label} must be a non-empty string`)
  }
  return value
}

export async function pumpTerminalOutput(
  client: LocalIpcClient,
  sessionId: string,
  attachmentId: string,
): Promise<TerminalOutputRecord[]> {
  requireNonBlankRuntimeArg(sessionId, "sessionId")
  requireNonBlankRuntimeArg(attachmentId, "attachmentId")
  const response = await client.send<Record<string, unknown>>(pumpTerminalOutputRequest(sessionId, attachmentId))
  const payload = expectVariant<{ records: TerminalOutputRecord[] }>(response, "TerminalOutput")
  if (!Array.isArray(payload.records)) {
    throw new Error("kernel returned a malformed TerminalOutput payload: records must be an array")
  }
  return payload.records
}

export async function pollRuntimeNotices(
  client: LocalIpcClient,
  sessionId: string,
  attachmentId: string,
): Promise<RuntimeNoticeRecord[]> {
  requireNonBlankRuntimeArg(sessionId, "sessionId")
  requireNonBlankRuntimeArg(attachmentId, "attachmentId")
  const response = await client.send<Record<string, unknown>>(pollRuntimeNoticesRequest(sessionId, attachmentId))
  const payload = expectVariant<{ notices: RuntimeNoticeRecord[] }>(response, "RuntimeNotices")
  if (!Array.isArray(payload.notices)) {
    throw new Error("kernel returned a malformed RuntimeNotices payload: notices must be an array")
  }
  return payload.notices
}

export async function catchUpAttachedSession(
  client: LocalIpcClient,
  sessionId: string,
  attachmentId: string,
  session: RuntimeSession,
  logger?: CharioxLogger | null,
): Promise<void> {
  if (!sessionNeedsAttachedRuntimeCatchUp(session)) {
    return
  }

  try {
    await pumpTerminalOutput(client, sessionId, attachmentId)
    await pollRuntimeNotices(client, sessionId, attachmentId)
  } catch (error) {
    logger?.warn("attached session catch-up failed", {
      session_id: sessionId,
      attachment_id: attachmentId,
      error: describeCliError(error),
    })
  }
}

export async function resizeSessionTerminal(client: LocalIpcClient, sessionId: string): Promise<void> {
  if (typeof sessionId !== "string" || sessionId.trim().length === 0) {
    return
  }
  const cols = process.stdout.columns
  const rows = process.stdout.rows
  if (!process.stdout.isTTY || !Number.isFinite(cols) || !Number.isFinite(rows)) {
    return
  }
  const wholeCols = Math.floor(cols)
  const wholeRows = Math.floor(rows)
  if (wholeCols < 1 || wholeRows < 1) {
    return
  }
  try {
    await client.send<Record<string, unknown>>(resizeTerminalRequest(sessionId, wholeCols, wholeRows))
  } catch {
    // Terminal sizing is advisory; runtime polling owns connection recovery.
  }
}
