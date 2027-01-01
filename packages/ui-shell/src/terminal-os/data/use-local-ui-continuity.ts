// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Machine-local owner UI continuity (row 1439): persists Desk order/selection and unsent composer
// drafts scoped strictly to one kernel so switching origins (Cloud -> Mode A loopback, or loopback
// port restarts) preserves the person's Desk and drafts without touching person_doc.

import { useEffect, useRef } from "react"
import {
  decodeLocalUiStateSaved,
  decodeLocalUiStateSnapshot,
  draftIdBelongsToKernel,
  LOCAL_UI_STATE_CONFLICT,
  LOCAL_UI_STATE_MAX_DESKS,
  LOCAL_UI_STATE_MAX_DRAFTS,
  readLocalUiStateRequest,
  saveLocalUiStateRequest,
  type LocalUiPromptAttachment,
  type LocalUiPromptDraft,
  type LocalUiStatePayload,
} from "@chariox/kernel-client/local-ui-state"
import {
  holdsUnsentPrompt,
  noKernels,
  readPromptDraft,
  readUnacceptedPrompt,
  takeOverPromptDraft,
  withoutExternalDraftAttachments,
  type ClientStorage,
  type Identity,
  type KernelId,
  type KernelsState,
  type Navigator,
  type PromptAttachment,
  type PromptDraft,
} from "@chariox/terminal-domain"
import { applyLocalUiDesks, type ShellState } from "@chariox/terminal-os-model"

import { askAgainWhenMissed } from "./ask-again-when-missed.js"
import { useStore } from "../use-store.js"
import type { ShellSession } from "../use-shell-state.js"
import { emitHydratedPromptDrafts, subscribePromptDraftChanges, subscribeStoredDraftsAdded, type DraftChangeListener } from "./prompt-draft-events.js"

function isEmptyDraft(draft: PromptDraft): boolean {
  return draft.text.length === 0 && draft.attachments.length === 0
}

function toWireAttachment(attachment: PromptAttachment): LocalUiPromptAttachment {
  return {
    url: attachment.url,
    mime: attachment.mime,
    ...(attachment.filename !== null ? { filename: attachment.filename } : {}),
    ...(attachment.contents_base64 != null ? { contents_base64: attachment.contents_base64 } : {}),
  }
}

function fromWireAttachment(attachment: LocalUiPromptAttachment): PromptAttachment {
  return {
    url: attachment.url,
    mime: attachment.mime,
    filename: attachment.filename ?? null,
    ...(attachment.contents_base64 !== undefined ? { contents_base64: attachment.contents_base64 } : {}),
  }
}

function desksSignature(state: ShellState): string {
  return `${state.desks.map(desk => desk.id).join(",")}|${state.activeDeskId}`
}

function buildPayload(
  state: ShellState,
  storage: ClientStorage,
  principal: string,
  kernelId: string,
  trackedDraftIds: ReadonlySet<string>,
): LocalUiStatePayload {
  const desks = state.desks.slice(0, LOCAL_UI_STATE_MAX_DESKS).map(desk => ({ id: desk.id }))
  const activeDeskId = desks.some(desk => desk.id === state.activeDeskId)
    ? state.activeDeskId
    : desks[0]!.id
  const drafts: LocalUiPromptDraft[] = []
  for (const draftId of trackedDraftIds) {
    if (drafts.length >= LOCAL_UI_STATE_MAX_DRAFTS) break
    if (!draftIdBelongsToKernel(draftId, kernelId)) continue
    const draft = withoutExternalDraftAttachments(readUnacceptedPrompt(storage, principal, draftId))
    if (isEmptyDraft(draft)) continue
    drafts.push({
      draft_id: draftId,
      text: draft.text,
      attachments: draft.attachments.map(toWireAttachment),
    })
  }
  return { desks, active_desk_id: activeDeskId, drafts }
}

function errorCodeOf(error: unknown): string | null {
  if (!error || typeof error !== "object") return null
  const record = error as { code?: unknown; cause?: { code?: unknown } }
  if (typeof record.code === "string") return record.code
  if (typeof record.cause?.code === "string") return record.cause.code
  return null
}

const emptyKernelsStore = {
  get: (): KernelsState => noKernels,
  subscribe: () => () => {},
}

export interface LocalUiContinuityOptions {
  readonly kernelId: KernelId | null
  readonly identity: Pick<Identity, "principal"> & Partial<Pick<Identity, "generation">>
  readonly navigator: Pick<Navigator, "requestKernel" | "onMissedEvents"> & Partial<Pick<Navigator, "kernels">>
  readonly storage: ClientStorage
  readonly session: ShellSession
  readonly debounceMs?: number
  readonly hostWindow?: Pick<Window, "addEventListener" | "removeEventListener"> | null
  readonly hostDocument?: Pick<Document, "addEventListener" | "removeEventListener" | "visibilityState"> | null
}

/**
 * Hydrates Desk selection and unsent composer drafts from `kernelId` when entering a fresh origin
 * (such as switching from Cloud to Mode A loopback), and persists subsequent Desk and draft edits
 * back to that kernel with revision compare-and-swap and at most one write in flight.
 */
export function useLocalUiContinuity({
  kernelId,
  identity,
  navigator,
  storage,
  session,
  debounceMs = 200,
  hostWindow,
  hostDocument,
}: LocalUiContinuityOptions): void {
  const kernels = useStore(navigator.kernels ?? emptyKernelsStore)
  const kernelRecord = kernelId ? kernels.byId[kernelId] : undefined
  // A saved machine can appear online before this page has a link. A failed first read
  // would leave later edits, including a sent draft's removal, waiting for hydration.
  const linkReady = kernelId !== null && (!navigator.kernels || kernelRecord?.link?.state === "ready")
  const ready = session.status === "ready"
  const principal = ready ? session.principal : null
  const shellState = ready ? session.state : null
  const restoredFromStorage = ready ? Boolean(session.restoredFromStorage) : false
  const change = ready ? session.change : null

  const stateRef = useRef<ShellState | null>(shellState)
  const restoredRef = useRef(restoredFromStorage)
  const changeRef = useRef(change)
  stateRef.current = shellState
  restoredRef.current = restoredFromStorage
  changeRef.current = change

  const hydratedRef = useRef(false)
  const revisionRef = useRef(0)
  const inFlightRef = useRef(false)
  const pendingFlushRef = useRef(false)
  const dirtyBeforeHydrateRef = useRef(false)
  const userEditedDesksRef = useRef(false)
  const lastObservedDeskSigRef = useRef<string | null>(null)
  const lastSyncedJsonRef = useRef<string | null>(null)
  const hydratedDeskSigRef = useRef<string | null>(null)
  const sessionScopeRef = useRef<string | null>(null)
  const trackedDraftIdsRef = useRef(new Set<string>())
  const clearedDraftIdsRef = useRef(new Set<string>())
  const debounceTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const scheduleFlushRef = useRef<(immediate?: boolean) => void>(() => {})

  useEffect(() => {
    if (!kernelId || !principal || typeof navigator.requestKernel !== "function") {
      sessionScopeRef.current = null
      hydratedRef.current = false
      dirtyBeforeHydrateRef.current = false
      trackedDraftIdsRef.current = new Set()
      clearedDraftIdsRef.current = new Set()
      scheduleFlushRef.current = () => {}
      return
    }
    let active = true
    const capturedGeneration = identity.generation?.() ?? 0
    const sessionScope = `${kernelId}\0${principal}\0${capturedGeneration}`
    const sameSession = sessionScopeRef.current === sessionScope
    sessionScopeRef.current = sessionScope
    hydratedRef.current = false
    inFlightRef.current = false
    pendingFlushRef.current = false
    lastObservedDeskSigRef.current = stateRef.current ? desksSignature(stateRef.current) : null
    hydratedDeskSigRef.current = null
    if (!sameSession) {
      revisionRef.current = 0
      dirtyBeforeHydrateRef.current = false
      userEditedDesksRef.current = false
      lastSyncedJsonRef.current = null
      trackedDraftIdsRef.current = new Set()
      clearedDraftIdsRef.current = new Set()
    }

    const validSession = () => active && (identity.generation?.() ?? 0) === capturedGeneration

    const clearTimer = () => {
      if (debounceTimerRef.current !== null) {
        clearTimeout(debounceTimerRef.current)
        debounceTimerRef.current = null
      }
    }

    const pruneSyncedClears = (syncedPayload: LocalUiStatePayload, snapshot: ReadonlySet<string>) => {
      for (const clearedId of snapshot) {
        if (
          !syncedPayload.drafts.some(draft => draft.draft_id === clearedId)
          && isEmptyDraft(readPromptDraft(storage, principal, clearedId))
        ) {
          clearedDraftIdsRef.current.delete(clearedId)
        }
      }
    }

    /** Shows the kernel's drafts this page has no text for. True if one of them was cleared here and must still go there. */
    const takeOverDrafts = (stored: LocalUiStatePayload): boolean => {
      const importedDraftIds: string[] = []
      let clearedHere = false
      for (const draft of stored.drafts) {
        if (!draftIdBelongsToKernel(draft.draft_id, kernelId)) continue
        trackedDraftIdsRef.current.add(draft.draft_id)
        if (clearedDraftIdsRef.current.has(draft.draft_id)) {
          clearedHere = true
          continue
        }
        if (holdsUnsentPrompt(storage, principal, draft.draft_id) || !isEmptyDraft(readPromptDraft(storage, principal, draft.draft_id))) continue
        const saved = takeOverPromptDraft(storage, principal, draft.draft_id, {
          text: draft.text,
          attachments: draft.attachments.map(fromWireAttachment),
        })
        if (saved.saved) importedDraftIds.push(draft.draft_id)
      }
      emitHydratedPromptDrafts(principal, importedDraftIds)
      return clearedHere
    }

    /** What the kernel has gained since this page read it, so the next save does not take it away. */
    const readAgain = async (): Promise<boolean> => {
      const response = await navigator.requestKernel(kernelId, readLocalUiStateRequest()).catch(() => null)
      const latest = validSession() ? decodeLocalUiStateSnapshot(response) : null
      if (!latest) return false
      revisionRef.current = latest.revision
      if (latest.state) {
        lastSyncedJsonRef.current = JSON.stringify(latest.state)
        if (takeOverDrafts(latest.state)) scheduleFlush(true)
      }
      return true
    }

    const flush = async (): Promise<void> => {
      clearTimer()
      if (!validSession() || !hydratedRef.current) return
      const currentState = stateRef.current
      if (!currentState) return
      if (inFlightRef.current) {
        pendingFlushRef.current = true
        return
      }
      const payload = buildPayload(currentState, storage, principal, kernelId, trackedDraftIdsRef.current)
      const encoded = JSON.stringify(payload)
      if (encoded === lastSyncedJsonRef.current) {
        pruneSyncedClears(payload, new Set(clearedDraftIdsRef.current))
        return
      }

      inFlightRef.current = true
      pendingFlushRef.current = false
      try {
        let attempt = 0
        while (attempt < 2 && validSession()) {
          attempt += 1
          const latestState = stateRef.current
          if (!latestState) break
          const nextPayload = buildPayload(latestState, storage, principal, kernelId, trackedDraftIdsRef.current)
          const nextEncoded = JSON.stringify(nextPayload)
          if (nextEncoded === lastSyncedJsonRef.current) break
          const clearedSnapshot = new Set(clearedDraftIdsRef.current)
          try {
            const response = await navigator.requestKernel(
              kernelId,
              saveLocalUiStateRequest(revisionRef.current, nextPayload),
            )
            if (!validSession()) return
            const saved = decodeLocalUiStateSaved(response)
            if (saved) {
              revisionRef.current = saved.revision
              lastSyncedJsonRef.current = nextEncoded
              pruneSyncedClears(nextPayload, clearedSnapshot)
            }
            break
          } catch (error) {
            if (!validSession()) return
            if (errorCodeOf(error) === LOCAL_UI_STATE_CONFLICT && attempt === 1) {
              if (await readAgain()) continue
              if (!validSession()) return
            }
            // Background persistence failures stay silent (UI Rule 1): browser storage keeps the local copy.
            break
          }
        }
      } finally {
        inFlightRef.current = false
        if (pendingFlushRef.current && validSession()) {
          pendingFlushRef.current = false
          void flush()
        }
      }
    }

    const scheduleFlush = (immediate = false) => {
      if (!validSession()) return
      if (!hydratedRef.current) {
        dirtyBeforeHydrateRef.current = true
        return
      }
      if (immediate || debounceMs <= 0) {
        void flush()
        return
      }
      clearTimer()
      debounceTimerRef.current = setTimeout(() => {
        debounceTimerRef.current = null
        void flush()
      }, debounceMs)
    }
    scheduleFlushRef.current = scheduleFlush

    const onDraftChanged: DraftChangeListener = (changedPrincipal, draftId, draft, immediate = false) => {
      if (!validSession() || changedPrincipal !== principal) return
      if (!draftIdBelongsToKernel(draftId, kernelId)) return
      const empty = isEmptyDraft(draft)
      if (empty) {
        clearedDraftIdsRef.current.add(draftId)
      } else {
        clearedDraftIdsRef.current.delete(draftId)
        trackedDraftIdsRef.current.add(draftId)
      }
      scheduleFlush(empty || immediate)
    }
    const stopDraftChanges = subscribePromptDraftChanges(onDraftChanged, draftId => readPromptDraft(storage, principal, draftId))

    const stopStoredDrafts = subscribeStoredDraftsAdded(() => { if (hydratedRef.current) void readAgain() })

    const onPageHide = () => { scheduleFlush(true) }
    const onVisibilityChange = () => {
      if (hostDocument?.visibilityState === "hidden") scheduleFlush(true)
    }
    hostWindow?.addEventListener("pagehide", onPageHide)
    hostDocument?.addEventListener("visibilitychange", onVisibilityChange)

    const hydrate = async () => {
      const response = await navigator.requestKernel(kernelId, readLocalUiStateRequest())
      if (!validSession()) return
      const snapshot = decodeLocalUiStateSnapshot(response)
      if (!snapshot) return
      revisionRef.current = snapshot.revision
      if (snapshot.state) {
        lastSyncedJsonRef.current = JSON.stringify(snapshot.state)
        if (!restoredRef.current && !userEditedDesksRef.current && changeRef.current) {
          const targetSig = `${snapshot.state.desks.map(d => d.id).join(",")}|${snapshot.state.active_desk_id}`
          hydratedDeskSigRef.current = targetSig
          lastObservedDeskSigRef.current = targetSig
          const remoteDesks = snapshot.state.desks
          const remoteActive = snapshot.state.active_desk_id
          changeRef.current(current => applyLocalUiDesks(current, remoteDesks, remoteActive))
        }
        if (takeOverDrafts(snapshot.state)) dirtyBeforeHydrateRef.current = true
      }
      hydratedRef.current = true
      const currentState = stateRef.current
      const shouldSeedExisting = snapshot.state === null
        && restoredRef.current
        && currentState !== null
        && (currentState.desks.length > 1 || currentState.activeDeskId !== "desk-1")
      if (dirtyBeforeHydrateRef.current || shouldSeedExisting) {
        dirtyBeforeHydrateRef.current = false
        scheduleFlush(true)
      }
    }
    // Silent background failure (UI Rule 1): read again once linkReady transitions, or once the link says that a gap ended
    // (the kernel withholds the saved desks and drafts while the device's screen is locked).
    const stopHydrating = linkReady ? askAgainWhenMissed(navigator, kernelId, hydrate, run => { run().catch(() => {}); return () => {} }) : null

    return () => {
      active = false
      stopHydrating?.()
      clearTimer()
      stopDraftChanges()
      stopStoredDrafts()
      hostWindow?.removeEventListener("pagehide", onPageHide)
      hostDocument?.removeEventListener("visibilitychange", onVisibilityChange)
    }
  }, [kernelId, linkReady, principal, identity, navigator, storage, debounceMs, hostWindow, hostDocument])

  const deskSig = shellState ? desksSignature(shellState) : null
  useEffect(() => {
    if (!deskSig) return
    if (lastObservedDeskSigRef.current === null) {
      lastObservedDeskSigRef.current = deskSig
      return
    }
    if (deskSig === lastObservedDeskSigRef.current) return
    lastObservedDeskSigRef.current = deskSig
    if (hydratedDeskSigRef.current === deskSig) {
      hydratedDeskSigRef.current = null
      return
    }
    userEditedDesksRef.current = true
    scheduleFlushRef.current(false)
  }, [deskSig])
}

/** The hook as a part of the shell: it loads only once the page has a machine to keep this for. */
export function LocalUiContinuity(props: LocalUiContinuityOptions): null {
  useLocalUiContinuity(props)
  return null
}
