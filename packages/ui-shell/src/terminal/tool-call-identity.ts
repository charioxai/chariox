// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { parseToolSnapshotRecord, readNonEmptyString } from "@chariox/terminal-domain/dist/transcript/tool-call-records.js"

export function terminalToolCallKeyPart(text: string): string | null {
  const id = terminalToolCallId(text)
  return id ? encodeURIComponent(id) : null
}

export function terminalToolSnapshotIdentities(text: string): string[] {
  const update = parseToolSnapshot(text)
  if (!update) {
    return []
  }
  const tool = update.tool ?? "tool"
  const identities: string[] = []
  const processId = readToolProcessId(update.raw)
  if (processId) {
    identities.push(`process:${tool}:${processId}`)
  }
  if (update.id) {
    identities.push(`id:${tool}:${update.id}`)
  }
  if (update.callId) {
    identities.push(`call:${update.callId}`)
    identities.push(`call:${tool}:${update.callId}`)
  }
  const command = readToolInputString(update.input, "command")
  if (command) {
    const cwd = readToolInputString(update.input, "cwd") ?? ""
    identities.push(`command:${tool}:${cwd}:${command}`)
  }
  return identities
}

export function terminalToolSnapshotStatus(text: string): string | null {
  const update = parseToolSnapshot(text)
  return update?.status ?? null
}

export function terminalToolCallId(text: string): string | null {
  return parseToolSnapshot(text)?.id ?? null
}

function parseToolSnapshot(text: string): {
  readonly id: string | null
  readonly callId: string | null
  readonly tool: string | null
  readonly status: string | null
  readonly input: unknown
  readonly raw: string | null
} | null {
  const parsed = parseToolSnapshotRecord(text)
  if (!parsed) {
    return null
  }
  return {
    id: readNonEmptyString(parsed.id),
    callId: readNonEmptyString(parsed.call_id),
    tool: readNonEmptyString(parsed.tool),
    status: readNonEmptyString(parsed.status),
    input: parsed.input,
    raw: readNonEmptyString(parsed.raw),
  }
}

function readToolProcessId(raw: string | null): string | null {
  const match = raw?.match(/\bprocess_id:\s*(\d+)\b/)
  return match?.[1] ?? null
}

function readToolInputString(input: unknown, field: string): string | null {
  if (!input || typeof input !== "object") {
    return null
  }
  return readNonEmptyString((input as Record<string, unknown>)[field])
}
