// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// Wire helpers for machine-local owner UI continuity state (Local 1042, row 1439).

export const LOCAL_UI_STATE_CONFLICT = "local_ui_state_conflict"
export const LOCAL_UI_STATE_INVALID = "local_ui_state_invalid"
export const LOCAL_UI_STATE_MAX_DESKS = 24
export const LOCAL_UI_STATE_MAX_DRAFTS = 16

export interface LocalUiDesk {
  readonly id: string
  readonly name?: string
}

export interface LocalUiPromptAttachment {
  readonly url: string
  readonly mime: string
  readonly filename?: string | null
  readonly contents_base64?: string
}

export interface LocalUiPromptDraft {
  readonly draft_id: string
  readonly text: string
  readonly attachments: readonly LocalUiPromptAttachment[]
}

export interface LocalUiStatePayload {
  readonly desks: readonly LocalUiDesk[]
  readonly active_desk_id: string
  readonly drafts: readonly LocalUiPromptDraft[]
}

export interface LocalUiStateSnapshot {
  readonly revision: number
  readonly state: LocalUiStatePayload | null
}

export interface LocalUiStateSaved {
  readonly revision: number
}

export function readLocalUiStateRequest(): { readonly ReadLocalUiState: Record<string, never> } {
  return { ReadLocalUiState: {} }
}

export function saveLocalUiStateRequest(
  expectedRevision: number,
  state: LocalUiStatePayload,
): { readonly SaveLocalUiState: { readonly expected_revision: number; readonly state: LocalUiStatePayload } } {
  return {
    SaveLocalUiState: {
      expected_revision: expectedRevision,
      state,
    },
  }
}

/**
 * Checks whether a serialized `promptDraftId` belongs strictly to `kernelId`.
 * Mirrors `draft_id_belongs_to_kernel` in the kernel router.
 */
export function draftIdBelongsToKernel(draftId: string, kernelId: string): boolean {
  if (!kernelId) return false
  let parsed: unknown
  try {
    parsed = JSON.parse(draftId)
  } catch {
    return false
  }
  if (!Array.isArray(parsed) || parsed.length < 2) return false
  const first = parsed[0]
  if (first === "assistant") {
    const second = parsed[1]
    if (typeof second !== "string") return false
    if (parsed.length === 2 && second === "initial") return true
    const slash = second.indexOf("/")
    return slash > 0 && slash < second.length - 1 && second.slice(0, slash) === kernelId
  }
  if (typeof first === "string") {
    return first === kernelId
  }
  if (first === null) {
    return parsed.length === 2 && parsed[1] === "newRoom"
  }
  return false
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function decodeAttachment(value: unknown): LocalUiPromptAttachment | null {
  if (!isRecord(value)) return null
  if (typeof value.url !== "string" || !value.url || typeof value.mime !== "string" || !value.mime) return null
  if (value.filename !== undefined && value.filename !== null && typeof value.filename !== "string") return null
  if (value.contents_base64 !== undefined && typeof value.contents_base64 !== "string") return null
  return {
    url: value.url,
    mime: value.mime,
    ...(value.filename !== undefined ? { filename: value.filename } : {}),
    ...(value.contents_base64 !== undefined ? { contents_base64: value.contents_base64 } : {}),
  }
}

function decodeDraft(value: unknown): LocalUiPromptDraft | null {
  if (!isRecord(value)) return null
  if (typeof value.draft_id !== "string" || !value.draft_id || typeof value.text !== "string") return null
  if (!Array.isArray(value.attachments)) return null
  const attachments: LocalUiPromptAttachment[] = []
  for (const item of value.attachments) {
    const decoded = decodeAttachment(item)
    if (!decoded) return null
    attachments.push(decoded)
  }
  return { draft_id: value.draft_id, text: value.text, attachments }
}

function decodePayload(value: unknown): LocalUiStatePayload | null {
  if (!isRecord(value)) return null
  if (!Array.isArray(value.desks) || value.desks.length === 0) return null
  if (typeof value.active_desk_id !== "string" || !value.active_desk_id) return null
  const desks: LocalUiDesk[] = []
  for (const item of value.desks) {
    if (!isRecord(item) || typeof item.id !== "string" || !item.id) return null
    if (item.name !== undefined && typeof item.name !== "string") return null
    desks.push(item.name !== undefined ? { id: item.id, name: item.name } : { id: item.id })
  }
  if (!desks.some(desk => desk.id === value.active_desk_id)) return null
  const rawDrafts = value.drafts === undefined ? [] : value.drafts
  if (!Array.isArray(rawDrafts)) return null
  const drafts: LocalUiPromptDraft[] = []
  for (const item of rawDrafts) {
    const decoded = decodeDraft(item)
    if (!decoded) return null
    drafts.push(decoded)
  }
  return { desks, active_desk_id: value.active_desk_id, drafts }
}

export function decodeLocalUiStateSnapshot(response: unknown): LocalUiStateSnapshot | null {
  if (!isRecord(response) || !isRecord(response.LocalUiStateSnapshot)) return null
  const body = response.LocalUiStateSnapshot
  if (typeof body.revision !== "number" || !Number.isInteger(body.revision) || body.revision < 0) return null
  if (body.state === null || body.state === undefined) {
    return { revision: body.revision, state: null }
  }
  const state = decodePayload(body.state)
  return state ? { revision: body.revision, state } : null
}

export function decodeLocalUiStateSaved(response: unknown): LocalUiStateSaved | null {
  if (!isRecord(response) || !isRecord(response.LocalUiStateSaved)) return null
  const body = response.LocalUiStateSaved
  if (typeof body.revision !== "number" || !Number.isInteger(body.revision) || body.revision < 0) return null
  return { revision: body.revision }
}
