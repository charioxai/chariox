// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import { screenSignalProtocol } from "./browser-kernel-direct-signal.js"
import { relayResponseInProgress, relayResponseRemainingGraceMs } from './browser-relay-frame-transport.js'
import { parseFrame, redactedRelayUrl } from "./browser-kernel-transport.js"
import { isKernelTargetAwayMessage } from "./browser-kernel-errors.js"
import type { KernelTargetPresence } from "./browser-kernel-target-presence.js"
import type { KernelSocketLane } from "./browser-kernel-request-correlation.js"
import { BrowserKernelRenewalDeniedError } from "./browser-kernel-bootstrap-state.js"
import {
  openBrowserKernelWebSocket,
  requestBrowserKernelSocketClose,
  type BrowserKernelSocketLog,
  type OpenBrowserKernelWebSocketInput,
} from "./browser-kernel-socket-connector.js"
import {
  hasExpiredTurnCredentials,
  resolveRelayIceServersForEndpoint,
} from "./browser-kernel-data-channel.js"
import type { OpenLocalSocketInput } from "./browser-kernel-local-direct.js"
import type {
  RelayTarget,
  RelayConnectedFrame,
  RelayIceServer,
  SocketCloseDiagnostic,
} from "./browser-kernel-transport.js"
import {
  BrowserAuthenticationGenerationFence,
  type BrowserAuthenticationGeneration,
  staleBrowserAuthenticationGenerationMessage,
} from "./browser-authentication-generation.js"

type OpenSocket = (input: OpenBrowserKernelWebSocketInput) => Promise<WebSocket>
type OpenLocalSocket = (input: OpenLocalSocketInput) => Promise<WebSocket | null>
type LaneCallbacks = Pick<OpenBrowserKernelWebSocketInput, "onConnected" | "onActivity" | "onMessage" | "onClosed">
/** A direct socket proven while the relay still carries its lane; the next open of the lane adopts it. */
type StagedLocal = {
  readonly socket: WebSocket
  readonly publicKey: string
  readonly controller: AbortController
  readonly authenticationGeneration: BrowserAuthenticationGeneration
  readonly adopt: (callbacks: LaneCallbacks) => void
}

type StagedRelay = {
  readonly socket: WebSocket
  readonly publicKey: string
  readonly relayUrl: string
  readonly admittedExpiryMs: number
  readonly authenticationGeneration: BrowserAuthenticationGeneration
  readonly adopt: (callbacks: LaneCallbacks) => void
}

const endpointFailureCooldownMs = 30_000
const staleConnectionAttemptMessage = "stale browser websocket connection attempt"
const directOnlyUnavailableMessage = "kernel unreachable"

export class BrowserKernelSocketLifecycle {
  private readonly localLanes = new Set<KernelSocketLane>()
  private transportEpoch = 0
  private localAttemptTail: Promise<void> = Promise.resolve()
  private readonly localAttempts = new Map<KernelSocketLane, AbortController>()
  private readonly yieldedLocal = new Set<KernelSocketLane>()
  private readonly staged = new Map<KernelSocketLane, StagedLocal>()
  private readonly stagedRelay = new Map<KernelSocketLane, StagedRelay>()
  private readonly relayUrlByLane = new Map<KernelSocketLane, string>()
  private readonly renewals = new Map<KernelSocketLane, {
    readonly socket: WebSocket
    readonly generation: number
    readonly authenticationGeneration: BrowserAuthenticationGeneration
    readonly target: RelayTarget
    readonly publicKey: string
    readonly expiresAtMs: number
    readonly finish: (error?: Error) => void
  }>()
  private readonly admittedExpiries = new Map<KernelSocketLane, number>()
  private controlSocket: WebSocket | null = null
  private eventSocket: WebSocket | null = null
  private inventoryEventSocket: WebSocket | null = null
  private controlConnectPromise: Promise<WebSocket> | null = null
  private eventConnectPromise: Promise<WebSocket> | null = null
  private inventoryEventConnectPromise: Promise<WebSocket> | null = null
  private controlDaemonPublicKey: string | null = null
  private eventDaemonPublicKey: string | null = null
  private inventoryEventDaemonPublicKey: string | null = null
  private bootstrapRefreshPromise: Promise<void> | null = null
  private bootstrapRefreshPromiseAuthenticationGeneration: BrowserAuthenticationGeneration | null = null
  private controlConnectionGeneration = 0
  private eventConnectionGeneration = 0
  private inventoryEventConnectionGeneration = 0
  private controlSocketAuthenticationGeneration: BrowserAuthenticationGeneration | null = null
  private eventSocketAuthenticationGeneration: BrowserAuthenticationGeneration | null = null
  private inventoryEventSocketAuthenticationGeneration: BrowserAuthenticationGeneration | null = null
  private controlConnectAuthenticationGeneration: BrowserAuthenticationGeneration | null = null
  private eventConnectAuthenticationGeneration: BrowserAuthenticationGeneration | null = null
  private inventoryEventConnectAuthenticationGeneration: BrowserAuthenticationGeneration | null = null
  private observedAuthenticationGeneration: BrowserAuthenticationGeneration
  private readonly authenticationGeneration: BrowserAuthenticationGenerationFence
  private nextConnectionAttempt = 1
  private readonly endpointFailureCooldowns = new Map<string, number>()
  private readonly carrierHandoffGenerations = new Map<KernelSocketLane, { readonly fenced: number; readonly expected: number }>()
  private relayIceServers: readonly RelayIceServer[] = []

  constructor(private readonly dependencies: {
    readonly refreshBootstrap: (authenticationGeneration?: BrowserAuthenticationGeneration) => Promise<void>
    readonly refreshBootstrapAfterFailure?: () => Promise<void>
    /** Holds relay connects while the kernel is restarting instead of opening refused sockets. */
    readonly targetPresence?: KernelTargetPresence
    readonly onTargetReturned?: () => void
    /** Fired when a relay or direct close frame announces a kernel hot reload. */
    readonly onKernelReload?: () => void
    readonly relayUrl: () => string
    readonly relayUrls?: () => readonly string[]
    readonly relayToken: () => string
    readonly relayTokenExpiresAtMs?: () => number
    readonly requireRelayTarget: () => RelayTarget
    readonly safeRelayTarget: () => RelayTarget
    readonly logTransport: BrowserKernelSocketLog
    readonly onCarrierChanged?: () => void
    readonly onLocalReady?: () => void
    /** The direct carrier failed: its lanes are already retired and move to the relay like a carrier switch. */
    readonly onLocalCarrierLost?: (message: string) => void
    readonly onActivity?: (lane: KernelSocketLane) => void
    readonly onMessage: (data: unknown, lane: KernelSocketLane, receivedAt?: number) => void
    readonly onClosed: (
      lane: KernelSocketLane,
      message: string,
      diagnostic: SocketCloseDiagnostic,
    ) => void
    readonly onAdmitted?: (lane: KernelSocketLane) => void
    readonly onControlAdmissionSent?: (socket: WebSocket) => void
    readonly onControlConnected?: (socket: WebSocket, publicKey: string) => void
    readonly onAdmissionChanged?: () => void
    readonly openSocket?: OpenSocket
    /** Direct carrier tried before the relay; null means use the relay. */
    readonly openLocalSocket?: OpenLocalSocket
    /** The developer tool's Direct only: a lane that cannot go direct fails instead of using the relay. */
    readonly directOnly?: () => boolean
    /** Whether the user's carrier choice and the kernel still allow direct now. */
    readonly directAllowed?: () => boolean
    /** Row 252/300: open the relay immediately on cold start and upgrade to direct in the background. */
    readonly startOnRelayFirst?: () => boolean
    readonly localDaemonProtocolVersion?: () => number | undefined
    readonly nowMs?: () => number
    readonly authenticationGeneration?: BrowserAuthenticationGenerationFence
  }) {
    this.authenticationGeneration = dependencies.authenticationGeneration ?? new BrowserAuthenticationGenerationFence()
    this.observedAuthenticationGeneration = this.authenticationGeneration.current()
  }

  async ensure(lane: KernelSocketLane): Promise<WebSocket> {
    const authenticationGeneration = this.currentAuthenticationGeneration()
    const existing = this.socketForLane(lane)
    if (
      existing?.readyState === WebSocket.OPEN
      && this.socketAuthenticationGenerationForLane(lane) === authenticationGeneration
    ) {
      return existing
    }
    if (existing) {
      const sameAuthentication = this.socketAuthenticationGenerationForLane(lane) === authenticationGeneration
      this.clear(lane)
      requestBrowserKernelSocketClose(existing, lane, "retire unavailable socket", this.dependencies.logTransport)
      // ensure() can observe CLOSING before the browser delivers close. Clearing
      // fences that callback, so report retirement now to replay pending work.
      // Work authorized by an older identity must remain fenced instead.
      if (sameAuthentication) {
        this.dependencies.onClosed(lane, "relay socket retired before close callback", { wasClean: false })
      }
    }
    const currentConnect = this.connectPromiseForLane(lane)
    if (
      currentConnect
      && this.connectAuthenticationGenerationForLane(lane) === authenticationGeneration
    ) {
      return currentConnect
    }
    if (currentConnect) {
      this.setConnectPromise(lane, null)
    }
    const nextConnect = this.open(
      lane,
      this.connectionGenerationForLane(lane),
      authenticationGeneration,
    )
    this.setConnectPromise(lane, nextConnect, authenticationGeneration)
    return nextConnect
  }

  advanceAuthenticationGeneration(generation: BrowserAuthenticationGeneration): void {
    this.authenticationGeneration.advanceTo(generation)
    if (generation <= this.observedAuthenticationGeneration) {
      return
    }
    this.observedAuthenticationGeneration = generation
    this.carrierHandoffGenerations.clear()
    for (const attempt of this.localAttempts.values()) attempt.abort()
    this.yieldedLocal.clear()
    this.dropStaged()
    this.dropStagedRelay()
    // Do not let a request started after recovery join a refresh authorized for
    // the previous identity. The old promise is left in flight; its completion
    // is fenced by both promise identity and authentication generation.
    this.bootstrapRefreshPromise = null
    this.bootstrapRefreshPromiseAuthenticationGeneration = null
  }

  daemonPublicKey(lane: KernelSocketLane): string | null {
    if (lane === "control") return this.controlDaemonPublicKey
    if (lane === "inventory_event") return this.inventoryEventDaemonPublicKey
    return this.eventDaemonPublicKey
  }

  isReceivingResponse(lane: KernelSocketLane = "control", graceMs?: number): boolean {
    return this.isOpen(lane) && relayResponseInProgress(this.socketForLane(lane), graceMs)
  }

  receivingResponseRemainingGraceMs(lane: KernelSocketLane = "control", graceMs?: number): number | null {
    return this.isOpen(lane) ? relayResponseRemainingGraceMs(this.socketForLane(lane), graceMs) : null
  }

  isOpen(lane: KernelSocketLane): boolean {
    return this.socketForLane(lane)?.readyState === WebSocket.OPEN
  }

  isCurrentOpen(lane: KernelSocketLane): boolean {
    return this.isOpen(lane)
      && this.socketAuthenticationGenerationForLane(lane) === this.authenticationGeneration.current()
  }

  // a newer grant on one lane cannot extend another.
  admittedExpiryMs(): number {
    return Math.min(...[...this.admittedExpiries].filter(([lane]) => this.isOpen(lane)
      && this.socketAuthenticationGenerationForLane(lane) === this.authenticationGeneration.current()).map(([, expiry]) => expiry))
  }

  carrier(lane: KernelSocketLane): "local" | "relay" | null {
    return this.isOpen(lane) ? (this.localLanes.has(lane) ? "local" : "relay") : null
  }

  activeSocket(lane: KernelSocketLane): WebSocket | null {
    const socket = this.socketForLane(lane)
    return socket?.readyState === WebSocket.OPEN ? socket : null
  }

  stagedSocket(lane: KernelSocketLane): WebSocket | null {
    const staged = this.staged.get(lane)
    return staged && staged.socket.readyState === WebSocket.OPEN ? staged.socket : null
  }

  stagedDaemonPublicKey(lane: KernelSocketLane): string | null {
    const staged = this.staged.get(lane)
    return staged && staged.socket.readyState === WebSocket.OPEN ? staged.publicKey : null
  }

  stagedRelaySocket(lane: KernelSocketLane): WebSocket | null {
    const staged = this.stagedRelay.get(lane)
    return staged && staged.socket.readyState === WebSocket.OPEN ? staged.socket : null
  }

  cachedRelayIceServers(): readonly RelayIceServer[] {
    return this.relayIceServers
  }

  activeRelayUrls(): readonly string[] {
    return this.relayUrlsForAttempt()
  }

  clear(lane: KernelSocketLane): void {
    const hadCarrier = this.socketForLane(lane) !== null || this.localLanes.has(lane)
    this.carrierHandoffGenerations.delete(lane)
    const localAttempt = this.localAttempts.get(lane)
    this.localAttempts.delete(lane)
    this.yieldedLocal.delete(lane)
    localAttempt?.abort()
    this.localLanes.delete(lane)
    this.relayUrlByLane.delete(lane)
    this.renewals.get(lane)?.finish(new Error("relay renewal socket retired"))
    this.advanceConnectionGeneration(lane)
    this.setSocket(lane, null)
    this.setDaemonPublicKey(lane, null)
    this.setSocketAuthenticationGeneration(lane, null)
    this.setConnectPromise(lane, null)
    // Suspending an already empty inventory lane must not trigger another render.
    if (hadCarrier) this.dependencies.onCarrierChanged?.()
    this.admittedExpiries.delete(lane)
    this.dependencies.onAdmissionChanged?.()
  }

  // repeat client_connect on the admitted sockets;
  // subscriptions, encryption keys and pending commands remain attached.
  async renewAuthorization(token: string, expiresAtMs = this.dependencies.relayTokenExpiresAtMs?.() ?? Number.POSITIVE_INFINITY): Promise<void> {
    await Promise.all((["control", "event", "inventory_event"] as const).map(async (lane) => {
      const connecting = this.connectPromiseForLane(lane)
      if (connecting) await connecting
      const socket = this.socketForLane(lane)
      if (!socket || socket.readyState !== WebSocket.OPEN || this.localLanes.has(lane)) return
      const generation = this.connectionGenerationForLane(lane)
      const authenticationGeneration = this.currentAuthenticationGeneration()
      const publicKey = this.daemonPublicKey(lane)
      if (!publicKey || this.renewals.has(lane)) throw new Error("relay renewal already pending or unbound")
      const target = this.dependencies.requireRelayTarget()
      await new Promise<void>((resolve, reject) => {
        let settled = false
        const timeout = setTimeout(() => finish(new Error("relay renewal acknowledgement timed out")), 10_000)
        const finish = (error?: Error) => {
          if (settled) return
          settled = true
          clearTimeout(timeout)
          if (this.renewals.get(lane)?.finish === finish) this.renewals.delete(lane)
          if (error) reject(error)
          else resolve()
        }
        this.renewals.set(lane, { socket, generation, authenticationGeneration, target, publicKey, expiresAtMs, finish })
        try {
          socket.send(JSON.stringify({ kind: "client_connect", auth_token: token, target }))
        } catch {
          finish(new Error("relay renewal send failed"))
        }
      })
    }))
  }

  handleRenewalAcknowledgement(frame: RelayConnectedFrame, lane: KernelSocketLane): boolean {
    const renewal = this.renewals.get(lane)
    if (!renewal) return false
    if (
      this.socketForLane(lane) !== renewal.socket
      || !this.isCurrentGeneration(lane, renewal.generation, renewal.authenticationGeneration)
      || frame.daemon_public_key !== renewal.publicKey
      || frame.target?.daemon_id !== renewal.target.daemon_id
    ) {
      renewal.finish(new BrowserKernelRenewalDeniedError("relay renewal acknowledgement changed kernel binding"))
    } else {
      const issuingRelayUrl = this.relayUrlByLane.get(lane)
      if (frame.ice_servers && frame.ice_servers.length > 0) {
        this.recordRelayIceServers(frame.ice_servers, issuingRelayUrl)
      }
      this.admittedExpiries.set(lane, renewal.expiresAtMs)
      renewal.finish()
      this.dependencies.onAdmissionChanged?.()
      this.dependencies.onAdmitted?.(lane)
    }
    return true
  }

  private recordRelayIceServers(
    iceServers: readonly RelayIceServer[] | undefined,
    issuingRelayUrl?: string,
  ): void {
    if (!iceServers || iceServers.length === 0) return
    this.relayIceServers = issuingRelayUrl
      ? resolveRelayIceServersForEndpoint(issuingRelayUrl, iceServers)
      : iceServers
  }

  private async freshIceServers(): Promise<readonly RelayIceServer[]> {
    const nowMs = this.dependencies.nowMs?.() ?? Date.now()
    // A cold direct screen needs no relay. Drop stale entries below and
    // use any fresh settings already delivered by the control plane.
    const directSignal = (this.dependencies.localDaemonProtocolVersion?.() ?? 0) >= screenSignalProtocol
    if (!directSignal && hasExpiredTurnCredentials(this.relayIceServers, nowMs)) {
      const hasOpenRelay = (["control", "event", "inventory_event"] as const).some(
        (lane) => this.isOpen(lane) && !this.localLanes.has(lane),
      )
      if (hasOpenRelay) {
        try {
          await this.renewAuthorization(this.dependencies.relayToken())
        } catch {
          // Best-effort refresh; expired TURN entries are still filtered below.
        }
      } else {
        await this.reacquireIceServersViaRelay()
      }
    }
    const afterMs = this.dependencies.nowMs?.() ?? Date.now()
    return this.relayIceServers.filter(
      (entry) => entry.expires_at_ms === undefined || entry.expires_at_ms > afterMs + 15_000,
    )
  }

  /**
   * Acquires fresh TURN/STUN ICE credentials via a short-lived relay handshake
   * when all currently serving lanes are direct (so in-place relay renewal has
   * no open relay lane to use). Never touches or retires serving direct lanes.
   */
  private async reacquireIceServersViaRelay(): Promise<void> {
    const authenticationGeneration = this.currentAuthenticationGeneration()
    try {
      await this.refreshBootstrap(authenticationGeneration)
      this.assertCurrentAuthenticationGeneration(authenticationGeneration)
    } catch {
      return
    }
    const openSocket = this.dependencies.openSocket ?? openBrowserKernelWebSocket
    const relayUrls = this.relayUrlsForAttempt()
    for (const relayUrl of relayUrls) {
      let socket: WebSocket | null = null
      let captured = false
      try {
        socket = await openSocket({
          lane: "control",
          relayUrl,
          relayToken: this.dependencies.relayToken(),
          target: this.dependencies.requireRelayTarget(),
          attempt: this.nextConnectionAttempt++,
          targetForLogs: this.dependencies.safeRelayTarget(),
          logTransport: this.dependencies.logTransport,
          onSettled: () => {},
          onConnected: (sock, _publicKey, iceServers) => {
            socket = sock
            if (iceServers && iceServers.length > 0) {
              this.recordRelayIceServers(iceServers, relayUrl)
              captured = true
            }
          },
          onMessage: () => {},
          onClosed: () => {},
        })
        if (captured) return
      } catch {
        // Try next relay URL if configured.
      } finally {
        if (socket && socket.readyState !== WebSocket.CLOSED) {
          requestBrowserKernelSocketClose(socket, "control", "ice server refresh probe closed", this.dependencies.logTransport)
        }
      }
    }
  }

  /**
   * Admits replacement relay sockets while direct lanes stay alive and serving,
   * so voluntary speed demotion switches make-before-break and aborts cleanly
   * if relay admission fails. Refreshes bootstrap first so an expired normal
   * relay token is renewed before staging.
   */
  async stageRelay(lanes: readonly KernelSocketLane[]): Promise<boolean> {
    const authenticationGeneration = this.currentAuthenticationGeneration()
    try {
      await this.refreshBootstrap(authenticationGeneration)
      this.assertCurrentAuthenticationGeneration(authenticationGeneration)
    } catch {
      this.dropStagedRelay()
      return false
    }
    for (const lane of lanes) {
      if (this.stagedRelay.has(lane)) continue
      if (!await this.stageRelayLane(lane, authenticationGeneration)) {
        this.dropStagedRelay()
        return false
      }
    }
    const nowMs = this.dependencies.nowMs?.() ?? Date.now()
    const standing = lanes.every((lane) => {
      const staged = this.stagedRelay.get(lane)
      return staged !== undefined
        && staged.socket.readyState === WebSocket.OPEN
        && staged.authenticationGeneration === this.currentAuthenticationGeneration()
        && staged.admittedExpiryMs > nowMs
    })
    if (!standing) this.dropStagedRelay()
    return standing
  }

  dropStagedRelay(): void {
    const staged = [...this.stagedRelay.values()]
    this.stagedRelay.clear()
    for (const item of staged) {
      requestBrowserKernelSocketClose(item.socket, "control", "unused staged relay socket", this.dependencies.logTransport)
    }
  }

  /**
   * Atomically validates and commits staged relay sockets for every requested
   * lane BEFORE closing the currently serving sockets. Returns the detached
   * old sockets for post-commit teardown, or `null` (leaving all serving lanes
   * untouched) if any staged replacement closed, expired, or lost identity match.
   */
  commitStagedRelay(
    lanes: readonly KernelSocketLane[],
  ): readonly { readonly lane: KernelSocketLane; readonly socket: WebSocket }[] | null {
    const authenticationGeneration = this.currentAuthenticationGeneration()
    const nowMs = this.dependencies.nowMs?.() ?? Date.now()
    for (const lane of lanes) {
      const staged = this.stagedRelay.get(lane)
      if (
        !staged
        || staged.socket.readyState !== WebSocket.OPEN
        || staged.authenticationGeneration !== authenticationGeneration
        || staged.admittedExpiryMs <= nowMs
      ) {
        this.dropStagedRelay()
        return null
      }
    }
    const retired: Array<{ readonly lane: KernelSocketLane; readonly socket: WebSocket }> = []
    const committedSet = new Set(lanes)
    for (const lane of lanes) {
      const staged = this.stagedRelay.get(lane)!
      this.stagedRelay.delete(lane)
      const oldSocket = this.socketForLane(lane)
      if (oldSocket && oldSocket.readyState !== WebSocket.CLOSED) {
        retired.push({ lane, socket: oldSocket })
      }
      this.clear(lane)
      const generation = this.connectionGenerationForLane(lane)
      staged.adopt(this.laneCallbacks(
        lane,
        generation,
        authenticationGeneration,
        (diagnostic) => this.recordEndpointRuntimeClose(lane, staged.relayUrl, diagnostic),
        false,
        undefined,
        staged.admittedExpiryMs,
        staged.relayUrl,
      ))
    }
    // Fence any in-flight old-carrier admissions on non-committed lanes so a late
    // callback cannot install a mixed-carrier socket; affected callers rejoin on relay.
    for (const otherLane of ["control", "event", "inventory_event"] as const) {
      if (committedSet.has(otherLane)) continue
      const oldSocket = this.socketForLane(otherLane)
      const inFlight = this.connectPromiseForLane(otherLane) !== null || this.localAttempts.has(otherLane)
      if (!inFlight && oldSocket === null) continue
      if (oldSocket && oldSocket.readyState !== WebSocket.CLOSED) {
        retired.push({ lane: otherLane, socket: oldSocket })
      }
      const fencedGeneration = this.connectionGenerationForLane(otherLane)
      this.clear(otherLane)
      if (inFlight) {
        this.carrierHandoffGenerations.set(otherLane, {
          fenced: fencedGeneration,
          expected: this.connectionGenerationForLane(otherLane),
        })
      }
    }
    this.dropStaged()
    return retired
  }

  /**
   * Atomically validates and commits staged direct sockets for every requested
   * lane BEFORE closing the currently serving relay sockets. Returns the detached
   * old sockets for post-commit teardown, or `null` (leaving all serving lanes
   * untouched) if any staged replacement closed or carrier choice disallowed direct.
   */
  commitStagedLocal(
    lanes: readonly KernelSocketLane[],
  ): readonly { readonly lane: KernelSocketLane; readonly socket: WebSocket }[] | null {
    const authenticationGeneration = this.currentAuthenticationGeneration()
    if (this.dependencies.directAllowed?.() === false) {
      this.dropStaged()
      return null
    }
    for (const lane of lanes) {
      const staged = this.staged.get(lane)
      if (
        !staged
        || staged.socket.readyState !== WebSocket.OPEN
        || staged.authenticationGeneration !== authenticationGeneration
      ) {
        this.dropStaged()
        return null
      }
    }
    const retired: Array<{ readonly lane: KernelSocketLane; readonly socket: WebSocket }> = []
    const committedSet = new Set(lanes)
    for (const lane of lanes) {
      const staged = this.staged.get(lane)!
      this.staged.delete(lane)
      const oldSocket = this.socketForLane(lane)
      if (oldSocket && oldSocket.readyState !== WebSocket.CLOSED) {
        retired.push({ lane, socket: oldSocket })
      }
      this.clear(lane)
      const generation = this.connectionGenerationForLane(lane)
      this.localAttempts.set(lane, staged.controller)
      staged.adopt(this.laneCallbacks(lane, generation, authenticationGeneration, () => {}, true, staged.controller.signal))
    }
    // Fence any in-flight old-carrier admissions on non-committed lanes so a late
    // callback cannot install a mixed-carrier socket; affected callers rejoin on direct.
    for (const otherLane of ["control", "event", "inventory_event"] as const) {
      if (committedSet.has(otherLane)) continue
      const oldSocket = this.socketForLane(otherLane)
      const inFlight = this.connectPromiseForLane(otherLane) !== null || this.localAttempts.has(otherLane)
      if (!inFlight && oldSocket === null) continue
      if (oldSocket && oldSocket.readyState !== WebSocket.CLOSED) {
        retired.push({ lane: otherLane, socket: oldSocket })
      }
      const fencedGeneration = this.connectionGenerationForLane(otherLane)
      this.clear(otherLane)
      if (inFlight) {
        this.carrierHandoffGenerations.set(otherLane, {
          fenced: fencedGeneration,
          expected: this.connectionGenerationForLane(otherLane),
        })
      }
    }
    this.dropStagedRelay()
    return retired
  }

  async closeDetachedSockets(
    retired: readonly { readonly lane: KernelSocketLane; readonly socket: WebSocket }[],
  ): Promise<void> {
    await Promise.all(retired.map(async ({ lane, socket }) => {
      if (socket.readyState === WebSocket.CLOSED) return
      await new Promise<void>((resolve) => {
        const timeout = setTimeout(resolve, 1_000)
        socket.addEventListener("close", () => {
          clearTimeout(timeout)
          resolve()
        }, { once: true })
        requestBrowserKernelSocketClose(socket, lane, "retired carrier socket closed", this.dependencies.logTransport)
      })
    }))
  }

  private async stageRelayLane(
    lane: KernelSocketLane,
    authenticationGeneration: BrowserAuthenticationGeneration,
  ): Promise<boolean> {
    const openSocket = this.dependencies.openSocket ?? openBrowserKernelWebSocket
    const relayUrls = this.relayUrlsForAttempt()
    for (const relayUrl of relayUrls) {
      let route: LaneCallbacks | null = null
      let staged: StagedRelay | undefined
      const unstage = () => {
        if (staged && this.stagedRelay.get(lane) === staged) this.stagedRelay.delete(lane)
      }
      try {
        const nowMs = this.dependencies.nowMs?.() ?? Date.now()
        const admittedExpiryMs = this.dependencies.relayTokenExpiresAtMs?.() ?? Number.POSITIVE_INFINITY
        if (admittedExpiryMs <= nowMs) {
          return false
        }
        const socket = await openSocket({
          lane,
          relayUrl,
          relayToken: this.dependencies.relayToken(),
          target: this.dependencies.requireRelayTarget(),
          attempt: this.nextConnectionAttempt++,
          targetForLogs: this.dependencies.safeRelayTarget(),
          logTransport: this.dependencies.logTransport,
          onSettled: () => {},
          onConnected: (sock, publicKey, iceServers) => {
            if (iceServers && iceServers.length > 0) {
              this.recordRelayIceServers(iceServers, relayUrl)
            }
            staged = {
              socket: sock,
              publicKey,
              relayUrl,
              admittedExpiryMs,
              authenticationGeneration,
              adopt: (callbacks) => {
                route = callbacks
                callbacks.onConnected(sock, publicKey, iceServers)
              },
            }
            this.stagedRelay.set(lane, staged)
          },
          onActivity: () => route?.onActivity?.(),
          onMessage: (data, receivedAt) => {
            if (route) route.onMessage(data, receivedAt)
            else if (parseFrame<{ kind?: string }>(data)?.kind === "close") { unstage(); staged?.socket.close() }
          },
          onClosed: (sock, message, diagnostic) => {
            if (route) route.onClosed(sock, message, diagnostic)
            else unstage()
          },
        })
        if (socket && this.stagedRelay.get(lane)?.socket === socket
          && this.currentAuthenticationGeneration() === authenticationGeneration) {
          return true
        }
        socket?.close()
      } catch {
        // Try next relay URL if configured.
      }
      unstage()
    }
    return false
  }

  private adoptStagedRelay(
    lane: KernelSocketLane,
    generation: number,
    authenticationGeneration: BrowserAuthenticationGeneration,
  ): WebSocket | null {
    const staged = this.stagedRelay.get(lane)
    if (!staged) return null
    this.stagedRelay.delete(lane)
    const nowMs = this.dependencies.nowMs?.() ?? Date.now()
    if (
      staged.authenticationGeneration !== authenticationGeneration
      || staged.socket.readyState !== WebSocket.OPEN
      || staged.admittedExpiryMs <= nowMs
    ) {
      requestBrowserKernelSocketClose(staged.socket, lane, "stale staged relay socket", this.dependencies.logTransport)
      return null
    }
    staged.adopt(this.laneCallbacks(
      lane,
      generation,
      authenticationGeneration,
      (diagnostic) => this.recordEndpointRuntimeClose(lane, staged.relayUrl, diagnostic),
      false,
      undefined,
      staged.admittedExpiryMs,
      staged.relayUrl,
    ))
    return staged.socket
  }

  /**
   * proves the direct path on each lane while the relay keeps
   * carrying it. A carrier switch then adopts the proven sockets, so a lane
   * leaves the relay only once direct carries it; a failed proof changes nothing.
   */
  async stageLocal(lanes: readonly KernelSocketLane[]): Promise<boolean> {
    const authenticationGeneration = this.currentAuthenticationGeneration()
    for (const lane of lanes) {
      if (this.staged.has(lane)) continue
      if (!await this.stageLane(lane, authenticationGeneration)) {
        this.dropStaged()
        return false
      }
    }
    // A lane proven earlier can close while a later one is admitted: report
    // success only while the whole replacement still stands.
    const standing = lanes.every((lane) => {
      const staged = this.staged.get(lane)
      return staged !== undefined && staged.socket.readyState === WebSocket.OPEN
        && staged.authenticationGeneration === this.currentAuthenticationGeneration()
    })
    if (!standing) this.dropStaged()
    return standing
  }

  /** Closes proven sockets no switch adopted. */
  dropStaged(): void {
    const staged = [...this.staged.values()]
    this.staged.clear()
    for (const item of staged) {
      item.controller.abort()
      item.socket.close()
    }
  }

  async close(lane: KernelSocketLane): Promise<void> {
    const socket = this.socketForLane(lane)
    this.clear(lane)
    if (!socket || socket.readyState === WebSocket.CLOSED) {
      return
    }
    await new Promise<void>((resolve) => {
      const timeout = setTimeout(resolve, 1_000)
      socket.addEventListener("close", () => {
        clearTimeout(timeout)
        resolve()
      }, { once: true })
      requestBrowserKernelSocketClose(socket, lane, "client lane closed", this.dependencies.logTransport)
    })
  }

  private open(
    lane: KernelSocketLane,
    generation: number,
    authenticationGeneration: BrowserAuthenticationGeneration,
  ): Promise<WebSocket> {
    const connect = this.openWithBootstrap(lane, generation, authenticationGeneration)
      .catch((error: unknown) => {
        const handoff = this.carrierHandoffGenerations.get(lane)
        if (
          isStaleConnectionAttempt(error)
          && handoff !== undefined
          && handoff.fenced === generation
          && this.connectionGenerationForLane(lane) === handoff.expected
          && this.currentAuthenticationGeneration() === authenticationGeneration
        ) {
          this.carrierHandoffGenerations.delete(lane)
          return this.ensure(lane)
        }
        throw error
      })
      .finally(() => {
        if (this.connectPromiseForLane(lane) === connect) {
          this.setConnectPromise(lane, null)
        }
      })
    return connect
  }

  private async openWithBootstrap(
    lane: KernelSocketLane,
    generation: number,
    authenticationGeneration: BrowserAuthenticationGeneration,
  ): Promise<WebSocket> {
    this.assertCurrentGeneration(lane, generation, authenticationGeneration)
    await this.refreshBootstrap(authenticationGeneration)
    this.assertCurrentGeneration(lane, generation, authenticationGeneration)
    return this.openAcrossRelayUrls(lane, generation, authenticationGeneration)
  }

  private refreshBootstrap(authenticationGeneration: BrowserAuthenticationGeneration): Promise<void> {
    this.assertCurrentAuthenticationGeneration(authenticationGeneration)
    if (
      !this.bootstrapRefreshPromise
      || this.bootstrapRefreshPromiseAuthenticationGeneration !== authenticationGeneration
    ) {
      const refresh = this.dependencies.refreshBootstrap(authenticationGeneration).finally(() => {
        if (
          this.bootstrapRefreshPromise === refresh
          && this.bootstrapRefreshPromiseAuthenticationGeneration === authenticationGeneration
        ) {
          this.bootstrapRefreshPromise = null
          this.bootstrapRefreshPromiseAuthenticationGeneration = null
        }
      })
      this.bootstrapRefreshPromise = refresh
      this.bootstrapRefreshPromiseAuthenticationGeneration = authenticationGeneration
    }
    return this.bootstrapRefreshPromise
  }

  /** A relay close frame carries the reason; the socket close that follows has none. */
  noteRelayClose(message: string, kernelReload = false): void {
    this.dependencies.targetPresence?.note(message, kernelReload)
    if (kernelReload) this.dependencies.onKernelReload?.()
  }

  private async openAcrossRelayUrls(
    lane: KernelSocketLane,
    generation: number,
    authenticationGeneration: BrowserAuthenticationGeneration,
  ): Promise<WebSocket> {
    this.assertCurrentGeneration(lane, generation, authenticationGeneration)
    // Before any socket: a local connection grant is requested over the relay too.
    let awayAdmission: Awaited<ReturnType<KernelTargetPresence["admit"]>> = null
    if (this.dependencies.targetPresence) {
      awayAdmission = await this.dependencies.targetPresence.admit()
      this.assertCurrentGeneration(lane, generation, authenticationGeneration)
      if (awayAdmission) this.dependencies.logTransport("info", "relay_connect_admitted_while_away", { lane, reason: awayAdmission })
      // A kernel back from a restart gets a fresh direct attempt instead of waiting out an old cooldown.
      if (awayAdmission === "online-after-offline" || awayAdmission === "lag-elapsed") this.dependencies.onTargetReturned?.()
    }
    const relayUrls = this.relayUrlsForAttempt()
    const deferLocalToBackground = this.dependencies.startOnRelayFirst?.() === true
      && !this.dependencies.directOnly?.()
      && this.localLanes.size === 0
      && !this.staged.has(lane)
    const localSocket = deferLocalToBackground || this.stagedRelay.has(lane)
      ? null
      : await this.openLocal(lane, generation, authenticationGeneration, relayUrls)
    if (localSocket) {
      this.dependencies.targetPresence?.noteConnected()
      return localSocket
    }
    if (this.dependencies.directOnly?.()) {
      this.dependencies.logTransport("debug", "direct_only_unavailable", { lane })
      throw new Error(directOnlyUnavailableMessage)
    }
    const connectionIdentity = this.connectionIdentity(relayUrls)
    try {
      const socket = await this.openRelayUrls(lane, generation, authenticationGeneration, relayUrls)
      this.dependencies.targetPresence?.noteConnected()
      if (deferLocalToBackground && this.dependencies.directAllowed?.() !== false) {
        this.dependencies.onLocalReady?.()
      }
      return socket
    } catch (error) {
      if (isStaleConnectionAttempt(error)) {
        throw error
      }
      const message = error instanceof Error ? error.message : String(error)
      this.dependencies.targetPresence?.note(message)
      // A kernel back from a hot reload any moment: its refusal says nothing the Cloud could improve on.
      if (!this.dependencies.refreshBootstrapAfterFailure || (awayAdmission === "kernel-reload" && isKernelTargetAwayMessage(message))) {
        throw error
      }
      this.dependencies.logTransport("info", "relay_websocket_endpoint_set_refresh", {
        lane,
        target: this.dependencies.safeRelayTarget(),
      })
      this.assertCurrentGeneration(lane, generation, authenticationGeneration)
      await this.dependencies.refreshBootstrapAfterFailure()
      this.assertCurrentGeneration(lane, generation, authenticationGeneration)
      const refreshedRelayUrls = this.relayUrlsForAttempt()
      if (this.connectionIdentity(refreshedRelayUrls) === connectionIdentity) {
        this.dependencies.logTransport("debug", "relay_websocket_connection_identity_unchanged", {
          lane,
          target: this.dependencies.safeRelayTarget(),
        })
        throw error
      }
      const socket = await this.openRelayUrls(lane, generation, authenticationGeneration, refreshedRelayUrls)
      this.dependencies.targetPresence?.noteConnected()
      return socket
    }
  }

  private localProbeYielded(): boolean {
    return this.localLanes.size === 0 && !this.dependencies.directOnly?.() && this.yieldedLocal.size > 0
  }

  private async openLocal(
    lane: KernelSocketLane,
    generation: number,
    authenticationGeneration: BrowserAuthenticationGeneration,
    relayUrls: readonly string[],
  ): Promise<WebSocket | null> {
    if (!this.dependencies.openLocalSocket) return null
    if (!this.staged.has(lane) && this.localProbeYielded()) return null
    const controller = new AbortController()
    this.localAttempts.set(lane, controller)
    let yielded = false
    let yieldToRelay!: () => void
    const pending = new Promise<null>((resolve) => {
      yieldToRelay = () => {
        if (this.dependencies.directOnly?.() || this.localLanes.size > 0) return
        yielded = true
        this.yieldedLocal.add(lane)
        resolve(null)
      }
    })
    const cancelled = new Promise<null>((resolve) => controller.signal.addEventListener("abort", () => resolve(null), { once: true }))
    const previous = this.localAttemptTail
    let release!: () => void
    this.localAttemptTail = new Promise<void>((resolve) => { release = resolve })
    await Promise.race([previous, cancelled])
    try {
      this.assertCurrentGeneration(lane, generation, authenticationGeneration)
      // Keep one carrier for an epoch. A relay epoch can retry local after all
      // of its lanes retire, or after an explicit user carrier switch.
      if (this.localProbeYielded() || (this.localLanes.size === 0 && (["control", "event", "inventory_event"] as const).some((other) => this.isOpen(other)))) return null
      const adopted = this.adoptStaged(lane, generation, authenticationGeneration)
      if (adopted) return adopted
      if (this.dependencies.directAllowed?.() === false) return null
      const opening = this.openLocalAttempt(lane, generation, authenticationGeneration, relayUrls, controller, yieldToRelay, () => yielded)
      void opening.finally(() => {
        if (this.localAttempts.get(lane) !== controller) return
        this.yieldedLocal.delete(lane)
        // Keep the admitted lane's cancellation signal until intentional retirement.
        if (!this.localLanes.has(lane) || controller.signal.aborted) this.localAttempts.delete(lane)
      }).catch(() => {})
      const socket = await Promise.race([opening, cancelled, pending])
      this.assertCurrentGeneration(lane, generation, authenticationGeneration)
      if (!socket && this.localLanes.size > 0) {
        this.retireLocalTransportEpoch(lane, "local carrier unavailable", {})
        release()
        return this.ensure(lane)
      }
      return socket
    } finally {
      if (!yielded && this.localAttempts.get(lane) === controller && (!this.localLanes.has(lane) || controller.signal.aborted)) this.localAttempts.delete(lane)
      release()
    }
  }

  private async stageLane(lane: KernelSocketLane, authenticationGeneration: BrowserAuthenticationGeneration): Promise<boolean> {
    if (!this.dependencies.openLocalSocket) return false
    const controller = new AbortController()
    let route: LaneCallbacks | null = null
    let staged: StagedLocal | undefined
    const unstage = () => {
      if (staged && this.staged.get(lane) === staged) this.staged.delete(lane)
    }
    try {
      const iceServers = await this.freshIceServers()
      if (controller.signal.aborted || this.currentAuthenticationGeneration() !== authenticationGeneration) {
        return false
      }
      const socket = await this.dependencies.openLocalSocket({
        lane,
        relayUrls: this.relayUrlsForAttempt(),
        iceServers,
        signal: controller.signal,
        relayToken: this.dependencies.relayToken(),
        target: this.dependencies.requireRelayTarget(),
        localDaemonProtocolVersion: this.dependencies.localDaemonProtocolVersion?.(),
        attempt: this.nextConnectionAttempt++,
        targetForLogs: this.dependencies.safeRelayTarget(),
        logTransport: this.dependencies.logTransport,
        onSettled: () => {},
        onConnected: (socket, publicKey) => {
          staged = { socket, publicKey, controller, authenticationGeneration, adopt: (callbacks) => {
            route = callbacks
            callbacks.onConnected(socket, publicKey)
          } }
          this.staged.set(lane, staged)
        },
        onActivity: () => route?.onActivity?.(),
        onMessage: (data, receivedAt) => {
          if (route) route.onMessage(data, receivedAt)
          else if (parseFrame<{ kind?: string }>(data)?.kind === "close") { unstage(); staged?.socket.close() }
        },
        onClosed: (socket, message, diagnostic) => {
          if (route) route.onClosed(socket, message, diagnostic)
          else unstage()
        },
      })
      if (socket && this.staged.get(lane)?.socket === socket
        && this.currentAuthenticationGeneration() === authenticationGeneration) return true
      socket?.close()
    } catch {
      // The attempt logged its own failure; the relay keeps the lane.
    }
    unstage()
    controller.abort()
    return false
  }

  /** Hands a proven direct socket to the lane's current generation. */
  private adoptStaged(
    lane: KernelSocketLane,
    generation: number,
    authenticationGeneration: BrowserAuthenticationGeneration,
  ): WebSocket | null {
    const staged = this.staged.get(lane)
    if (!staged) return null
    this.staged.delete(lane)
    if (staged.authenticationGeneration !== authenticationGeneration || staged.socket.readyState !== WebSocket.OPEN
      || this.dependencies.directAllowed?.() === false) {
      staged.controller.abort()
      staged.socket.close()
      return null
    }
    this.localAttempts.set(lane, staged.controller)
    staged.adopt(this.laneCallbacks(lane, generation, authenticationGeneration, () => {}, true, staged.controller.signal))
    return staged.socket
  }

  private async openLocalAttempt(
    lane: KernelSocketLane,
    generation: number,
    authenticationGeneration: BrowserAuthenticationGeneration,
    relayUrls: readonly string[],
    controller: AbortController,
    onDiscoveryPending: () => void,
    yielded: () => boolean,
  ): Promise<WebSocket | null> {
    if (!this.dependencies.openLocalSocket || controller.signal.aborted) {
      return null
    }
    const callbacks = this.laneCallbacks(lane, generation, authenticationGeneration, () => {}, true, controller.signal)
    const iceServers = await this.freshIceServers()
    if (controller.signal.aborted || !this.isCurrentGeneration(lane, generation, authenticationGeneration)) {
      return null
    }
    const socket = await this.dependencies.openLocalSocket({
      lane,
      relayUrls,
      iceServers,
      signal: controller.signal,
      onDiscoveryPending,
      relayToken: this.dependencies.relayToken(),
      target: this.dependencies.requireRelayTarget(),
      localDaemonProtocolVersion: this.dependencies.localDaemonProtocolVersion?.(),
      attempt: this.nextConnectionAttempt++,
      targetForLogs: this.dependencies.safeRelayTarget(),
      logTransport: this.dependencies.logTransport,
      onSettled: () => {},
      ...callbacks,
      onConnected: (socket, key) => { if (!yielded()) callbacks.onConnected(socket, key) },
      onMessage: (data, receivedAt) => { if (!yielded()) callbacks.onMessage(data, receivedAt) },
    })
    if (socket && (controller.signal.aborted || !this.isCurrentGeneration(lane, generation, authenticationGeneration))) {
      socket.close()
      throw new Error(staleConnectionAttemptMessage)
    }
    if (socket && yielded()) {
      // The proof warmed the target; keep relay requests settled before the
      // existing carrier switch admits fresh local lanes.
      controller.abort()
      socket.close()
      this.dependencies.onLocalReady?.()
      return null
    }
    return socket
  }

  private laneCallbacks(
    lane: KernelSocketLane,
    generation: number,
    authenticationGeneration: BrowserAuthenticationGeneration,
    onRuntimeClose: (diagnostic: SocketCloseDiagnostic) => void,
    local = false,
    signal?: AbortSignal,
    admittedExpiryMs = Number.POSITIVE_INFINITY,
    relayUrl?: string,
  ): Pick<OpenBrowserKernelWebSocketInput, "onConnected" | "onActivity" | "onMessage" | "onClosed"> {
    return {
      onConnected: (socket, daemonPublicKey, iceServers) => {
        if (signal?.aborted || !this.isCurrentGeneration(lane, generation, authenticationGeneration)) {
          requestBrowserKernelSocketClose(socket, lane, "stale connection generation", this.dependencies.logTransport)
          return
        }
        if (!local && relayUrl) this.relayUrlByLane.set(lane, relayUrl)
        if (!local && iceServers && iceServers.length > 0) this.recordRelayIceServers(iceServers, relayUrl)
        if (local) this.localLanes.add(lane)
        this.setSocket(lane, socket)
        this.setSocketAuthenticationGeneration(lane, authenticationGeneration)
        this.setDaemonPublicKey(lane, daemonPublicKey)
        if(lane === "control") this.dependencies.onControlConnected?.(socket,daemonPublicKey)
        this.admittedExpiries.set(lane, admittedExpiryMs)
        this.dependencies.onAdmissionChanged?.()
        this.dependencies.onCarrierChanged?.()
      },
      onActivity: () => {
        if (!this.isCurrentGeneration(lane, generation, authenticationGeneration)) return
        this.dependencies.onActivity?.(lane)
      },
      onMessage: (data, receivedAt) => {
        if (!this.isCurrentGeneration(lane, generation, authenticationGeneration)) {
          return
        }
        if (local) {
          const frame = parseFrame<{ kind?: string; reason?: string; kernel_reload?: boolean }>(data)
          if (frame?.kind === "close") {
            // As for a relay close: the reload window and the reconnect pace need to hear that the kernel left for a hot reload.
            const message = frame.reason ?? "local connection closed"
            const reload = frame.kernel_reload === true
            if (reload) this.noteRelayClose(message, true)
            this.retireLocalTransportEpoch(lane, message, reload ? { kernelReload: true } : {})
            return
          }
        }
        this.dependencies.onMessage(data, lane, receivedAt)
      },
      onClosed: (socket, message, diagnostic) => {
        if (
          this.isCurrentGeneration(lane, generation, authenticationGeneration)
          && this.socketForLane(lane) === socket
        ) {
          if (local) {
            this.retireLocalTransportEpoch(lane, message, diagnostic)
            return
          }
          onRuntimeClose(diagnostic)
          this.dependencies.targetPresence?.note(message)
          this.dependencies.onClosed(lane, message, diagnostic)
        }
      },
    }
  }

  /** retire every local lane before reconnect can send again. */
  private retireLocalTransportEpoch(origin: KernelSocketLane, message: string, diagnostic: SocketCloseDiagnostic): void {
    this.transportEpoch += 1
    const lanes = ["control", "event", "inventory_event"] as const
    const retired = lanes.map((lane) => ({ lane, socket: this.socketForLane(lane) }))
    // Fence in-flight opens too. Their late completion must close, never adopt.
    for (const lane of lanes) this.clear(lane)
    for (const item of retired) item.socket?.close()
    if (this.dependencies.onLocalCarrierLost) this.dependencies.onLocalCarrierLost(message)
    else for (const item of retired) {
      if (item.socket || item.lane === origin) this.dependencies.onClosed(item.lane, message, diagnostic)
    }
    this.dependencies.logTransport("info", "local_transport_epoch_retired", {
      epoch: this.transportEpoch, lane: origin, target: this.dependencies.safeRelayTarget(),
    })
  }

  private async openRelayUrls(
    lane: KernelSocketLane,
    generation: number,
    authenticationGeneration: BrowserAuthenticationGeneration,
    relayUrls: readonly string[],
  ): Promise<WebSocket> {
    const adoptedRelay = this.adoptStagedRelay(lane, generation, authenticationGeneration)
    if (adoptedRelay) {
      return adoptedRelay
    }
    const openSocket = this.dependencies.openSocket ?? openBrowserKernelWebSocket
    let lastError: unknown
    for (let index = 0; index < relayUrls.length; index += 1) {
      this.assertCurrentGeneration(lane, generation, authenticationGeneration)
      const relayUrl = relayUrls[index]!
      try {
        this.assertCurrentGeneration(lane, generation, authenticationGeneration)
        const admittedExpiry = this.dependencies.relayTokenExpiresAtMs?.() ?? Number.POSITIVE_INFINITY
        const socket = await openSocket({
          lane,
          onAdmissionSent: socket => {
            this.assertCurrentGeneration(lane,generation,authenticationGeneration)
            if(lane === "control") this.dependencies.onControlAdmissionSent?.(socket)
          },
          relayUrl,
          relayToken: this.dependencies.relayToken(),
          target: this.dependencies.requireRelayTarget(),
          attempt: this.nextConnectionAttempt++,
          targetForLogs: this.dependencies.safeRelayTarget(),
          logTransport: this.dependencies.logTransport,
          onSettled: () => {},
          ...this.laneCallbacks(lane, generation, authenticationGeneration, (diagnostic) => {
            this.recordEndpointRuntimeClose(lane, relayUrl, diagnostic)
          }, false, undefined, admittedExpiry, relayUrl),
        })
        if (!this.isCurrentGeneration(lane, generation, authenticationGeneration)) {
          requestBrowserKernelSocketClose(socket, lane, "stale connection generation", this.dependencies.logTransport)
          throw new Error(staleConnectionAttemptMessage)
        }
        return socket
      } catch (error) {
        if (isStaleConnectionAttempt(error)) {
          throw error
        }
        lastError = error
        this.recordEndpointFailure(relayUrl)
        if (index < relayUrls.length - 1) {
          this.dependencies.logTransport("info", "relay_websocket_endpoint_retry", {
            lane,
            failedRelayUrl: redactedRelayUrl(relayUrl),
            nextRelayUrl: redactedRelayUrl(relayUrls[index + 1]!),
            target: this.dependencies.safeRelayTarget(),
          })
        }
      }
    }
    throw lastError instanceof Error ? lastError : new Error(String(lastError))
  }

  /* Keep every stale-work check in the lifecycle so a cached bootstrap, socket
   * connect, or socket callback cannot cross an authentication boundary. */
  private assertCurrentGeneration(
    lane: KernelSocketLane,
    generation: number,
    authenticationGeneration: BrowserAuthenticationGeneration,
  ): void {
    if (!this.isCurrentGeneration(lane, generation, authenticationGeneration)) {
      throw new Error(
        authenticationGeneration !== this.currentAuthenticationGeneration()
          ? staleBrowserAuthenticationGenerationMessage
          : staleConnectionAttemptMessage,
      )
    }
  }

  private assertCurrentAuthenticationGeneration(authenticationGeneration: BrowserAuthenticationGeneration): void {
    if (authenticationGeneration !== this.currentAuthenticationGeneration()) {
      throw new Error(staleBrowserAuthenticationGenerationMessage)
    }
  }

  private currentAuthenticationGeneration(): BrowserAuthenticationGeneration {
    const current = this.authenticationGeneration.current()
    if (current > this.observedAuthenticationGeneration) {
      this.advanceAuthenticationGeneration(current)
    }
    return current
  }

  private isCurrentGeneration(
    lane: KernelSocketLane,
    generation: number,
    authenticationGeneration: BrowserAuthenticationGeneration,
  ): boolean {
    return this.connectionGenerationForLane(lane) === generation
      && this.currentAuthenticationGeneration() === authenticationGeneration
  }

  private relayUrlsForAttempt(): readonly string[] {
    const dedupedUrls = dedupeRelayUrlsByEndpoint(this.dependencies.relayUrls?.() ?? [this.dependencies.relayUrl()])
    this.pruneExpiredEndpointFailures()
    const candidates = dedupedUrls.map((relayUrl, index) => ({
        relayUrl,
        index,
        failureCooldownUntilMs: this.endpointFailureCooldowns.get(relayEndpointFailureKey(relayUrl)) ?? 0,
      }))
    const availableCandidates = candidates.filter((candidate) => candidate.failureCooldownUntilMs <= 0)
    return (availableCandidates.length > 0 ? availableCandidates : candidates)
      .sort((left, right) => {
        const leftAvailable = left.failureCooldownUntilMs <= 0
        const rightAvailable = right.failureCooldownUntilMs <= 0
        if (leftAvailable !== rightAvailable) {
          return leftAvailable ? -1 : 1
        }
        if (left.failureCooldownUntilMs !== right.failureCooldownUntilMs) {
          return left.failureCooldownUntilMs - right.failureCooldownUntilMs
        }
        return left.index - right.index
      })
      .map((candidate) => candidate.relayUrl)
  }

  private connectionIdentity(relayUrls: readonly string[]): string {
    const target = this.dependencies.safeRelayTarget()
    return JSON.stringify({
      relayUrls: relayUrls.map(relayEndpointFailureKey),
      relayToken: this.dependencies.relayToken(),
      daemonId: target.daemon_id ?? null,
    })
  }

  private recordEndpointFailure(relayUrl: string): void {
    this.endpointFailureCooldowns.set(relayEndpointFailureKey(relayUrl), this.nowMs() + endpointFailureCooldownMs)
  }

  private recordEndpointRuntimeClose(
    lane: KernelSocketLane,
    relayUrl: string,
    diagnostic: SocketCloseDiagnostic,
  ): void {
    if (!shouldCooldownEndpointAfterClose(diagnostic)) {
      return
    }
    this.recordEndpointFailure(relayUrl)
    this.dependencies.logTransport("info", "relay_websocket_endpoint_runtime_close", {
      lane,
      relayUrl: redactedRelayUrl(relayUrl),
      cooldownMs: endpointFailureCooldownMs,
      target: this.dependencies.safeRelayTarget(),
      code: diagnostic.code,
      reason: diagnostic.reason,
      wasClean: diagnostic.wasClean,
      readyState: diagnostic.readyState,
    })
  }

  private pruneExpiredEndpointFailures(): void {
    const nowMs = this.nowMs()
    for (const [relayUrl, cooldownUntilMs] of this.endpointFailureCooldowns.entries()) {
      if (cooldownUntilMs <= nowMs) {
        this.endpointFailureCooldowns.delete(relayUrl)
      }
    }
  }

  private nowMs(): number {
    return this.dependencies.nowMs?.() ?? Date.now()
  }

  private socketForLane(lane: KernelSocketLane): WebSocket | null {
    if (lane === "control") return this.controlSocket
    if (lane === "inventory_event") return this.inventoryEventSocket
    return this.eventSocket
  }

  private setSocket(lane: KernelSocketLane, socket: WebSocket | null): void {
    if (lane === "control") {
      this.controlSocket = socket
    } else if (lane === "inventory_event") {
      this.inventoryEventSocket = socket
    } else {
      this.eventSocket = socket
    }
  }

  private setSocketAuthenticationGeneration(
    lane: KernelSocketLane,
    generation: BrowserAuthenticationGeneration | null,
  ): void {
    if (lane === "control") {
      this.controlSocketAuthenticationGeneration = generation
    } else if (lane === "inventory_event") {
      this.inventoryEventSocketAuthenticationGeneration = generation
    } else {
      this.eventSocketAuthenticationGeneration = generation
    }
  }

  private socketAuthenticationGenerationForLane(
    lane: KernelSocketLane,
  ): BrowserAuthenticationGeneration | null {
    if (lane === "control") return this.controlSocketAuthenticationGeneration
    if (lane === "inventory_event") return this.inventoryEventSocketAuthenticationGeneration
    return this.eventSocketAuthenticationGeneration
  }

  private connectPromiseForLane(lane: KernelSocketLane): Promise<WebSocket> | null {
    if (lane === "control") return this.controlConnectPromise
    if (lane === "inventory_event") return this.inventoryEventConnectPromise
    return this.eventConnectPromise
  }

  private connectAuthenticationGenerationForLane(
    lane: KernelSocketLane,
  ): BrowserAuthenticationGeneration | null {
    if (lane === "control") return this.controlConnectAuthenticationGeneration
    if (lane === "inventory_event") return this.inventoryEventConnectAuthenticationGeneration
    return this.eventConnectAuthenticationGeneration
  }

  private setDaemonPublicKey(lane: KernelSocketLane, publicKey: string | null): void {
    if (lane === "control") {
      this.controlDaemonPublicKey = publicKey
    } else if (lane === "inventory_event") {
      this.inventoryEventDaemonPublicKey = publicKey
    } else {
      this.eventDaemonPublicKey = publicKey
    }
  }

  private setConnectPromise(
    lane: KernelSocketLane,
    promise: Promise<WebSocket> | null,
    authenticationGeneration: BrowserAuthenticationGeneration | null = null,
  ): void {
    if (lane === "control") {
      this.controlConnectPromise = promise
      this.controlConnectAuthenticationGeneration = authenticationGeneration
    } else if (lane === "inventory_event") {
      this.inventoryEventConnectPromise = promise
      this.inventoryEventConnectAuthenticationGeneration = authenticationGeneration
    } else {
      this.eventConnectPromise = promise
      this.eventConnectAuthenticationGeneration = authenticationGeneration
    }
  }

  private connectionGenerationForLane(lane: KernelSocketLane): number {
    if (lane === "control") return this.controlConnectionGeneration
    if (lane === "inventory_event") return this.inventoryEventConnectionGeneration
    return this.eventConnectionGeneration
  }

  private advanceConnectionGeneration(lane: KernelSocketLane): void {
    if (lane === "control") {
      this.controlConnectionGeneration += 1
    } else if (lane === "inventory_event") {
      this.inventoryEventConnectionGeneration += 1
    } else {
      this.eventConnectionGeneration += 1
    }
  }

}

function shouldCooldownEndpointAfterClose(diagnostic: SocketCloseDiagnostic): boolean {
  return !(diagnostic.wasClean === true && diagnostic.code === 1000)
}

export function isSupersededBrowserSocketAttempt(error: unknown): boolean {
  return error instanceof Error && error.message === staleConnectionAttemptMessage
}

function isStaleConnectionAttempt(error: unknown): boolean {
  return error instanceof Error && (
    isSupersededBrowserSocketAttempt(error)
    || error.message === staleBrowserAuthenticationGenerationMessage
  )
}

function relayEndpointFailureKey(value: string): string {
  return redactedRelayUrl(value)
}

function dedupeRelayUrlsByEndpoint(urls: readonly string[]): string[] {
  const seen = new Set<string>()
  const deduped: string[] = []
  for (const relayUrl of urls) {
    const key = relayEndpointFailureKey(relayUrl)
    if (seen.has(key)) {
      continue
    }
    seen.add(key)
    deduped.push(relayUrl)
  }
  return deduped
}
