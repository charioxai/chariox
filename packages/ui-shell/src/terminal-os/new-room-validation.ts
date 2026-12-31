// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { plainFailureText, PreparedRoomCreationError, type NewRoomRowKey, type RoomSummary } from "@chariox/terminal-domain"

/** Inline validation or kernel refusal anchored to one row of the New Room form. */
export interface NewRoomRowError {
  readonly row: NewRoomRowKey
  readonly message: string
}

/** Matches kernel `normalize_session_alias`: trim, lowercase, ASCII whitespace -> `_`. */
export function normalizeRoomAlias(raw: string): string {
  return raw.trim().toLowerCase().replace(/[ \t\n\f\r]/g, "_")
}

function normalizeWorkspacePath(path: string | null | undefined): string {
  const trimmed = path?.trim() ?? ""
  if (!trimmed) return ""
  return trimmed.length > 1 ? trimmed.replace(/\/+$/, "") : trimmed
}

/**
 * Live client-side validation for the New Room `Room name` row, matching the kernel's
 * `normalize_session_alias` and per-workspace uniqueness rules.
 */
export function validateRoomAlias(
  rawAlias: string,
  rooms: readonly RoomSummary[],
  workspaceId: string | null,
): string | null {
  const normalized = normalizeRoomAlias(rawAlias)
  if (!normalized) return null
  if (!/^[a-z0-9_-]+$/.test(normalized)) {
    return "Use only letters, numbers, - or _."
  }
  const targetWorkspace = normalizeWorkspacePath(workspaceId)
  if (!targetWorkspace) return null
  for (const room of rooms) {
    if (normalizeWorkspacePath(room.workspaceId) !== targetWorkspace) continue
    const existing = room.alias ? normalizeRoomAlias(room.alias) : ""
    if (existing && existing === normalized) {
      return "That name is already used in this workspace."
    }
  }
  return null
}

/** Maps a machine refusal from `createRoom` to the concerned New Room row in plain words. */
export function classifyNewRoomRefusal(error: unknown): NewRoomRowError {
  const cause = error instanceof PreparedRoomCreationError ? error.cause : error
  const code = typeof (cause as { readonly code?: unknown } | null)?.code === "string"
    ? (cause as { readonly code: string }).code
    : ""
  const raw = cause instanceof Error ? cause.message : String(cause ?? "")

  if (code === "session_alias_conflict" || /session alias .* already in use/i.test(raw)) {
    return { row: "alias", message: "That name is already used in this workspace." }
  }
  if (code === "invalid_session_alias" || /invalid.*session alias|alias must use|alias cannot be empty/i.test(raw)) {
    return { row: "alias", message: "Use only letters, numbers, - or _." }
  }
  if (code === "workspace_claim_conflict" || /\bworkspace\b|\bdirectory\b/i.test(code) || /\bworkspace\b|directory.*does not exist|not a directory|create.*directory/i.test(raw)) {
    return { row: "workspace", message: plainFailureText(cause, "This workspace cannot be used right now.") }
  }
  if (/worktree/i.test(code) || /\bworktree\b/i.test(raw)) {
    return { row: "worktree", message: plainFailureText(cause, "This worktree cannot be used right now.") }
  }
  if (/slice/i.test(code) || /\bslice\b/i.test(raw)) {
    return { row: "slice", message: plainFailureText(cause, "This slice cannot be used right now.") }
  }
  if (/project/i.test(code) || /\bproject\b/i.test(raw)) {
    return { row: "project", message: plainFailureText(cause, "This project cannot be used right now.") }
  }
  if (/service.?tier|speed.?tier/i.test(code) || /speed tier|service tier/i.test(raw)) {
    return { row: "serviceTier", message: plainFailureText(cause, "This speed tier is not available on this machine.") }
  }
  if (/account|profile|auth/i.test(code) || /account|sign in|signed in/i.test(raw)) {
    return { row: "account", message: plainFailureText(cause, "Check this account before creating the Room.") }
  }
  if (/model/i.test(code) || /\bmodel\b/i.test(raw)) {
    return { row: "model", message: plainFailureText(cause, "Choose another model before creating the Room.") }
  }
  if (/provider/i.test(code) || /\bprovider\b/i.test(raw)) {
    return { row: "provider", message: plainFailureText(cause, "Choose another provider before creating the Room.") }
  }
  return { row: "machine", message: plainFailureText(cause, "This machine could not create the Room.") }
}
