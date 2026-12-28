// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { RelayAccessEndedError, KernelNeedsUpdate, requireWebKernelProtocol, withRetryJitter, type KernelEventRecord, type KernelEventSource, type KernelId, type KernelLink, type KernelLinkStatus, type KernelRequest, type KernelResourceRefusal, type KernelResourceWatch, type KernelSendOptions, type RelayAccess, type RelayGrant } from "@chariox/terminal-domain"
import type { BrowserKernelBootstrap } from "@chariox/kernel-transport/browser-kernel-client"
import type { KernelEventContext } from "@chariox/kernel-transport/browser-kernel-subscriptions"

/** The part of `BrowserKernelClient` a link uses; tests stand in for the transport with it. */
export interface KernelLinkClient {
  readonly localDaemonProtocolVersion: number | undefined
  /** The kernel's machine display name, known once protocol discovery answers `RelayStatus`. */
  readonly machineName?: string | null
  /** The kernel's relay public key, known once the control connection is open. */
  readonly relayPublicKey?: string | null
  connect(): Promise<void>
  readProtocol(): Promise<void>
  send<TResponse>(request: KernelRequest, options?: KernelSendOptions): Promise<TResponse>
  onKernelEvent(handler: (event: KernelEventRecord, context?: KernelEventContext) => void): () => void
  onControlTransportLost(listener: () => void): () => void
  subscribeToKernelEvents(sessionId: string, attachmentId: string, options?: { readonly terminalOutput?: boolean; readonly processSamples?: boolean }): Promise<void>
  unsubscribeFromKernelEvents(sessionId: string, attachmentId: string): Promise<void>
  subscribeToRoomList(): Promise<void>
  watchKernelResources(watches: readonly KernelResourceWatch[]): Promise<readonly KernelResourceRefusal[]>
  openUiSurface?(): Promise<string>
  close(): Promise<void>
}

/** The device's network as the browser reports it. */
export interface DeviceNetwork {
  online(): boolean
  onChange(listener: () => void): () => void
}

const browserNetwork: DeviceNetwork = {
  online: () => globalThis.navigator?.onLine !== false,
  onChange(listener) {
    globalThis.addEventListener?.("online", listener); globalThis.addEventListener?.("offline", listener)
    return () => { globalThis.removeEventListener?.("online", listener); globalThis.removeEventListener?.("offline", listener) }
  },
}

/**
 * Requests that change nothing in the kernel, by the kernel's own names for them (OSS local_request_metadata.rs: relay.status, config.get,
 * provider_account.usage_snapshot.get, remote_machine.list, room_list.public_snapshot.get, client.catalog_snapshot.get, workspace.worktree.list,
 * agent.usage_snapshot.get, agent.extension.audit, kernel_access.list, daemon.health.get, session.state.get, session.history.outline,
 * remote_jobs.policy.get). Relay round trips (webperf-r18): asked while the kernel's status is on its way, they are written at once beside
 * it instead of one round trip later; an answer counts only once the status confirms the protocol the page assumed.
 */
const readsBeforeStatus = new Set(["RelayStatus", "GetUserConfig", "GetProviderUsageSnapshot", "ListRemoteMachines", "GetRoomListSnapshot", "GetClientCatalogSnapshot", "ListWorkspaceWorktrees", "GetAgentUsageSnapshot", "ListHomeExtensionAudit", "ListKernelAccessGrants", "GetDaemonHealth", "GetSessionState", "GetSessionHistoryOutline", "GetRemoteJobPolicy"])
const readBeforeStatus = (request: KernelRequest) => { const names = Object.keys(request ?? {}); return names.length === 1 && readsBeforeStatus.has(names[0]!) }
/**
 * The Room's attach (session.view.attach) is what the first transcript waits for, so it goes out with the status too.
 * It makes a view attachment: whenever its answer will not be used (another protocol, a kernel too old, the page leaving or the link
 * closing before the status answers) that attachment is detached at once, so nothing reaches the screen and nothing stays behind.
 */
const attachBeforeStatus = (request: KernelRequest) => { const names = Object.keys(request ?? {}); return names.length === 1 && names[0] === "AttachSessionView" }
const attachmentOf = (answer: unknown) => { const id = (answer as { SessionViewAttached?: { attachment?: { id?: unknown } } } | null)?.SessionViewAttached?.attachment?.id; return typeof id === "string" ? id : null }
/** How long a link giving up waits for an early attach still on its way, so it can detach it. */
const earlyAttachWaitMs = 2_000
/** Review c#788: the detach of an early attachment is cleanup; its answer is awaited at most this long (not the request default). */
const earlyDetachWaitMs = 2_000
const browserPageHide = (listener: () => void) => { globalThis.addEventListener?.("pagehide", listener); return () => { globalThis.removeEventListener?.("pagehide", listener) } }

/** The first pause between attempts to bring a lost control connection back; each failed attempt doubles it. */
export const controlReconnectDelayMs = 3_000
/** The longest pause: a relay that dropped the connection is asked again at least this often, and no more often once it keeps refusing. */
export const controlReconnectCeilingMs = 60_000

/**
 * A `KernelLink` over the browser relay transport. The control plane's
 * `RelayAccess` grants the relay and token and is asked again before the
 * token expires; the transport itself is the kernel client's.
 * When the control connection is lost the link says so and keeps trying to
 * bring it back, so its owner never sees a stale "ready".
 */
export function openBrowserKernelLink<TClient extends KernelLinkClient>(kernelId: KernelId, deps: {
  readonly relayAccess: RelayAccess<RelayGrant>
  readonly publicKeyThumbprint: () => Promise<string>
  readonly createClient: (bootstrap: BrowserKernelBootstrap, refreshBootstrap: () => Promise<BrowserKernelBootstrap>) => TClient
  readonly reconnectDelayMs?: number
  readonly reconnectCeilingMs?: number
  /** Spreads the pauses so links that lost the relay together do not come back together; a fraction in [0, 1). */
  readonly random?: () => number
  /**
   * The link only joins a pairing link: a self-hosted kernel refuses every other request from this key until the
   * join, so readiness is the relay connection alone.
   */
  readonly pairing?: boolean
  readonly network?: DeviceNetwork
  /** The page going away (pagehide); the browser's own by default. */
  readonly pageHide?: (listener: () => void) => () => void
}): KernelLink & { readonly client: Promise<TClient>; readonly localDaemonProtocolVersion: number | undefined } {
  let current: KernelLinkStatus = { state: "connecting" }
  let closed = false
  let cancelConnection: () => void = () => {}
  const cancelled = new Promise<never>((_resolve, reject) => { cancelConnection = () => reject(new Error("kernel link closed")) })
  let created: TClient | null = null
  let reconnectTimer: ReturnType<typeof setTimeout> | null = null
  let attempting = false
  // Event/inventory lane recovery arrived while a stale reconnect attempt was in flight: retry once at once if that attempt fails.
  let retryImmediately = false
  // Reconnects that failed in a row: each waits twice as long as the one before, up to the ceiling.
  let failedReconnects = 0
  const network = deps.network ?? browserNetwork
  /** Early attaches whose status is not confirmed yet: each settles to the attachment it made (or null). */
  const earlyAttaches = new Set<Promise<string | null>>()
  /** Their attachments, once known: the ones a leaving page detaches. */
  const earlyAttachments = new Set<string>()
  const detach = (transport: KernelLinkClient, id: string) => {
    earlyAttachments.delete(id)
    let timer: ReturnType<typeof setTimeout> | undefined
    const answered = transport.send({ DetachFromSession: { attachment_id: id } }, { timeoutMs: earlyDetachWaitMs }).then(() => {}, () => {})
    return Promise.race([answered, new Promise<void>(resolve => { timer = setTimeout(resolve, earlyDetachWaitMs) })]).finally(() => clearTimeout(timer))
  }
  /** Detaches every early attachment, waiting a bounded time for attaches still on their way. */
  const detachEarly = async (transport: KernelLinkClient) => {
    const pending = [...earlyAttaches]
    earlyAttaches.clear()
    if (pending.length === 0 && earlyAttachments.size === 0) return
    let timer: ReturnType<typeof setTimeout> | undefined
    const made = await Promise.race([Promise.all(pending), new Promise<(string | null)[]>(resolve => { timer = setTimeout(() => resolve([]), earlyAttachWaitMs) })])
    clearTimeout(timer)
    const ids = new Set([...earlyAttachments, ...made.filter((id): id is string => id !== null)])
    await Promise.all([...ids].map(id => detach(transport, id)))
  }
  // A page leaving before the kernel's status answers detaches what an early attach made; the request starts at once, in the event.
  const stopPageHide = (deps.pageHide ?? browserPageHide)(() => { if (created) for (const id of [...earlyAttachments]) void detach(created, id) })
  // The device's own report that it has no network: the link is certainly down, the kernel not known to be gone.
  const offline = () => network.online() ? {} : { networkOffline: true as const }
  const statusListeners = new Set<(status: KernelLinkStatus) => void>()
  const eventHandlers = new Set<(event: KernelEventRecord, source?: KernelEventSource) => void>()
  const isTerminal = (state: KernelLinkStatus["state"]) => state === "unreachable" || state === "access-expired" || state === "needs-update"
  const setStatus = (next: KernelLinkStatus) => {
    if (closed) return
    // A reconnect that keeps failing counts from the first loss.
    const status: KernelLinkStatus = next.state === "reconnecting" ? { ...next, since: current.state === "reconnecting" ? current.since ?? Date.now() : Date.now() } : next
    current = status
    for (const listener of statusListeners) listener(status)
  }
  const grant = async () => {
    if (closed) throw new Error("kernel link closed")
    const publicKeyThumbprint = await deps.publicKeyThumbprint()
    if (closed) throw new Error("kernel link closed")
    try {
      return await deps.relayAccess.grant({ targetDaemonId: kernelId, publicKeyThumbprint }) as BrowserKernelBootstrap
    } catch (error) {
      if (error instanceof RelayAccessEndedError) setStatus(lost(error))
      throw error
    }
  }
  const errorReason = (error: unknown) => error instanceof Error ? error.message : String(error)
  /** A kernel too old for this web will not get newer by trying again: it says so once and the link stops. */
  const lost = (error: unknown): KernelLinkStatus => error instanceof RelayAccessEndedError ? { state: "access-expired", issuer: deps.relayAccess.issuer } : error instanceof KernelNeedsUpdate ? { state: "needs-update", protocol: error.protocol } : { state: "unreachable", reason: errorReason(error) }
  const attempt = async <T,>(pending: Promise<T>): Promise<T> => {
    let timer: ReturnType<typeof setTimeout> | undefined
    try {
      return await Promise.race([pending, cancelled, new Promise<never>((_resolve, reject) => {
        timer = setTimeout(() => reject(new Error("The kernel connection attempt timed out.")), 10_000)
      })])
    } finally { clearTimeout(timer) }
  }
  const connect = async (transport: KernelLinkClient, opened?: () => void) => {
    await attempt(transport.connect())
    opened?.()
    // The kernel's status proves both readiness and protocol, for every control plane.
    if (!deps.pairing) await attempt(transport.readProtocol())
    if (!deps.pairing) requireWebKernelProtocol(transport.localDaemonProtocolVersion)
  }
  const reconnect = (transport: KernelLinkClient) => {
    if (reconnectTimer) clearTimeout(reconnectTimer)
    reconnectTimer = null
    if (closed || attempting || isTerminal(current.state)) return
    attempting = true
    retryImmediately = false
    connect(transport).then(
      () => {
        attempting = false
        if (closed || isTerminal(current.state)) return
        failedReconnects = 0
        retryImmediately = false
        const protocol = transport.localDaemonProtocolVersion ?? null
        const machineName = transport.machineName
        if (current.state !== "ready" || current.protocol !== protocol || (current.machineName ?? null) !== (machineName ?? null)) setStatus({ state: "ready", protocol, ...(machineName ? { machineName } : {}) })
      },
      error => {
        attempting = false
        if (closed || isTerminal(current.state)) return
        if (error instanceof KernelNeedsUpdate || error instanceof RelayAccessEndedError) { retryImmediately = false; setStatus(lost(error)); return }
        // A machine slow to answer over a connection that still stands is asked again; its views keep what they have.
        if (current.state !== "ready") setStatus({ state: "reconnecting", reason: errorReason(error), attemptFailed: true, ...offline() })
        if (closed || attempting || reconnectTimer !== null || isTerminal(current.state)) return
        if (retryImmediately) { retryImmediately = false; reconnect(transport); return }
        const pause = Math.min((deps.reconnectDelayMs ?? controlReconnectDelayMs) * 2 ** Math.min(failedReconnects++, 10), deps.reconnectCeilingMs ?? controlReconnectCeilingMs)
        reconnectTimer = setTimeout(() => reconnect(transport), withRetryJitter(pause, deps.random))
      },
    )
  }
  /** The first relay connection is open (the kernel's status may still be on its way): reads can be written from here on. */
  let open: (transport: TClient) => void = () => {}
  let refuseOpen: (error: unknown) => void = () => {}
  const opened = new Promise<TClient>((resolve, reject) => { open = resolve; refuseOpen = reject })
  void opened.catch(() => {})
  const client = (async () => {
    const bootstrap = await attempt(grant())
    if (closed) throw new Error("kernel link closed")
    // Kept apart from the connection promise so a failed or cancelled connect still disposes it.
    const transport = created = deps.createClient(bootstrap, grant)
    const transportProvedRecovery = (event: KernelEventRecord): boolean =>
      event.event === "transport_resumed"
      || event.event === "transport_reconnect_completed"
      || event.event === "transport_subscription_dropped"
      || (event.event === "transport_closed" && (event as { readonly subscriptionDropped?: unknown }).subscriptionDropped === true)
    transport.onKernelEvent((event, context) => {
      const source = context?.scope === "session" ? { attachmentId: context.attachmentId } : undefined
      for (const handler of eventHandlers) handler(event, source)
      // The machine's own subscriptions start over when its kernel restarted behind a relay that stayed up: it may be another version now.
      if (event.event === "transport_resumed" && !source && context?.scope !== "ui_surface" && (event as { readonly source?: unknown }).source !== "device_unlocked" && current.state === "ready") reconnect(transport)
      // When the event or inventory lane already proved the relay and kernel are back (resumed, or rejected a reaped subscription),
      // wake a backed-off control reconnect immediately instead of leaving the Room offline until the backoff timer expires.
      else if (!closed && current.state === "reconnecting" && transportProvedRecovery(event)) {
        if (attempting) retryImmediately = true
        else reconnect(transport)
      }
    })
    transport.onControlTransportLost(() => {
      if (closed) return
      if (current.state !== "ready" && current.state !== "reconnecting") return
      if (current.state === "reconnecting" && (reconnectTimer || attempting)) return
      setStatus({ state: "reconnecting", reason: "The connection to the relay was lost.", ...offline() })
      reconnect(transport)
    })
    await Promise.race([connect(transport, () => open(transport)), cancelled])
    return transport
  })()
  void client.catch(refuseOpen)
  client.then(
    connected => setStatus({ state: "ready", protocol: connected.localDaemonProtocolVersion ?? null, ...(connected.machineName ? { machineName: connected.machineName } : {}) }),
    error => {
      if (reconnectTimer) clearTimeout(reconnectTimer)
      reconnectTimer = null
      setStatus(lost(error))
      const transport = created
      void (transport ? detachEarly(transport) : Promise.resolve()).finally(() => transport?.close())
    },
  )
  // Offline is said at once; back online, the link tries again now instead of after its retry pause.
  const stopNetwork = network.onChange(() => {
    if (closed || !created) return
    if (!network.online()) {
      if (current.state === "ready" || current.state === "reconnecting") setStatus({ state: "reconnecting", reason: "This device is offline.", networkOffline: true })
      return
    }
    if (attempting || current.state !== "reconnecting") return
    reconnect(created)
  })
  return {
    client,
    get localDaemonProtocolVersion() { return created?.localDaemonProtocolVersion },
    kernelId,
    async send<TResponse>(request: KernelRequest, options?: KernelSendOptions) {
      try {
        const attach = attachBeforeStatus(request)
        if (!deps.pairing && current.state === "connecting" && (attach || readBeforeStatus(request))) {
          const transport = await Promise.race([opened, client])
          const assumed = transport.localDaemonProtocolVersion
          const early = transport.send<TResponse>(request, options)
          void early.catch(() => {})
          let made: Promise<string | null> | null = null
          if (attach) {
            // Known while its status is unconfirmed, the attachment is one a leaving page detaches.
            const settled: Promise<string | null> = early.then(attachmentOf, () => null).then(id => { if (id && earlyAttaches.has(settled)) earlyAttachments.add(id); return id })
            earlyAttaches.add(settled)
            made = settled
          }
          // A kernel too old for this web fails here as Needs update, exactly as before; the early answer never reaches the page
          // (and its attachment is detached before the link closes).
          await client
          if (made) earlyAttaches.delete(made)
          if (transport.localDaemonProtocolVersion === assumed) {
            if (made) { const id = await made; if (id) earlyAttachments.delete(id) }
            return await early
          }
          // Another protocol than assumed: the early answer is never used (an early attachment is detached); the request is asked
          // again the status-first way.
          if (made) { const id = await made; if (id) await detach(transport, id) }
        }
        return await (await client).send<TResponse>(request, options)
      } catch (error) {
        // The transport retires a relay authorization it could not renew; the advice depends on who issued it.
        if (error instanceof Error && error.message.includes("relay authorization expired")) {
          if (deps.relayAccess.issuer === "cloud") setStatus({ state: "reconnecting", reason: error.message, ...offline() })
          else setStatus({ state: "access-expired", issuer: deps.relayAccess.issuer })
        }
        throw error
      }
    },
    onEvent(handler) { eventHandlers.add(handler); return () => { eventHandlers.delete(handler) } },
    async watchSession(roomId, attachmentId, options) { await (await client).subscribeToKernelEvents(roomId, attachmentId, options) },
    async unwatchSession(roomId, attachmentId) { await (await client).unsubscribeFromKernelEvents(roomId, attachmentId) },
    async watchRoomList() { await (await client).subscribeToRoomList() },
    async watchResources(watches) { return await (await client).watchKernelResources(watches) },
    async relayPublicKey() { return (await client).relayPublicKey ?? null },
    async openUiSurface() {
      const linked = await client
      if (!linked.openUiSurface) throw new Error("this kernel link has no UI surface subscription")
      return await linked.openUiSurface()
    },
    status: () => current,
    onStatus(listener) { statusListeners.add(listener); return () => { statusListeners.delete(listener) } },
    async close() {
      closed = true
      stopNetwork()
      stopPageHide()
      if (reconnectTimer) clearTimeout(reconnectTimer)
      reconnectTimer = null
      statusListeners.clear()
      eventHandlers.clear()
      // An early attach whose status never answered leaves nothing behind.
      if (created && (earlyAttaches.size || earlyAttachments.size)) await detachEarly(created)
      cancelConnection()
      await created?.close()
      await client.catch(() => null)
    },
  }
}
