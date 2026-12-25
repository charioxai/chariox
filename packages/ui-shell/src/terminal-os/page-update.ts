// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Silent, zero-barrier page updates when a newer web build is live (row 2345).
// Watches event-driven build announcements (and on-demand chunk 404s) without polling,
// and reloads only at a moment that loses nothing.

import { subscribeChunkLoadFailure } from "./deferred-chunk.js"

export { notifyChunkLoadFailure, subscribeChunkLoadFailure } from "./deferred-chunk.js"

export const webBuildMetaName = "chariox-web-build"
export const webBuildAnnouncedEvent = "chariox:web-build"
export const preparePageReloadEvent = "chariox:prepare-page-reload"
export const quietSettleMs = 3_000
export const staleDraftIdleMs = 15 * 60_000

const attemptedBuildStorageKey = "chariox.page-update.attempted"
const reachabilityTimeoutMs = 10_000
const nonTextInputTypes = new Set([
  "button",
  "checkbox",
  "color",
  "file",
  "hidden",
  "image",
  "radio",
  "range",
  "reset",
  "submit",
])

export type ReloadSafety = "safe" | "persisted_draft_only" | "blocked"

export interface PageUpdateBusyState {
  readonly hasOpenCall: boolean
  readonly hasAudibleBrowser: boolean
  readonly hasActiveAgentUi: boolean
  readonly hasOverlay: boolean
}

export interface PageUpdateSource {
  readonly subscribe: (announce: (serverBuild: string) => void) => () => void
  readonly checkNow?: () => Promise<string | null>
  readonly prepareReload?: () => Promise<void>
}

export interface PageUpdateWatcher {
  readonly announceBuild: (serverBuild: string) => void
  readonly notifyBusyChanged: () => void
  readonly checkNow: () => Promise<void>
  readonly pendingBuild: () => string | null
  readonly dispose: () => void
}

/** Reads this page's own build digest from `<meta name="chariox-web-build" content="...">`. */
export function currentWebBuild(doc: Document): string | null {
  const value = doc.querySelector<HTMLMetaElement>(`meta[name="${webBuildMetaName}"]`)?.getAttribute("content")?.trim()
  return value ? value : null
}

/** Extracts `<meta name="chariox-web-build" content="...">` from an HTML document string. */
export function extractWebBuildFromHtml(html: string): string | null {
  const direct = /<meta\b[^>]*\bname=["']chariox-web-build["'][^>]*\bcontent=["']([^"']+)["'][^>]*>/i.exec(html)?.[1]
  const reversed = /<meta\b[^>]*\bcontent=["']([^"']+)["'][^>]*\bname=["']chariox-web-build["'][^>]*>/i.exec(html)?.[1]
  const value = (direct ?? reversed)?.trim()
  return value ? value : null
}

function isElementHidden(el: Element): boolean {
  return Boolean(el.closest("[hidden], [aria-hidden='true']"))
}

function isEditableTextInput(el: Element): el is HTMLInputElement | HTMLTextAreaElement {
  if (el.tagName === "TEXTAREA") {
    const area = el as HTMLTextAreaElement
    return !area.disabled && !area.readOnly
  }
  if (el.tagName === "INPUT") {
    const input = el as HTMLInputElement
    if (input.disabled || input.readOnly) return false
    const type = (input.getAttribute("type") ?? "text").toLowerCase()
    return !nonTextInputTypes.has(type)
  }
  return false
}

function isContentEditableElement(el: Element): boolean {
  const attr = el.getAttribute("contenteditable")
  return attr !== null && attr.toLowerCase() !== "false"
}

/**
 * Classifies whether reloading this page right now would lose anything:
 * - `"blocked"`: open call, playing audio/video, active dictation/voice conversation, active agent UI call,
 *   open modal/dialog/overlay, prompt attachments, IME composition, or any unpersisted typed/focused text input.
 * - `"persisted_draft_only"`: nothing blocked, only the persisted prompt bar (`[data-prompt-input]`) holds text.
 * - `"safe"`: completely quiet; nothing is lost on reload.
 */
export function classifyReloadSafety(
  doc: Document,
  busy: PageUpdateBusyState,
  isComposing = false,
): ReloadSafety {
  if (busy.hasOpenCall || busy.hasAudibleBrowser || busy.hasActiveAgentUi || busy.hasOverlay || isComposing) {
    return "blocked"
  }
  if (doc.querySelector(
    '[data-prompt-bar][data-dictating="true"], [data-speaking="true"], [data-voice-conversation-pill], [data-prompt-attachments] [data-attachment-tile], [aria-modal="true"], [role="dialog"]',
  )) {
    return "blocked"
  }
  for (const media of doc.querySelectorAll<HTMLMediaElement>("audio, video")) {
    if (!media.paused && !media.ended) return "blocked"
  }
  const active = doc.activeElement
  // A visible focused iframe (e.g. a Browser window or App view) receives keystrokes that do not bubble here.
  if (active && active.tagName === "IFRAME" && !doc.hidden && !isElementHidden(active)) {
    return "blocked"
  }
  let hasPersistedPromptDraft = false
  for (const field of doc.querySelectorAll("textarea, input, [contenteditable]")) {
    if (isElementHidden(field)) continue
    if (field.hasAttribute("data-prompt-input")) {
      const value = "value" in field ? String((field as HTMLTextAreaElement).value) : (field.textContent ?? "")
      if (value.trim().length > 0) hasPersistedPromptDraft = true
      continue
    }
    // The Browser address bar displays the kernel tab's current URL at rest; only block while focused.
    if (field.classList.contains("kernel-browser-omnibox")) {
      if (field === active) return "blocked"
      continue
    }
    if (isEditableTextInput(field)) {
      if (field.value.trim().length > 0 || field === active) return "blocked"
    } else if (isContentEditableElement(field)) {
      const text = (field.textContent ?? "").trim()
      if (text.length > 0 || field === active || (active && field.contains(active))) return "blocked"
    }
  }
  return hasPersistedPromptDraft ? "persisted_draft_only" : "safe"
}

function readAttemptedBuild(view: Window): string | null {
  try {
    return view.sessionStorage.getItem(attemptedBuildStorageKey)
  } catch {
    return null
  }
}

function writeAttemptedBuild(view: Window, build: string): void {
  try {
    view.sessionStorage.setItem(attemptedBuildStorageKey, build)
  } catch { /* ignore storage restrictions */ }
}

function clearAttemptedBuild(view: Window): void {
  try {
    view.sessionStorage.removeItem(attemptedBuildStorageKey)
  } catch { /* ignore storage restrictions */ }
}

export interface PageUpdateWatcherOptions {
  readonly view: Window
  readonly document: Document
  readonly getBusy: () => PageUpdateBusyState
  readonly source?: PageUpdateSource
  readonly quietSettleMs?: number
  readonly staleDraftIdleMs?: number
  readonly now?: () => number
  readonly setTimer?: (run: () => void, delayMs: number) => () => void
  readonly fetchDocument?: (pathname: string) => Promise<{ readonly ok: boolean; readonly text: () => Promise<string> }>
  readonly reload?: () => void
}

export function createPageUpdateWatcher(options: PageUpdateWatcherOptions): PageUpdateWatcher {
  const { view, document, getBusy, source } = options
  const settleMs = options.quietSettleMs ?? quietSettleMs
  const draftIdleMs = options.staleDraftIdleMs ?? staleDraftIdleMs
  const now = options.now ?? (() => Date.now())
  const setTimer = options.setTimer ?? ((run, delayMs) => {
    const id = view.setTimeout(run, delayMs)
    return () => view.clearTimeout(id)
  })
  const fetchDocument = options.fetchDocument ?? ((pathname: string) => view.fetch(pathname, {
    cache: "no-store",
    ...(typeof AbortSignal !== "undefined" && typeof AbortSignal.timeout === "function"
      ? { signal: AbortSignal.timeout(reachabilityTimeoutMs) }
      : {}),
  }))
  const reload = options.reload ?? (() => view.location.reload())

  const currentBuild = currentWebBuild(document)
  if (!currentBuild) {
    return {
      announceBuild() {},
      notifyBusyChanged() {},
      async checkNow() {},
      pendingBuild: () => null,
      dispose() {},
    }
  }
  if (readAttemptedBuild(view) === currentBuild) {
    clearAttemptedBuild(view)
  }

  let pendingBuild: string | null = null
  let lastActivityAt = now()
  let lastSafety: ReloadSafety = "safe"
  let isComposing = false
  let reloading = false
  let checking = false
  let reachabilityBlocked = false
  let disposed = false
  let postCommitQueued = false
  let stopTimer: (() => void) | null = null
  let stopActivityListeners: (() => void) | null = null

  const clearTimer = () => {
    stopTimer?.()
    stopTimer = null
  }

  const requiredDelayFor = (safety: ReloadSafety): number | null => {
    if (safety === "blocked") return null
    return safety === "persisted_draft_only" ? draftIdleMs : settleMs
  }

  const schedule = () => {
    clearTimer()
    if (disposed || reloading || reachabilityBlocked || !pendingBuild) return
    if (readAttemptedBuild(view) === pendingBuild) return
    const safety = classifyReloadSafety(document, getBusy(), isComposing)
    const wasBlocked = lastSafety === "blocked"
    lastSafety = safety
    const requiredMs = requiredDelayFor(safety)
    if (requiredMs === null) return
    if (wasBlocked) {
      // Give a full settle window after an active call, audio stream, dictation, or modal clears.
      lastActivityAt = Math.max(lastActivityAt, now())
    }
    const remainingMs = Math.max(0, requiredMs - (now() - lastActivityAt))
    stopTimer = setTimer(() => {
      stopTimer = null
      void attemptReload()
    }, remainingMs)
  }

  const schedulePostCommit = () => {
    if (disposed || postCommitQueued || !pendingBuild) return
    postCommitQueued = true
    queueMicrotask(() => {
      postCommitQueued = false
      schedule()
    })
  }

  const attemptReload = async () => {
    if (disposed || reloading || !pendingBuild) return
    const targetBuild = pendingBuild
    if (readAttemptedBuild(view) === targetBuild) return
    const beforeSafety = classifyReloadSafety(document, getBusy(), isComposing)
    const beforeRequiredMs = requiredDelayFor(beforeSafety)
    if (beforeRequiredMs === null || now() - lastActivityAt < beforeRequiredMs) {
      schedule()
      return
    }
    reloading = true
    let rescheduleAfter = false
    try {
      const response = await fetchDocument(view.location.pathname)
      if (!response.ok) { reachabilityBlocked = true; return }
      const html = await response.text()
      const liveBuild = extractWebBuildFromHtml(html)
      if (!liveBuild || liveBuild === currentBuild) { reachabilityBlocked = true; return }
      if (liveBuild !== targetBuild) pendingBuild = liveBuild
      const finalTarget = pendingBuild ?? targetBuild
      if (readAttemptedBuild(view) === finalTarget) return
      if (disposed) return
      const afterSafety = classifyReloadSafety(document, getBusy(), isComposing)
      const afterRequiredMs = requiredDelayFor(afterSafety)
      if (afterRequiredMs === null || now() - lastActivityAt < afterRequiredMs) {
        rescheduleAfter = true
        return
      }
      writeAttemptedBuild(view, finalTarget)
      const preparations: Promise<unknown>[] = []
      if (source?.prepareReload) preparations.push(Promise.resolve().then(() => source.prepareReload!()))
      const EventCtor = (view as unknown as { readonly CustomEvent?: typeof CustomEvent }).CustomEvent ?? globalThis.CustomEvent
      if (typeof EventCtor === "function") {
        view.dispatchEvent(new EventCtor(preparePageReloadEvent, {
          detail: {
            build: finalTarget,
            waitUntil: (promise: Promise<unknown>) => { preparations.push(promise) },
          },
        }))
      }
      if (preparations.length > 0) await Promise.allSettled(preparations)
      if (disposed) return
      reload()
    } catch {
      // Server temporarily unreachable; stay on this page and retry only on explicit network/build signals.
      reachabilityBlocked = true
    } finally {
      reloading = false
      if (rescheduleAfter && !disposed && pendingBuild && readAttemptedBuild(view) !== pendingBuild) {
        schedule()
      }
    }
  }

  const noteActivity = () => {
    lastActivityAt = now()
    schedule()
    schedulePostCommit()
  }

  const attachActivityListeners = () => {
    if (stopActivityListeners) return
    const onCompositionStart = () => { isComposing = true; lastSafety = "blocked"; clearTimer() }
    const onCompositionEnd = () => { isComposing = false; noteActivity() }
    const onStateEvent = () => { schedule(); schedulePostCommit() }
    const onReconnectEvent = () => { reachabilityBlocked = false; schedule() }
    const activityEvents = ["keydown", "pointerdown", "input", "change", "wheel", "touchstart"] as const
    const docStateEvents = ["click", "focusin", "focusout", "visibilitychange", "pause", "ended"] as const
    for (const type of activityEvents) document.addEventListener(type, noteActivity, { capture: true, passive: true })
    for (const type of docStateEvents) document.addEventListener(type, onStateEvent, { capture: true, passive: true })
    document.addEventListener("compositionstart", onCompositionStart, true)
    document.addEventListener("compositionend", onCompositionEnd, true)
    view.addEventListener("online", onReconnectEvent)
    view.addEventListener("focus", onReconnectEvent)
    const ObserverCtor = (view as unknown as { readonly MutationObserver?: typeof MutationObserver }).MutationObserver ?? globalThis.MutationObserver
    let observer: MutationObserver | null = null
    const root = document.documentElement ?? document.body
    if (typeof ObserverCtor === "function" && root) {
      observer = new ObserverCtor(() => { schedulePostCommit() })
      observer.observe(root, {
        childList: true,
        subtree: true,
        attributes: true,
        attributeFilter: ["data-dictating", "data-speaking", "data-draft-revision", "aria-modal", "role", "hidden", "aria-hidden"],
      })
    }
    stopActivityListeners = () => {
      observer?.disconnect()
      for (const type of activityEvents) document.removeEventListener(type, noteActivity, true)
      for (const type of docStateEvents) document.removeEventListener(type, onStateEvent, true)
      document.removeEventListener("compositionstart", onCompositionStart, true)
      document.removeEventListener("compositionend", onCompositionEnd, true)
      view.removeEventListener("online", onReconnectEvent)
      view.removeEventListener("focus", onReconnectEvent)
    }
  }

  const announceBuild = (serverBuild: string) => {
    if (disposed) return
    const normalized = serverBuild.trim()
    if (!normalized || normalized === currentBuild) return
    const hadPending = pendingBuild !== null
    const changed = pendingBuild !== normalized
    pendingBuild = normalized
    reachabilityBlocked = false
    if (!hadPending) {
      // Activity listeners start now, so measure quiet/idle time from this announcement forward.
      lastActivityAt = now()
    }
    attachActivityListeners()
    if (changed || !stopTimer) schedule()
  }

  const checkNow = async () => {
    if (disposed || checking) return
    checking = true
    try {
      let discovered: string | null = null
      if (source?.checkNow) {
        discovered = await source.checkNow()
      } else {
        const response = await fetchDocument(view.location.pathname)
        if (response.ok) discovered = extractWebBuildFromHtml(await response.text())
      }
      if (discovered) announceBuild(discovered)
    } catch {
      // Ignore transient check failure.
    } finally {
      checking = false
    }
  }

  const onWindowBuildEvent = (event: Event) => {
    const build = (event as CustomEvent<{ readonly build?: unknown }>).detail?.build
    if (typeof build === "string") announceBuild(build)
  }
  view.addEventListener(webBuildAnnouncedEvent, onWindowBuildEvent)
  const stopSource = source?.subscribe(announceBuild)
  const stopChunkFailures = subscribeChunkLoadFailure(() => { void checkNow() })
  const alreadyAnnounced = (view as unknown as { readonly __charioxServerWebBuild?: unknown }).__charioxServerWebBuild
  if (typeof alreadyAnnounced === "string") announceBuild(alreadyAnnounced)

  return {
    announceBuild,
    notifyBusyChanged: schedule,
    checkNow,
    pendingBuild: () => pendingBuild,
    dispose() {
      disposed = true
      clearTimer()
      stopActivityListeners?.()
      stopActivityListeners = null
      view.removeEventListener(webBuildAnnouncedEvent, onWindowBuildEvent)
      stopSource?.()
      stopChunkFailures()
    },
  }
}
