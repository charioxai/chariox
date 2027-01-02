// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { isTypingLinkFailure } from "../kernel/mirror-typing-hold.js"
import { BrowserKernelRequestError, isRetiredBrowserLifecycleFailure } from "@chariox/kernel-transport/browser-kernel-errors"
import { claimForeground } from "./foreground-claim.js"
import type { KernelBrowserAgentActivity, KernelBrowserDialog } from "@chariox/kernel-client/kernel-browser"
import { browserDialogMinimumProtocol, browserRoomOwnershipMinimumProtocol, kernelSpeaksRoomBrowserDownloads, browserHeaderMinimumProtocol, browserShowTabMinimumProtocol, browserStateWaitMinimumProtocol, multidomainMinimumProtocol } from "@chariox/kernel-transport/multidomain-protocol"
import { browserChildSpliceProtocolVersion } from "@chariox/kernel-transport/web-feature-protocol"
import type { UserAppKernelClient } from "../user-app-views/contract.js"
import { Mirror2Retention } from "../kernel/browser-mirror2-retention.js"
import type { BrowserResizeCache } from "./browser-resize.js"
import { browserDeviceScaleFactor, browserMuteMinimumProtocol, supportsBrowserMirror2, supportsBrowserMute } from "./mirror-policy.js"
import { browserHomeUrl } from "./omnibox.js"
import { browserBeingRestarted, browserFailureReason } from "./diagnostics.js"
import type { DisplayReadiness } from "./display-readiness.js"
import { keepWarm, warmBudget } from "./warm-tabs.js"
import { browserActionFailure, browserExitPhrase, browserCannotStart, browserMacosKeychainNotice } from "./failure-wording.js"

type BrowserActor = { actor_id: string; kind: "agent" | "human"; display_label: string }
export type Tab = { can_go_back?: boolean | null; can_go_forward?: boolean | null; back_url?: string | null; forward_url?: string | null; favicon_hash?: string | null; favicon_png_base64?: string | null; muted?: boolean; audible?: boolean; deferred?: boolean; tab_id: string; document_id?: string; url: string; title: string; opened_by?: BrowserActor | null; owner_room_id?: string | null; opener_tab_id?: string; taken_over?: boolean }
type AgentActivity = KernelBrowserAgentActivity
/** (BROWSER-UX-14): the kernel Chrome window's band epoch and the Tab its own strip shows. */
/** Protocol 530: a popup of the kernel Chrome window (menu, omnibox dropdown, extension popup),
 * CSS px from the window's top-left. */
/** Chrome's strip names another Tab than the shown one for this long: the view then shows the strip's Tab. */
const DIVERGENCE_MS = 2500
export type ChromePopup = { auxiliary_id: number; x: number; y: number; width: number; height: number }
export type ChromeWindow = { window_generation: number; active_tab_id: string | null; auxiliary?: ChromePopup[] }
type Result = { revision?: string; /** A navigation whose server has not answered yet. */ still_loading?: true; unchanged?: true; dialogs?: KernelBrowserDialog[]; active_tab_id?: string | null; generation: number; tabs: Tab[]; tab_id?: string; agent_activity?: AgentActivity | null; chrome_window?: ChromeWindow | null; browser_lockdown?: "managed" | "unavailable" | null; mirror_subscription?: Record<string, unknown> }
export type BrowserView = { tab: Tab; generation: number; client: UserAppKernelClient; deviceScaleFactor: 1 | 2; attachmentRevision?: number; /** Row 486 / 1066: warmed in the background: fetches while hidden. */ warming?: true; /** Protocol 1024: inline Mirror2 subscription returned by foreground `open`. */ initialMirrorSubscription?: Record<string, unknown> }

/** Validate new metadata once; legacy kernels never select a Tab by an unknown field. */
function headerTabs(tabs: Tab[], protocol: number | undefined, icons: Map<string, string>): Tab[] {
  return tabs.map(({ can_go_back, can_go_forward, back_url, forward_url, favicon_hash, favicon_png_base64, muted, audible, ...tab }) => {
    // The kernel names an icon by its hash and sends the PNG only when this view lacks it.
    const icon = favicon_png_base64 ?? (typeof favicon_hash === "string" ? icons.get(favicon_hash) : undefined)
    return { ...tab,
      ...(supportsBrowserMute(protocol) && typeof muted === "boolean" ? { muted } : {}),
      ...(supportsBrowserMute(protocol) && typeof audible === "boolean" ? { audible } : {}),
      ...((protocol ?? 0) >= browserHeaderMinimumProtocol ? {
        can_go_back: typeof can_go_back === "boolean" ? can_go_back : null,
        can_go_forward: typeof can_go_forward === "boolean" ? can_go_forward : null,
        ...(typeof back_url === "string" && back_url.length > 0 && back_url.length <= 8192 ? { back_url } : {}),
        ...(typeof forward_url === "string" && forward_url.length > 0 && forward_url.length <= 8192 ? { forward_url } : {}),
        favicon_png_base64: typeof icon === "string" && icon.length >= 44 && icon.length <= 21848 && /^iVBORw0KGgo[A-Za-z0-9+/]*={0,2}$/.test(icon) ? icon : null,
      } : {}),
    }
  })
}
/** The icons of the listed Tabs by hash: what a view holds, and so what its state reads need not carry again. */
function tabIcons(tabs: Tab[], held: Map<string, string>): Map<string, string> {
  const icons = new Map<string, string>()
  for (const tab of tabs) {
    const icon = typeof tab.favicon_hash === "string" ? tab.favicon_png_base64 ?? held.get(tab.favicon_hash) : undefined
    if (icon) icons.set(tab.favicon_hash!, icon)
  }
  return icons
}

// How long a recovering view waits for its other owned pages before showing the surviving selected Tab.
const recoveryGraceMs = 5_000
// How long a closing view waits for its pages to release their kernel streams (a page still attaching finishes first) before the link goes anyway.
const pageCloseWaitMs = 8_000
const restoreFenceMs = 30_000
const openFocusFenceMs = 10_000
// How long a view keeps reconnecting before it says the browser could not be reached.
const recoveryGiveUpMs = 30_000
/** State reads that fail this often in a row (with no browser shown) make the browser "not opening" for the person. */
const readFailuresBeforeFailed = 3
const stoppedPollMs = 3000
/** A shown Browser holds one parked state read this long: an idle view asks the kernel once per wait, not every two seconds. */
const idleStateWaitMs = 10_000
/** Row 1449: pause proactive background tab prewarming until foreground pointer/key/wheel input has been quiet this long. */
const backgroundPrewarmQuietMs = 1_500

/** Temporary presentation of the shared sessionless kernel browser contract. */
export class KernelBrowserController {
  tabs: Tab[] = []
  dialogs: KernelBrowserDialog[] = []
  // The agent that last acted in a Tab, per Tab (the kernel names only the latest activity).
  private actingAgents = new Map<string, BrowserActor>()
  // Client-side tab order preserved across state refreshes and updated by drag-to-reorder.
  private tabOrder: string[] = []
  private generation = 0
  current: BrowserView | null = null
  /** (BROWSER-UX-14, BUX-5; row 486): the Tabs shown last stay attached (hidden, never given input) so
   * switching back shows them at once instead of re-sending a first snapshot. A hidden one gives its stream
   * back after a few seconds and keeps its painted frame. How many stay warm is a memory budget, as in Chrome
   * (warm-tabs.ts): the least recently shown goes first, never one playing video or audio. */
  private recent: BrowserView[] = []
  private playing = new Set<number>()
  /** A warm Tab's surface says whether it plays video or audio (it is then never evicted). */
  notePlaying(view: BrowserView, playing: boolean): void {
    const key = view.attachmentRevision
    if (key === undefined || playing === this.playing.has(key)) return
    if (playing) this.playing.add(key); else this.playing.delete(key)
  }
  private warm(recentFirst: BrowserView[], deviceScaleFactor: 1 | 2): BrowserView[] {
    const kept = keepWarm(recentFirst, warmBudget(deviceScaleFactor), view => view.attachmentRevision !== undefined && this.playing.has(view.attachmentRevision))
    const keptSet = new Set(kept)
    for (const view of recentFirst) if (!keptSet.has(view) && view.attachmentRevision !== undefined) this.playing.delete(view.attachmentRevision)
    return kept
  }
  /** Reconciles the tab list against any user-dragged tab order, appending newly opened tabs at the end. */
  private orderedTabs(tabs: Tab[]): Tab[] {
    const byId = new Map(tabs.map(tab => [tab.tab_id, tab]))
    const nextOrder = this.tabOrder.filter(id => byId.has(id))
    const seen = new Set(nextOrder)
    for (const tab of tabs) if (!seen.has(tab.tab_id)) { nextOrder.push(tab.tab_id); seen.add(tab.tab_id) }
    this.tabOrder = nextOrder
    return nextOrder.map(id => byId.get(id)!)
  }
  /** Chrome-style drag-to-reorder in the tab strip. */
  moveTab(fromTabId: string, toTabId: string, place: "before" | "after" = "before"): void {
    if (fromTabId === toTabId) return
    const order = this.tabs.map(tab => tab.tab_id)
    const fromIndex = order.indexOf(fromTabId)
    if (fromIndex < 0 || !order.includes(toTabId)) return
    order.splice(fromIndex, 1)
    const targetIndex = order.indexOf(toTabId)
    if (targetIndex < 0) return
    order.splice(place === "after" ? targetIndex + 1 : targetIndex, 0, fromTabId)
    this.tabOrder = order
    const byId = new Map(this.tabs.map(tab => [tab.tab_id, tab]))
    this.tabs = order.map(id => byId.get(id)!)
    this.publish()
  }
  /** Whether a tab already has a painted mirror surface ready for instant switching. */
  isTabWarm(tabId: string): boolean {
    if (this.current?.tab.tab_id === tabId && this.current.attachmentRevision !== undefined && this.paintedRevisions.has(this.current.attachmentRevision)) return true
    const retained = this.retained.find(view => view.tab.tab_id === tabId)
    return retained?.attachmentRevision !== undefined && this.paintedRevisions.has(retained.attachmentRevision)
  }
  private foregroundQuietUntil = 0
  private warmRetryTimer: ReturnType<typeof setTimeout> | undefined
  private clearWarmRetryTimer(): void {
    if (this.warmRetryTimer !== undefined) { clearTimeout(this.warmRetryTimer); this.warmRetryTimer = undefined }
  }
  /** Row 1449: note foreground pointer/key/wheel input so automatic background prewarming waits until input settles. */
  noteForegroundInput(): void {
    this.foregroundQuietUntil = (this.deps.now?.() ?? Date.now()) + backgroundPrewarmQuietMs
  }
  /** Row 486 / 1066: prewarm a background tab while hidden so switching to it paints at once. */
  prewarm(tabId: string): void {
    this.sync()
    const tab = this.tabs.find(tab => tab.tab_id === tabId), client = this.deps.client()
    if (!tab || tab.deferred || !client || this.busy || !this.current || this.current.tab.tab_id === tabId || !supportsBrowserMirror2(client.localDaemonProtocolVersion)) return
    const retained = this.retained
    if (retained.some(view => view.tab.tab_id === tabId && view.generation === this.generation)) return
    this.clearWarmRetryTimer()
    const view: BrowserView = { tab, generation: this.generation, client: this.guarded(client, this.binding), warming: true,
      deviceScaleFactor: browserDeviceScaleFactor(), attachmentRevision: ++this.revision }
    this.recent = this.warm([view, ...retained.filter(other => other.tab.tab_id !== tabId)], this.current.deviceScaleFactor)
    this.publish()
  }
  /** Row 1066: proactively prewarm unvisited background tabs one at a time after the active tab paints. */
  private warmUnvisitedBackgroundTabs(): void {
    const shown = this.current, client = this.deps.client()
    if (!shown || !client || this.busy || this.restarting || this.reconnectView || !supportsBrowserMirror2(client.localDaemonProtocolVersion)) { this.clearWarmRetryTimer(); return }
    if (shown.attachmentRevision === undefined || !this.paintedRevisions.has(shown.attachmentRevision)) { this.clearWarmRetryTimer(); return }
    const retained = this.retained
    // Only prewarm one background tab at a time so background snapshots never contend with each other or user input.
    if (retained.some(view => view.warming && (view.attachmentRevision === undefined || !this.paintedRevisions.has(view.attachmentRevision)))) { this.clearWarmRetryTimer(); return }
    if (retained.length >= warmBudget(shown.deviceScaleFactor)) { this.clearWarmRetryTimer(); return }
    const visible = this.tabs.filter(tab => !this.closing.has(tab.tab_id))
    const currentIndex = visible.findIndex(tab => tab.tab_id === shown.tab.tab_id)
    const ordered: Tab[] = []
    if (currentIndex >= 0) {
      for (let offset = 1; offset < visible.length; offset++) {
        if (currentIndex + offset < visible.length) ordered.push(visible[currentIndex + offset]!)
        if (currentIndex - offset >= 0) ordered.push(visible[currentIndex - offset]!)
      }
    } else {
      ordered.push(...visible)
    }
    const warmIds = new Set([shown.tab.tab_id, ...retained.map(view => view.tab.tab_id)])
    const candidate = ordered.find(tab => !tab.deferred && !warmIds.has(tab.tab_id))
    if (!candidate) { this.clearWarmRetryTimer(); return }
    const remaining = this.foregroundQuietUntil - (this.deps.now?.() ?? Date.now())
    if (remaining > 0) {
      this.clearWarmRetryTimer()
      this.warmRetryTimer = setTimeout(() => { this.warmRetryTimer = undefined; this.warmUnvisitedBackgroundTabs() }, remaining)
      return
    }
    this.prewarm(candidate.tab_id)
  }
  get retained(): BrowserView[] {
    const generation = this.current?.generation
    if (generation === undefined || this.recent.length === 0) return []
    const openTabs = new Set<string>()
    for (const tab of this.tabs) openTabs.add(tab.tab_id)
    return this.recent.filter(view => view.generation === generation && openTabs.has(view.tab.tab_id) && !this.closing.has(view.tab.tab_id))
  }
  /** The native band, when the kernel offers one (Chrome's own tab strip and omnibox). */
  chromeWindow: ChromeWindow | null = null
  /** A band that failed before its first frame (generation:window_generation): the client strip stays. */
  bandUnavailable: string | null = null
  bandFailed(generation: number, windowGeneration: number): void { const key = `${generation}:${windowGeneration}`; if (this.bandUnavailable !== key) { this.bandUnavailable = key; this.publish() } }
  /** the kernel reports its browser runs without Chromium's managed policies (CDP guard only). */
  lockdownUnavailable = false
  error: string | null = null
  /** Last failure caused by a direct user action (open, navigate, close, history, mute), distinct from background polls. */
  actionError: { readonly id: number; readonly message: string } | null = null
  /** The latest navigation left for a document that is not there yet: Chrome keeps loading and the page appears by itself. */
  stillLoading = false
  private actionErrorSeq = 0
  private deliveredActionErrorSeq = 0
  private failAction(message: string): void {
    this.error = message
    this.actionError = { id: ++this.actionErrorSeq, message }
  }
  /** Delivers each direct user-action failure at most once across modal remounts on a parked controller. */
  consumeActionError(): string | null {
    if (!this.actionError || this.actionError.id <= this.deliveredActionErrorSeq) return null
    this.deliveredActionErrorSeq = this.actionError.id
    const message = this.actionError.message
    this.actionError = null
    return message
  }
  busy = false
  /** State reads that failed in a row; the poll waits longer after each and the browser is reported as not opening. */
  private readFailures = 0
  /** Row 548: the kernel answered that it is bringing the browser back; the last picture stays and the view says so. */
  restarting = false
  restartReason: string | null = null
  private stoppedNotice = false
  /** Row 548: the relay reported the target kernel daemon disconnected while a Tab was open; cleared on the next live state read. */
  private targetDisconnected = false
  /** Once reads keep failing, no caller (poll, band reply, recovery) reads before this time. */
  private nextReadAt = 0
  get failed(): boolean { return this.readFailures >= readFailuresBeforeFailed && !this.stateLoaded }
  /** A page is shown but its state reads keep failing: the view says so in plain words and offers Try again, in every host. */
  get pageStopped(): boolean { return this.stoppedNotice && !!this.current }
  /** How long the view waits before reading the browser's state again. */
  /** A stopped browser can come back at any moment (an agent asks for it): its Tabs return within seconds of that, not after the back-off of a browser that does not answer. */
  pollDelayMs(): number {
    const wait = this.readFailures === 0 ? 250 : Math.min(30_000, 1000 * 2 ** (this.readFailures - 1))
    if (this.keychainWaiting) return Math.min(wait, 1500)
    if (this.restarting || (this.reconnectView !== null && (this.deps.now?.() ?? Date.now()) - this.reconnectView.since <= recoveryGiveUpMs)) return Math.min(wait, 1000)
    return this.browserStopped ? Math.min(wait, stoppedPollMs) : wait
  }
  /** The kernel answered at least one state read for this binding (an empty browser is a fresh start, not an error). */
  stateLoaded = false
  /** The fresh-browser home Tab is opened at most once per kernel binding (no retry loop). */
  homeOpened = false // the initial open settled: opened, or skipped for a viewer that had Tabs
  /** True while this controller is waiting on or running the initial home-tab open. */
  homeOpening = false
  /** Typed URL currently opening before the first Tab attaches (replaces "Opening the home page…"). */
  openingUrl: string | null = null
  private homeSuperseded = false
  private homeSupersedeWaiters = new Set<() => void>()
  private homeOpenBusyToken = 0
  private initialHomeTabId: string | null = null
  private pendingHomeReplacement: { url: string; waiters: Array<() => void> } | null = null
  private homeRetry = false // the initial open found nothing out about the browser's Tabs: the next read that does decides it
  /** This viewer listed Tabs before: an empty list on a new connection is a restarting kernel restoring them, not a fresh browser. */
  private tabsSeen = false
  /** The last state read was answered "stopped": the browser may hold Tabs it restores once started. */
  private browserStopped = false
  /** Why this machine cannot start its browser, until it does: the empty window says it, also where failures are only logged. */
  cannotStart: string | null = null
  /** Row 2647: a macOS key store window (SecurityAgent) is waiting on the machine's own screen; retried automatically until answered. */
  keychainWaiting: string | null = null
  private keychainRetryTimer: ReturnType<typeof setTimeout> | undefined
  private keychainPendingUrl: string | null = null
  machineName(): string | null {
    const raw = typeof this.deps.machineName === "function" ? this.deps.machineName() : this.deps.machineName
    return typeof raw === "string" && raw.trim() ? raw.trim() : null
  }
  private clearKeychainWaiting(clearPending = false): void {
    if (this.keychainRetryTimer !== undefined) { clearTimeout(this.keychainRetryTimer); this.keychainRetryTimer = undefined }
    this.keychainWaiting = null
    if (clearPending) this.keychainPendingUrl = null
  }
  private takeKeychainPendingUrl(): string | null {
    const url = this.keychainPendingUrl
    this.keychainPendingUrl = null
    return url
  }
  private openPendingKeychainUrl(): boolean {
    const pendingUrl = this.takeKeychainPendingUrl()
    if (!pendingUrl || this.disposed) return false
    void this.open(pendingUrl)
    return true
  }
  private scheduleKeychainRetry(): void {
    if (this.disposed || this.keychainRetryTimer !== undefined) return
    const binding = this.deps.bindingKey(), client = this.deps.client()
    this.keychainRetryTimer = setTimeout(() => {
      this.keychainRetryTimer = undefined
      if (this.disposed || !this.keychainWaiting || binding !== this.deps.bindingKey() || client !== this.deps.client()) return
      void (async () => {
        if (this.keychainPendingUrl || (!this.current && !this.tabs.length)) {
          const restored = await this.startRestoring(Boolean(this.keychainPendingUrl))
          if (this.disposed || binding !== this.deps.bindingKey() || client !== this.deps.client()) return
          if (restored === "empty" && !this.current && !this.tabs.length && !this.homeOpening && !this.homeSuperseded) {
            this.homeOpened = false
            await this.openHome()
          }
          return
        }
        await this.refreshWindowAccess(true)
        if (!this.disposed && !this.keychainWaiting && !this.current && !this.tabs.length && !this.homeSuperseded) {
          this.homeOpened = false
          await this.openHome()
        }
      })()
    }, 1500)
  }
  /** Tabs being closed: hidden from the strip while the neighbour takes over the view. */
  closing = new Set<string>()
  private revision = 0
  private painted = new Map<number, () => void>()
  private paintedRevisions = new Set<number>()
  /** Bumped by every Tab mutation: a state read that began before one is older than its answer. */
  private mutations = 0
  /** Bumped by every navigation: a v2 navigation keeps the attachment revision, so this fences its reply. */
  private navigations = 0
  private busyToken = 0
  private idle: Promise<void> = Promise.resolve()
  private accessPoll = false
  private accessPollPromise: Promise<void> | null = null
  private accessAgain = false
  private disposeWaiters = new Set<() => void>()
  private stateRevision = ""
  /** The state the last read applied; an unchanged wait answers with this content. */
  private lastState: Result | null = null
  // The icons of the listed Tabs by `favicon_hash` (protocol 1012).
  private icons = new Map<string, string>()
  private accessWait: AbortController | null = null
  /** State reads issued, and the last one a band input's reply superseded (PERF_AUDIT 4.2.2/4.2.6). */
  private accessIssued = 0
  /** Reads the browser's state until the returned stop is called, paced by pollDelayMs; a hidden page does not read. */
  watch(hidden: () => boolean): () => void {
    let stopped = false, timer: ReturnType<typeof setTimeout>
    const read = async () => {
      if (!hidden()) { this.sync(); await this.refreshWindowAccess(false, idleStateWaitMs) }
      if (!stopped) timer = setTimeout(() => { void read() }, this.pollDelayMs())
    }
    const onVisible = () => {
      if (globalThis.document?.visibilityState === "visible" && !stopped) {
        this.reconnectAfter = 0
        this.startRecovery()
      }
    }
    globalThis.document?.addEventListener?.("visibilitychange", onVisible)
    void read()
    return () => { stopped = true; clearTimeout(timer); this.clearWarmRetryTimer(); if (this.keychainRetryTimer !== undefined) { clearTimeout(this.keychainRetryTimer); this.keychainRetryTimer = undefined } this.accessWait?.abort(); this.detachTransport(); globalThis.document?.removeEventListener?.("visibilitychange", onVisible) }
  }
  /** Shared stylesheet/font cache across tabs and parked remounts for the active kernel binding. */
  readonly retention = new Mirror2Retention()
  /** Shared window resize acknowledgement for the active browser generation (avoids redundant resize RPCs on tab switches). */
  readonly resizeCache: BrowserResizeCache = { generation: 0 }
  private clearResizeCache(): void { this.resizeCache.generation = 0; this.resizeCache.last = undefined; this.resizeCache.done = undefined }
  private clearPageCaches(): void { this.clearWarmRetryTimer(); this.foregroundQuietUntil = 0; this.retention.clear(); this.clearResizeCache() }
  /** The number of the last state read whose Tabs this view applied. */
  private stateApplied = 0
  private windowFollowed = 0
  private protocol: number | undefined
  private binding = ""
  private client: UserAppKernelClient | null = null
  private listeners = new Set<() => void>()
  private eventClient: UserAppKernelClient | null = null
  private stopEvents: (() => void) | null = null
  private reconnectView: {binding: string; tabId: string; url: string; urls: string[]; since: number; start?: false; restarted?: true} | null = null
  // Background pages still restoring when the selection recovered: their native focus is not a user selection.
  private restoreFence: {urls: string[]; until: number} | null = null
  // Row 1374: a newly opened foreground Tab must not be yanked back to a pre-existing Tab by a stale active_tab_id read.
  private openFocusFence: { readonly tabId: string; readonly generation: number; readonly ignoredActiveIds: Set<string>; readonly until: number; readonly retryClaim: boolean; reclaimed: boolean } | null = null
  private rotationSeen: { view: BrowserView; at: number } | null = null
  private nativeSelection: object | null = null
  private activeTabId: string | null = null
  /** The Tab Chrome's strip names instead of the shown one, and since when it has named that same Tab. */
  private divergedSince: { tabId: string; at: number } | null = null
  private recovering: Promise<void> | null = null
  private reconnectAfter = 0
  get reconnecting(): boolean { return this.reconnectView !== null || this.rotationSeen?.view === this.current }
  /** Row 668: false while the controller is restarting or recovering after a cold kernel restart. */
  get displayReady(): boolean { return !this.restarting && this.reconnectView === null && !this.targetDisconnected }
  private readinessCache = new Map<string, DisplayReadiness>()
  /** Row 668: readiness gate scoped to one browser generation (and optional page attachment revision or
   * native window/tab scope), so a retired pre-restart viewer never wakes up to send a stale subscribe
   * before React unmounts it, even when a cold kernel restart reuses generation 1. */
  displayReadinessFor(generation: number, attachmentRevision?: number, windowScope?: { windowGeneration: number; tabId: string }): DisplayReadiness {
    const key = windowScope ? `w:${generation}:${windowScope.windowGeneration}:${windowScope.tabId}`
      : attachmentRevision === undefined ? String(generation) : `p:${generation}:${attachmentRevision}`
    let gate = this.readinessCache.get(key)
    if (gate) {
      this.readinessCache.delete(key)
      this.readinessCache.set(key, gate)
      return gate
    }
    const isReady = () => this.displayReady && this.generation === generation
      && (attachmentRevision === undefined || this.current?.attachmentRevision === attachmentRevision || this.recent.some(view => view.attachmentRevision === attachmentRevision))
      && (!windowScope || (this.chromeWindow?.window_generation === windowScope.windowGeneration && this.tabs.some(tab => tab.tab_id === windowScope.tabId)))
    if (this.readinessCache.size >= 32) {
      for (const [k, cached] of this.readinessCache) {
        if (!cached.value) { this.readinessCache.delete(k); if (this.readinessCache.size < 32) break }
      }
      if (this.readinessCache.size >= 32) this.readinessCache.delete(this.readinessCache.keys().next().value!)
    }
    gate = {
      get value(): boolean { return isReady() },
      subscribe: (listener: (ready: boolean) => void) => {
        let last = isReady()
        return this.subscribe(() => {
          const next = isReady()
          if (next !== last) { last = next; listener(next) }
        })
      },
    }
    this.readinessCache.set(key, gate)
    return gate
  }
  private detachTransport(): void {
    this.stopEvents?.()
    this.stopEvents = null
    this.eventClient = null
  }
  private upgradeReconnectForRestart(shown: NonNullable<typeof this.current>): void {
    if (this.reconnectView && this.reconnectView.start !== false) {
      this.reconnectView = { ...this.reconnectView, restarted: true }
    } else if (this.reconnectView?.start === false) {
      const { start: _noStart, ...rest } = this.reconnectView
      this.reconnectView = { ...rest, since: this.deps.now?.() ?? Date.now(), restarted: true }
    } else {
      this.reconnectView = { ...this.viewToRestore(shown), restarted: true }
    }
  }
  private followTransport(client: UserAppKernelClient | null): void {
    if (client === this.eventClient) return
    this.detachTransport()
    this.eventClient = client
    if (!client) return
    const lost = () => {
      if (!this.current) return
      this.clearResizeCache()
      this.reconnectView = this.viewToRestore(this.current)
      this.publish()
      this.startRecovery()
    }
    const reload = () => {
      if (!this.current) return
      this.clearResizeCache()
      this.targetDisconnected = false
      this.restarting = true
      this.stoppedNotice = false
      this.error = null
      this.recent = []
      this.upgradeReconnectForRestart(this.current)
      this.publish()
      this.startRecovery()
    }
    const stopControl = client.onControlTransportLost?.(lost)
    const stopReload = client.onKernelReload?.(reload)
    const stopKernel = client.onKernelEvent?.(event => {
      if ((event.event === "transport_closed" || event.event === "display_transport_lost") && this.current) {
        this.clearResizeCache()
        this.reconnectView = this.viewToRestore(this.current)
        this.publish()
        this.startRecovery()
      } else if ((event.event === "transport_resumed" || event.event === "transport_reconnect_completed") && this.reconnectView && !this.recovering) {
        this.reconnectAfter = 0
        this.startRecovery()
      }
    })
    this.stopEvents = () => { stopControl?.(); stopReload?.(); stopKernel?.() }
  }
  // an App still opening can take native focus. Preserve the
  // viewer selection until every previously owned page has rebound, then
  // use this state as the baseline for subsequent native focus changes.
  private viewToRestore(current: NonNullable<typeof this.current>, start?: false) {
    return {binding: this.deps.bindingKey(), tabId: current.tab.tab_id, url: current.tab.url, since: this.deps.now?.() ?? Date.now(),
      urls: this.tabs.filter(tab => this.writable(tab.tab_id)).map(tab => tab.url), ...(start === false ? {start} : {})}
  }
  // A watched Tab needs no write proof and keeps its identity; an owned Tab waits for the
  // owned pages (for a bounded grace: a page closed meanwhile never returns), then returns
  // by id (same-URL Tabs hold different drafts) or, for an App rebound to a new id, by URL.
  private writableUrls(): Set<string> {
    const urls = new Set<string>()
    for (const tab of this.tabs) if (this.writable(tab.tab_id)) urls.add(tab.url)
    return urls
  }
  private restoredTab(view: {tabId: string; url: string; urls: string[]; since: number}): Tab | undefined {
    const same = this.tabs.find(tab => tab.tab_id === view.tabId)
    if (same && !this.writable(same.tab_id)) return same
    if (!this.recoverySettled(view)) {
      const writable = this.writableUrls()
      if (!view.urls.every(url => writable.has(url))) return
    }
    return same && this.writable(same.tab_id) ? same : this.tabs.find(tab => tab.url === view.url && this.writable(tab.tab_id))
  }
  private recoverySettled(view: {since: number}): boolean { return (this.deps.now?.() ?? Date.now()) - view.since > recoveryGraceMs }
  private settleRecovery(view: {urls: string[]}): void {
    const now = this.deps.now?.() ?? Date.now()
    const writable = this.writableUrls()
    const missing = view.urls.filter(url => !writable.has(url))
    this.restoreFence = missing.length ? {urls: missing, until: now + restoreFenceMs} : null
    this.reconnectView = null
    this.restarting = false
    this.restartReason = null
    this.targetDisconnected = false
    this.stoppedNotice = false
  }
  private startRecovery(): void {
    const client = this.deps.client(), view = this.reconnectView
    if (!client || !view || view.start === false || this.recovering || Date.now() < this.reconnectAfter) return
    this.recovering = this.resumeView(client, view).finally(() => {
      this.recovering = null; this.reconnectAfter = Date.now() + 1000; this.publish()
    })
  }
  /** resume a user's open view after reconnect with explicit Start.
   * Observation remains read-only; a browser explicitly stopped without a transport loss stays stopped. */
  private failureMessage(error: unknown, fallback: string): string { return browserActionFailure(error, browserFailureReason(error), fallback) }
  private async resumeView(client: UserAppKernelClient, view: {binding: string; tabId: string; url: string; urls: string[]; since: number}): Promise<void> {
    if (view.binding !== this.deps.bindingKey() || client !== this.deps.client()) return
    this.homeOpened = true
    const now = () => this.deps.now?.() ?? Date.now()
    // Retried by itself with the next poll; a person is told only after the browser stayed away for good.
    const stillAway = () => {
      if (now() - view.since > recoveryGiveUpMs) {
        this.restarting = false
        this.restartReason = null
        this.error = "The browser isn't available right now. It reconnects by itself when it is."
      }
    }
    try {
      await this.guarded(client, view.binding).send({KernelBrowser:{command:{op:"start"}}})
      this.clearResizeCache()
      // The link answered: the reads that failed while it was down no longer hold the next one back (up to 30 s), and
      // a long poll sent before the cut, whose reply went with the old connection, gives way to a fresh read.
      this.readFailures = 0; this.nextReadAt = 0
      let soon = true
      // Only a read issued after Start sees the restarted browser: an earlier one in flight shows the old Tabs.
      const startedAfter = this.accessIssued
      const until = Date.now() + 30_000
      do {
        // A second transport-loss report (the display's, then the control lane's) replaces the view while this recovery
        // runs; nothing else restarts it before the next event, so this recovery restores the replacement.
        if (this.reconnectView !== view) { if (this.reconnectView === null || this.reconnectView.binding !== view.binding) return; view = this.reconnectView }
        if (view.binding !== this.deps.bindingKey() || client !== this.deps.client()) return
        await this.refreshWindowAccess(soon); soon = false
        if (this.reconnectView === null) return
        if (this.stateApplied <= startedAfter) { await new Promise(resolve => setTimeout(resolve, 250)); continue }
        const settled = this.recoverySettled(view)
        // The restarted browser may restore other Tabs than the one shown; a Tab of the new browser takes the view, none opens the home page.
        const tab = this.restoredTab(view) ?? (settled ? this.tabs.find(tab => this.writable(tab.tab_id)) ?? this.tabs[0] : undefined)
        if (tab) { this.error = null; this.selectTab(tab.tab_id); this.settleRecovery(view); this.publish(); return }
        if (settled && !this.tabs.length) { this.settleRecovery(view); this.error = null; this.publish(); await this.open(); return }
        await new Promise(resolve => setTimeout(resolve, 250))
      } while (Date.now() < until)
      stillAway()
    } catch (error) { if (view.binding === this.deps.bindingKey() && client === this.deps.client()) stillAway() }
  }
  /** `withoutBand`: the host draws its own tab row, so Chrome's native window (its strip and omnibox) is never offered or followed. */
  private viewFocused: boolean
  private activeDisplays = new Map<string, number>()
  private disposed = false
  private pendingHomeOpen: Promise<void> | null = null
  constructor(private readonly deps: { client(): UserAppKernelClient | null; bindingKey(): string; machineName?: string | (() => string | null | undefined); now?(): number; withoutBand?: true; roomId?: string; ownerScope?: "person"; focused?: boolean; coordinateHomeOpen?: (run: () => Promise<void>) => Promise<boolean> }) {
    this.viewFocused = deps.focused ?? true
  }
  get withoutBand(): boolean { return this.deps.withoutBand === true }
  private pruneStaleDisplays(generation: number): void {
    for (const [id, gen] of this.activeDisplays) {
      if (gen !== generation) this.activeDisplays.delete(id)
    }
  }
  private syncDisplayFocus(client: UserAppKernelClient, binding: string, subscription_id: string, generation: number, focused: boolean): void {
    void this.guarded(client, binding).send(
      { KernelBrowser: { command: { op: "display_focus", subscription_id, generation, focused } } },
      { timeoutMs: 4000, retryOnTimeout: false, expectedFailure: isRetiredBrowserLifecycleFailure },
    ).catch(error => {
      if (error instanceof BrowserKernelRequestError && isRetiredBrowserLifecycleFailure(error.message, error.code) && this.activeDisplays.get(subscription_id) === generation) {
        this.activeDisplays.delete(subscription_id)
      }
    })
  }
  /** Row 871: tells the kernel whether this Browser view currently has focus (used only when CPU-bound). */
  setFocused(focused: boolean): void {
    const next = Boolean(focused)
    if (this.viewFocused === next) return
    this.viewFocused = next
    const client = this.deps.client()
    if (!client || (client.localDaemonProtocolVersion ?? 0) < browserRoomOwnershipMinimumProtocol) return
    const binding = this.deps.bindingKey()
    for (const [subscription_id, generation] of [...this.activeDisplays]) {
      if (this.generation > 0 && generation !== this.generation) {
        this.activeDisplays.delete(subscription_id)
        continue
      }
      this.syncDisplayFocus(client, binding, subscription_id, generation, next)
    }
  }
  /** the view's own display subscription observed the kernel
   * restart its browser at the viewer's device scale (protocol 475); tab ids
   * survive a restart, so the view follows its tab into that generation. */
  follow(tabId: string, from: number, to: number): void {
    const current = this.current
    if (!current || current.tab.tab_id !== tabId || current.generation !== from || !(to > from)) return
    ++this.revision; this.rotationSeen = null; this.generation=to;this.pruneStaleDisplays(to);this.clearResizeCache()
    this.current = { ...current, generation: to, attachmentRevision: this.revision }; this.publish()
  }
  subscribe(listener: () => void): () => void { this.listeners.add(listener); return () => this.listeners.delete(listener) }
  /** Shown pages that still hold streams in the kernel, each closed at most once. */
  private pages = new Set<() => Promise<void>>()
  private historyAttempt = 0
  private historyPreviewers = new Map<string, { epoch(): number | undefined; preview(url: string, expectedEpoch?: number): boolean; cancel?(expectedEpoch?: number): boolean }>()
  readonly registerHistoryPreview = (tabId: string, preview: { epoch(): number | undefined; preview(url: string, expectedEpoch?: number): boolean; cancel?(expectedEpoch?: number): boolean }): (() => void) => {
    this.historyPreviewers.set(tabId, preview)
    return () => { if (this.historyPreviewers.get(tabId) === preview) this.historyPreviewers.delete(tabId) }
  }
  private releaseUnusedSubscription(view: BrowserView | null | undefined): void {
    const sub = view?.initialMirrorSubscription
    if (!view || !sub) return
    delete view.initialMirrorSubscription
    if (typeof sub.subscription_id === "string" && sub.subscription_id.length > 0 && Number.isSafeInteger(view.generation) && view.generation > 0) {
      void view.client.send({ KernelBrowser: { command: { op: "mirror_close", subscription_id: sub.subscription_id, generation: view.generation } } }, { timeoutMs: 8000, retryOnTimeout: false }).catch(() => {})
    }
  }
  /** A shown page registers here; the returned close releases its kernel streams and is also what closePages runs. */
  readonly trackPage = (page: { close(): Promise<void> }): (() => Promise<void>) => {
    let closing: Promise<void> | undefined
    const close = () => closing ??= page.close().catch(() => {}).finally(() => { this.pages.delete(close) })
    this.pages.add(close)
    return close
  }
  /** Marks the controller permanently disposed when its Browser view leaves the kernel; keeps BFCache stream teardown separate. */
  dispose(): void {
    if (this.disposed) return
    this.disposed = true
    this.clearKeychainWaiting(true)
    this.accessWait?.abort()
    this.clearHomeReplacement()
    this.initialHomeTabId = null
    for (const wake of [...this.homeSupersedeWaiters]) wake()
    this.homeSupersedeWaiters.clear()
    this.openingUrl = null
    for (const wake of this.disposeWaiters) wake()
    this.disposeWaiters.clear()
  }
  /** Releases the kernel streams of every shown page, so the view's link can go: the kernel stops them at once instead of after its idle wait. */
  async closePages(): Promise<void> {
    this.clearKeychainWaiting(true)
    this.accessWait?.abort()
    ++this.revision
    this.detachTransport()
    this.clearPageCaches()
    let timer: ReturnType<typeof setTimeout> | undefined
    const bound = new Promise<void>(resolve => { timer = setTimeout(resolve, pageCloseWaitMs) })
    try { await Promise.race([Promise.all([...this.pages].map(close => close())), bound]) } finally { clearTimeout(timer); this.activeDisplays.clear() }
  }
  /** Waits for an already-sent initial home-tab open RPC to settle before tearing down the transport, so a fast reopen sees the created tab instead of opening a second one. */
  async awaitInFlightHomeOpen(maxWaitMs = 10_000): Promise<void> {
    const pending = this.pendingHomeOpen
    if (!pending) return
    let timer: ReturnType<typeof setTimeout> | undefined
    const bound = new Promise<void>(resolve => {
      timer = setTimeout(resolve, maxWaitMs)
      ;(timer as { unref?: () => void }).unref?.()
    })
    try { await Promise.race([pending.catch(() => {}), bound]) } finally { clearTimeout(timer) }
  }
  /** A tab list that was showing tabs goes empty: say why in the console (the view itself stays quiet), so an empty strip is explainable afterwards. */
  private tabsCleared(reason: string): void {
    if (this.tabs.length) console.info("[browser-view] tab list cleared", { reason, tabs: this.tabs.length, generation: this.generation, stateRevision: this.stateRevision })
  }
  private publish(): void { for (const listener of this.listeners) listener() }
  sync(): void {
    if (this.reconnectView && this.reconnectView.binding !== this.deps.bindingKey()) this.reconnectView = null
    this.followTransport(this.deps.client())
    const protocol = this.deps.client()?.localDaemonProtocolVersion
    if (protocol !== this.protocol) { this.protocol = protocol; this.publish() }
    if (this.binding && (this.binding !== this.deps.bindingKey() || this.client !== this.deps.client())) {
      this.accessWait?.abort(); this.tabsCleared(this.binding !== this.deps.bindingKey() ? "machine binding changed" : "link replaced"); this.stateRevision = ""; this.lastState = null
      this.activeDisplays.clear()
      this.actingAgents.clear(); this.tabOrder = []; this.activeTabId = null; this.nativeSelection = null; this.restoreFence = null; this.openFocusFence = null
      this.releaseUnusedSubscription(this.current)
      this.clearPageCaches()
      this.clearHomeReplacement()
      this.clearKeychainWaiting(true)
      for (const wake of [...this.homeSupersedeWaiters]) wake()
      this.homeSupersedeWaiters.clear()
      ++this.revision; this.current = null; this.chromeWindow = null; this.tabs = []; this.dialogs = []; this.generation = 0; this.busy = false; this.homeOpenBusyToken = 0; this.initialHomeTabId = null; this.cannotStart = this.error = null; this.actionError = null; this.restarting = false; this.restartReason = null; this.stoppedNotice = false; this.targetDisconnected = false; this.binding = ""; this.stateLoaded = false; this.homeOpened = false; this.homeOpening = false; this.homeSuperseded = false; this.openingUrl = null; this.homeRetry = false; this.readFailures = 0; this.nextReadAt = 0; this.closing.clear(); this.publish()
    }
    this.startRecovery()
  }
  private filterScopedTabs<T extends { owner_room_id?: string | null }>(tabs: T[], protocol?: number): T[] {
    if ((protocol ?? 0) < browserRoomOwnershipMinimumProtocol) return tabs
    if (this.deps.roomId) return tabs.filter(tab => tab.owner_room_id === this.deps.roomId)
    if (this.deps.ownerScope === "person") return tabs.filter(tab => !tab.owner_room_id)
    return tabs
  }
  /** The kernel's own client (never the guarded view wrapper): what the open Browser holds through a kernel blip. */
  rawClient(): UserAppKernelClient | null { return this.deps.client() }
  /** The person shows a Tab (a card's Show tab): the only way, besides their own click, that the view changes to another Tab. */
  async showTab(tabId: string): Promise<void> {
    const tab = this.tabs.find(tab => tab.tab_id === tabId)
    if (!tab) return
    this.selectTab(tabId)
    await this.nativeShow(tab)
  }
  /** Rows 497/489: the person picked (`deliberate`) or points at a Tab of this Browser: Chrome's one window shows it, so its
   * canvas, video and PDF viewer reach this view as video (foreground-claim.ts). Never called for an agent's action. */
  claimTab(tabId: string, deliberate = false): void {
    // Passive mirror/pointer activity from an outgoing or retained surface must not reclaim foreground during open/close or for a non-current tab.
    if (!deliberate && (this.busy || this.current?.tab.tab_id !== tabId)) return
    if (!this.tabs.some(tab => tab.tab_id === tabId)) return
    if (!deliberate) this.noteForegroundInput()
    // A single-tab browser whose only tab is already active never needs a passive pointerdown show_tab refresh
    // that races ahead of the user's click on the same kernel link.
    if (!deliberate && this.activeTabId === tabId && this.tabs.length <= 1) return
    void claimForeground(this.bandClient(), tabId, this.generation, deliberate)
  }
  /** The Tab this Browser shows now, as claimTab. Ignored while an open/close is in flight so the outgoing tab cannot reclaim foreground. */
  claimShown(): void { if (this.current && !this.busy) this.claimTab(this.current.tab.tab_id) }
  /** Chrome itself shows the Tab, so its strip, its keys and the page all name the same one. A refusal is left to the next state read. */
  private async nativeShow(tab: Tab): Promise<void> {
    const client = this.bandClient()
    if (!client || (client.localDaemonProtocolVersion ?? 0) < browserShowTabMinimumProtocol) return
    try { await client.send({ KernelBrowser: { command: { op: "show_tab", tab_id: tab.tab_id, generation: this.generation } } }) } catch { /* the state read shows what Chrome shows */ }
    this.followSoon()
  }
  /** The agent working in a Tab: the last one that acted in it, else the one that opened it (creation attribution only). */
  agentIn(tabId: string): BrowserActor | undefined {
    const tab = this.tabs.find(tab => tab.tab_id === tabId)
    return this.actingAgents.get(tabId) ?? (tab?.opened_by?.kind === "agent" ? tab.opened_by : undefined)
  }
  /** Retained for Room callers that bind a card target; all tabs are already directly usable by the person. */
  setInteractionInput(_target: { tabId: string; generation: number; documentId: string } | null): void {}
  selectTab(tabId: string): void {
    this.sync()
    const tab = this.tabs.find(tab => tab.tab_id === tabId)
    const client = this.deps.client()
    if (!tab || !client || this.busy) return
    ++this.mutations; this.accessWait?.abort()
    const forceReattach = this.restarting || !!this.reconnectView?.restarted
    this.reconnectView = null; this.nativeSelection = null; this.openFocusFence = null; this.initialHomeTabId = null; this.restarting = false; this.restartReason = null; this.targetDisconnected = false; this.stoppedNotice = false
    if (!forceReattach && this.current?.tab.tab_id === tabId && this.current.generation === this.generation) this.current.tab = tab
    else {
      this.attach(tab, this.generation, this.guarded(client, this.binding), forceReattach)
    }
    this.publish()
  }
  private attach(tab: Tab, generation: number, client: UserAppKernelClient, force = false): void {
    if (!force && this.current?.tab.tab_id === tab.tab_id && this.current.generation === generation) {this.current.tab = tab; return}
    if (force) this.clearResizeCache()
    this.error = null; this.actionError = null
    const previous = this.current, retain = supportsBrowserMirror2(client.localDaemonProtocolVersion)
    this.releaseUnusedSubscription(previous)
    const deviceScaleFactor: 1 | 2 = retain ? browserDeviceScaleFactor() : 1
    const retained = retain ? this.retained : []
    const kept = retain && !force ? retained.find(view => view.tab.tab_id === tab.tab_id && view.generation === generation && view.deviceScaleFactor === deviceScaleFactor) : undefined
    this.recent = retain ? this.warm([...(previous && !force ? [previous] : []), ...retained].filter(view => view !== kept && view.tab.tab_id !== tab.tab_id), kept?.deviceScaleFactor ?? deviceScaleFactor) : []
    this.current = kept ? {...kept, tab} : {tab, generation, client, deviceScaleFactor, attachmentRevision: ++this.revision}
  }
  /** Row 924 (M6e): when the display's DPR changes (Retina <-> 1x), re-attach the shown Tab at the new scale
   * (double-buffered by attachmentRevision so the current picture stays until painted) and evict stale-DPR retained Tabs. */
  syncDeviceScaleFactor(next?: 1 | 2): boolean {
    this.sync()
    const current = this.current
    if (!current || !supportsBrowserMirror2(current.client.localDaemonProtocolVersion)) return false
    const scale: 1 | 2 = next ?? browserDeviceScaleFactor()
    const filtered = this.recent.filter(view => view.deviceScaleFactor === scale)
    if (current.deviceScaleFactor === scale) {
      if (filtered.length !== this.recent.length) { this.recent = filtered; this.publish() }
      return false
    }
    this.releaseUnusedSubscription(current)
    this.recent = filtered
    const { initialMirrorSubscription: _unused, ...rest } = current
    this.current = { ...rest, deviceScaleFactor: scale, attachmentRevision: ++this.revision }
    this.publish()
    return true
  }
  /** Every open tab is directly writable by the person (including agent-opened tabs). */
  private writable(tabId: string): boolean {
    return this.tabs.some(tab => tab.tab_id === tabId)
  }
  private band: { key: string; raw: UserAppKernelClient; client: UserAppKernelClient } | null = null
  /** (BROWSER-UX-14): one client per kernel binding and browser generation for the
   * native band: its subscription outlives Tab switches, and its input is admitted by the kernel
   * against the natively active Tab (not the shown view's control). */
  bandClient(): UserAppKernelClient | null {
    const client = this.deps.client()
    if (!client || !this.binding) return null
    const key = `${this.binding}:${this.generation}`
    if (this.band?.key !== key || this.band.raw !== client) this.band = { key, raw: client, client: this.guarded(client, this.binding, undefined, true) }
    return this.band.client
  }
  private guarded(client: UserAppKernelClient, binding: string, controls?: string, band = false): UserAppKernelClient {
    const check = () => {
      if ((client.localDaemonProtocolVersion ?? 0) < multidomainMinimumProtocol) throw new Error("Update the connected machine for Browser (protocol 443).")
      if (client !== this.deps.client() || binding !== this.deps.bindingKey()) throw new Error("Browser connection changed; reopen Browser.")
    }
    const guarded: UserAppKernelClient = {
      get localDaemonProtocolVersion() { return client.localDaemonProtocolVersion },
      get localDaemonCapabilities() { return client.localDaemonCapabilities },
      ...(client.registerBrowserDisplay ? {registerBrowserDisplay:async(id:string,generation:number,options?:{beforeSend?:()=>void;peerPublicKey?:string;requireResumeAfterDisconnect?:boolean;role?:"chrome"|"page"})=>{
        check();const release=await client.registerBrowserDisplay!(id,generation,{...options,beforeSend:check})
        try{check();return release}catch(error){await release();throw error}
      }} : {}),
      ...(client.prioritizeInteractiveDisplay ? {prioritizeInteractiveDisplay:()=>{check();return client.prioritizeInteractiveDisplay!()}} : {}),
      ...(client.isReceivingKernelResponse ? {isReceivingKernelResponse:()=>{try{check()}catch{return false}return client.isReceivingKernelResponse!()}} : {}),
      ...(client.onKernelEvent ? {onKernelEvent:(handler:Parameters<NonNullable<UserAppKernelClient["onKernelEvent"]>>[0])=>client.onKernelEvent!(event=>{try{check()}catch{return}handler(event)})} : {}),
      send: async <T>(request: unknown, options: NonNullable<Parameters<UserAppKernelClient["send"]>[1]> = {}): Promise<T> => {
        const command = (request as { KernelBrowser?: { command?: { op?: string } } })?.KernelBrowser?.command
        const op = command?.op
        const validate = () => {
          check()
          if (!band && op && ["input", "mirror_input", "display_input", "resize"].includes(op) && (this.reconnecting || this.current?.client !== guarded)) throw new Error("Reconnecting or retired tab; try again.")
          if (controls !== undefined && !this.writable(controls)) throw new Error("That tab is no longer open.")
        }
        validate()
        // The Room-scoped command exists only on a kernel that speaks it; an older kernel gets the plain command it understands.
        const speaksOwnership = (client.localDaemonProtocolVersion ?? 0) >= browserRoomOwnershipMinimumProtocol
        const roomId = kernelSpeaksRoomBrowserDownloads(client.localDaemonProtocolVersion) ? this.deps.roomId : undefined
        const decoratedCommand = command && speaksOwnership && op === "state_wait" && !roomId && this.deps.ownerScope === "person"
          ? { ...command, owner_scope: "person" }
          : command && speaksOwnership && op === "display_subscribe" && (command as { focused?: boolean }).focused === undefined
            ? { ...command, focused: this.viewFocused }
            : command
        const roomOps = speaksOwnership
          ? ["open", "navigate", "input", "mirror_input", "display_input", "state", "state_wait", "show_tab", "close", "display_subscribe", "display_focus", "display_park", "display_film", "display_suspend", "display_resume", "unsubscribe", "mirror_subscribe"]
          : ["open", "navigate", "input", "mirror_input", "display_input"]
        const scoped = roomId && op && roomOps.includes(op)
          ? { KernelBrowser: { command: { op: "room", session_id: roomId, command: decoratedCommand } } }
          : decoratedCommand !== command
            ? { KernelBrowser: { command: decoratedCommand } }
            : request
        const sentFocused = op === "display_subscribe" && speaksOwnership
          ? (decoratedCommand as { focused?: boolean }).focused
          : undefined
        if (op === "unsubscribe" || op === "display_suspend") {
          const subId = (command as { subscription_id?: string })?.subscription_id
          if (typeof subId === "string") this.activeDisplays.delete(subId)
        }
        let result: T
        try {
          result = await client.send<T>(scoped, { ...options, beforeSend: () => { validate(); options.beforeSend?.() }, retryOnTimeout: false })
        } catch (error) {
          if (op === "display_resume" && error instanceof BrowserKernelRequestError && isRetiredBrowserLifecycleFailure(error.message, error.code)) {
            const subId = (command as { subscription_id?: string })?.subscription_id
            if (typeof subId === "string") this.activeDisplays.delete(subId)
          }
          if (error instanceof BrowserKernelRequestError && (error.code === "target_disconnected" || error.code === "target_not_connected")
            && this.current && client === this.deps.client() && binding === this.deps.bindingKey()) {
            this.clearResizeCache()
            if (!this.targetDisconnected) { this.targetDisconnected = true; this.publish() }
          }
          throw error
        }
        check()
        if (op === "display_subscribe" || op === "display_resume") {
          if (op === "display_resume") {
            const oldSubId = (command as { subscription_id?: string })?.subscription_id
            if (typeof oldSubId === "string") this.activeDisplays.delete(oldSubId)
          }
          const res = (result as { KernelBrowser?: { result?: { subscription_id?: string; generation?: number } } })?.KernelBrowser?.result
          if (typeof res?.subscription_id === "string" && Number.isSafeInteger(res.generation) && (this.generation === 0 || res.generation! >= this.generation)) {
            this.activeDisplays.set(res.subscription_id, res.generation!)
            if (speaksOwnership && (op === "display_resume" || (sentFocused !== undefined && this.viewFocused !== sentFocused))) {
              this.syncDisplayFocus(client, binding, res.subscription_id, res.generation!, this.viewFocused)
            }
          }
        }
        // an explicit band gesture can select the same native id
        // whose restoration focus was suppressed. The next state read follows it.
        if (band && (request as {KernelBrowser?: {command?: {op?: string}}})?.KernelBrowser?.command?.op === "display_input") this.nativeSelection = {}
        return result
      },
    }
    return guarded
  }
  /** All viewers and browser tools answer the same kernel-owned dialog. */
  async answerDialog(dialog: KernelBrowserDialog, action: "accept" | "dismiss", promptText?: string): Promise<void> {
    const client = this.deps.client(), binding = this.deps.bindingKey()
    if (!client || (client.localDaemonProtocolVersion ?? 0) < browserDialogMinimumProtocol) throw new Error("Update the connected machine for browser dialogs (protocol 630).")
    this.sync()
    if (!this.dialogs.some(current => current.dialog_id === dialog.dialog_id && current.tab_id === dialog.tab_id && current.document_id === dialog.document_id && current.generation === dialog.generation)) throw new Error("This browser dialog changed or is no longer waiting. Refresh Browser.")
    await this.guarded(client, binding).send({ KernelBrowser: { command: {
      op: "dialog", tab_id: dialog.tab_id, generation: dialog.generation, document_id: dialog.document_id, dialog_id: dialog.dialog_id, action,
      ...(promptText === undefined ? {} : { prompt_text: promptText }),
    } } })
    await this.refreshWindowAccess(true)
  }
  /** Background reads park on the kernel revision. A user action interrupts that wait and reads now;
   * Tab, dialog and native-window events wake the same kernel-owned state signal for every viewer. */
  async refreshWindowAccess(soon = false, waitMs = 0): Promise<void> {
    this.sync()
    const client = this.deps.client(), binding = this.deps.bindingKey()
    if (this.accessPoll && soon) { this.accessAgain = true; this.accessWait?.abort() }
    if (!client || this.busy || this.accessPoll || (client.localDaemonProtocolVersion ?? 0) < multidomainMinimumProtocol) return
    if (this.readFailures >= readFailuresBeforeFailed && (this.deps.now?.() ?? Date.now()) < this.nextReadAt) return
    this.binding = binding; this.client = client
    const revision = this.revision, mutations = this.mutations, nativeSelection = this.nativeSelection
    this.accessPoll = true
    let finishPoll!: () => void
    const pollDone = new Promise<void>(resolve => { finishPoll = resolve })
    this.accessPollPromise = pollDone
    const issued = ++this.accessIssued
    // Every read parks when it can: only a state wait leaves out the icons this view holds.
    const parked = (client.localDaemonProtocolVersion ?? 0) >= browserStateWaitMinimumProtocol
    const waiting = waitMs > 0 && parked ? new AbortController() : null
    this.accessWait = waiting
    const sentAfter = waiting ? this.stateRevision : ""
    try {
      const response = await this.guarded(client, binding).send<{ KernelBrowser?: { result?: Result } }>({ KernelBrowser: { command: parked ? { op: "state_wait", after: sentAfter, wait_ms: waiting ? waitMs : 0, known_favicons: [...this.icons.keys()].slice(0, 128) } : { op: "state" } } }, {timeoutMs:8000+(waiting?waitMs:0),retryOnTimeout:false,...(waiting ? {signal:waiting.signal} : {})})
      if (waiting?.signal.aborted) return
      const reply = response.KernelBrowser?.result
      // Protocol 1055: a wait that ended without a change names only its revision; the last state stands. The kernel
      // answers unchanged only for the content this view sent as `after`; the revision it names can still differ in its
      // wake count (row 655: a card following an element inside a frame wakes parked reads), which is the one to wait after.
      const result = reply?.unchanged && sentAfter === this.stateRevision && this.lastState ? { ...structuredClone(this.lastState), revision: reply.revision } : reply
      const current=this.current
      // A rotation may precede its display-follow or transport-loss event.
      // Retain an inert frame for that event, including while Apps rebind.
      // State alone never starts a browser; unexplained rotations still close.
      const now = this.deps.now?.() ?? Date.now()
      if (!this.reconnectView && current && this.current === current && result && Number.isSafeInteger(result.generation) && result.generation !== current.generation
        && Array.isArray(result.tabs) && !result.tabs.some(tab => tab.tab_id === current.tab.tab_id)
        && (this.rotationSeen?.view !== current || now - this.rotationSeen.at < 5000)) {
        if (this.rotationSeen?.view !== current) this.rotationSeen = { view: current, at: now }
        this.publish()
        return
      }
      if (revision !== this.revision || mutations !== this.mutations) return
      if (!result || !Number.isSafeInteger(result.generation) || !Array.isArray(result.tabs)) throw new Error("Browser state unavailable.")
      this.stateRevision = result.revision ?? ""
      this.lastState = structuredClone(result)
      // Keep the last frame until the selected page exists again; never flash another Tab.
      if (this.reconnectView && !this.recoverySettled(this.reconnectView) && !result.tabs.some(tab => tab.url === this.reconnectView!.url)) {
        this.publish(); return
      }
      const changedGeneration = this.generation !== result.generation
      if (changedGeneration) {this.clearResizeCache();this.pruneStaleDisplays(result.generation);this.activeTabId=null;this.openFocusFence=null;this.actingAgents.clear()}
      this.generation = result.generation
      const scopedTabs = this.filterScopedTabs(result.tabs, client.localDaemonProtocolVersion)
      const listed = this.tabs
      if (!scopedTabs.length) this.tabsCleared("machine reported no tabs")
      this.icons = tabIcons(scopedTabs, this.icons); this.tabs = this.orderedTabs(headerTabs(scopedTabs, client.localDaemonProtocolVersion, this.icons)); if (this.tabs.length) this.tabsSeen = true
      this.dialogs = (client.localDaemonProtocolVersion ?? 0) >= browserDialogMinimumProtocol ? result.dialogs ?? [] : []
      if (!this.reconnectView) { this.restarting = false; this.restartReason = null }
      this.targetDisconnected = false
      this.stateLoaded = true; this.browserStopped = false; this.stateApplied = issued; this.readFailures = 0; this.nextReadAt = 0
      if (this.stoppedNotice) { this.stoppedNotice = false; this.error = null }
      if (this.cannotStart) this.cannotStart = this.error = null // it runs now, whoever started it
      if (this.keychainWaiting) { this.clearKeychainWaiting(); this.error = null }
      const selected = this.tabs.find(tab => tab.tab_id === this.current?.tab.tab_id)
      const retired = !!this.current && (changedGeneration || !selected)
      // A popup closing hands the view back to the page that opened it, not to whatever Tab the browser makes active.
      const closedOpener = retired && !changedGeneration ? this.current?.tab.opener_tab_id : undefined
      // keep the inert old frame while the new generation's
      // owner-scoped App bindings are incomplete. Replacement is atomic below.
      if (retired && !this.reconnectView) {
        // A Tab closed elsewhere hands the view to the first remaining Tab, like a browser window;
        // closing the last one leaves the empty new-tab state (no error: nothing stopped).
        this.releaseUnusedSubscription(this.current)
        ++this.revision; this.current = null; this.error = changedGeneration && !selected ? "Browser stopped or changed; open a new tab." : null
        // crash recovery and rescale retain stable Tab identities.
        // Rebind the view to the new generation; the old client stays retired.
        if (changedGeneration && selected) {
          this.attach(selected, result.generation, this.guarded(client, binding))
        }
      } else if (this.current && selected) {
        if (selected.document_id && selected.document_id !== this.current.tab.document_id && !supportsBrowserMirror2(client.localDaemonProtocolVersion)) this.current.attachmentRevision = ++this.revision
        this.current.tab = selected
        if (this.initialHomeTabId === selected.tab_id && this.homeTabSettled(this.current)) {
          this.initialHomeTabId = null
        }
      }
      const actingTabId = result.agent_activity?.actor.kind === "agent" ? result.agent_activity.tab_id : null
      if (result.agent_activity?.actor.kind === "agent") this.actingAgents.set(result.agent_activity.tab_id, result.agent_activity.actor)
      for (const id of [...this.actingAgents.keys()]) if (!this.tabs.some(tab => tab.tab_id === id)) this.actingAgents.delete(id)
      // (BROWSER-UX-14): a Tab the person selects or opens in Chrome's own
      // strip is shown; only a CHANGE of the native selection moves the view.
      // A band input's reply since this read was issued is newer: the read does not take it back.
      const native = this.deps.withoutBand ? null : issued <= this.windowFollowed ? this.chromeWindow : result.chrome_window && Number.isSafeInteger(result.chrome_window.window_generation) ? result.chrome_window : null
      const portableHeader = (client.localDaemonProtocolVersion ?? 0) >= browserHeaderMinimumProtocol
      const shownTab = this.current?.tab.tab_id
      const personScoped = this.deps.ownerScope === "person"
      const popup = portableHeader && result.active_tab_id && !listed.some(tab => tab.tab_id === result.active_tab_id)
        && shownTab && this.tabs.find(tab => tab.tab_id === result.active_tab_id)?.opener_tab_id === shownTab ? result.active_tab_id : null
      const personActive = personScoped && portableHeader && result.active_tab_id
        && this.tabs.some(tab => tab.tab_id === result.active_tab_id && !tab.owner_room_id)
        ? result.active_tab_id : null
      const active = this.deps.withoutBand && this.current ? popup ?? personActive ?? this.current.tab.tab_id : native ? native.active_tab_id : portableHeader ? result.active_tab_id : null
      const previousActive = this.activeTabId
      let switched = active && (nativeSelection || active !== previousActive) ? this.tabs.find(tab => tab.tab_id === active) : undefined
      this.activeTabId = active ?? null
      const suppressAgent = !(personScoped && switched && !switched.owner_room_id)
      if (switched && !nativeSelection && suppressAgent && (switched.tab_id === actingTabId || (switched.opened_by?.kind === "agent" && !listed.some(tab => tab.tab_id === switched!.tab_id)))) switched = undefined
      const fence = this.restoreFence
      if (fence && (this.deps.now?.() ?? Date.now()) >= fence.until) this.restoreFence = null
      else if (!nativeSelection && fence && switched && fence.urls.includes(switched.url)) { fence.urls = fence.urls.filter(url => url !== switched!.url); switched = undefined }
      // The fence covers the poll in which a page returns; a later native selection of it is deliberate.
      if (fence) fence.urls = fence.urls.filter(url => !this.tabs.some(tab => tab.url === url && this.writable(tab.tab_id)))
      const openFence = this.openFocusFence
      if (openFence) {
        if (nativeSelection || now >= openFence.until || this.current?.tab.tab_id !== openFence.tabId || this.generation !== openFence.generation) {
          this.openFocusFence = null
        } else if (result.active_tab_id !== openFence.tabId) {
          // Keep the fence armed through the post-open display_subscribe/resize settle window even after an initial
          // active_tab_id confirmation, so a transient kernel window move cannot snap focus back to a pre-existing tab.
          if (switched && openFence.ignoredActiveIds.has(switched.tab_id)) switched = undefined
          if (openFence.retryClaim && !openFence.reclaimed && active && openFence.ignoredActiveIds.has(active)) {
            openFence.reclaimed = true
            void claimForeground(this.bandClient(), openFence.tabId, openFence.generation, true)
          }
        }
      }
      // Chrome's strip is what the person sees: a change held back above (an agent's) is shown once it has lasted, so the strip and the page never stay apart.
      const shownId = this.current?.tab.tab_id
      if (native && active && shownId && active !== shownId && !this.reconnectView) {
        if (this.divergedSince?.tabId !== active) this.divergedSince = { tabId: active, at: now }
        if (!switched && now - this.divergedSince.at >= DIVERGENCE_MS) switched = this.tabs.find(tab => tab.tab_id === active)
      } else this.divergedSince = null
      this.chromeWindow = native
      if (native && this.nativeSelection === nativeSelection) this.nativeSelection = null
      this.lockdownUnavailable = result.browser_lockdown === "unavailable"
      const backToOpener = closedOpener ? this.tabs.find(tab => tab.tab_id === closedOpener) : undefined
      if (backToOpener && !this.reconnectView) switched = backToOpener
      if (switched && !this.reconnectView && switched.tab_id !== this.current?.tab.tab_id) { this.openFocusFence = null; this.attach(switched, result.generation, this.guarded(client, binding)) }
      if (!this.reconnectView && !this.current && !(retired && changedGeneration) && this.tabs.length) {
        const matchedActive = personActive ? this.tabs.find(tab => tab.tab_id === personActive) : undefined
        const tab = matchedActive ?? this.tabs[0]!
        this.attach(tab, result.generation, this.guarded(client, binding))
        if (!matchedActive && this.viewFocused && result.active_tab_id !== undefined && result.active_tab_id !== tab.tab_id) {
          this.claimTab(tab.tab_id, true)
        }
      }
      if (this.reconnectView) {
        const tab = this.restoredTab(this.reconnectView)
        if (tab) { this.error = null; this.attach(tab, result.generation, this.guarded(client, binding), this.restarting || !!this.reconnectView.restarted); this.settleRecovery(this.reconnectView) }
      }
      this.publish()
      this.warmUnvisitedBackgroundTabs()
      this.settleHomeRetry()
      if (!this.keychainWaiting && this.keychainPendingUrl && !this.disposed && !this.busy) {
        this.openPendingKeychainUrl()
      }
    } catch (error) {
      // Closing the panel or a user action cancelled this wait; the kernel did not fail to answer.
      if (waiting?.signal.aborted) return
      const refused = error instanceof BrowserKernelRequestError && error.code === "local_transport_error"
        // Only the host's fixed "stopped" refusals, with or without their "MP-11: " tracker prefix. A browser the kernel lost
        // and is bringing back ("MP-08: the browser was lost …") is also browser_unavailable, but it is restarting, not stopped.
        && /\b(?:MP-11: browser_unavailable|browser_unavailable: (?:MP-11: )?(?:user browser (?:controller )?is stopped or unavailable|the browser was stopped on request|explicitly start\/open the browser))\b/.test(error.message)
      if (revision === this.revision && mutations === this.mutations) {
        const reason = browserFailureReason(error)
        const keychain = browserMacosKeychainNotice(reason, this.machineName())
        if (keychain) {
          this.stateLoaded = true
          this.readFailures = 0
          this.nextReadAt = 0
          this.cannotStart = null
          this.restarting = false
          this.restartReason = null
          this.stoppedNotice = false
          this.error = null
          this.keychainWaiting = keychain
          this.publish()
          this.scheduleKeychainRetry()
          return
        }
        this.readFailures++
        if (this.current && browserBeingRestarted(reason)) {
          const nextReason = browserExitPhrase(reason) ? reason : this.restartReason
          if (!this.restarting || nextReason !== this.restartReason) { this.restarting = true; this.restartReason = nextReason; this.publish() }
        }
        // A stopped browser is an answer; only reads that got none wait for the back-off.
        if (!refused) this.nextReadAt = (this.deps.now?.() ?? Date.now()) + this.pollDelayMs()
        // Row 2089: another screen, or this one opened again, reads why the browser cannot start. It counts as stopped: Try again starts it.
        const why = this.current || this.reconnectView ? null : browserCannotStart(reason)
        if (why) { this.stateLoaded = this.browserStopped = true; this.restarting = false; this.restartReason = null; this.cannotStart = this.error = why; this.publish() }
        else if (this.failed && !this.current) { this.error = this.failureMessage(error, "The browser didn't open. Try again."); this.publish() }
        // A shown page whose state reads keep failing (a popup or a navigation left the browser unable to answer) is never a silent watch-only view.
        else if (this.current && !this.restarting && !this.reconnectView && this.readFailures >= readFailuresBeforeFailed && !this.error) { this.error = this.failureMessage(error, "The page view stopped. Choose Try again to reload it."); this.stoppedNotice = true; this.publish() }
      }
      if (refused && revision === this.revision && mutations === this.mutations) {
        this.clearResizeCache()
        // Row 2311: the kernel says whether the browser was stopped on request. One that ended by itself or with its kernel
        // comes back: the last picture stays, the restarting notice is shown, and Start restores its Tabs. One stopped on
        // request stays stopped and the view retires.
        const stoppedOnRequest = /\bthe browser was stopped on request\b/.test(error.message)
        const shown = this.current
        if (stoppedOnRequest) this.reconnectView = null
        else if (shown && (!this.reconnectView || this.reconnectView.start === false)) { this.targetDisconnected = false; this.recent = []; this.upgradeReconnectForRestart(shown) }
        if (this.reconnectView && this.reconnectView.start !== false) {
          if ((this.deps.now?.() ?? Date.now()) - this.reconnectView.since <= recoveryGiveUpMs) {
            this.restarting = true; this.stoppedNotice = false; this.error = null; this.publish()
          }
          this.startRecovery(); return
        }
        this.targetDisconnected = false; this.reconnectView = null; this.restarting = false; this.restartReason = null
        this.releaseUnusedSubscription(this.current)
        this.tabsCleared("state refused: browser stopped or unavailable");++this.revision;this.current=null;this.chromeWindow=null;this.tabs=[];this.tabOrder=[];this.stateLoaded=true;this.browserStopped=true;this.publish();this.settleHomeRetry()
      }
    }
    finally {
      this.accessWait = null
      this.accessPoll = false
      if (this.accessPollPromise === pollDone) this.accessPollPromise = null
      finishPoll()
      if (this.accessAgain) { this.accessAgain = false; void this.refreshWindowAccess() }
    }
  }
  /** PERF_AUDIT 4.2.2/4.2.6 (protocol 540): a band input's reply names the window it left (the Tab the
   * strip shows, the omnibox list a key opened): it is shown now, not at the next state read. Another
   * window epoch, or a Tab this view does not list yet, is left to a state read now. */
  followWindow(native: ChromeWindow): void {
    const client = this.client, tab = this.tabs.find(tab => tab.tab_id === native.active_tab_id)
    if (!client || native.window_generation !== this.chromeWindow?.window_generation || !tab) { void this.refreshWindowAccess(true); return }
    this.windowFollowed = this.accessIssued
    const switched = native.active_tab_id !== this.chromeWindow.active_tab_id && tab.tab_id !== this.current?.tab.tab_id
    this.chromeWindow = native; this.activeTabId = native.active_tab_id
    if (switched) { this.attach(tab, this.generation, this.guarded(client, this.binding)) }
    this.publish()
  }
  /** A Chrome UI click or drag can open, close or switch a Tab a moment after its reply (Chrome creates a new
   * Tab ~150 ms later): the window is read again soon instead of at the next tick, and a read issued before the
   * reply no longer decides the window (`windowFollowed`). */
  followSoon(delaysMs: readonly number[] = [120, 280]): void {
    for (const delay of delaysMs) setTimeout(() => { void this.refreshWindowAccess(true) }, delay)
  }
  /** Show a specific Tab opened in the kernel browser (for example from a Room card). */
  async show(tabId: string, generation: number): Promise<void> {
    // The kernel just confirmed the open: that is an explicit retry, not a read to hold back for the back-off.
    this.readFailures = 0; this.nextReadAt = 0
    for (let attempt = 0; attempt < 20; attempt++) {
      await this.refreshWindowAccess()
      if (this.generation === generation && this.tabs.some(tab => tab.tab_id === tabId)) {
        this.selectTab(tabId)
        return
      }
      if (this.generation > generation) break
      await new Promise(resolve => setTimeout(resolve, 100))
    }
    this.error = "That tab is no longer open in the browser."; this.publish()
  }
  /** The surface of view `revision` presented its first frame (see `waitPainted`). */
  presented(revision: number | undefined): void {
    if (revision === undefined) return
    this.paintedRevisions.add(revision)
    if (this.paintedRevisions.size > 128) this.paintedRevisions.delete(this.paintedRevisions.values().next().value!)
    if (this.current && this.current.attachmentRevision === revision && this.initialHomeTabId === this.current.tab.tab_id && this.homeTabSettled(this.current)) {
      this.initialHomeTabId = null
    }
    this.painted.get(revision)?.(); this.painted.delete(revision)
    this.warmUnvisitedBackgroundTabs()
  }
  private waitPainted(revision: number | undefined, timeoutMs: number): Promise<void> {
    if (revision === undefined || this.paintedRevisions.has(revision)) return Promise.resolve()
    return new Promise(resolve => { const timer = setTimeout(() => { this.painted.delete(revision); resolve() }, timeoutMs); this.painted.set(revision, () => { clearTimeout(timer); resolve() }) })
  }
  /** a new Tab opens on the home page by default, never on the current page. */
  /** A fresh, empty browser shows the home page once, like a new browser window. */
  /** The person asked again after the browser failed to open. */
  async retry(): Promise<void> {
    this.clearHomeReplacement()
    this.clearKeychainWaiting(true)
    this.initialHomeTabId = null
    this.readFailures = 0; this.nextReadAt = 0; this.cannotStart = this.error = null; this.homeOpened = false; this.homeSuperseded = false; this.openingUrl = null; this.homeRetry = false; this.publish()
    await this.refreshWindowAccess()
    await this.openHome()
  }
  private homeTabSettled(view: BrowserView): boolean {
    if (this.stillLoading) return false
    if (view.attachmentRevision === undefined || !this.paintedRevisions.has(view.attachmentRevision)) return false
    const title = view.tab.title.trim()
    return view.tab.url !== "about:blank" && title.length > 0 && title !== "about:blank" && title !== view.tab.url
  }
  /** Row 3037: true while the sole open tab is the initial cold home tab and its page has not finished loading yet. */
  isReplacingLoadingHomeTab(): boolean {
    const view = this.current
    if (!view || !this.initialHomeTabId || view.tab.tab_id !== this.initialHomeTabId) return false
    if (this.tabs.length !== 1) return false
    return !this.homeTabSettled(view)
  }
  private async closeSupersededHomeTab(client: UserAppKernelClient, binding: string, tabId: string, generation: number): Promise<void> {
    let timer: ReturnType<typeof setTimeout> | undefined
    const bound = new Promise<void>(resolve => {
      timer = setTimeout(resolve, pageCloseWaitMs)
      ;(timer as { unref?: () => void }).unref?.()
    })
    try {
      if (generation > 0) {
        await Promise.race([
          this.guarded(client, binding).send({ KernelBrowser: { command: { op: "close", tab_id: tabId, generation } } }, { timeoutMs: 8000, retryOnTimeout: false }).catch(() => {}),
          bound,
        ])
      }
    } finally {
      clearTimeout(timer)
      this.closing.delete(tabId)
      if (!this.disposed && binding === this.deps.bindingKey() && client === this.deps.client()) {
        this.tabs = this.tabs.filter(tab => tab.tab_id !== tabId)
        this.recent = this.recent.filter(view => view.tab.tab_id !== tabId)
        this.stateRevision = ""
        this.lastState = null
        this.publish()
      }
    }
  }
  private validBrowserUrl(url: string): boolean {
    try {
      const parsed = new URL(url)
      return (parsed.href === "about:blank" || ["https:", "http:"].includes(parsed.protocol)) && !parsed.username && !parsed.password
    } catch {
      return false
    }
  }
  private clearHomeReplacement(): void {
    const pending = this.pendingHomeReplacement
    if (!pending) return
    this.pendingHomeReplacement = null
    for (const done of pending.waiters) done()
  }
  private supersedeHomeOpen(url: string): void {
    this.homeSuperseded = true
    this.homeOpened = true
    this.homeOpening = false
    this.homeRetry = false
    if (!this.current) this.openingUrl = url
    for (const wake of [...this.homeSupersedeWaiters]) wake()
    this.homeSupersedeWaiters.clear()
  }
  /** Waits out any parked or in-flight state read, then ensures a fresh non-parked read completes after this call began. */
  private async readFreshStateAfterWait(): Promise<void> {
    const before = this.accessIssued
    for (let attempt = 0; attempt < 3 && !this.disposed; attempt++) {
      if (this.accessPoll) {
        this.accessAgain = false
        this.accessWait?.abort()
        await this.accessPollPromise
        continue
      }
      if (this.accessIssued > before && this.stateApplied >= this.accessIssued) return
      await this.refreshWindowAccess(true)
      if (this.accessIssued > before) return
    }
  }
  async openHome(): Promise<void> {
    if (this.disposed || this.recovering || this.reconnectView || this.keychainWaiting || this.homeOpened || this.homeOpening || this.homeSuperseded || !this.stateLoaded || this.current || this.tabs.length || this.busy) return
    if (this.tabsSeen) { this.homeOpened = true; this.publish(); return }
    this.homeOpening = true
    let settle = true
    this.publish()
    try {
      const openHomeTab = async () => {
        if (this.disposed || this.homeSuperseded) return
        const pending = this.open()
        this.pendingHomeOpen = pending
        try { await pending } finally { if (this.pendingHomeOpen === pending) this.pendingHomeOpen = null }
      }
      const runHome = async () => {
        if (this.disposed || this.homeSuperseded) return
        // A stopped browser reads as empty, but starting it restores the Tabs it had: the home page opens only once the
        // started browser is confirmed empty. When that could not be read, the next trigger tries again.
        if (this.browserStopped) {
          const restored = await this.startRestoring()
          if (this.disposed || this.homeSuperseded) return
          if (restored === "empty") { await openHomeTab(); return }
          if (restored === "failed") return
          if (restored === "unsettled" && this.binding === this.deps.bindingKey()) { settle = false; this.homeRetry = true }
          return
        }
        await openHomeTab()
      }
      if (this.deps.coordinateHomeOpen) {
        for (let attempt = 0; attempt < 2; attempt++) {
          const waited = await this.deps.coordinateHomeOpen(runHome)
          if (!waited || this.disposed || this.homeSuperseded) return
          await this.readFreshStateAfterWait()
          if (this.disposed || this.homeSuperseded || this.tabs.length || this.current || this.tabsSeen) return
        }
        return
      }
      await runHome()
    } finally {
      this.homeOpening = false
      if (settle || this.homeSuperseded) this.homeOpened = true
      this.publish()
    }
  }
  /** A read after an unsettled initial open: Tabs mean the browser restored its own; none opens the home page now. */
  private settleHomeRetry(): void {
    if (!this.homeRetry) return
    this.homeRetry = false
    if (this.error) { this.error = null; this.publish() } // the machine is back
    if (this.tabs.length) this.homeOpened = true
    else void this.openHome()
  }
  /** Starts the stopped browser and reads its Tabs. "unsettled": the machine was away, the reads after Start did not settle
   * or the view moved to another kernel meanwhile. "failed": Start itself was refused, so the reason is shown at once. */
  private async startRestoring(allowWhenHomeSuperseded = false): Promise<"restored" | "empty" | "unsettled" | "failed"> {
    const client = this.deps.client(), binding = this.deps.bindingKey()
    const current = () => !this.disposed && (allowWhenHomeSuperseded || !this.homeSuperseded) && binding === this.deps.bindingKey() && client === this.deps.client()
    if (!client || this.disposed || (!allowWhenHomeSuperseded && this.homeSuperseded)) return "unsettled"
    try { await this.guarded(client, binding).send({ KernelBrowser: { command: { op: "start" } } }) }
    catch (error) {
      if (!current()) return "unsettled"
      const reason = browserFailureReason(error)
      const keychain = browserMacosKeychainNotice(reason, this.machineName())
      if (keychain) {
        this.cannotStart = null
        this.restarting = false
        this.restartReason = null
        this.error = null
        this.keychainWaiting = keychain
        this.publish()
        this.scheduleKeychainRetry()
        return "unsettled"
      }
      // Row 2089: a machine that cannot start its browser says why, until it does.
      this.clearKeychainWaiting(true)
      this.cannotStart = browserCannotStart(reason)
      if (this.cannotStart) { this.restarting = false; this.restartReason = null }
      this.error = this.cannotStart ?? this.failureMessage(error, "The browser could not start on this machine.")
      this.publish()
      // A machine that is only away says so meanwhile; the next read it answers opens the browser.
      return !this.cannotStart && isTypingLinkFailure(error) ? "unsettled" : "failed"
    }
    if (current() && this.cannotStart) this.cannotStart = this.error = null
    if (current() && this.keychainWaiting) { this.clearKeychainWaiting(); this.error = null; this.publish() }
    const startedAfter = this.accessIssued
    for (let wait = 0; wait < 20 && this.stateApplied <= startedAfter; wait++) {
      if (!current()) return "unsettled"
      await this.refreshWindowAccess()
      if (this.stateApplied <= startedAfter) {
        if (!current()) return "unsettled"
        await new Promise<void>(resolve => {
          const done = () => { clearTimeout(timer); this.disposeWaiters.delete(done); this.homeSupersedeWaiters.delete(done); resolve() }
          const timer = setTimeout(done, 250)
          this.disposeWaiters.add(done)
          this.homeSupersedeWaiters.add(done)
        })
      }
    }
    if (!current() || this.stateApplied <= startedAfter) return "unsettled"
    if (this.keychainPendingUrl && !this.busy && this.openPendingKeychainUrl()) return "restored"
    return this.tabs.length > 0 ? "restored" : "empty"
  }
  async vaultLogins(): Promise<readonly { id: string; label: string }[]> {
    const view = this.current
    if (!view) throw new Error("Open a tab and focus the field to fill.")
    if ((view.client.localDaemonProtocolVersion ?? 0) < 941) throw new Error("Update the connected machine to fill from the Vault.")
    const status = await view.client.send<{CredentialVaultStatus:{status:{unlocked:boolean}}}>({GetCredentialVaultStatus:null})
    if (!status.CredentialVaultStatus.status.unlocked) throw new Error("Unlock the Vault, then fill the field again.")
    const result = await view.client.send<{CredentialsListed:{credentials:{id:string;description?:string|null;allowed_uses:string[];injection:{kind:string};source:{type:string}}[]}}>({ListCredentials:null})
    if (this.current !== view) throw new Error("The tab changed. Choose the field again.")
    return result.CredentialsListed.credentials.filter(c => c.source.type === "vault" && c.allowed_uses.includes("browser") && c.injection.kind === "browser")
      .map(c => ({id:c.id,label:c.description || c.id}))
  }
  async pasteVaultLogin(credentialId: string): Promise<void> {
    const view = this.current
    if (!view) throw new Error("Open a tab and focus the field to fill.")
    await view.client.send({KernelBrowser:{command:{op:"paste_secret",credential_id:credentialId,tab_id:view.tab.tab_id,generation:view.generation}}})
  }
  async open(url: string = browserHomeUrl): Promise<void> {
    await this.run("open", url, undefined, false, url === browserHomeUrl)
  }
  /** Row 1374: opens a requested web URL in a new foreground tab, waiting out any in-flight action and suppressing the cold home tab. */
  async openUrl(url: string, live: () => boolean = () => true): Promise<boolean> {
    this.homeOpened = true
    while (this.busy) {
      await this.idle
      if (!live()) return false
    }
    if (!live()) return false
    await this.run("open", url, undefined, true)
    return !this.error
  }
  async navigate(url: string): Promise<void> {
    this.sync()
    const client = this.deps.client()
    if (!client || (client.localDaemonProtocolVersion ?? 0) < multidomainMinimumProtocol) {
      this.failAction("Update the connected machine for Browser (protocol 443)."); this.publish(); return
    }
    if (!this.validBrowserUrl(url)) {
      this.failAction("Enter an http or https URL, or about:blank."); this.publish(); return
    }
    // Row 3037: Enter on a typed address stops the cold home page and opens cleanly without leaving home in Back history.
    if (!this.busy && this.isReplacingLoadingHomeTab() && this.current) {
      const superseded = { tabId: this.current.tab.tab_id, generation: this.current.generation, binding: this.deps.bindingKey() }
      this.initialHomeTabId = null
      this.homeSuperseded = true
      this.homeOpened = true
      this.homeOpening = false
      this.homeRetry = false
      this.openingUrl = url
      this.closing.add(superseded.tabId)
      this.releaseUnusedSubscription(this.current)
      this.current = null
      this.publish()
      try {
        await this.run("open", url)
      } finally {
        await this.closeSupersededHomeTab(client, superseded.binding, superseded.tabId, superseded.generation)
      }
      return
    }
    if (!this.current && this.keychainWaiting) {
      this.supersedeHomeOpen(url)
      this.keychainPendingUrl = url
      this.scheduleKeychainRetry()
      this.publish()
      return
    }
    const replacingInFlightHome = this.busy && this.homeOpenBusyToken > 0 && this.homeOpenBusyToken === this.busyToken
    if (!this.current || this.homeOpening || replacingInFlightHome) {
      this.supersedeHomeOpen(url)
      if (replacingInFlightHome) {
        let done!: () => void
        const wait = new Promise<void>(resolve => { done = resolve })
        if (this.pendingHomeReplacement) {
          this.pendingHomeReplacement.url = url
          this.pendingHomeReplacement.waiters.push(done)
        } else {
          this.pendingHomeReplacement = { url, waiters: [done] }
        }
        this.publish()
        await wait
        return
      }
      this.publish()
    }
    await this.run("navigate", url)
  }
  /** The last address got no answer in time. Its page may still open: a slow server answers after the machine's own limit. */
  addressUnanswered = false
  async reload(): Promise<void> { if (this.current) await this.run("navigate", this.current.tab.url) }
  /** Row 1264: Tabs Chromium currently reports as outputting unmuted sound. */
  get audibleTabs(): Tab[] {
    return this.tabs.filter(tab => tab.audible === true && !tab.muted)
  }
  /** Row 502 / 1264 (protocol 1040): silence or unmute a Tab through Chromium's native tab mute state. */
  async setMuted(muted: boolean, tabId: string | undefined = this.current?.tab.tab_id): Promise<void> {
    this.sync()
    if (!tabId) return
    const view = this.current
    const client = view?.client ?? this.rawClient()
    const generation = view?.generation ?? this.generation
    if (!client || !generation || this.busy) return
    if (!this.writable(tabId)) {
      this.error = "That tab is no longer open."
      this.publish(); return
    }
    if (!supportsBrowserMute(client.localDaemonProtocolVersion)) {
      this.error = `Update the connected machine to mute browser tabs (protocol ${browserMuteMinimumProtocol}).`
      this.publish(); return
    }
    try {
      const reply = await client.send<{ KernelBrowser?: { result?: Result } }>({
        KernelBrowser: { command: { op: "mute", tab_id: tabId, generation, muted } },
      })
      const result = reply?.KernelBrowser?.result
      if ((!view || this.current === view) && result?.tabs) {
        this.icons = tabIcons(result.tabs, this.icons)
        this.tabs = this.orderedTabs(headerTabs(result.tabs, client.localDaemonProtocolVersion, this.icons))
        if (view) {
          const updated = this.tabs.find(tab => tab.tab_id === view.tab.tab_id)
          if (updated) view.tab = updated
        }
        this.error = null
        this.publish()
      }
    } catch (error) {
      if (!view || this.current === view) {
        this.error = this.failureMessage(error, "Tab mute unavailable. Try again.")
        this.publish()
      }
    }
  }
  /** The kernel's Chromium owns history, including page-driven and redirect navigation. */
  async history(direction: "back" | "forward"): Promise<void> {
    this.sync()
    const view = this.current
    if (!view || this.busy) return
    if ((view.client.localDaemonProtocolVersion ?? 0) < browserHeaderMinimumProtocol) {
      this.error = "Update the connected machine to use browser history (protocol 577)."; this.publish(); return
    }
    this.stillLoading = false
    const key = direction === "back" ? "BrowserBack" : "BrowserForward"
    const attempt = ++this.historyAttempt
    const previewer = this.historyPreviewers.get(view.tab.tab_id)
    const expectedEpoch = previewer?.epoch()
    // Kernel header state publishes the sanitized cross-document back_url/forward_url so a warm
    // BFCache iframe can paint immediately while the synchronous CDP traversal runs on the kernel.
    const predictedUrl = direction === "back" ? view.tab.back_url : view.tab.forward_url
    const previewed = typeof predictedUrl === "string" && predictedUrl.length > 0 ? Boolean(previewer?.preview(predictedUrl, expectedEpoch)) : false
    const previewEpoch = previewed ? previewer?.epoch() : expectedEpoch
    try {
      const reply = await view.client.send<{ KernelBrowser?: { result?: { history_url?: string; still_loading?: true } } }>({ KernelBrowser: { command: { op: "input", tab_id: view.tab.tab_id, generation: view.generation, input: { kind: "key", key } } } })
      const historyUrl = reply?.KernelBrowser?.result?.history_url
      if (this.current === view && this.historyAttempt === attempt) {
        const activePreviewer = this.historyPreviewers.get(view.tab.tab_id)
        // The kernel names the URL only of an entry in another document, and before that document is there.
        this.stillLoading = reply?.KernelBrowser?.result?.still_loading === true || typeof historyUrl === "string" && historyUrl.length > 0
        if (typeof historyUrl === "string" && historyUrl) {
          if (!previewed || historyUrl !== predictedUrl) {
            if (!activePreviewer?.preview(historyUrl, previewEpoch) && previewed) activePreviewer?.cancel?.(previewEpoch)
          }
        } else if (previewed) {
          activePreviewer?.cancel?.(previewEpoch)
        }
      }
      if (this.current === view) { this.error = null; await this.refreshWindowAccess(true) }
    } catch (error) {
      if (previewed && this.current === view && this.historyAttempt === attempt) this.historyPreviewers.get(view.tab.tab_id)?.cancel?.(previewEpoch)
      if (this.current === view) { this.error = this.failureMessage(error, "Browser history unavailable. Try again."); this.publish() }
    }
  }
  /** Close a Tab. The neighbour takes over the view first and the closed Tab
   * stays painted until it has, so the window never collapses (). */
  async close(tabId: string | undefined = this.current?.tab.tab_id): Promise<void> {
    if (!tabId || this.closing.has(tabId)) return
    if (!this.writable(tabId)) return
    const visible = this.tabs.filter(tab => !this.closing.has(tab.tab_id)), index = visible.findIndex(tab => tab.tab_id === tabId)
    const next = visible[index + 1] ?? visible[index - 1]
    this.closing.add(tabId); this.publish()
    try {
      if (this.current?.tab.tab_id === tabId && next) { this.selectTab(next.tab_id); await this.waitPainted(this.current?.attachmentRevision, 2000) }
      await this.run("close", undefined, tabId)
    } finally { this.closing.delete(tabId); this.publish() }
  }
  private async run(op: "open" | "navigate" | "close", url?: string, tabId?: string, activate = false, isHomeOpen = false): Promise<void> {
    this.historyAttempt++
    this.sync()
    // Navigations and closes may wait for a pending open/close instead of dropping silently.
    if (this.busy) {
      if (op === "open") return
      while (this.busy) await this.idle
    }
    const client = this.deps.client(), binding = this.deps.bindingKey()
    if (!client || (client.localDaemonProtocolVersion ?? 0) < multidomainMinimumProtocol) {
      this.failAction("Update the connected machine for Browser (protocol 443)."); this.publish(); return
    }
    if (url !== undefined && !this.validBrowserUrl(url)) {
      this.failAction("Enter an http or https URL, or about:blank."); this.publish(); return
    }
    const old = this.current
    // An address submitted while no Tab is shown (the home page still opening, or the last Tab just closed) opens one.
    if (op === "navigate" && !old) op = "open"
    const target = op === "close" ? this.tabs.find(tab => tab.tab_id === tabId) : old?.tab
    if (op !== "open" && !target) return
    const v2 = supportsBrowserMirror2(client.localDaemonProtocolVersion)
    // A v2 navigation keeps the view attached: the subscription follows its Tab
    // into the new document, so the old page stays painted until the new one is.
    const revision = op === "navigate" && v2 ? this.revision : ++this.revision
    const navigation = op === "navigate" ? ++this.navigations : this.navigations
    const current = () => revision === this.revision && navigation === this.navigations
    ++this.mutations
    this.binding = binding; this.client = client; this.error = null; this.actionError = null; this.stillLoading = false; this.addressUnanswered = false
    if (op === "open" || op === "close") { this.accessWait?.abort(); this.stateRevision = ""; this.lastState = null }
    const busy = op !== "navigate" ? ++this.busyToken : 0
    let idle = () => {}
    if (busy) {
      this.busy = true
      this.idle = new Promise<void>(resolve => { idle = resolve })
      if (isHomeOpen) this.homeOpenBusyToken = busy
    }
    this.publish()
    const guarded = this.guarded(client, binding, op === "open" ? undefined : target!.tab_id)
    let replacementToRun: { readonly url: string; readonly waiters: Array<() => void>; readonly mode: "navigate" | "open"; readonly supersededHomeTab?: { readonly tabId: string; readonly generation: number } } | null = null
    try {
      // Without geometry negotiation the native host retains its default grid.
      const deviceScaleFactor = old?.deviceScaleFactor ?? (v2 ? browserDeviceScaleFactor() : 1)
      // Protocol 1024: attach Mirror2 options inline on foreground desktop open so the kernel returns
      // the subscription and initial snapshot in one round trip (narrow mobile panes still negotiate layout).
      const mobileLayout = typeof window !== "undefined" && window.innerWidth < 1280
      const inlineMirror = op === "open" && v2 && !mobileLayout && (client.localDaemonProtocolVersion ?? 0) >= 1024
        ? { device_scale_factor: deviceScaleFactor, wire: 2 as const, navigation_preview: true as const, font_requirements: true as const, font_absent: true as const, viewport_first: true as const, visited_links: true as const, layout_delta: true as const, ...((client.localDaemonProtocolVersion ?? 0) >= browserChildSpliceProtocolVersion ? { child_splice: true as const } : {}), inline_initial_packet: true as const }
        : undefined
      const response = await guarded.send<{ KernelBrowser: { result: Result } }>({ KernelBrowser: { command: {
        op, ...(op === "open" ? {} : { tab_id: target!.tab_id, generation: op === "close" ? this.generation : old!.generation }), ...(url !== undefined ? { url } : {}), ...(inlineMirror ? { mirror_subscribe: inlineMirror } : {}),
      } } })
      // A v2 Tab opens on its page in one round trip; the view attaches while it loads.
      const result = response.KernelBrowser?.result
      const inlineSubscription = op === "open" && result?.mirror_subscription && typeof result.mirror_subscription === "object" ? result.mirror_subscription : undefined
      const closeInlineSubscription = async () => {
        const subId = inlineSubscription?.subscription_id
        if (typeof subId === "string" && subId.length > 0 && Number.isSafeInteger(result?.generation) && result!.generation > 0) {
          let timer: ReturnType<typeof setTimeout> | undefined
          const bound = new Promise<void>(resolve => {
            timer = setTimeout(resolve, pageCloseWaitMs)
            ;(timer as { unref?: () => void }).unref?.()
          })
          try {
            await Promise.race([
              guarded.send({ KernelBrowser: { command: { op: "mirror_close", subscription_id: subId, generation: result!.generation } } }, { timeoutMs: 8000, retryOnTimeout: false }).catch(() => {}),
              bound,
            ])
          } finally { clearTimeout(timer) }
        }
      }
      if (!current()) { await closeInlineSubscription(); if (isHomeOpen && busy) this.clearHomeReplacement(); return }
      this.clearKeychainWaiting(op === "open" || op === "navigate")
      if (isHomeOpen && busy && this.pendingHomeReplacement) {
        // Row 3037: never attach or publish the superseded home page; close its inline mirror while keeping
        // pendingHomeReplacement live so a later address submitted during mirror_close coalesces and wins.
        await closeInlineSubscription()
        if (!current()) { this.clearHomeReplacement(); return }
        const replacement = this.pendingHomeReplacement
        this.pendingHomeReplacement = null
        if (!replacement) return
        const priorActive = this.activeTabId
        const scopedTabs = this.filterScopedTabs(result?.tabs ?? [], client.localDaemonProtocolVersion)
        this.icons = tabIcons(scopedTabs, this.icons)
        this.generation = result?.generation ?? 0
        this.stateLoaded = true
        this.stateRevision = ""
        this.lastState = null
        const createdTab = scopedTabs.find(tab => tab.tab_id === result?.tab_id)
        if (createdTab && Number.isSafeInteger(result?.generation) && result!.generation > 0 && !old) {
          // Cold home open: open a fresh tab directly at the typed URL so Back never leads to a half-loaded home page, then close the superseded home tab.
          this.closing.add(createdTab.tab_id)
          this.tabs = this.orderedTabs(headerTabs(scopedTabs, client.localDaemonProtocolVersion, this.icons))
          if (this.tabs.length) this.tabsSeen = true
          replacementToRun = { url: replacement.url, waiters: replacement.waiters, mode: "open", supersededHomeTab: { tabId: createdTab.tab_id, generation: result.generation } }
        } else if (createdTab && Number.isSafeInteger(result?.generation) && result!.generation > 0) {
          const replacedTabs = this.orderedTabs(headerTabs(scopedTabs, client.localDaemonProtocolVersion, this.icons)).map(tab =>
            tab.tab_id === createdTab.tab_id ? { ...tab, url: replacement.url, title: "" } : tab,
          )
          this.tabs = replacedTabs
          this.tabsSeen = true
          const tabForNav = replacedTabs.find(tab => tab.tab_id === createdTab.tab_id) ?? { ...createdTab, url: replacement.url, title: "" }
          this.recent = v2 && old?.generation === result.generation ? this.warm([old, ...this.retained.filter(view => view !== old && view.tab.tab_id !== old.tab.tab_id)], deviceScaleFactor) : []
          this.releaseUnusedSubscription(this.current)
          this.current = { tab: tabForNav, generation: result.generation, attachmentRevision: revision, client: guarded, deviceScaleFactor }
          this.reconnectView = null; this.restarting = false; this.restartReason = null
          const ignoredActiveIds = new Set<string>()
          if (old && old.tab.tab_id !== tabForNav.tab_id) ignoredActiveIds.add(old.tab.tab_id)
          if (priorActive && priorActive !== tabForNav.tab_id) ignoredActiveIds.add(priorActive)
          if (result?.active_tab_id && result.active_tab_id !== tabForNav.tab_id) ignoredActiveIds.add(result.active_tab_id)
          this.activeTabId = result?.active_tab_id ?? priorActive ?? tabForNav.tab_id
          this.openFocusFence = ignoredActiveIds.size > 0
            ? { tabId: tabForNav.tab_id, generation: result.generation, ignoredActiveIds, until: (this.deps.now?.() ?? Date.now()) + openFocusFenceMs, retryClaim: false, reclaimed: false }
            : null
          replacementToRun = { url: replacement.url, waiters: replacement.waiters, mode: "navigate" }
        } else {
          this.tabs = this.orderedTabs(headerTabs(scopedTabs, client.localDaemonProtocolVersion, this.icons))
          if (this.tabs.length) this.tabsSeen = true
          replacementToRun = { url: replacement.url, waiters: replacement.waiters, mode: "open" }
        }
      } else {
        const scopedTabs = this.filterScopedTabs(result?.tabs ?? [], client.localDaemonProtocolVersion)
        this.icons = tabIcons(scopedTabs, this.icons); this.tabs = this.orderedTabs(headerTabs(scopedTabs, client.localDaemonProtocolVersion, this.icons)); this.generation = result?.generation ?? 0; this.stateLoaded = true; if (this.tabs.length) this.tabsSeen = true
        if (op === "close") {
          // Clear cached state_wait baseline so a following unchanged reply can never resurrect the closed tab.
          this.stateRevision = ""; this.lastState = null; this.tabsSeen = true; this.homeOpened = true; this.openFocusFence = null
          this.activeTabId = result?.active_tab_id ?? (this.tabs.length ? this.activeTabId : null)
          this.recent = this.recent.filter(view => view.tab.tab_id !== tabId)
          if (this.current?.tab.tab_id === tabId) { this.releaseUnusedSubscription(this.current); this.current = null }
        } else {
          const priorActive = this.activeTabId
          if (op === "open") { this.stateRevision = ""; this.lastState = null }
          const tab = op === "open" ? this.tabs.find(tab => tab.tab_id === result?.tab_id) : this.tabs.find(tab => tab.tab_id === old!.tab.tab_id)
          if (!tab || !Number.isSafeInteger(result?.generation) || result!.generation <= 0) { await closeInlineSubscription(); throw new Error("Browser tab unavailable.") }
          this.stillLoading = result?.still_loading === true
          // A slow server: the answer came before its page, which can still open.
          this.addressUnanswered = op === "navigate" && this.stillLoading
          if (op === "navigate" && v2 && this.current === old && old) { this.initialHomeTabId = null; old.tab = tab }
          else {
            // Opening a Tab must retain the page it leaves, just like selecting another Tab.
            if (op === "open") this.recent = v2 && old?.generation === result.generation ? this.warm([old, ...this.retained.filter(view => view !== old && view.tab.tab_id !== old.tab.tab_id)], deviceScaleFactor) : []
            this.releaseUnusedSubscription(this.current)
            this.current = { tab, generation: result.generation, attachmentRevision:revision, client: op === "open" ? guarded : old?.client ?? guarded, deviceScaleFactor, ...(inlineSubscription ? { initialMirrorSubscription: inlineSubscription } : {}) }
          }
          if (op === "open") {
            // The opened Tab is what the person looks at now: a restore still running for the page they left must not take its place.
            this.initialHomeTabId = isHomeOpen && !old ? tab.tab_id : null
            this.reconnectView = null; this.restarting = false; this.restartReason = null
            const ignoredActiveIds = new Set<string>()
            if (activate) for (const existing of this.tabs) if (existing.tab_id !== tab.tab_id) ignoredActiveIds.add(existing.tab_id)
            if (old && old.tab.tab_id !== tab.tab_id) ignoredActiveIds.add(old.tab.tab_id)
            if (priorActive && priorActive !== tab.tab_id) ignoredActiveIds.add(priorActive)
            if (result?.active_tab_id && result.active_tab_id !== tab.tab_id) ignoredActiveIds.add(result.active_tab_id)
            this.activeTabId = result?.active_tab_id ?? priorActive ?? tab.tab_id
            this.openFocusFence = ignoredActiveIds.size > 0 || activate
              ? { tabId: tab.tab_id, generation: result.generation, ignoredActiveIds, until: (this.deps.now?.() ?? Date.now()) + openFocusFenceMs, retryClaim: activate, reclaimed: false }
              : null
          }
          if (op === "open" && activate) {
            this.stateRevision = ""; this.lastState = null; this.accessWait?.abort()
            this.publish()
            const claimedActive = await claimForeground(this.bandClient() ?? guarded, tab.tab_id, result.generation, true)
            if (current() && this.current?.tab.tab_id === tab.tab_id && this.generation === result.generation) {
              if (typeof claimedActive === "string" && claimedActive.length > 0) {
                this.activeTabId = claimedActive
                if (claimedActive !== tab.tab_id) this.openFocusFence?.ignoredActiveIds.add(claimedActive)
              }
            }
          }
        }
      }
    } catch (error) {
      if (isHomeOpen && busy && this.pendingHomeReplacement) {
        const replacement = this.pendingHomeReplacement
        this.pendingHomeReplacement = null
        const why = browserCannotStart(browserFailureReason(error))
        if (why) {
          this.restarting = false
          this.restartReason = null
          this.cannotStart = why
          this.openingUrl = null
          this.failAction(why)
          for (const done of replacement.waiters) done()
        } else {
          // Row 3037: a failed/offline home open must not block or leak an error onto the person's typed address.
          replacementToRun = { url: replacement.url, waiters: replacement.waiters, mode: "open" }
        }
      } else if (current()) {
        this.addressUnanswered = op === "navigate" && (isTypingLinkFailure(error) || (error as { code?: unknown } | null)?.code === "local_transport_error")
        const reason = browserFailureReason(error)
        const keychain = browserMacosKeychainNotice(reason, this.machineName())
        const why = keychain ? null : browserCannotStart(reason)
        if (keychain) {
          this.restarting = false
          this.restartReason = null
          this.cannotStart = null
          this.error = null
          this.keychainWaiting = keychain
          if (op === "open" && !isHomeOpen && typeof url === "string" && url && !this.current && !this.tabs.length) {
            this.keychainPendingUrl = url
          }
          this.scheduleKeychainRetry()
          if (op === "open" && !this.tabs.length) {
            this.homeOpened = false
            this.homeRetry = true
          }
        } else if (why) {
          this.restarting = false
          this.restartReason = null
          this.cannotStart = why
          this.failAction(why)
        } else {
          this.failAction(this.failureMessage(error, "The browser action failed. Try again, or close and reopen Browser."))
        }
      }
    } finally {
      // Whoever set busy clears it, even when a newer view superseded this action.
      if (busy && busy === this.busyToken) {
        this.busy = false
        if (this.homeOpenBusyToken === busy) this.homeOpenBusyToken = 0
      }
      if (!replacementToRun && !this.pendingHomeReplacement && this.openingUrl && (op === "open" || op === "navigate") && current()) {
        this.openingUrl = null
      }
      idle()
      if (!replacementToRun && (current() || busy)) this.publish()
    }
    if (replacementToRun) {
      const { url: nextUrl, waiters, mode, supersededHomeTab } = replacementToRun
      try {
        await this.run(mode, nextUrl)
      } finally {
        if (supersededHomeTab) await this.closeSupersededHomeTab(client, binding, supersededHomeTab.tabId, supersededHomeTab.generation)
        for (const done of waiters) done()
      }
    }
  }
}
