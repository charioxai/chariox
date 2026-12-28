// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// An installed App's view opened natively: the kernel opens the view for its owner, this client fetches and verifies the
// signed bytes over the same link, and the page's backend calls travel back over it. No kernel browser is involved.
import { refusedByKernel, type KernelId, type KernelLink } from "@chariox/terminal-domain"

import { AppViewCache, loadClientAppView, type AppViewLoadProgress, type AppViewTier } from "@chariox/app-view-host/delivery.mjs"

export type { AppViewLoadProgress }

export const appViewHandoffMinimumProtocolVersion = 1024
export const appViewTierMinimumProtocolVersion = 1038

/** Product-wording update message for a machine that must update Chariox before opening an App. */
export function formatAppViewUpdateNeededMessage(
  machineName: string | null | undefined,
  appTitle?: string | null,
): string {
  const subject = machineName?.trim() || "This machine"
  const app = appTitle?.trim() || "this App"
  return `${subject} needs a Chariox update to open ${app}.`
}

/** Product-wording update message for an installed App whose contract is older than this Chariox release. */
export function formatAppUpdateRequiredMessage(appTitle?: string | null): string {
  const app = appTitle?.trim() || "This App"
  return `${app} needs an update to open on this version of Chariox.`
}

/** Raised when the kernel refuses to open an App whose active release uses an older App contract. */
export class AppViewAppUpdateRequiredError extends Error {
  readonly code = "APP_UPDATE_REQUIRED"

  constructor(message?: string) {
    super(message?.trim() || formatAppUpdateRequiredMessage(null))
    this.name = "AppViewAppUpdateRequiredError"
  }
}

/** True when a kernel refusal reports that the installed App uses an older contract and must be updated. */
export function isAppUpdateRequiredRefusal(error: unknown): boolean {
  if (!error || typeof error !== "object") return false
  if ("code" in error && error.code === "app_update_required") return true
  const message = error instanceof Error ? error.message : ""
  return /\bcode\s*=\s*app_update_required\b/i.test(message)
}

/** Raised when a pre-1038 machine omits `ClientAppViewTier` from `ClientAppView.Opened`. */
export class AppViewMachineUpdateRequiredError extends Error {
  readonly code = "MACHINE_UPDATE_REQUIRED"
  readonly protocol: number | null
  readonly requiredProtocol = appViewTierMinimumProtocolVersion

  constructor(protocol: number | null) {
    super(formatAppViewUpdateNeededMessage(null, null))
    this.name = "AppViewMachineUpdateRequiredError"
    this.protocol = protocol
  }
}

type RelayStatusReply = {
  readonly RelayStatus?: {
    readonly status?: {
      readonly local_daemon_protocol_version?: unknown
    }
  }
}

const probedProtocolCache = new WeakMap<object, number>()
const pendingProtocolProbes = new WeakMap<object, Promise<number | null>>()
const statusWatchRegistered = new WeakSet<object>()
const linkReadyEpoch = new WeakMap<object, number>()

function ensureProtocolStatusWatch(link: Partial<Pick<KernelLink, "onStatus">>): void {
  if (typeof link.onStatus !== "function" || statusWatchRegistered.has(link)) return
  statusWatchRegistered.add(link)
  link.onStatus(next => {
    if (next.state !== "ready") {
      probedProtocolCache.delete(link)
      pendingProtocolProbes.delete(link)
      linkReadyEpoch.set(link, (linkReadyEpoch.get(link) ?? 0) + 1)
    }
  })
}

export function kernelSupportsAppViewHandoff(link: Partial<Pick<KernelLink, "status">>): boolean {
  if (typeof link.status !== "function") return false
  const status = link.status()
  if (status.state !== "ready") return false
  if (typeof status.protocol === "number") return status.protocol >= appViewHandoffMinimumProtocolVersion
  if (status.protocol === null && probedProtocolCache.has(link)) {
    const probed = probedProtocolCache.get(link)
    return typeof probed === "number" && probed >= appViewHandoffMinimumProtocolVersion
  }
  return false
}

/**
 * Resolves whether `link` supports protocol-1024 App view handoff fields.
 * When `status.protocol` is `null` (self-hosted relay), probes `{ RelayStatus: null }` once per link
 * and caches `local_daemon_protocol_version` only if the link remained `"ready"` throughout the probe.
 */
export async function resolveAppViewHandoffSupport(
  link: Pick<KernelLink, "send"> & Partial<Pick<KernelLink, "status" | "onStatus">>,
): Promise<boolean> {
  if (typeof link.status !== "function") return false
  const status = link.status()
  if (status.state !== "ready") return false
  if (typeof status.protocol === "number") return status.protocol >= appViewHandoffMinimumProtocolVersion
  if (status.protocol !== null) return false
  if (probedProtocolCache.has(link)) {
    const cached = probedProtocolCache.get(link)
    return typeof cached === "number" && cached >= appViewHandoffMinimumProtocolVersion
  }
  ensureProtocolStatusWatch(link)
  let inflight = pendingProtocolProbes.get(link)
  if (!inflight) {
    const startEpoch = linkReadyEpoch.get(link) ?? 0
    inflight = (async () => {
      try {
        const reply = await link.send<RelayStatusReply>({ RelayStatus: null })
        if ((linkReadyEpoch.get(link) ?? 0) !== startEpoch || link.status?.().state !== "ready") {
          return null
        }
        const version = reply?.RelayStatus?.status?.local_daemon_protocol_version
        const resolved = typeof version === "number" && Number.isSafeInteger(version) ? version : null
        // Cache only confirmed kernel protocol answers received while the link stayed ready on the same epoch.
        if (resolved !== null) {
          probedProtocolCache.set(link, resolved)
        }
        return resolved
      } catch {
        return null
      } finally {
        if (pendingProtocolProbes.get(link) === inflight) {
          pendingProtocolProbes.delete(link)
        }
      }
    })()
    pendingProtocolProbes.set(link, inflight)
  }
  const probed = await inflight
  return typeof probed === "number" && probed >= appViewHandoffMinimumProtocolVersion
}

export interface AppViewDraftRefWire {
  readonly ref_id: string
  readonly total_bytes: number
  readonly sha256: string
  readonly entity_id: string
  readonly base_revision: string
}

export interface AppViewCallOptions {
  readonly operation_id?: string
  readonly operationId?: string
  readonly scope_id?: string
  readonly scopeId?: string
  readonly prepare_save?: boolean
  readonly prepareSave?: boolean
  readonly expected_state_revision?: string
  readonly expectedStateRevision?: string
  readonly draft_ref?: AppViewDraftRefWire
  readonly draftRef?: AppViewDraftRefWire
  /** Boolean flag from OSS `call-bridge.mjs` (`handoff_replay: true`) or structured tag binding a backend call to a host-paced handoff input replay. */
  readonly handoff_replay?: boolean
  readonly handoffReplay?: boolean | { readonly handoffId: string; readonly seq: number; readonly step?: number }
}

export type AppViewOperationReceiptState =
  | { readonly kind: "pending" }
  | { readonly kind: "committed"; readonly result: unknown }
  | { readonly kind: "terminal_outcome"; readonly status: string; readonly reason: string }
  | { readonly kind: "not_admitted"; readonly reason: string }
  | { readonly kind: "update_preempted"; readonly reason: string; readonly effect_none: boolean }

export interface AppViewOperationReceipt {
  readonly key?: unknown
  readonly method?: string
  readonly input_digest?: string
  readonly prepare_save?: boolean
  readonly state: AppViewOperationReceiptState
}

export class AppViewOperationReceiptError extends Error {
  readonly code: string
  readonly kind: Exclude<AppViewOperationReceiptState["kind"], "committed">
  readonly reason?: string
  readonly status?: string
  readonly effect_none?: boolean

  constructor(
    message: string,
    fields: {
      readonly code: string
      readonly kind: Exclude<AppViewOperationReceiptState["kind"], "committed">
      readonly reason?: string
      readonly status?: string
      readonly effect_none?: boolean
    },
  ) {
    super(message)
    this.name = "AppViewOperationReceiptError"
    this.code = fields.code
    this.kind = fields.kind
    if (fields.reason !== undefined) this.reason = fields.reason
    if (fields.status !== undefined) this.status = fields.status
    if (fields.effect_none !== undefined) this.effect_none = fields.effect_none
  }
}

function handoffRefusalMessage(reason: string): string {
  if (reason === "APP_VIEW_STALE") return "App view generation is stale; reopen the App view"
  if (reason === "APP_UPDATE_PREPARING") return "App update is preparing; retry after the new generation opens"
  return "App view operation was not admitted"
}

/**
 * Decodes an OSS `OperationReceipt` (`GetAppViewOperation`) into the App tool result
 * or throws a typed `AppViewOperationReceiptError` matching `receipt_to_call_result`.
 */
export function decodeAppViewOperationReceipt(receipt: unknown): unknown {
  if (!receipt || typeof receipt !== "object" || Array.isArray(receipt)) {
    throw coded("INVALID_OPERATION_RECEIPT", "The machine returned an unrecognized operation receipt")
  }
  const state = (receipt as { readonly state?: unknown }).state
  if (!state || typeof state !== "object" || Array.isArray(state)) {
    throw coded("INVALID_OPERATION_RECEIPT", "The machine returned an operation receipt without state")
  }
  const record = state as Record<string, unknown>
  const kind = record.kind
  if (kind === "committed" && "result" in record) {
    return record.result
  }
  if (kind === "pending") {
    throw new AppViewOperationReceiptError("App view operation is already in progress", {
      code: "OPERATION_PENDING",
      kind: "pending",
    })
  }
  if (kind === "not_admitted") {
    const reason = typeof record.reason === "string" && record.reason ? record.reason : "not_admitted"
    throw new AppViewOperationReceiptError(handoffRefusalMessage(reason), {
      code: reason,
      kind: "not_admitted",
      reason,
      effect_none: true,
    })
  }
  if (kind === "terminal_outcome") {
    const status = typeof record.status === "string" ? record.status : undefined
    const reason = typeof record.reason === "string" && record.reason ? record.reason : (status ?? "terminal_outcome")
    throw new AppViewOperationReceiptError("App view operation completed with a terminal outcome", {
      code: reason,
      kind: "terminal_outcome",
      reason,
      ...(status ? { status } : {}),
    })
  }
  if (kind === "update_preempted") {
    const reason = typeof record.reason === "string" && record.reason ? record.reason : "update_preempted"
    const effectNone = record.effect_none === true
    throw new AppViewOperationReceiptError("App view operation was preempted by an update", {
      code: reason,
      kind: "update_preempted",
      reason,
      effect_none: effectNone,
    })
  }
  throw coded("INVALID_OPERATION_RECEIPT", "The machine returned an unknown operation receipt state")
}

export interface AppViewPrepareReadyAck {
  readonly handoffId: string
  readonly remainingViews: number
  readonly prepareSavesClosed: boolean
}

export interface NativeAppView {
  readonly viewId: string
  readonly generation: string
  readonly bundle: unknown
  readonly trust: unknown
  /** The kernel's tier for this App: where it may open and which origins its window may reach. */
  readonly tier: AppViewTier
  /** The page's `window.chariox.call`: one declared backend method, JSON in and JSON out, with optional protocol-1024 handoff/idempotency fields. */
  call(method: string, input: unknown, options?: AppViewCallOptions): Promise<unknown>
  /** Whether the kernel still holds this view; a restarted kernel remembers none, and every call of the page is refused. */
  held(): Promise<boolean>
  /** Settles when the kernel ended the view because this client stopped renewing its lease; the window opens a new one. */
  readonly ended: Promise<void>
  close(): Promise<void>
}

/** A refusal the page may show: the kernel's own code and sentence. */
export function coded(code: string, message: string): Error {
  return Object.assign(new Error(message), { code })
}

type Opened = { readonly AppRequestFailed?: { readonly code?: unknown }; readonly UserAppViewOpened?: { readonly view?: { readonly view_id?: unknown; readonly generation?: unknown } } }
type Listed = { readonly UserAppViewsListed?: { readonly views?: readonly { readonly view_id?: unknown }[] } }
type Leased = { readonly UserAppViewCallResult?: { readonly result?: { readonly lease_ms?: unknown } | null } }
type Called = { readonly UserAppViewCallResult?: { readonly result?: unknown; readonly error?: { readonly code?: unknown; readonly message?: unknown } | null }; readonly AppRequestFailed?: { readonly code?: unknown } }
type PrepareReadyReply = {
  readonly AppViewPrepareReadyAck?: {
    readonly handoff_id?: unknown
    readonly remaining_views?: unknown
    readonly prepare_saves_closed?: unknown
  }
  readonly AppRequestFailed?: { readonly code?: unknown }
}
type OperationReply = {
  readonly AppViewOperation?: { readonly receipt?: unknown }
  readonly AppRequestFailed?: { readonly code?: unknown }
}
type SubscribedUserAppViewsReply = {
  readonly UserAppViewsChanged?: {
    readonly cursor?: unknown
    readonly views?: readonly unknown[]
    readonly interactions?: readonly unknown[]
    readonly handoffs?: readonly unknown[]
  }
  readonly AppRequestFailed?: { readonly code?: unknown }
}

const USER_APP_VIEWS_WAIT_MS = 25_000
const SUBSCRIBE_INITIAL_RETRY_DELAY_MS = 50
const SUBSCRIBE_MAX_RETRY_DELAY_MS = 5_000

export interface SubscribeUserAppViewsOptions {
  readonly waitMs?: number
  readonly initialRetryDelayMs?: number
  readonly maxRetryDelayMs?: number
  /** Invoked if the shared feed stops permanently (e.g. unsupported request) so callers can clear handles and re-subscribe on retry/reopen. */
  readonly onEnded?: () => void
}

interface UserAppViewsSubscriber {
  readonly listener: (handoffs: readonly unknown[]) => void
  readonly onEnded?: () => void
}

interface SharedUserAppViewsFeed {
  readonly subscribers: Set<UserAppViewsSubscriber>
  stop(): void
}

const sharedUserAppViewsFeeds = new WeakMap<object, SharedUserAppViewsFeed>()

function noticeKey(entry: unknown): string {
  if (!entry || typeof entry !== "object") return String(entry)
  const r = entry as Record<string, unknown>
  return `${String(r.kind ?? "")}|${String(r.installation_id ?? r.installationId ?? "")}|${String(r.handoff_id ?? r.handoffId ?? "")}|${String(r.from_generation ?? r.generation ?? "")}|${String(r.next_generation ?? r.nextGeneration ?? "")}`
}

const unsupportedPattern = /unsupported|unknown variant|unknown_variant|not_implemented/i

function isUnsupportedSubscribeCode(code: unknown): boolean {
  return typeof code === "string" && unsupportedPattern.test(code)
}

function isUnsupportedSubscribeError(error: unknown): boolean {
  if (error instanceof TypeError) return true
  if (isUnsupportedSubscribeCode((error as { readonly code?: unknown } | null)?.code)) return true
  return error instanceof Error && unsupportedPattern.test(error.message)
}

/**
 * Owner-scoped long-poll subscription (`SubscribeUserAppViews`) shared per kernel link.
 * Delivers newly observed `UserAppViewsChanged.handoffs` notices to live `AppViewSession` instances,
 * deduplicates repeated snapshots on unrelated cursor bumps, and backs off on transient refusals.
 */
export function subscribeUserAppViewsHandoffs(
  link: Pick<KernelLink, "send"> & Partial<Pick<KernelLink, "onStatus" | "status">>,
  listener: (handoffs: readonly unknown[]) => void,
  waitMsOrOptions: number | SubscribeUserAppViewsOptions = USER_APP_VIEWS_WAIT_MS,
): () => void {
  const opts: SubscribeUserAppViewsOptions = typeof waitMsOrOptions === "number"
    ? { waitMs: waitMsOrOptions }
    : waitMsOrOptions
  const waitMs = opts.waitMs ?? USER_APP_VIEWS_WAIT_MS
  const initialRetryDelayMs = Math.max(1, opts.initialRetryDelayMs ?? SUBSCRIBE_INITIAL_RETRY_DELAY_MS)
  const maxRetryDelayMs = Math.max(initialRetryDelayMs, opts.maxRetryDelayMs ?? SUBSCRIBE_MAX_RETRY_DELAY_MS)
  const subscriber: UserAppViewsSubscriber = { listener, onEnded: opts.onEnded }

  let feed = sharedUserAppViewsFeeds.get(link)
  if (!feed) {
    const subscribers = new Set<UserAppViewsSubscriber>()
    let stopped = false
    let cursor: number | null = null
    let seenKeys = new Set<string>()
    let retryDelayMs = initialRetryDelayMs
    let retryTimer: ReturnType<typeof setTimeout> | null = null
    let wakeOnReady: (() => void) | null = null
    const stopStatus = typeof link.onStatus === "function"
      ? link.onStatus(status => {
        if (status.state === "ready" && wakeOnReady) {
          const wake = wakeOnReady
          wakeOnReady = null
          wake()
        }
      })
      : () => {}

    const clearPendingWait = () => {
      if (retryTimer !== null) { clearTimeout(retryTimer); retryTimer = null }
      if (wakeOnReady) { const wake = wakeOnReady; wakeOnReady = null; wake() }
    }

    const pause = (ms: number) => new Promise<void>(resolve => {
      if (stopped) { resolve(); return }
      retryTimer = setTimeout(() => { retryTimer = null; resolve() }, ms)
    })

    const nextBackoffMs = () => {
      const delay = retryDelayMs
      retryDelayMs = Math.min(maxRetryDelayMs, retryDelayMs * 2)
      return delay
    }

    const waitUntilReady = () => new Promise<void>(resolve => {
      if (stopped) { resolve(); return }
      if (typeof link.onStatus === "function") {
        wakeOnReady = resolve
        return
      }
      retryTimer = setTimeout(() => { retryTimer = null; resolve() }, 250)
    })

    const run = async () => {
      while (!stopped && subscribers.size > 0) {
        const prevCursor = cursor
        const startedAt = Date.now()
        try {
          const response = await link.send<SubscribedUserAppViewsReply>({
            SubscribeUserAppViews: { after: cursor, wait_ms: cursor === null ? 0 : waitMs },
          })
          if (stopped || subscribers.size === 0) break
          if (response && typeof response === "object" && "AppRequestFailed" in response && response.AppRequestFailed) {
            if (isUnsupportedSubscribeCode(response.AppRequestFailed.code)) break
            await pause(nextBackoffMs())
            continue
          }
          const changed = response?.UserAppViewsChanged
          if (!changed || typeof changed !== "object") break
          retryDelayMs = initialRetryDelayMs
          if (typeof changed.cursor === "number" && Number.isSafeInteger(changed.cursor)) {
            cursor = changed.cursor
          }
          const handoffs = Array.isArray(changed.handoffs) ? changed.handoffs : []
          const currentKeys = new Set<string>()
          const unseen: unknown[] = []
          for (const entry of handoffs) {
            const key = noticeKey(entry)
            currentKeys.add(key)
            if (!seenKeys.has(key)) unseen.push(entry)
          }
          seenKeys = currentKeys
          if (unseen.length > 0) {
            for (const sub of [...subscribers]) sub.listener(unseen)
          }
          if (prevCursor !== null && cursor === prevCursor && Date.now() - startedAt < 50) {
            await pause(25)
          }
        } catch (error) {
          if (stopped || subscribers.size === 0) break
          if (isUnsupportedSubscribeError(error)) break
          if (refusedByKernel(error)) {
            await pause(nextBackoffMs())
            continue
          }
          cursor = null
          seenKeys.clear()
          retryDelayMs = initialRetryDelayMs
          await waitUntilReady()
        }
      }
      if (sharedUserAppViewsFeeds.get(link) === feed) sharedUserAppViewsFeeds.delete(link)
      stopStatus()
      if (!stopped && subscribers.size > 0) {
        const remaining = [...subscribers]
        subscribers.clear()
        for (const sub of remaining) sub.onEnded?.()
      }
    }

    feed = {
      subscribers,
      stop: () => {
        stopped = true
        clearPendingWait()
        stopStatus()
        if (sharedUserAppViewsFeeds.get(link) === feed) sharedUserAppViewsFeeds.delete(link)
      },
    }
    sharedUserAppViewsFeeds.set(link, feed)
    subscribers.add(subscriber)
    void run()
  } else {
    feed.subscribers.add(subscriber)
  }

  return () => {
    feed!.subscribers.delete(subscriber)
    if (feed!.subscribers.size === 0) feed!.stop()
  }
}

/** The lease an answer grants, or null when the kernel answered without one. */
const grantedLeaseMs = (answer: Leased): number | null => {
  const leaseMs = answer.UserAppViewCallResult?.result?.lease_ms
  return typeof leaseMs === "number" && leaseMs > 0 ? leaseMs : null
}

// Verified bytes are immutable per package digest; one cache serves every window of this page.
const cache = new AppViewCache()

/** Notifies the kernel that an App view's pre-quiescence `beforeUpdate` checkpoint has been persisted (protocol 1024). */
export async function acknowledgeAppViewPrepareReady(
  link: Pick<KernelLink, "send">,
  installationId: string,
  handoffId: string,
  options: { readonly viewId: string; readonly draftRef?: AppViewDraftRefWire },
): Promise<AppViewPrepareReadyAck | null> {
  const response = await link.send<PrepareReadyReply>({
    AppViewPrepareReady: {
      installation_id: installationId,
      handoff_id: handoffId,
      view_id: options.viewId,
      ...(options.draftRef ? { draft_ref: options.draftRef } : {}),
    },
  })
  if (response?.AppRequestFailed) {
    throw coded(String(response.AppRequestFailed.code ?? "PREPARE_READY_FAILED"), "The machine rejected prepare-ready acknowledgement")
  }
  const ack = response?.AppViewPrepareReadyAck
  if (!ack || typeof ack.handoff_id !== "string") return null
  return {
    handoffId: ack.handoff_id,
    remainingViews: typeof ack.remaining_views === "number" ? ack.remaining_views : 0,
    prepareSavesClosed: ack.prepare_saves_closed === true,
  }
}

/** Looks up the authoritative kernel settlement receipt for a replayed `CallUserAppView` operation (protocol 1024). */
export async function getAppViewOperation(
  link: Pick<KernelLink, "send">,
  request: {
    readonly installationId: string
    readonly scopeId: string
    readonly generation: number
    readonly operationId: string
  },
): Promise<{ readonly receipt: unknown | null }> {
  const response = await link.send<OperationReply>({
    GetAppViewOperation: {
      installation_id: request.installationId,
      scope_id: request.scopeId,
      generation: request.generation,
      operation_id: request.operationId,
    },
  })
  if (response?.AppRequestFailed) {
    throw coded(String(response.AppRequestFailed.code ?? "OPERATION_LOOKUP_FAILED"), "The machine could not look up the App view operation")
  }
  if (!response?.AppViewOperation) {
    throw new Error("The machine did not answer the App view operation lookup")
  }
  return { receipt: response.AppViewOperation.receipt ?? null }
}

/** `admit` may refuse the kernel's tier before any App byte is read (an untrusted App outside Chariox Desktop). */
export async function openNativeAppView(
  link: Pick<KernelLink, "send"> & Partial<Pick<KernelLink, "status" | "onStatus" | "onEvent">>,
  kernelId: KernelId,
  installationId: string,
  admit: (tier: AppViewTier) => void = () => {},
  onProgress?: (progress: AppViewLoadProgress) => void,
): Promise<NativeAppView> {
  let openReply: Opened
  try {
    openReply = await link.send<Opened>({ OpenUserAppView: { installation_id: installationId, host: "client_native" } })
  } catch (error) {
    if (isAppUpdateRequiredRefusal(error)) {
      throw new AppViewAppUpdateRequiredError()
    }
    throw error
  }
  if (openReply?.AppRequestFailed?.code === "app_update_required") {
    throw new AppViewAppUpdateRequiredError()
  }
  const opened = openReply.UserAppViewOpened?.view
  if (typeof opened?.view_id !== "string" || typeof opened.generation !== "string") throw new Error("The machine opened the App without a view")
  const viewId = opened.view_id
  let ended = false, stopRenewing = () => {}
  const close = async () => {
    stopRenewing()
    // A view the kernel already ended has nothing left to close.
    if (!ended) await link.send({ CloseUserAppView: { view_id: viewId } })
  }
  let tierMissing = false
  try {
    const delivery = await loadClientAppView({
      rpc: async (request: unknown) => {
        const reply = await link.send<Record<string, unknown>>(request as Record<string, unknown>)
        const failed = reply?.AppRequestFailed as { readonly code?: unknown } | undefined
        if (failed?.code === "app_update_required") {
          throw new AppViewAppUpdateRequiredError()
        }
        if (
          request && typeof request === "object" && "ClientAppView" in request
          && (request as { readonly ClientAppView?: Record<string, unknown> }).ClientAppView?.Open !== undefined
        ) {
          const openedDelivery = (reply?.ClientAppView as { readonly Opened?: Record<string, unknown> } | undefined)?.Opened
          if (openedDelivery && typeof openedDelivery === "object" && !("tier" in openedDelivery)) {
            tierMissing = true
          }
        }
        return reply
      },
      kernelOwner: kernelId,
      installationId,
      cache,
      admit,
      ...(onProgress ? { onProgress } : {}),
    })
    // The verified bytes are in memory; the delivery lease has done its job.
    await delivery.close().catch(() => undefined)
    if (delivery.descriptor.generation !== opened.generation) throw new Error("The App was updated while its view opened")
    const renew = () => link.send<Leased>({ CallUserAppView: { view_id: viewId, method: "chariox.lease", input: {} } })
    const held = async () => {
      const views = (await link.send<Listed>({ ListUserAppViews: {} })).UserAppViewsListed?.views
      if (!Array.isArray(views)) throw new Error("The machine did not list the App views")
      return views.some(view => view.view_id === viewId)
    }
    const leaseMs = grantedLeaseMs(await renew())
    if (leaseMs === null) throw new Error("The machine did not grant the view a lease")
    let lastRenewedAt = Date.now(), renewInFlight = false, beatAgain = false
    let markEnded = () => {}
    const endedSignal = new Promise<void>(resolve => { markEnded = resolve })
    // A closed or crashed tab never closes its view; the kernel ends it once nothing renews it, so renew well inside the lease.
    const end = () => {
      ended = true
      stopRenewing()
      markEnded()
    }
    const stale = () => Date.now() - lastRenewedAt >= leaseMs / 4
    const beat = async () => {
      if (ended) return
      // A wake while a beat is in flight (say a lease the reconnect drops unanswered) runs once more when it settles.
      if (renewInFlight) { beatAgain = true; return }
      renewInFlight = true
      try {
        // The transport carries requests again before the link's own reconnect backoff reports "ready", so a link that is
        // not ready still beats. After a missed beat (phone sleep, background throttle, an outage) or while the link is not
        // ready, the kernel may have reaped the view: ask ListUserAppViews (which never refuses) before a lease it would refuse.
        const status = link.status?.()
        if ((status && status.state !== "ready") || Date.now() - lastRenewedAt >= leaseMs / 2) {
          let stillHeld: boolean
          try { stillHeld = await held() } catch (error) {
            if (refusedByKernel(error)) end()
            return
          }
          if (ended) return
          if (!stillHeld) { end(); return }
        }
        // An answer without a lease (the kernel's own "no such view" or a call that found the view closed) says the view is gone;
        // so does a refusal. A dropped link says nothing and is retried at the next beat.
        const answer = await renew()
        if (grantedLeaseMs(answer) === null) end()
        else lastRenewedAt = Date.now()
      } catch (error) {
        if (refusedByKernel(error)) end()
      } finally {
        renewInFlight = false
        if (beatAgain) {
          beatAgain = false
          if (!ended && stale()) void beat()
        }
      }
    }
    const timer = setInterval(() => { void beat() }, leaseMs / 4)
    // Coming back (the tab shown again, the link ready, the transport resumed) checks the view at once, not at the next beat.
    const wake = () => { if (!ended && stale()) void beat() }
    const doc = typeof document !== "undefined" ? document : undefined
    const onVisibilityChange = () => { if (doc && !doc.hidden) wake() }
    const stopStatus = link.onStatus?.(status => { if (status.state === "ready") wake() }) ?? (() => {})
    const stopEvents = link.onEvent?.(record => {
      const event = (record as { readonly event?: unknown }).event
      if (event === "transport_resumed" || event === "transport_reconnect_completed") wake()
    }) ?? (() => {})
    doc?.addEventListener?.("visibilitychange", onVisibilityChange)
    stopRenewing = () => {
      clearInterval(timer)
      stopStatus()
      stopEvents()
      doc?.removeEventListener?.("visibilitychange", onVisibilityChange)
    }
    return {
      viewId,
      generation: opened.generation,
      bundle: delivery.bundle,
      trust: delivery.trust,
      tier: delivery.tier,
      ended: endedSignal,
      close,
      held,
      async call(method, input, options) {
        const operationId = options?.operation_id ?? options?.operationId
        const scopeId = options?.scope_id ?? options?.scopeId
        const expectedStateRevision = options?.expected_state_revision ?? options?.expectedStateRevision
        const draftRef = options?.draft_ref ?? options?.draftRef
        const requestedPrepareSave = options?.prepare_save ?? options?.prepareSave
        const hasHandoffOptions = Boolean(operationId || scopeId || expectedStateRevision || draftRef || requestedPrepareSave === true)
        const supportsHandoff = hasHandoffOptions ? await resolveAppViewHandoffSupport(link) : false
        const allowPrepareSave = requestedPrepareSave === true
          && method !== "chariox.lease"
          && method !== "view_changes"
          && Boolean(operationId)
          && Boolean(expectedStateRevision || draftRef)
        const response = await link.send<Called>({
          CallUserAppView: {
            view_id: viewId,
            method,
            input,
            ...(supportsHandoff && operationId ? { operation_id: operationId } : {}),
            ...(supportsHandoff && scopeId ? { scope_id: scopeId } : {}),
            ...(supportsHandoff && allowPrepareSave ? { prepare_save: true } : {}),
            ...(supportsHandoff && expectedStateRevision ? { expected_state_revision: expectedStateRevision } : {}),
            ...(supportsHandoff && draftRef ? { draft_ref: draftRef } : {}),
          },
        })
        if (response.AppRequestFailed) throw coded(String(response.AppRequestFailed.code ?? "CALL_FAILED"), "The App could not run this call")
        const outcome = response.UserAppViewCallResult
        if (!outcome) throw new Error("The machine did not answer the call")
        if (outcome.error) throw coded(String(outcome.error.code), String(outcome.error.message))
        lastRenewedAt = Date.now()
        return outcome.result
      },
    }
  } catch (error) {
    await close().catch(() => undefined)
    if (tierMissing) {
      const status = link.status?.()
      let knownProtocol: number | null = status?.state === "ready" && typeof status.protocol === "number"
        ? status.protocol
        : (probedProtocolCache.get(link) ?? null)
      if (knownProtocol === null && status?.state === "ready" && status.protocol === null) {
        await resolveAppViewHandoffSupport(link).catch(() => undefined)
        knownProtocol = probedProtocolCache.get(link) ?? null
      }
      throw new AppViewMachineUpdateRequiredError(knownProtocol)
    }
    throw error
  }
}
