// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// An App window's view from the open to the close: the native view is opened and mounted, opened and mounted again when a restarted
// kernel no longer holds it or an update made it stale, stages replacements across updates without blank frames or silent draft loss,
// and closes on the kernel before the link that carries it is released, however far the open had got.
import { refusedByKernel, type ClientStorage, type KernelId, type KernelLink } from "@chariox/terminal-domain"

import {
  acknowledgeAppViewPrepareReady,
  AppViewAppUpdateRequiredError,
  AppViewMachineUpdateRequiredError,
  AppViewOperationReceiptError,
  decodeAppViewOperationReceipt,
  getAppViewOperation,
  openNativeAppView,
  resolveAppViewHandoffSupport,
  subscribeUserAppViewsHandoffs,
  type AppViewCallOptions,
  type NativeAppView,
} from "../../user-app-views/native-app-view.js"
import type { AppViewLoadProgress, AppViewTier } from "@chariox/app-view-host/delivery.mjs"
import { reportUiError } from "../ui-error.js"
import { readAppStartFailure, type AppStartFailureAction } from "./app-start-failure.js"
import {
  advanceInputAttempt,
  canSwapReplacement,
  clearHandoffCheckpoint,
  createHandoffCheckpoint,
  DEFAULT_PREPARE_DEADLINE_MS,
  enqueueFencedInput,
  handoffOperationId,
  isAuthoritativeZeroEffect,
  loadHandoffCheckpoint,
  nextUndispatchedInput,
  normalizeCapturedDraft,
  parseAppViewHandoffNotice,
  parseAppViewKernelEvents,
  recordHandoffApplied,
  recoveryMessageFor,
  saveHandoffCheckpoint,
  toAppViewDraftRefWire,
  type AppViewHandoffPhase,
  type AppViewKernelEvent,
  type AppViewRecoveryReason,
  type AppViewRecoveryState,
  type CapturedDraft,
  type HandoffCheckpoint,
} from "./app-view-handoff.js"

export interface MountedAppView {
  readonly ready: Promise<void>
  close(): void
}

export type AppViewMountTarget = "active" | "staged"

export interface AppViewSession {
  /** Ends the view and releases the link once the kernel has closed what the open allocated. */
  close(): Promise<void>
  /**
   * Retries opening/restoring the App view from any retained recovery checkpoint. `replace` closes the
   * mounted view first: one whose start failed holds nothing worth keeping beside the next. When the page
   * opened the App by itself after the press, that opening is the answer: a working view is never torn down.
   */
  retry(options?: { readonly replace?: boolean }): void
  /** Explicitly discards any retained recovery draft and opens a fresh view. */
  discardDraft(): void
  /** Queues a user input captured while the edit fence is held during an update. */
  enqueueInput(payload: unknown): void
  /** Records the App's `beforeUpdate` prepare-ready completion and draft capture. */
  completePrepare(input: unknown): void
  /** Records a host-paced `handoffApplied` acknowledgement from the staged replacement. */
  completeHandoffStep(input: unknown): void
  /** Records a `draft_conflict` refusal from the replacement so trusted chrome preserves the draft. */
  reportDraftConflict(input: unknown): void
  /** Looks up the authoritative kernel settlement receipt for a replayed operation (protocol 1024). */
  getOperation(scopeId: string, operationId: string, generation?: number): Promise<{ readonly receipt: unknown | null }>
}

export type AppViewFailure =
  | { readonly kind: "needs-update"; readonly protocol: number | null }
  | { readonly kind: "app-needs-update" }
  | { readonly kind: "start-failed"; readonly message: string; readonly action: AppStartFailureAction }
  | { readonly kind: "failed" }

function classifyOpenFailure(error: unknown): AppViewFailure {
  if (error instanceof AppViewMachineUpdateRequiredError) {
    return { kind: "needs-update", protocol: error.protocol }
  }
  if (error instanceof AppViewAppUpdateRequiredError) {
    return { kind: "app-needs-update" }
  }
  const detail = readAppStartFailure(error)
  if (detail) {
    if (detail.action === "update-app") return { kind: "app-needs-update" }
    return {
      kind: "start-failed",
      message: detail.message,
      action: detail.action,
    }
  }
  return { kind: "failed" }
}

export interface AppViewSessionCallbacks {
  readonly link: KernelLink
  readonly kernelId: KernelId
  readonly installationId: string
  readonly windowId?: string
  readonly storage?: ClientStorage | null
  readonly restoreTimeoutMs?: number
  readonly mount: (view: Pick<NativeAppView, "viewId" | "bundle" | "trust" | "tier" | "call">, options?: { readonly staged?: boolean }) => MountedAppView
  /** Answers why this client may not open an App of the kernel's tier (an untrusted App outside Chariox Desktop), or null. */
  readonly refuse?: (tier: AppViewTier) => string | null
  readonly onOpening?: () => void
  readonly onProgress?: (progress: AppViewLoadProgress) => void
  readonly onReady: () => void
  /** Whether the mounted view ended at a start failure and shows nothing of the App: an update then opens it anew, seen and judged like any opening. */
  readonly startFailed?: () => boolean
  readonly onFailed: (failure?: AppViewFailure) => void
  /** This client cannot open the App; the reason says where it opens instead. */
  readonly onRefused?: (reason: string) => void
  readonly onHandoffPhase?: (phase: AppViewHandoffPhase, fenced: boolean) => void
  readonly onRecovery?: (recovery: AppViewRecoveryState | null) => void
  /** Notifies the active App frame to run its bounded `beforeUpdate` handlers. */
  readonly onBeforeUpdate?: (request: { readonly handoffId: string; readonly generation: string; readonly nextGeneration: string | null; readonly deadlineMs: number }) => void
  /** Delivers a captured draft to the intended replacement mount before any queued inputs dispatch. */
  readonly onHandoffRestore?: (request: { readonly handoffId: string; readonly draft: CapturedDraft; readonly target: AppViewMountTarget }) => void
  /** Dispatches the single next host-paced queued input (`seq = checkpointSeq + 1`) to the intended mount. */
  readonly onHandoffInput?: (request: {
    readonly handoffId: string
    readonly seq: number
    readonly attempt: number
    readonly operationId: string
    readonly payload: unknown
    readonly target: AppViewMountTarget
  }) => void
  /** Notifies the active view that a held update aborted so it may resume after draining. */
  readonly onHandoffAbort?: (handoffId: string) => void
  /** Called synchronously right before the staged replacement is promoted in place of the prior visible mount. */
  readonly onSwapMounted?: (mounted: MountedAppView) => void
}

let handoffNonce = 0
const nextHandoffId = (installationId: string) => `${installationId}-${Date.now().toString(36)}-${++handoffNonce}`

export function startAppViewSession({
  link,
  kernelId,
  installationId,
  windowId = "default",
  storage,
  restoreTimeoutMs = DEFAULT_PREPARE_DEADLINE_MS,
  mount,
  refuse = () => null,
  onOpening,
  onProgress,
  onReady,
  startFailed = () => false,
  onFailed,
  onRefused,
  onHandoffPhase,
  onRecovery,
  onBeforeUpdate,
  onHandoffRestore,
  onHandoffInput,
  onHandoffAbort,
  onSwapMounted,
}: AppViewSessionCallbacks): AppViewSession {
  let closed = false
  let view: NativeAppView | null = null
  let mounted: MountedAppView | null = null
  let stagedView: NativeAppView | null = null
  let stagedMounted: MountedAppView | null = null
  let activeGeneration = "1"
  let checkpoint: HandoffCheckpoint | null = loadHandoffCheckpoint(storage, kernelId, installationId, windowId)
  let prepareTimer: ReturnType<typeof setTimeout> | null = null
  let restoreTimer: ReturnType<typeof setTimeout> | null = null
  let awaitingRestore = false
  let activeReplaySeq: number | null = null
  let recoveryActive = false
  let restoreTarget: AppViewMountTarget = "active"
  /** Counts the openings, so a press knows whether the page opened the App by itself meanwhile. */
  let openings = 0

  // One step at a time: a reconnect or update event that arrives while the view opens is judged once the view is there.
  let steps: Promise<void> = Promise.resolve()
  const step = (run: () => Promise<void>) => { steps = steps.then(run) }

  const setHandoff = (phase: AppViewHandoffPhase, fenced: boolean) => {
    if (!closed) onHandoffPhase?.(phase, fenced)
  }

  const clearPrepareTimer = () => {
    if (prepareTimer !== null) {
      clearTimeout(prepareTimer)
      prepareTimer = null
    }
  }

  const clearRestoreTimer = () => {
    if (restoreTimer !== null) {
      clearTimeout(restoreTimer)
      restoreTimer = null
    }
  }

  const discardStagedMount = () => {
    if (stagedMounted) {
      stagedMounted.close()
      stagedMounted = null
    }
    if (stagedView) {
      void stagedView.close().catch(() => undefined)
      stagedView = null
    }
  }

  const enterRecovery = (reason: AppViewRecoveryReason, currentCheckpoint: HandoffCheckpoint | null = checkpoint) => {
    clearPrepareTimer()
    clearRestoreTimer()
    awaitingRestore = false
    activeReplaySeq = null
    recoveryActive = true
    if (stagedMounted) discardStagedMount()
    if (currentCheckpoint) saveHandoffCheckpoint(storage, currentCheckpoint)
    setHandoff("recovery", currentCheckpoint !== null)
    const hasDraft = Boolean(currentCheckpoint?.baseDraft || currentCheckpoint?.inFlightDraftSnapshot || (currentCheckpoint?.queuedInputs.length ?? 0) > 0)
    onRecovery?.({ reason, message: recoveryMessageFor(reason), hasDraft, checkpoint: currentCheckpoint })
  }

  const armRestoreTimer = () => {
    clearRestoreTimer()
    restoreTimer = setTimeout(() => {
      if (closed || !awaitingRestore) return
      enterRecovery("restore_failed", checkpoint)
    }, Math.max(1, restoreTimeoutMs))
  }

  const dispatchNextQueuedOrSwap = (target: AppViewMountTarget) => {
    if (!checkpoint) return
    const next = nextUndispatchedInput(checkpoint)
    if (next) {
      restoreTarget = target
      activeReplaySeq = next.seq
      const operationId = handoffOperationId(checkpoint.handoffId, next.seq, 0, next.attempt)
      armRestoreTimer()
      onHandoffInput?.({ handoffId: checkpoint.handoffId, seq: next.seq, attempt: next.attempt, operationId, payload: next.payload, target })
      return
    }
    activeReplaySeq = null
    if (!canSwapReplacement(checkpoint)) return
    finalizeSwap()
  }

  const finalizeSwap = () => {
    clearRestoreTimer()
    const incomingView = stagedView
    const incomingMounted = stagedMounted
    stagedView = null
    stagedMounted = null
    awaitingRestore = false
    activeReplaySeq = null
    recoveryActive = false
    restoreTarget = "active"
    if (incomingMounted) {
      const priorMounted = mounted
      const priorView = view
      onSwapMounted?.(incomingMounted)
      mounted = incomingMounted
      view = incomingView
      priorMounted?.close()
      void priorView?.close().catch(() => undefined)
    }
    checkpoint = null
    clearHandoffCheckpoint(storage, kernelId, installationId, windowId)
    onRecovery?.(null)
    setHandoff("idle", false)
    onReady()
  }

  const beginRestoreInto = (target: AppViewMountTarget) => {
    if (!checkpoint) {
      finalizeSwap()
      return
    }
    restoreTarget = target
    const restoreDraft = checkpoint.inFlightDraftSnapshot ?? checkpoint.baseDraft
    if (restoreDraft && onHandoffRestore) {
      awaitingRestore = true
      armRestoreTimer()
      onHandoffRestore({ handoffId: checkpoint.handoffId, draft: restoreDraft, target })
      return
    }
    if (checkpoint.queuedInputs.length > 0 && onHandoffInput) {
      checkpoint = { ...checkpoint, draftRestored: true }
      if (!saveHandoffCheckpoint(storage, checkpoint)) {
        enterRecovery("apply_failed", checkpoint)
        return
      }
      awaitingRestore = true
      dispatchNextQueuedOrSwap(target)
      return
    }
    checkpoint = { ...checkpoint, draftRestored: true }
    finalizeSwap()
  }

  const open = async (staged = false) => {
    openings += 1
    let refusal: string | null = null
    try {
      const opened = await openNativeAppView(link, kernelId, installationId, tier => {
        refusal = refuse(tier)
        if (refusal !== null) throw new Error(refusal)
      }, staged ? undefined : onProgress)
      // The window closed while the view opened: the close ran before there was a view to close.
      if (closed) { await opened.close().catch(() => undefined); return }
      ensureHandoffSubscription()
      // The kernel ended the view because no renewal reached it: it holds no such view any more, so the reconcile opens the next.
      void opened.ended.then(() => step(reconcile))
      if (staged && mounted !== null) {
        stagedView = opened
        const shown = mount(refreshedWhenStale(opened), { staged: true })
        stagedMounted = shown
        shown.ready.then(() => {
          if (closed || stagedMounted !== shown) return
          if (checkpoint && (checkpoint.baseDraft || checkpoint.inFlightDraftSnapshot || checkpoint.queuedInputs.length > 0)) {
            beginRestoreInto("staged")
          } else {
            finalizeSwap()
          }
        }, error => {
          if (closed || stagedMounted !== shown) return
          stagedMounted = null
          void stagedView?.close().catch(() => undefined)
          stagedView = null
          reportUiError("app-view.open", error)
          if (checkpoint) enterRecovery("mount_failed", checkpoint)
          else onFailed(classifyOpenFailure(error))
        })
        return
      }
      view = opened
      const shown = mount(refreshedWhenStale(opened), { staged: false })
      mounted = shown
      shown.ready.then(() => {
        if (closed || mounted !== shown) return
        if (checkpoint && (checkpoint.baseDraft || checkpoint.inFlightDraftSnapshot || checkpoint.queuedInputs.length > 0) && onHandoffRestore) {
          setHandoff("staging", true)
          beginRestoreInto("active")
          return
        }
        recoveryActive = false
        onRecovery?.(null)
        setHandoff("idle", false)
        onReady()
      }, error => {
        if (closed || mounted !== shown) return
        reportUiError("app-view.open", error)
        if (checkpoint) enterRecovery("mount_failed", checkpoint)
        else onFailed(classifyOpenFailure(error))
      })
    } catch (error) {
      if (closed) return
      if (refusal !== null) {
        onRefused?.(refusal)
        return
      }
      reportUiError("app-view.open", error)
      if (checkpoint) enterRecovery("mount_failed", checkpoint)
      else onFailed(classifyOpenFailure(error))
    }
  }

  // Stages the replacement beside the inert prior frame when possible, or falls back to a clean replace.
  const replace = async (preferStaged = false) => {
    clearPrepareTimer()
    clearRestoreTimer()
    if (preferStaged && mounted !== null && !startFailed()) {
      setHandoff("staging", true)
      discardStagedMount()
      await open(true)
      return
    }
    if (!closed) onOpening?.()
    mounted?.close()
    mounted = null
    await view?.close().catch(() => undefined)
    view = null
    await open(false)
  }

  // A kernel that restarted forgot the view and refuses every call of the page; the App opens again from the verified bytes.
  const reconcile = async () => {
    if (closed || recoveryActive) return
    try { if (view !== null && await view.held()) return } catch { return }
    await replace(false)
  }

  const beginPrepare = (generation: string, nextGeneration: string | null, deadlineMs: number, kernelHandoffId?: string) => {
    if (closed) return
    clearPrepareTimer()
    clearRestoreTimer()
    activeGeneration = generation || activeGeneration
    const resolvedHandoffId = kernelHandoffId || checkpoint?.handoffId || nextHandoffId(installationId)
    if (!checkpoint) {
      recoveryActive = false
      checkpoint = createHandoffCheckpoint({
        handoffId: resolvedHandoffId,
        kernelId,
        installationId,
        windowId,
        generation: activeGeneration,
        nextGeneration,
      })
    } else if (kernelHandoffId && checkpoint.handoffId !== kernelHandoffId) {
      // Adopt kernel-assigned handoff_id in place so any draft/queued inputs captured after an earlier
      // APP_UPDATE_PREPARING refusal (and any active recovery state) are preserved intact.
      checkpoint = {
        ...checkpoint,
        handoffId: kernelHandoffId,
        nextGeneration: nextGeneration ?? checkpoint.nextGeneration,
        fenced: true,
      }
    } else {
      checkpoint = {
        ...checkpoint,
        nextGeneration: nextGeneration ?? checkpoint.nextGeneration,
        fenced: true,
      }
    }
    saveHandoffCheckpoint(storage, checkpoint)
    if (recoveryActive) return
    setHandoff("preparing", true)
    if (onBeforeUpdate) {
      onBeforeUpdate({ handoffId: checkpoint.handoffId, generation: checkpoint.generation, nextGeneration: checkpoint.nextGeneration, deadlineMs })
      prepareTimer = setTimeout(() => {
        if (closed || !checkpoint) return
        enterRecovery("prepare_timeout", checkpoint)
      }, Math.min(deadlineMs, DEFAULT_PREPARE_DEADLINE_MS))
    }
  }

  let callNonce = 0

  // An update made the kernel refuse the view's calls (APP_VIEW_STALE / APP_UPDATE_PREPARING):
  // APP_UPDATE_PREPARING engages the edit fence immediately; APP_VIEW_STALE mounts the new release.
  // On protocol >= 1024 kernels, non-lease calls carry `scope_id` (`opened.viewId`) and an idempotent `operation_id`,
  // reconciling ambiguous transport errors through `GetAppViewOperation` before surfacing failure.
  const refreshedWhenStale = (opened: NativeAppView): Pick<NativeAppView, "viewId" | "bundle" | "trust" | "tier" | "call"> => ({
    viewId: opened.viewId,
    bundle: opened.bundle,
    trust: opened.trust,
    tier: opened.tier,
    async call(method: string, input: unknown, options?: AppViewCallOptions) {
      const supportsHandoff = await resolveAppViewHandoffSupport(link)
      const scopeId = options?.scope_id ?? options?.scopeId ?? opened.viewId
      const activeReplay = awaitingRestore && checkpoint && activeReplaySeq !== null
        ? checkpoint.queuedInputs.find(entry => entry.seq === activeReplaySeq) ?? null
        : null
      const explicitOpId = options?.operation_id ?? options?.operationId
      const replayFlag = options?.handoff_replay === true || options?.handoffReplay === true
      const replayObj = options?.handoffReplay && typeof options.handoffReplay === "object"
        ? options.handoffReplay
        : null
      const matchesReplayObj = Boolean(
        activeReplay && checkpoint && replayObj
        && replayObj.handoffId === checkpoint.handoffId
        && replayObj.seq === activeReplay.seq,
      )
      const matchesReplayFlag = Boolean(activeReplay && checkpoint && replayFlag)
      const matchesReplayOpId = Boolean(
        activeReplay && checkpoint && typeof explicitOpId === "string"
        && explicitOpId.startsWith(`handoff:${checkpoint.handoffId}:${activeReplay.seq}:`),
      )
      const replayStep = matchesReplayObj || matchesReplayFlag || matchesReplayOpId ? activeReplay : null
      const operationId = explicitOpId
        ?? (matchesReplayObj && replayStep && checkpoint
          ? handoffOperationId(checkpoint.handoffId, replayStep.seq, replayObj!.step ?? 0, replayStep.attempt)
          : (matchesReplayFlag && replayStep && checkpoint
            ? handoffOperationId(checkpoint.handoffId, replayStep.seq, 0, replayStep.attempt)
            : (method !== "chariox.lease" && method !== "view_changes"
              ? `op:${opened.viewId}:${++callNonce}`
              : undefined)))
      const expectedStateRevision = options?.expected_state_revision ?? options?.expectedStateRevision
      const draftRef = options?.draft_ref ?? options?.draftRef
      const explicitPrepareSave = options?.prepare_save ?? options?.prepareSave
      const shouldPrepareSave = method !== "chariox.lease"
        && method !== "view_changes"
        && Boolean(operationId)
        && Boolean(expectedStateRevision || draftRef)
        && (explicitPrepareSave === true || (explicitPrepareSave === undefined && Boolean(checkpoint?.fenced) && !awaitingRestore))
      const effectiveOptions: AppViewCallOptions | undefined = supportsHandoff
        ? {
          scope_id: scopeId,
          ...(operationId ? { operation_id: operationId } : {}),
          ...(shouldPrepareSave ? { prepare_save: true } : {}),
          ...(expectedStateRevision ? { expected_state_revision: expectedStateRevision } : {}),
          ...(draftRef ? { draft_ref: draftRef } : {}),
        }
        : undefined
      try { return await opened.call(method, input, effectiveOptions) } catch (error) {
        const code = (error as { code?: unknown }).code
        if (code === "APP_UPDATE_PREPARING") {
          beginPrepare(opened.generation || activeGeneration, null, DEFAULT_PREPARE_DEADLINE_MS)
        } else if (code === "APP_VIEW_STALE") {
          step(async () => { if (!closed && !recoveryActive && view === opened) await replace(checkpoint !== null) })
        } else if (refusedByKernel(error)) {
          // A view reaped during a phone sleep/outage refuses calls with user_domain_not_granted;
          // reconcile immediately via ListUserAppViews instead of waiting up to 15s for the next lease beat.
          step(async () => { if (!closed && !recoveryActive && view === opened) await reconcile() })
        }
        if (replayStep && checkpoint && isAuthoritativeZeroEffect(code)) {
          checkpoint = advanceInputAttempt(checkpoint, replayStep.seq, code)
          saveHandoffCheckpoint(storage, checkpoint)
        } else if (supportsHandoff && operationId && !refusedByKernel(error) && !isAuthoritativeZeroEffect(code) && typeof code !== "string") {
          // Ambiguous transport/disconnect error: query the kernel's settled operation receipt before failing.
          const parsedGen = Number.parseInt(opened.generation || activeGeneration, 10)
          let settledReceipt: unknown | null = null
          try {
            const settled = await getAppViewOperation(link, {
              installationId,
              scopeId,
              generation: Number.isSafeInteger(parsedGen) && parsedGen >= 0 ? parsedGen : 0,
              operationId,
            })
            settledReceipt = settled.receipt
          } catch {
            // Reconcile lookup could not confirm settlement; rethrow the original call error.
          }
          if (settledReceipt !== null) {
            try {
              return decodeAppViewOperationReceipt(settledReceipt)
            } catch (receiptError) {
              if (receiptError instanceof AppViewOperationReceiptError) {
                const rCode = receiptError.code
                if (rCode === "APP_UPDATE_PREPARING") {
                  beginPrepare(opened.generation || activeGeneration, null, DEFAULT_PREPARE_DEADLINE_MS)
                } else if (rCode === "APP_VIEW_STALE") {
                  step(async () => { if (!closed && !recoveryActive && view === opened) await replace(checkpoint !== null) })
                }
                const zeroEffectReceipt = receiptError.kind === "not_admitted"
                  || (receiptError.kind === "update_preempted" && receiptError.effect_none === true)
                if (replayStep && checkpoint && zeroEffectReceipt) {
                  checkpoint = advanceInputAttempt(checkpoint, replayStep.seq, receiptError.kind === "not_admitted" ? "not_admitted" : "update_preempted")
                  saveHandoffCheckpoint(storage, checkpoint)
                }
              }
              throw receiptError
            }
          }
        }
        throw error
      }
    },
  })

  const handleAppViewEvent = (event: AppViewKernelEvent) => {
    if (closed || event.installationId !== installationId) return
    if (event.kind === "prepare_update") {
      beginPrepare(event.generation, event.nextGeneration, event.deadlineMs, event.handoffId)
    } else if (event.kind === "generation_changed") {
      activeGeneration = event.generation
      if (recoveryActive) return
      step(async () => { if (!closed && !recoveryActive) await replace(true) })
    } else if (event.kind === "update_aborted") {
      clearPrepareTimer()
      clearRestoreTimer()
      recoveryActive = false
      if (checkpoint) {
        onHandoffAbort?.(checkpoint.handoffId)
        if (checkpoint.queuedInputs.length > 0 && onHandoffInput) {
          checkpoint = { ...checkpoint, draftRestored: true }
          awaitingRestore = true
          dispatchNextQueuedOrSwap("active")
        } else {
          checkpoint = null
          clearHandoffCheckpoint(storage, kernelId, installationId, windowId)
          onRecovery?.(null)
          setHandoff("idle", false)
        }
      }
    }
  }

  step(() => open(false))
  const stopStatus = link.onStatus(status => { if (status.state === "ready") step(reconcile) })
  let stopHandoffs: (() => void) | null = null
  const ensureHandoffSubscription = () => {
    if (closed || stopHandoffs) return
    let currentStop: (() => void) | null = null
    currentStop = subscribeUserAppViewsHandoffs(
      link,
      handoffs => {
        for (const raw of handoffs) {
          const parsed = parseAppViewHandoffNotice(raw)
          if (parsed) handleAppViewEvent(parsed)
        }
      },
      {
        onEnded: () => {
          if (stopHandoffs === currentStop) stopHandoffs = null
        },
      },
    )
    stopHandoffs = currentStop
  }
  const stopEvents = typeof link.onEvent === "function"
    ? link.onEvent(record => {
      for (const event of parseAppViewKernelEvents(record)) handleAppViewEvent(event)
    })
    : () => {}

  return {
    retry: (options = {}) => {
      if (closed) return
      recoveryActive = false
      onRecovery?.(null)
      onOpening?.()
      const pressedAt = openings
      step(async () => {
        if (closed || (options.replace && openings !== pressedAt)) return
        await replace(mounted !== null && options.replace !== true)
      })
    },
    discardDraft: () => {
      if (closed) return
      clearPrepareTimer()
      clearRestoreTimer()
      awaitingRestore = false
      activeReplaySeq = null
      recoveryActive = false
      checkpoint = null
      clearHandoffCheckpoint(storage, kernelId, installationId, windowId)
      onRecovery?.(null)
      setHandoff("idle", false)
      step(async () => { if (!closed) await replace(false) })
    },
    enqueueInput: payload => {
      if (closed || !checkpoint || !checkpoint.fenced) return
      checkpoint = enqueueFencedInput(checkpoint, payload)
      if (!saveHandoffCheckpoint(storage, checkpoint)) {
        enterRecovery("prepare_failed", checkpoint)
      }
    },
    completePrepare: input => {
      if (closed || !checkpoint) return
      clearPrepareTimer()
      const record = input && typeof input === "object" ? input as Record<string, unknown> : null
      if (record?.ok === false) {
        enterRecovery("prepare_failed", checkpoint)
        return
      }
      const captured = normalizeCapturedDraft(record) ?? normalizeCapturedDraft(record?.draft)
      checkpoint = { ...checkpoint, baseDraft: captured ?? checkpoint.baseDraft, fenced: true }
      // Never signal prepareReady or retire the old view unless the checkpoint is durably saved.
      if (!saveHandoffCheckpoint(storage, checkpoint)) {
        enterRecovery("prepare_failed", checkpoint)
        return
      }
      const draftRef = toAppViewDraftRefWire(checkpoint.baseDraft)
      if (view?.viewId) {
        void acknowledgeAppViewPrepareReady(link, installationId, checkpoint.handoffId, {
          viewId: view.viewId,
          ...(draftRef ? { draftRef } : {}),
        }).catch(() => undefined)
      }
    },
    completeHandoffStep: input => {
      if (closed || !checkpoint || !awaitingRestore) return
      const record = input && typeof input === "object" ? input as Record<string, unknown> : null
      const handoffId = typeof record?.handoff_id === "string" ? record.handoff_id : typeof record?.handoffId === "string" ? record.handoffId : ""
      if (handoffId !== checkpoint.handoffId) return
      clearRestoreTimer()
      const draftRestored = record?.draft_restored === true || record?.draftRestored === true
      const rawSeq = Number(record?.applied_through_seq ?? record?.appliedThroughSeq ?? checkpoint.checkpointSeq)
      const appliedThroughSeq = Number.isSafeInteger(rawSeq) ? rawSeq : checkpoint.checkpointSeq
      if (!draftRestored && !checkpoint.draftRestored) {
        enterRecovery("restore_failed", checkpoint)
        return
      }
      const updatedDraft = normalizeCapturedDraft(record?.draft_snapshot ?? record?.draftSnapshot ?? record?.draft_ref ?? record?.draftRef)
      checkpoint = recordHandoffApplied(checkpoint, { handoffId, draftRestored, appliedThroughSeq, updatedDraft })
      if (activeReplaySeq !== null && checkpoint.checkpointSeq >= activeReplaySeq) {
        activeReplaySeq = null
      }
      if (!saveHandoffCheckpoint(storage, checkpoint)) {
        enterRecovery("apply_failed", checkpoint)
        return
      }
      dispatchNextQueuedOrSwap(restoreTarget)
    },
    reportDraftConflict: () => {
      if (closed) return
      enterRecovery("draft_conflict", checkpoint)
    },
    getOperation: (scopeId, operationId, generation) => {
      const parsedGen = generation ?? Number.parseInt(view?.generation ?? activeGeneration, 10)
      return getAppViewOperation(link, {
        installationId,
        scopeId,
        generation: Number.isSafeInteger(parsedGen) && parsedGen >= 0 ? parsedGen : 0,
        operationId,
      })
    },
    close: async () => {
      closed = true
      clearPrepareTimer()
      clearRestoreTimer()
      stopHandoffs?.()
      stopHandoffs = null
      stopEvents()
      stopStatus()
      stagedMounted?.close()
      mounted?.close()
      await steps
      await stagedView?.close().catch(() => undefined)
      await view?.close().catch(error => reportUiError("app-view.close", error))
      await link.close().catch(() => undefined)
    },
  }
}
