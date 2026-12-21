// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A tool call and its result as the providers store them: one snapshot, or a call record and a result record tied by `call_id`.

export function mergeTerminalToolCallAndOutputSnapshots(
  previousText: string,
  nextText: string,
): string | null {
  const previous = parseToolSnapshotRecord(previousText)
  const next = parseToolSnapshotRecord(nextText)
  const previousCallId = previous ? readNonEmptyString(previous.call_id) : null
  const nextCallId = next ? readNonEmptyString(next.call_id) : null
  if (!previous || !next || !previousCallId || previousCallId !== nextCallId) {
    return null
  }
  const previousIsOutput = toolSnapshotRecordIsOutput(previous)
  const nextIsOutput = toolSnapshotRecordIsOutput(next)
  const previousHasResult = toolSnapshotRecordHasResult(previous)
  const nextHasResult = toolSnapshotRecordHasResult(next)
  let invocation: Record<string, unknown>
  let result: Record<string, unknown>
  if (previousIsOutput !== nextIsOutput) {
    invocation = previousIsOutput ? next : previous
    result = previousIsOutput ? previous : next
  } else if (previousHasResult !== nextHasResult) {
    invocation = previousHasResult ? next : previous
    result = previousHasResult ? previous : next
  } else {
    return null
  }
  const id = readNonEmptyString(invocation.id)
    ?? readNonEmptyString(result.id)
    ?? previousCallId
  const tool = readNonEmptyString(invocation.tool)
    ?? readNonEmptyString(invocation.name)
    ?? readNonEmptyString(result.tool)
  const type = readNonEmptyString(invocation.type)
  const input = invocation.input ?? invocation.arguments
  const status = readNonEmptyString(result.status) ?? (hasOwn(result, "error") ? "error" : "completed")
  const merged: Record<string, unknown> = {
    ...invocation,
    ...result,
    id,
    call_id: previousCallId,
    status,
  }
  if (tool) {
    merged.tool = tool
  }
  if (type) {
    merged.type = type
  }
  if (input !== undefined) {
    merged.input = input
  }
  return JSON.stringify(merged)
}

export function parseToolSnapshotRecord(text: string): Record<string, unknown> | null {
  const jsonStart = text.indexOf("{")
  if (jsonStart < 0) return null
  const candidate = jsonStart > 0 ? text.slice(jsonStart) : text
  try {
    const parsed = JSON.parse(candidate) as unknown
    if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
      return parsed as Record<string, unknown>
    }
  } catch {
    // Non-JSON or malformed tool payload.
  }
  return null
}

function toolSnapshotRecordIsOutput(record: Record<string, unknown>): boolean {
  const type = readNonEmptyString(record.type)?.toLowerCase()
  const tool = readNonEmptyString(record.tool)?.toLowerCase()
  return type?.endsWith("_output") === true
    || tool === "function_call_output"
    || (hasOwn(record, "output") && !hasOwn(record, "input") && !hasOwn(record, "arguments"))
}

function toolSnapshotRecordHasResult(record: Record<string, unknown>): boolean {
  return hasOwn(record, "output") || hasOwn(record, "error")
}

export function readNonEmptyString(value: unknown): string | null {
  return typeof value === "string" && value.trim() ? value : null
}

function hasOwn(record: Record<string, unknown>, field: string): boolean {
  return Object.prototype.hasOwnProperty.call(record, field)
}
