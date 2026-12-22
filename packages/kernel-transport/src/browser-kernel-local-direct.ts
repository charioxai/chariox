// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import { screenIceAttempts, screenSignalProtocol, signalScreen, type DirectSignal } from "./browser-kernel-direct-signal.js"
import { acceptDirectRenewal, renewDirect, type DirectRenewal } from "./browser-kernel-direct-renew.js"
import type { BrowserLeaseCredentials } from "./local-lease.js"
import { requestLocalBrowserAuthorization, LocalDirectSecurityError } from "./browser-kernel-local-relay-request.js"
import {
  directSpeedDemotionCooldownMs,
  measureEncryptedHealthRpc,
  pathSpeedProbeSamples,
} from "./browser-kernel-path-speed.js"
import { LocalBrowserLeaseKeeper } from "./browser-kernel-local-lease.js"
import { kernelReloadWindowMs } from "./browser-kernel-target-presence.js"
import { createDataChannelOffer, dataChannelSupported, DataChannelSocket, resolveRelayIceServers, type DataChannelOffer } from "./browser-kernel-data-channel.js"
import {
  attachConnectedBrowserKernelWebSocket,
  openBrowserKernelWebSocket,
  type OpenBrowserKernelWebSocketInput,
} from "./browser-kernel-socket-connector.js"
import {
  parseFrame,
  type RelayCloseFrame,
  type RelayIceServer,
  type RelayTarget,
} from "./browser-kernel-transport.js"
import {
  decryptRelayPayload,
  encryptRelayPayloadWithKeypair,
  type EncryptedRelayPayload,
  type RelayKeypair,
} from "./relay-crypto.js"

/*
 * The browser mints a single-use grant over sealed HTTPS signalling or its
 * authenticated relay lane, offers a WebRTC data channel to whichever kernel
 * address it reaches and proves the grant with the browser key bound into its
 * relay identity. After admission the channel speaks the ordinary encrypted
 * relay client frames. Any failure falls back to the relay for the same
 * kernel; a kernel-identity mismatch is surfaced and blocks further direct
 * attempts until the user retries.
 */

/**
 * Protocol 926: the kernel answers a WebRTC offer on its LAN, public and VPN
 * addresses and keeps the channel alive every second, so silence means a dead path.
 */
export const dataChannelMinimumProtocolVersion = 926

/** A 30-second lease token this young still leaves the next renewal ample room. */
const leaseTokenReuseMs = 5_000
const handshakeTimeoutMs = 5_000
class IceUnreachable extends Error {}
/** A grant's remaining lifetime as the kernel states it (protocol 1014), or undefined when absent or unusable. */
const lifetimeIn = (value: unknown): number | undefined => typeof value === "number" && Number.isFinite(value) && value > 0 ? value : undefined
const initialCooldownMs = 30_000
/** A kernel back from a hot reload within about a second: try it directly again at the reconnect pace. */
const kernelReloadCooldownMs = 250
/** A link that worked and dropped (kernel restart, network change) is retried soon: the kernel is most likely back within seconds. */
const lostLinkRetryMs = 2_000
const maximumCooldownMs = 10 * 60_000
const consentStoragePrefix = "chariox.kernel.local-direct."
const directOnlyStoragePrefix = "chariox.kernel.local-direct-only."

export type LocalDirectStatus = "relay" | "local" | "blocked"

/** The browser's choice of carrier for one kernel: Auto prefers the direct channel and falls back to the relay. */
export type CarrierMode = "auto" | "direct" | "relay"

export type LocalDirectGrant = {
  readonly answer: string
  readonly grant: string
  readonly kernelId: string
  readonly endpointEpoch: string
  readonly daemonPublicKey: string
  readonly expiresAtMs: number
  /** How long the grant lasts from the kernel's answer (c#794 review); absent from older kernels. */
  readonly lifetimeMs?: number
}

export type OpenLocalSocketInput = Omit<OpenBrowserKernelWebSocketInput, "relayUrl"> & {
  readonly signal?: AbortSignal
  /** Keep automatic discovery from delaying the ordinary relay attachment. */
  readonly onDiscoveryPending?: () => void
  readonly relayUrls: readonly string[]
  readonly iceServers?: readonly RelayIceServer[]
  readonly localDaemonProtocolVersion: number | undefined
}

type LocalLease = {
  readonly socket: WebSocket
  readonly grant: LocalDirectGrant
  readonly signedRenewal: boolean
  readonly input: OpenLocalSocketInput
  readonly keypair: RelayKeypair
  sequence: number
  expiresAtMs: number
  lifetimeMs?: number
}

type KernelLease = {
  readonly keeper: LocalBrowserLeaseKeeper<LocalLease>
  token: { readonly credentials: Promise<BrowserLeaseCredentials>; readonly requestedAtMs: number } | null
}

type KernelState = {
  cooldownUntilMs: number
  cooldownMs: number
  speedDemotions: number
  /** Until then the kernel is back from a hot reload any moment: failures wait only `kernelReloadCooldownMs`. */
  kernelReloadUntilMs: number
  /** A direct connection to this kernel has worked since this page loaded. */
  proven: boolean
  blockedReason: string | null
  lastStatus: LocalDirectStatus
  opening: number
  relayRttMs: number | null
  relayRttAtMs: number
}


export class BrowserKernelLocalDirect {
  private readonly preferences = new Map<string, boolean>()
  private readonly directOnlyPreferences = new Map<string, boolean>()
  private readonly kernels = new Map<string, KernelState>()
  private readonly leases = new Map<string, KernelLease>()
  private readonly listeners = new Set<() => void>()
  private readonly consentListeners = new Set<(kernelRef: string, enabled: boolean) => void>()

  constructor(private readonly deps: {
    readonly bindingKeypair: (targetRef?: string | null) => Promise<RelayKeypair>
    /** The admission token and, for configured issuers, a signed renewal. */
    readonly requestLease?: (target: RelayTarget) => Promise<BrowserLeaseCredentials>
    readonly storage?: Pick<Storage, "getItem" | "setItem" | "removeItem"> | null
    readonly origin?: () => string
    readonly userAgent?: () => string
    readonly nowMs?: () => number
    readonly openRelaySocket?: typeof openBrowserKernelWebSocket
    readonly createDataChannelOffer?: (iceServers: readonly RTCIceServer[], gatherMs?: number) => Promise<DataChannelOffer>
    readonly setTimeout?: (callback: () => void, delayMs: number) => ReturnType<typeof setTimeout> | number
    readonly clearTimeout?: (handle: ReturnType<typeof setTimeout> | number) => void
    /** Whether the person can see the page (default: the document's visibility). */
    readonly pageVisible?: () => boolean
  }) {}

  /** A hidden page releases automatic direct carriers. Direct only keeps them. */
  wantsDirect(kernelRef: string): boolean {
    return this.directOnly(kernelRef) || (this.deps.pageVisible ?? (() => globalThis.document?.visibilityState !== "hidden"))()
  }

  /** An explicit retry restores the automatic preference and clears a remembered block. */
  enable(kernelRef: string): void {
    this.preferences.set(kernelRef, true)
    this.storage()?.setItem(consentStoragePrefix + kernelRef, "granted")
    this.kernels.set(kernelRef, freshState())
    this.notifyConsent(kernelRef, true)
  }

  disable(kernelRef: string): void {
    this.preferences.set(kernelRef, false)
    this.storage()?.setItem(consentStoragePrefix + kernelRef, "disabled")
    this.notifyConsent(kernelRef, false)
  }

  /** every client of the kernel switches carrier, not only the clicked one. */
  onConsentChange(listener: (kernelRef: string, enabled: boolean) => void): () => void {
    this.consentListeners.add(listener)
    return () => this.consentListeners.delete(listener)
  }

  /** Developer tool: Auto is the default; Relay only is the existing opt-out; Direct only never falls back to the relay. */
  carrierMode(kernelRef: string): CarrierMode {
    if (!this.consented(kernelRef)) return "relay"
    return this.directOnly(kernelRef) ? "direct" : "auto"
  }

  setCarrierMode(kernelRef: string, mode: CarrierMode): void {
    if (mode === "relay") { this.setDirectOnly(kernelRef, false); this.disable(kernelRef); return }
    this.setDirectOnly(kernelRef, mode === "direct")
    this.enable(kernelRef)
  }

  directOnly(kernelRef: string): boolean {
    return this.directOnlyPreferences.get(kernelRef) ?? this.storage()?.getItem(directOnlyStoragePrefix + kernelRef) === "granted"
  }

  private setDirectOnly(kernelRef: string, directOnly: boolean): void {
    this.directOnlyPreferences.set(kernelRef, directOnly)
    if (directOnly) this.storage()?.setItem(directOnlyStoragePrefix + kernelRef, "granted")
    else this.storage()?.removeItem(directOnlyStoragePrefix + kernelRef)
  }

  consented(kernelRef: string): boolean {
    return this.preferences.get(kernelRef) ?? (this.storage()?.getItem(consentStoragePrefix + kernelRef) !== "disabled")
  }

  isOpening(kernelRef: string): boolean {
    return (this.kernels.get(kernelRef)?.opening ?? 0) > 0
  }

  retryDelayMs(kernelRef: string): number {
    return Math.max(0, (this.kernels.get(kernelRef)?.cooldownUntilMs ?? 0) - this.nowMs())
  }

  status(kernelRef: string): LocalDirectStatus {
    return this.kernels.get(kernelRef)?.lastStatus ?? "relay"
  }

  blockedReason(kernelRef: string): string | null {
    return this.kernels.get(kernelRef)?.blockedReason ?? null
  }

  notifyCarrierChange(): void { this.notify() }

  recordRelayRtt(kernelRef: string, rttMs: number): void {
    if (!Number.isFinite(rttMs) || rttMs < 0) return
    const state = this.kernels.get(kernelRef) ?? freshState()
    this.kernels.set(kernelRef, state)
    state.relayRttMs = rttMs
    state.relayRttAtMs = this.nowMs()
  }

  relayRttSample(kernelRef: string): { readonly rttMs: number; readonly atMs: number } | null {
    const state = this.kernels.get(kernelRef)
    if (!state || state.relayRttMs === null) return null
    return { rttMs: state.relayRttMs, atMs: state.relayRttAtMs }
  }

  /** Direct connected but measured slower than the relay: stay on relay with exponential backoff until the next re-check, faster direct check, or network change. */
  demoteForSpeed(kernelRef: string, cooldownMs = directSpeedDemotionCooldownMs): void {
    const state = this.kernels.get(kernelRef) ?? freshState()
    this.kernels.set(kernelRef, state)
    const waitMs = Math.min(cooldownMs * (2 ** state.speedDemotions), maximumCooldownMs)
    state.speedDemotions += 1
    state.cooldownMs = waitMs
    state.cooldownUntilMs = Math.max(state.cooldownUntilMs, this.nowMs() + waitMs)
    this.setStatus(state, "relay")
    this.notify()
  }

  /** Direct beat or matched relay speed: reset repeated speed-demotion backoff. */
  noteDirectFast(kernelRef: string): void {
    const state = this.kernels.get(kernelRef)
    if (!state || state.speedDemotions === 0) return
    state.speedDemotions = 0
  }

  /** Measures end-to-end relay RTT to the kernel using the exact same encrypted `GetDaemonHealth` RPC timing boundaries and sample policy as direct probes. */
  async probeRelayRtt(input: Pick<OpenLocalSocketInput, "lane" | "relayUrls" | "relayToken" | "target" | "targetForLogs" | "logTransport">): Promise<number | null> {
    const kernelRef = input.target.daemon_id
    if (!kernelRef) return null
    const openSocket = this.deps.openRelaySocket ?? openBrowserKernelWebSocket
    try {
      const keypair = await this.deps.bindingKeypair(kernelRef)
      const relayToken = this.deps.requestLease ? (await this.leaseCredentials(kernelRef, input.target)).relayToken : input.relayToken
      for (const relayUrl of input.relayUrls) {
        let socket: WebSocket | null = null
        let daemonPublicKey: string | null = null
        let open = true
        const frameListeners = new Set<(data: unknown) => void>()
        const closeListeners = new Set<() => void>()
        try {
          socket = await openSocket({
            lane: input.lane,
            relayUrl,
            relayToken,
            target: input.target,
            attempt: 0,
            targetForLogs: input.targetForLogs,
            logTransport: input.logTransport,
            onSettled: () => {},
            onConnected: (connectedSocket, publicKey) => {
              socket = connectedSocket
              daemonPublicKey = publicKey
            },
            onMessage: (data) => {
              for (const listener of frameListeners) listener(data)
            },
            onClosed: () => {
              open = false
              for (const listener of closeListeners) listener()
            },
          })
          if (!socket || !daemonPublicKey) continue
          const activeSocket = socket
          const rttMs = await measureEncryptedHealthRpc({
            channel: {
              isOpen: () => open && activeSocket.readyState !== WebSocket.CLOSED,
              send: (frame) => activeSocket.send(frame),
              subscribe: (onFrame, onClosed) => {
                frameListeners.add(onFrame)
                closeListeners.add(onClosed)
                return () => {
                  frameListeners.delete(onFrame)
                  closeListeners.delete(onClosed)
                }
              },
            },
            daemonPublicKey,
            keypair,
            target: input.target,
            samples: pathSpeedProbeSamples,
            warmupProbe: false,
          })
          if (rttMs !== null) {
            this.recordRelayRtt(kernelRef, rttMs)
            return rttMs
          }
        } catch {
          // Try next relay URL if configured.
        } finally {
          open = false
          try { socket?.close() } catch { /* ignore */ }
        }
      }
      return null
    } catch {
      return null
    }
  }

  onChange(listener: () => void): () => void {
    this.listeners.add(listener)
    return () => this.listeners.delete(listener)
  }

  /** Returns an admitted direct socket, or null when the lane must use the relay. */
  async open(input: OpenLocalSocketInput): Promise<WebSocket | null> {
    const kernelRef = input.target.daemon_id
    if (!kernelRef || (input.localDaemonProtocolVersion ?? 0) < dataChannelMinimumProtocolVersion
      || !this.consented(kernelRef) || !this.wantsDirect(kernelRef) || !this.deps.requestLease
      || !(this.deps.createDataChannelOffer || dataChannelSupported())) return null
    return this.openDataChannel(input, kernelRef)
  }

  private lease(kernelRef: string): KernelLease {
    let lease = this.leases.get(kernelRef)
    if (!lease) {
      lease = {
        token: null,
        keeper: new LocalBrowserLeaseKeeper<LocalLease>({
          renew: (leases) => this.renewLeases(kernelRef, leases),
          consented: () => this.consented(kernelRef),
          visible: () => this.wantsDirect(kernelRef),
          nowMs: () => this.nowMs(),
          onFailure: () => {
            const state = this.kernels.get(kernelRef) ?? freshState()
            this.kernels.set(kernelRef, state)
            this.cooldown(state)
          },
          setTimeout: this.deps.setTimeout,
          clearTimeout: this.deps.clearTimeout,
        }),
      }
      this.leases.set(kernelRef, lease)
    }
    return lease
  }

  /** One Cloud lease token serves every lane, client and renewal of a kernel. */
  private leaseCredentials(kernelRef: string, target: RelayTarget): Promise<BrowserLeaseCredentials> {
    const lease = this.lease(kernelRef)
    if (!lease.token || lease.token.requestedAtMs + leaseTokenReuseMs < this.nowMs()) {
      const token = { credentials: this.deps.requestLease!(target), requestedAtMs: this.nowMs() }
      token.credentials.catch(() => { if (lease.token === token) lease.token = null })
      lease.token = token
    }
    return lease.token.credentials
  }

  /** A signed lease travels on each open channel. Return only the sockets that failed. */
  private async renewLeases(kernelRef: string, leases: readonly LocalLease[]): Promise<readonly LocalLease[]> {
    const { relayToken, directLease } = await this.leaseCredentials(kernelRef, leases[0]!.input.target)
    // Renewal mode belongs to the admission. Losing the issuer cannot
    // authorize switching a signed session back to the relay.
    if (directLease !== undefined) {
      const accepted = await Promise.all(leases.map(lease => lease.signedRenewal && renewDirect(lease, directLease)))
      return leases.filter((_, index) => !accepted[index])
    }
    const unsigned = leases.filter(lease => !lease.signedRenewal)
    if (!unsigned.length) return leases
    const refused = await this.renewViaRelay(unsigned, relayToken)
    return leases.filter(lease => lease.signedRenewal || refused.includes(lease))
  }

  private async renewViaRelay(leases: readonly LocalLease[], relayToken: string): Promise<readonly LocalLease[]> {
    const { input, keypair } = leases[0]!
    // Every attempt, including each relay failover, spends its sequence: a
    // retry after a lost response must not look like a replay whether or not
    // the kernel applied it.
    let attempts: number[] = []
    const reply = await requestLocalBrowserAuthorization({ ...input, relayToken }, keypair, () => {
      attempts = leases.map((lease) => lease.sequence++)
      return leases.map((lease, index) => ({ local_browser_renew: { grant: lease.grant.grant, sequence: attempts[index] } }))
    }, this.deps.openRelaySocket)
    return leases.filter((lease, index) => {
      const renewed = reply.bodies[index]?.LocalBrowserLeaseRenewed as { next_sequence?: unknown; expires_at_ms?: unknown; expires_in_ms?: unknown } | undefined
      const refused = reply.daemonPublicKey !== lease.grant.daemonPublicKey || renewed?.next_sequence !== attempts[index]! + 1
        // The end is written in the kernel's clock: it is never compared with this page's (row 236); the lease keeper times the lease.
        || typeof renewed.expires_at_ms !== "number" || !Number.isFinite(renewed.expires_at_ms) || renewed.expires_at_ms <= 0
      if (!refused) { lease.expiresAtMs = renewed!.expires_at_ms as number; lease.lifetimeMs = lifetimeIn(renewed!.expires_in_ms) }
      return refused
    })
  }

  /**
   * protocol 917: the same grant and handshake over a WebRTC data
   * channel to whichever kernel address the browser reaches (LAN, public,
   * Tailscale). Any failure falls back to the relay and retries after the
   * cooldown.
   */
  private async openDataChannel(input: OpenLocalSocketInput, kernelRef: string): Promise<WebSocket | null> {
    const state = this.kernels.get(kernelRef) ?? freshState()
    this.kernels.set(kernelRef, state)
    if (state.blockedReason || state.cooldownUntilMs > this.nowMs()) return null
    state.opening++
    const startedAtMs = this.nowMs()
    let headStart: ReturnType<typeof setTimeout> | undefined
    try {
      this.notify()
      input.signal?.throwIfAborted()
      // Give a known direct endpoint first use of the lane. A slow attempt
      // can still stage a later upgrade through the lifecycle's epoch guard.
      const canSignal = (input.localDaemonProtocolVersion ?? 0) >= screenSignalProtocol
      let yielded = false
      const release = () => {
        if (yielded || input.signal?.aborted || this.directOnly(kernelRef)) return
        yielded = true
        input.onDiscoveryPending?.()
      }
      if (!canSignal) release()
      else headStart = setTimeout(release, 400)
      const keypair = await this.deps.bindingKeypair(kernelRef)
      const { relayToken, directLease, directSignal } = await this.leaseCredentials(kernelRef, input.target)
      input.signal?.throwIfAborted()
      const route = canSignal && directLease ? directSignal : undefined
      const servers = resolveRelayIceServers(input.relayUrls, input.iceServers)
      const attempts = route ? screenIceAttempts(servers, route.network) : [{ phase: "host" as const, servers, budgetMs: 0 }]
      if (!route) release()
      else if (!yielded) {
        clearTimeout(headStart)
        const budget = attempts.reduce((ms, attempt) => ms + attempt.budgetMs, 0)
        headStart = setTimeout(release, Math.max(0, budget - (this.nowMs() - startedAtMs)))
      }
      const connected = await this.tryCandidates(input, keypair, kernelRef, state, relayToken, route, attempts)
      if (!connected) return null
      const { socket, grant } = connected
      if (input.signal?.aborted) { socket.close(); return null }
      this.lease(kernelRef).keeper.add({ socket, grant, input, keypair, signedRenewal: directLease !== undefined, sequence: 1, expiresAtMs: grant.expiresAtMs, lifetimeMs: grant.lifetimeMs })
      state.cooldownMs = 0
      state.proven = true
      this.setStatus(state, "local")
      input.logTransport("info", "direct_datachannel_connected", {
        lane: input.lane,
        elapsedMs: this.nowMs() - startedAtMs,
        target: input.targetForLogs,
      })
      return socket
    } catch (error) {
      if (input.signal?.aborted) return null
      const message = error instanceof Error ? error.message : String(error)
      if (error instanceof LocalDirectSecurityError) {
        state.blockedReason = message
        this.setStatus(state, "blocked")
      } else {
        this.cooldown(state)
      }
      input.logTransport("debug", "direct_datachannel_fallback_to_relay", {
        lane: input.lane,
        message,
        elapsedMs: this.nowMs() - startedAtMs,
        blocked: state.blockedReason !== null,
        cooldownMs: state.cooldownMs,
        target: input.targetForLogs,
      })
      return null
    } finally {
      clearTimeout(headStart)
      state.opening--
      this.notify()
    }
  }

  private async tryCandidates(
    input: OpenLocalSocketInput, keypair: RelayKeypair, kernelRef: string, state: KernelState,
    relayToken: string, route: DirectSignal | undefined, attempts: ReturnType<typeof screenIceAttempts>,
  ): Promise<{ socket: WebSocket; grant: LocalDirectGrant } | null> {
    for (const attempt of attempts) {
      input.signal?.throwIfAborted()
      if (!this.consented(kernelRef) || !this.wantsDirect(kernelRef)) return null
      const start = this.nowMs()
      const offer = await (this.deps.createDataChannelOffer ?? createDataChannelOffer)(
        attempt.servers, route ? Math.floor(attempt.budgetMs / 2) : undefined,
      )
      let admitted = false
      try {
        input.signal?.throwIfAborted()
        if (!this.consented(kernelRef) || !this.wantsDirect(kernelRef)) return null
        const grant = route
          ? this.readGrant(input, route.publicKey, await signalScreen(route, keypair, kernelRef, offer.sdp, attempt.phase, input.signal))
          : await this.mintGrant({ ...input, relayToken }, keypair, offer.sdp)
        input.signal?.throwIfAborted()
        if (!this.consented(kernelRef) || !this.wantsDirect(kernelRef)) return null
        await offer.peer.setRemoteDescription({ type: "answer", sdp: grant.answer })
        const connectMs = route ? Math.max(1, attempt.budgetMs - (this.nowMs() - start)) : undefined
        const carrier = new DataChannelSocket(offer.peer, offer.channel, connectMs)
        const socket = await this.adoptCarrier(input, keypair, grant, state, carrier as unknown as WebSocket)
        if (!socket) return null
        admitted = true
        return { socket, grant }
      } catch (error) {
        // Only a failure to open ICE warrants a new offer. Never retry
        // admission, a failed proof or anything sent on an admitted lane.
        if (!(error instanceof IceUnreachable) || attempt === attempts.at(-1)) throw error
      } finally {
        if (!admitted) offer.peer.close()
      }
    }
    return null
  }

  /** Mints the grant over a short-lived relay lane authenticated like any other. */
  private async mintGrant(input: OpenLocalSocketInput, keypair: RelayKeypair, offer: string): Promise<LocalDirectGrant> {
    const { daemonPublicKey, bodies: [body] } = await requestLocalBrowserAuthorization(input, keypair,
      () => [{ local_browser_connect: { offer } }], this.deps.openRelaySocket)
    if (!body) throw new Error("relay refused local authorization")
    return this.readGrant(input, daemonPublicKey, body.LocalBrowserConnectIssued)
  }

  private readGrant(input: OpenLocalSocketInput, daemonPublicKey: string, issued: unknown): LocalDirectGrant {
    const grant = issued as {
      answer?: unknown; grant?: unknown; kernel_id?: unknown; endpoint_epoch?: unknown; expires_at_ms?: unknown; expires_in_ms?: unknown
    } | undefined
    if (typeof grant?.answer !== "string" || grant.answer.length === 0 || typeof grant.grant !== "string" || typeof grant.kernel_id !== "string"
      || typeof grant.endpoint_epoch !== "string"
      || typeof grant.expires_at_ms !== "number" || !Number.isFinite(grant.expires_at_ms) || grant.expires_at_ms <= 0) {
      throw new LocalDirectSecurityError("kernel returned an invalid local endpoint")
    }
    if (input.target.daemon_id && grant.kernel_id !== input.target.daemon_id) {
      throw new LocalDirectSecurityError("local connection grant names another kernel")
    }
    return { answer: grant.answer, grant: grant.grant, kernelId: grant.kernel_id,
      endpointEpoch: grant.endpoint_epoch, daemonPublicKey, expiresAtMs: grant.expires_at_ms, lifetimeMs: lifetimeIn(grant.expires_in_ms) }
  }

  /** Proves the kernel behind the data channel with the grant's handshake, then attaches it as an ordinary relay socket. */
  private adoptCarrier(
    input: OpenLocalSocketInput,
    keypair: RelayKeypair,
    grant: LocalDirectGrant,
    state: KernelState,
    socket: WebSocket,
  ): Promise<WebSocket | null> {
    const schedule = this.deps.setTimeout ?? setTimeout
    const cancel = this.deps.clearTimeout ?? clearTimeout
    return new Promise<WebSocket | null>((resolve, reject) => {
      let timer: ReturnType<typeof setTimeout> | number | undefined
      let settled = false
      // The handshake is bounded from the moment the channel is open.
      const onOpen = () => {
        if (settled) return
        timer ??= schedule(() => fail(new Error("local kernel handshake timed out")), handshakeTimeoutMs)
      }
      let challenge: string | null = null
      const fail = (error: Error) => {
        if (settled) return
        settled = true
        cleanup()
        if (socket.readyState === WebSocket.CONNECTING || socket.readyState === WebSocket.OPEN) {
          socket.close()
        }
        reject(error)
      }
      const onMessage = (event: MessageEvent) => {
        if (settled) return
        onOpen()
        void Promise.resolve().then(() => {
          if (settled) return null
          input.signal?.throwIfAborted()
          return this.handleHandshakeFrame(event.data, keypair, grant, challenge)
        }).then((next) => {
          if (settled || !next) return
          if (next.kind === "challenge") {
            challenge = next.challenge
            socket.send(next.reply)
            return
          }
          if (input.signal?.aborted) {
            fail(new DOMException("local attempt cancelled", "AbortError"))
            return
          }
          if (!this.consented(grant.kernelId) || !this.wantsDirect(grant.kernelId)) {
            settled = true
            cleanup()
            if (socket.readyState === WebSocket.CONNECTING || socket.readyState === WebSocket.OPEN) {
              socket.close()
            }
            resolve(null)
            return
          }
          settled = true
          cleanup()
          attachConnectedBrowserKernelWebSocket(socket, grant.daemonPublicKey, {
            ...input,
            onMessage: (data, receivedAt) => {
              // A kernel close frame retires the epoch and aborts this signal
              // before the WebSocket close event. Record recovery first.
              const close = input.signal?.aborted ? null : parseFrame<RelayCloseFrame | DirectRenewal>(data)
              if (close?.kind === "direct_renewed") {
                acceptDirectRenewal(socket, close)
                return
              }
              if (close?.kind === "close") {
                if (close.kernel_reload === true) state.kernelReloadUntilMs = this.nowMs() + kernelReloadWindowMs
                else this.cooldown(state)
              }
              input.onMessage(data, receivedAt)
            },
            onClosed: (...args) => {
              // Observe failure before lifecycle recovery cancels the remaining lanes. A carrier a hidden page let go is not a
              // failure: the tab takes it back as soon as it shows (T1b).
              if (!input.signal?.aborted && this.wantsDirect(input.target.daemon_id ?? "")) this.cooldown(state)
              input.onClosed(...args)
            },
          })
          resolve(socket)
        }, (error: unknown) => fail(error instanceof Error ? error : new Error(String(error))))
      }
      const unreachable = (message: string) => fail(timer === undefined ? new IceUnreachable(message) : new Error(message))
      const onError = () => unreachable("local kernel endpoint is unreachable")
      const onClose = (event: CloseEvent) => unreachable(event.reason || `local kernel endpoint closed (${event.code})`)
      const onAbort = () => fail(new DOMException("local attempt cancelled", "AbortError"))
      const cleanup = () => {
        if (timer !== undefined) {
          cancel(timer)
          timer = undefined
        }
        input.signal?.removeEventListener("abort", onAbort)
        socket.removeEventListener("open", onOpen)
        socket.removeEventListener("message", onMessage)
        socket.removeEventListener("error", onError)
        socket.removeEventListener("close", onClose)
      }
      input.signal?.addEventListener("abort", onAbort, { once: true })
      if (input.signal?.aborted) { onAbort(); return }
      socket.addEventListener("open", onOpen)
      socket.addEventListener("message", onMessage)
      socket.addEventListener("error", onError)
      socket.addEventListener("close", onClose)
      if (socket.readyState === WebSocket.OPEN) onOpen()
    })
  }

  private async handleHandshakeFrame(
    data: unknown,
    keypair: RelayKeypair,
    grant: LocalDirectGrant,
    challenge: string | null,
  ): Promise<{ readonly kind: "challenge"; readonly challenge: string; readonly reply: string } | { readonly kind: "connected" }> {
    const frame = parseFrame<LocalHandshakeFrame>(data)
    if (frame?.kind === "close") {
      throw new Error(`local kernel refused the connection: ${frame.reason}`)
    }
    if (frame?.kind === "local_challenge" && challenge === null) {
      if (frame.kernel_id !== grant.kernelId || frame.endpoint_epoch !== grant.endpointEpoch) {
        throw new LocalDirectSecurityError("local endpoint is not the kernel that issued the grant")
      }
      const proof = await encryptRelayPayloadWithKeypair(grant.daemonPublicKey, keypair, JSON.stringify({
        grant: grant.grant,
        challenge: frame.challenge,
        origin: this.origin(),
        kernel_id: grant.kernelId,
        endpoint_epoch: grant.endpointEpoch,
      }))
      return {
        kind: "challenge",
        challenge: frame.challenge,
        reply: JSON.stringify({ kind: "local_connect", proof }),
      }
    }
    if (frame?.kind === "local_connected" && challenge !== null) {
      // Only the holder of the pinned kernel key could read the grant and
      // answer with it; an impostor listener on the port cannot.
      if (frame.daemon_public_key !== grant.daemonPublicKey || frame.proof?.sender_public_key !== grant.daemonPublicKey) {
        throw new LocalDirectSecurityError("local endpoint did not prove the pinned kernel key")
      }
      let confirmed: { readonly grant?: unknown; readonly challenge?: unknown }
      try {
        confirmed = JSON.parse(await decryptRelayPayload(keypair.privateKey, frame.proof))
      } catch {
        throw new LocalDirectSecurityError("local endpoint did not prove the pinned kernel key")
      }
      if (confirmed.grant !== grant.grant || confirmed.challenge !== challenge) {
        throw new LocalDirectSecurityError("local endpoint proof does not match this connection")
      }
      return { kind: "connected" }
    }
    throw new Error("local kernel sent an unexpected handshake frame")
  }

  /** Every failed attempt doubles the wait up to the ceiling; a success, a returning kernel or a network change restarts it, from a short wait once the link has worked. */
  private cooldown(state: KernelState): void {
    if (state.cooldownUntilMs > this.nowMs()) return
    if (this.nowMs() < state.kernelReloadUntilMs) {
      state.cooldownUntilMs = this.nowMs() + kernelReloadCooldownMs
      this.setStatus(state, "relay")
      return
    }
    state.cooldownMs = Math.min(Math.max(state.cooldownMs * 2, state.proven ? lostLinkRetryMs : initialCooldownMs), maximumCooldownMs)
    state.cooldownUntilMs = this.nowMs() + state.cooldownMs
    this.setStatus(state, "relay")
    this.notify()
  }

  /** The kernel came back or the network changed: what failed before may work now, so the kernel (every kernel when none is named) retries at once. */
  resetCooldowns(only?: string): void {
    for (const [kernelRef, state] of this.kernels) {
      if ((only !== undefined && kernelRef !== only) || state.blockedReason || !this.consented(kernelRef)) continue
      state.cooldownUntilMs = 0
      state.cooldownMs = 0
      state.speedDemotions = 0
    }
    this.notify()
  }

  private setStatus(state: KernelState, status: LocalDirectStatus): void {
    if (state.lastStatus !== status) {
      state.lastStatus = status
      this.notify()
    }
  }

  private notify(): void {
    for (const listener of this.listeners) listener()
  }

  private notifyConsent(kernelRef: string, enabled: boolean): void {
    for (const listener of [...this.consentListeners]) listener(kernelRef, enabled)
    this.notify()
  }

  private origin(): string {
    return this.deps.origin?.() ?? globalThis.location.origin
  }

  private nowMs(): number {
    return this.deps.nowMs?.() ?? Date.now()
  }

  private storage(): Pick<Storage, "getItem" | "setItem" | "removeItem"> | null {
    try {
      const storage = this.deps.storage === undefined ? globalThis.localStorage : this.deps.storage
      if (!storage) return null
      // Profile storage can be disabled or full. It must not interrupt admission.
      return {
        getItem: (key) => { try { return storage.getItem(key) } catch { return null } },
        setItem: (key, value) => { try { storage.setItem(key, value) } catch { /* best effort */ } },
        removeItem: (key) => { try { storage.removeItem(key) } catch { /* best effort */ } },
      }
    } catch { return null }
  }
}

type LocalHandshakeFrame =
  | RelayCloseFrame
  | {
    readonly kind: "local_challenge"
    readonly kernel_id: string
    readonly endpoint_epoch: string
    readonly challenge: string
  }
  | {
    readonly kind: "local_connected"
    readonly daemon_public_key: string
    readonly proof: EncryptedRelayPayload | null
  }

function freshState(): KernelState {
  return { cooldownUntilMs: 0, cooldownMs: 0, speedDemotions: 0, kernelReloadUntilMs: 0, proven: false, blockedReason: null, lastStatus: "relay", opening: 0, relayRttMs: null, relayRttAtMs: 0 }
}
