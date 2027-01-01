// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Random creation keys isolate concurrent pages; this principal-scoped index makes them recoverable.
import type { ClientStorage, ClientStorageKey, ClientStorageWrite } from "../platform/client-storage.js"
import { promptDraftId, readLastPromptDraft, readPromptDraft, savePromptDraft, type PromptDraft } from "./drafts.js"

export function isCreationDraftId(id: string): boolean {
  try { const parts = JSON.parse(id); return Array.isArray(parts) && parts.length === 3 && parts[0] === null && parts[1] === "creatingRoom" && typeof parts[2] === "string" } catch { return false }
}

export const newRoomDraftId = promptDraftId({ kind: "newRoom", kernelId: null })

function indexKey(principal: string): ClientStorageKey<readonly string[]> {
  return {
    name: `chariox.os.v1.creation-drafts:${encodeURIComponent(principal)}`,
    parse(stored) {
      try {
        const value = JSON.parse(stored) as { principal?: unknown; ids?: unknown }
        return value.principal === principal && Array.isArray(value.ids) && value.ids.every(id => typeof id === "string") ? value.ids : undefined
      } catch { return undefined }
    },
    serialize: ids => JSON.stringify({ principal, ids }),
  }
}

/** Registered before any source draft is cleared, and retained across a refused Create. */
export function rememberCreationDraft(storage: ClientStorage, principal: string, id: string): ClientStorageWrite {
  const key = indexKey(principal), ids = storage.read(key) ?? []
  return ids.includes(id) ? { saved: true } : storage.write(key, [...ids, id])
}

/** A successful handoff forgets only its own creation, preserving other pages' recoverable drafts. */
export function forgetCreationDraft(storage: ClientStorage, principal: string, id: string): ClientStorageWrite {
  const key = indexKey(principal), ids = storage.read(key) ?? []
  return ids.includes(id) ? storage.write(key, ids.filter(candidate => candidate !== id)) : { saved: true }
}

export function recoverCreationDrafts(storage: ClientStorage, principal: string): ClientStorageWrite & { readonly recovered: number } {
  const key = indexKey(principal), ids = storage.read(key) ?? []
  if (ids.length === 0) return { saved: true, recovered: 0 }
  const idDrafts = ids.map(id => readLastPromptDraft(storage, principal, id))
  const drafts = [readPromptDraft(storage, principal, newRoomDraftId), ...idDrafts]
  const merged: PromptDraft = {
    text: [...new Set(drafts.map(draft => draft.text).filter(Boolean))].join("\n\n"),
    attachments: [...new Map(drafts.flatMap(draft => draft.attachments).map(attachment => [JSON.stringify(attachment), attachment])).values()],
  }
  const saved = savePromptDraft(storage, principal, newRoomDraftId, merged)
  if (!saved.saved) return { ...saved, recovered: 0 }
  // Save the accessible copy before retiring the associations. Original keys remain readable by a still-running page.
  const idSet = new Set(ids)
  const retired = storage.write(key, (storage.read(key) ?? []).filter(id => !idSet.has(id)))
  let recovered = 0
  for (const draft of idDrafts) if (draft.text !== "" || draft.attachments.length > 0) recovered += 1
  return { ...retired, recovered }
}
