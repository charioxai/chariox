// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Prompt bar's side of `use-local-ui-continuity.ts`, which loads later: a draft edited before it listens is told to it when it does.
import type { PromptDraft } from "@chariox/terminal-domain"

export type DraftChangeListener = (principal: string, draftId: string, draft: PromptDraft) => void
type HydratedDraftsListener = (principal: string, draftIds: readonly string[]) => void

const draftChangeListeners = new Set<DraftChangeListener>()
const hydratedDraftsListeners = new Set<HydratedDraftsListener>()
const unheard = new Map<string, string>()

export function notifyPromptDraftChanged(principal: string, draftId: string, draft: PromptDraft): void {
  if (draftChangeListeners.size === 0) unheard.set(draftId, principal)
  for (const listener of draftChangeListeners) listener(principal, draftId, draft)
}

/** `read`: the stored draft of a change nobody heard yet. */
export function subscribePromptDraftChanges(listener: DraftChangeListener, read: (draftId: string) => PromptDraft): () => void {
  draftChangeListeners.add(listener)
  for (const [draftId, principal] of unheard) listener(principal, draftId, read(draftId))
  unheard.clear()
  return () => { draftChangeListeners.delete(listener) }
}

export function subscribeHydratedPromptDrafts(listener: HydratedDraftsListener): () => void {
  hydratedDraftsListeners.add(listener)
  return () => { hydratedDraftsListeners.delete(listener) }
}

export function emitHydratedPromptDrafts(principal: string, draftIds: readonly string[]): void {
  if (draftIds.length === 0) return
  for (const listener of hydratedDraftsListeners) listener(principal, draftIds)
}

const storedDraftsListeners = new Set<() => void>()

/** The kernel has more drafts than this page has read: other accounts' came along. */
export function announceStoredDraftsAdded(): void {
  for (const listener of storedDraftsListeners) listener()
}

export function subscribeStoredDraftsAdded(listener: () => void): () => void {
  storedDraftsListeners.add(listener)
  return () => { storedDraftsListeners.delete(listener) }
}
