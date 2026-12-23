// MP-08/MP-11 protocol 520 + remote WebRTC direct: a carrier of the existing
// encrypted terminal protocol. Same-machine targets use loopback WebSocket;
// remote id-addressed targets upgrade in the background to WebRTC DataChannel
// when direct RTT is at least as fast as the relay, with zero user-visible UI.
import WebSocket from "ws"
import type { EncryptedRelayPayload, RelayTarget } from "./kernel-transport-frames.js"
import type { RelayClientIdentity } from "./relay-crypto.js"
import { buildRelayConnectFrame } from "./relay-transport.js"
import {
  createTerminalRtcOffer,
  relayStunUrls,
  TerminalRtcSocket,
  type RelayIceServer,
  type TerminalRtcOffer,
} from "./terminal-rtc-socket.js"

type WsGrant = {
  endpoint: string; grant: string; kernel_id: string; endpoint_epoch: string
  paired_origin: string; expires_at_ms: number
}
type RtcGrant = {
  answer: string; grant: string; kernel_id: string; endpoint_epoch: string
  paired_origin: string; expires_at_ms: number
}
type AnyGrant = {
  grant: string; kernel_id: string; endpoint_epoch: string
  paired_origin: string; expires_at_ms: number
}
type Lease = {
  lane: "control" | "event"
  socket: WebSocket
  rtcSocket: TerminalRtcSocket | null
  grant: AnyGrant
  sequence: number
  key: string
  consecutiveSlowChecks: number
}
type LeaseDiagnostic = { cause: "lease_response_refused" | "lease_transport_failed";
  retrying?: boolean; sequenceMatches?: boolean; expired?: boolean }

const endpointPattern = /^ws:\/\/127\.0\.0\.1:([1-9]\d{0,4})\/v1\/browser$/
const promoteRatio = 1.08
const promoteToleranceMs = 5
const demoteRatio = 1.25
const demoteMarginMs = 15
const severeDemoteRatio = 2
const severeDemoteMarginMs = 50
const speedDemotionCooldownMs = 15_000
const turnRotationLeadMs = 60_000
const turnDemoteLeadMs = 15_000

function retireLocalSocket(socket: WebSocket): void {
  if (socket instanceof TerminalRtcSocket) {
    socket.close(1000, "carrier retired")
  } else {
    socket.terminate()
  }
}

export class TerminalLocalDirect {
  private readonly leases = new Set<Lease>()
  private timer: NodeJS.Timeout | null = null
  private retry: NodeJS.Timeout | null = null
  private cooldownUntil = 0
  private closed = false
  private epoch = 0
  private readonly pending = new Set<WebSocket>()
  private readonly pendingOffers = new Set<TerminalRtcOffer>()
  private readonly sockets = new WeakSet<WebSocket>()
  private readonly staged = new Map<string, { socket: WebSocket; key: string }>()
  private readonly stagingInFlight = new Set<string>()
  private lastRelayRttMs: number | null = null
  private latestIceServers: RelayIceServer[] = []

  constructor(private readonly input: {
    // The client's current relay identity; the shared relay renewal keeps it fresh.
    relayUrl: string; token(): string; target: RelayTarget; identity: RelayClientIdentity
    eligible(): boolean
    remoteEligible?(): boolean
    retryCarrier(lane?: "control" | "event", allowDirectRotation?: boolean): void
    onCooldownExpired?(): void
    onVoluntaryDemote?(socket: WebSocket): void
    onDiagnostic?(diagnostic: LeaseDiagnostic): void
  }) {}

  isLocal(socket: WebSocket | null): boolean { return socket !== null && this.sockets.has(socket) }

  setIceServers(iceServers: unknown): void {
    if (Array.isArray(iceServers) && iceServers.length > 0) {
      this.latestIceServers = iceServers as RelayIceServer[]
    }
  }

  hasImmediateLocal(): boolean {
    return !this.closed && this.input.eligible() && Date.now() >= this.cooldownUntil
  }

  canRemoteDirect(): boolean {
    return !this.closed && this.input.remoteEligible?.() === true && Date.now() >= this.cooldownUntil
  }

  takeStaged(lane: string, expectedKey: string): WebSocket | null {
    const entry = this.staged.get(lane)
    if (!entry) return null
    this.staged.delete(lane)
    if (this.closed || entry.key !== expectedKey || entry.socket.readyState !== WebSocket.OPEN) {
      entry.socket.terminate()
      return null
    }
    return entry.socket
  }

  hasStaged(lane: string): boolean {
    const entry = this.staged.get(lane)
    return Boolean(!this.closed && entry && entry.socket.readyState === WebSocket.OPEN)
  }

  /**
   * Starts proving a direct channel (same-machine loopback WS or remote WebRTC)
   * in the background while the relay keeps carrying the lane untouched.
   * Calls `retryCarrier(lane)` ONLY once a replacement is actually staged and open.
   */
  stageRemoteInBackground(lane: "control" | "event", expectedKey: string, forceRotation = false): void {
    if (this.closed || (!forceRotation && Date.now() < this.cooldownUntil)) return
    if (this.staged.has(lane) || this.stagingInFlight.has(lane)) return
    const wantLoopback = this.input.eligible()
    const wantRemote = !wantLoopback && this.input.remoteEligible?.() === true
    if (!wantLoopback && !wantRemote) return
    this.stagingInFlight.add(lane)
    const attempt = wantLoopback
      ? this.openLoopbackWs(expectedKey, lane)
      : this.openRemoteRtc(expectedKey, lane)
    void attempt.then((socket) => {
      this.stagingInFlight.delete(lane)
      if (!socket) return
      if (this.closed || socket.readyState !== WebSocket.OPEN) {
        retireLocalSocket(socket)
        return
      }
      const existing = this.staged.get(lane)
      if (existing) retireLocalSocket(existing.socket)
      this.staged.set(lane, { socket, key: expectedKey })
      socket.once("close", () => {
        if (this.staged.get(lane)?.socket === socket) this.staged.delete(lane)
      })
      this.input.retryCarrier(lane, forceRotation)
    }).catch(() => {
      this.stagingInFlight.delete(lane)
    })
  }

  async open(expectedKey: string, lane: "control" | "event" = "control"): Promise<WebSocket | null> {
    if (this.closed) return null
    const staged = this.takeStaged(lane, expectedKey)
    if (staged) return staged
    if (Date.now() < this.cooldownUntil) return null
    if (this.input.eligible()) {
      return this.openLoopbackWs(expectedKey, lane)
    }
    return null
  }

  private async openLoopbackWs(expectedKey: string, lane: "control" | "event"): Promise<WebSocket | null> {
    const epoch = this.epoch
    try {
      const { bodies: [body] } = await this.authorize([{ local_terminal_connect: {} }], expectedKey)
      const grant = body?.LocalTerminalConnectIssued as WsGrant | undefined
      if (!grant || typeof grant.endpoint !== "string" || !endpointPattern.test(grant.endpoint) || Number(new URL(grant.endpoint).port) > 65535
        || grant.kernel_id !== this.input.target.daemon_id || typeof grant.grant !== "string" || !grant.grant
        || typeof grant.endpoint_epoch !== "string" || !grant.endpoint_epoch
        || !isValidGrantExpiry(grant.expires_at_ms, Date.now())) throw Error("invalid terminal direct grant")
      validatePairedOrigin(grant.paired_origin)
      const socket = await this.proveWs(grant, expectedKey)
      if (this.closed || this.epoch !== epoch || !this.input.eligible()) { socket.terminate(); return null }
      this.registerLease(lane, socket, null, grant, expectedKey)
      return socket
    } catch { if (!this.closed) this.cooldown(); return null }
  }

  private async openRemoteRtc(expectedKey: string, lane: "control" | "event"): Promise<WebSocket | null> {
    const epoch = this.epoch
    let offer: TerminalRtcOffer | null = null
    try {
      const stunUrls = relayStunUrls(this.input.relayUrl)
      offer = await createTerminalRtcOffer(stunUrls, 4_000, this.latestIceServers, this.input.relayUrl)
      if (!offer) return null
      this.pendingOffers.add(offer)
      const { bodies: [body], rpcRttMs } = await this.authorize([{ local_terminal_connect: { offer: offer.sdp } }], expectedKey)
      this.lastRelayRttMs = rpcRttMs
      const grant = body?.LocalTerminalConnectIssued as RtcGrant | undefined
      if (!grant || typeof grant.answer !== "string" || !grant.answer
        || grant.kernel_id !== this.input.target.daemon_id || typeof grant.grant !== "string" || !grant.grant
        || typeof grant.endpoint_epoch !== "string" || !grant.endpoint_epoch
        || !isValidGrantExpiry(grant.expires_at_ms, Date.now())) {
        throw Error("invalid terminal rtc grant")
      }
      validatePairedOrigin(grant.paired_origin)
      const rtcSocket = await offer.acceptAnswer(grant.answer)
      this.pendingOffers.delete(offer)
      offer = null
      const socket = await this.proveOnSocket(rtcSocket as unknown as WebSocket, grant, expectedKey)
      if (this.closed || this.epoch !== epoch || !this.input.remoteEligible?.()) {
        retireLocalSocket(socket)
        return null
      }
      // Brief settle window so ICE can finish promoting srflx over relayed when both exist.
      await new Promise(resolve => setTimeout(resolve, 200))
      // Speed-based path selection: adopt direct only when at least as fast as the relay.
      const directRttMs = await rtcSocket.measureRttMs(3, 1_500)
      const relayProbe = await this.measureRelayRtt(expectedKey)
      const relayRttMs = relayProbe ?? this.lastRelayRttMs
      if (directRttMs !== null && relayRttMs !== null && directRttMs > relayRttMs * promoteRatio + promoteToleranceMs) {
        retireLocalSocket(socket)
        this.cooldown(speedDemotionCooldownMs)
        return null
      }
      this.registerLease(lane, socket, rtcSocket, grant, expectedKey)
      return socket
    } catch {
      if (offer) {
        this.pendingOffers.delete(offer)
        offer.cancel()
      }
      if (!this.closed) this.cooldown()
      return null
    }
  }

  private registerLease(
    lane: "control" | "event",
    socket: WebSocket,
    rtcSocket: TerminalRtcSocket | null,
    grant: AnyGrant,
    expectedKey: string,
  ): void {
    const lease: Lease = { lane, socket, rtcSocket, grant, sequence: 1, key: expectedKey, consecutiveSlowChecks: 0 }
    this.leases.add(lease)
    this.sockets.add(socket)
    socket.once("close", () => {
      this.leases.delete(lease)
      if (!this.closed) this.cooldown()
      if (!this.leases.size) { clearTimeout(this.timer!); this.timer = null }
    })
    this.scheduleRenewal(10_000)
  }

  close(): void {
    this.closed = true; this.epoch++
    clearTimeout(this.timer!); clearTimeout(this.retry!)
    this.timer = null; this.retry = null
    for (const offer of this.pendingOffers) offer.cancel()
    this.pendingOffers.clear()
    for (const entry of this.staged.values()) retireLocalSocket(entry.socket)
    this.staged.clear()
    for (const socket of this.pending) retireLocalSocket(socket)
    for (const lease of this.leases) retireLocalSocket(lease.socket)
    this.pending.clear(); this.leases.clear()
  }

  private cooldown(delayMs = 30_000): void {
    if (Date.now() < this.cooldownUntil) return
    this.cooldownUntil = Date.now() + delayMs
    this.retry = setTimeout(() => {
      this.retry = null
      if (!this.closed && (this.input.eligible() || this.input.remoteEligible?.())) {
        // Probe in the background without closing or reconnecting working relay lanes.
        this.input.onCooldownExpired?.()
      }
    }, delayMs)
    this.retry.unref()
  }

  private scheduleRenewal(delay: number): void {
    if (this.closed || this.timer || !this.leases.size) return
    this.timer = setTimeout(() => { this.timer = null; void this.renew(false) }, delay)
    this.timer.unref()
  }

  private async measureRelayRtt(expectedKey: string): Promise<number | null> {
    try {
      const { rpcRttMs } = await this.authorize([{ GetDaemonHealth: null }], expectedKey)
      this.lastRelayRttMs = rpcRttMs
      return rpcRttMs
    } catch {
      return null
    }
  }

  private async renew(retrying: boolean): Promise<void> {
    const leases = [...this.leases].filter(lease => lease.socket.readyState === WebSocket.OPEN)
    if (!leases.length || this.closed) return
    try {
      // Every attempt spends a sequence, including a lost response. Renewal
      // always uses the real relay; a direct socket never extends its own lease.
      const attempts = leases.map(lease => lease.sequence++)
      const { bodies: replies } = await this.authorize(leases.map((lease, index) => ({ local_terminal_renew: {
        grant: lease.grant.grant, sequence: attempts[index],
      } })), leases[0]!.key)
      for (const [index, lease] of leases.entries()) {
        const reply = replies[index]?.LocalTerminalLeaseRenewed as { expires_at_ms?: number; next_sequence?: number } | undefined
        const validExpiry = typeof reply?.expires_at_ms === "number" && Number.isFinite(reply.expires_at_ms) && reply.expires_at_ms > Date.now()
        if (lease.key !== leases[0]!.key || reply?.next_sequence !== attempts[index]! + 1 || !validExpiry) {
          this.diagnose({ cause: "lease_response_refused", sequenceMatches: reply?.next_sequence === attempts[index]! + 1,
            expired: !validExpiry })
          lease.socket.terminate()
          continue
        }
        // Proactive make-before-break rotation ONLY when the carrier's selected
        // ICE path actually uses a TURN allocation (never for host/srflx RTC).
        const activeTurnExpiresAtMs = lease.rtcSocket?.activeTurnExpiresAtMs() ?? null
        if (lease.rtcSocket && activeTurnExpiresAtMs !== null && lease.socket.readyState === WebSocket.OPEN) {
          const remainingMs = activeTurnExpiresAtMs - Date.now()
          if (remainingMs <= turnDemoteLeadMs) {
            if (this.input.onVoluntaryDemote) {
              this.input.onVoluntaryDemote(lease.socket)
            } else {
              retireLocalSocket(lease.socket)
            }
            continue
          }
          if (remainingMs <= turnRotationLeadMs) {
            this.stageRemoteInBackground(lease.lane, lease.key, true)
            continue
          }
        }
        // Mid-session speed re-check for remote WebRTC leases: measure a clean
        // relay probe and voluntarily demote make-before-break if direct is slower.
        if (lease.rtcSocket && lease.socket.readyState === WebSocket.OPEN) {
          const directRttMs = await lease.rtcSocket.measureRttMs(3, 1_500)
          const relayProbeMs = await this.measureRelayRtt(lease.key)
          if (directRttMs !== null && relayProbeMs !== null && Number.isFinite(relayProbeMs)) {
            if (directRttMs > relayProbeMs * severeDemoteRatio + severeDemoteMarginMs) {
              lease.consecutiveSlowChecks = 2
            } else if (directRttMs > relayProbeMs * demoteRatio + demoteMarginMs) {
              lease.consecutiveSlowChecks += 1
            } else {
              lease.consecutiveSlowChecks = 0
            }
            if (lease.consecutiveSlowChecks >= 2) {
              this.cooldown(speedDemotionCooldownMs)
              if (this.input.onVoluntaryDemote) {
                this.input.onVoluntaryDemote(lease.socket)
              } else {
                lease.socket.terminate()
              }
            }
          }
        }
      }
      this.scheduleRenewal(10_000)
    } catch {
      this.diagnose({ cause: "lease_transport_failed", retrying })
      if (!retrying && !this.closed) {
        this.timer = setTimeout(() => { this.timer = null; void this.renew(true) }, 1_000)
        this.timer.unref()
      } else for (const lease of leases) lease.socket.terminate()
    }
  }

  private diagnose(diagnostic: LeaseDiagnostic): void {
    try { this.input.onDiagnostic?.(diagnostic) } catch { /* Observation must not change lease handling. */ }
  }

  private authorize(bodies: readonly unknown[], expectedKey: string): Promise<{ bodies: Record<string, unknown>[]; rpcRttMs: number }> {
    const { identity, target } = this.input
    const results = new Map<number, Record<string, unknown>>()
    let rpcStartedAt = 0
    return this.exchange(this.input.relayUrl, {}, (socket, frame, resolve, reject) => {
      if (frame.kind === "client_connected") {
        const connectedTarget = frame.target as RelayTarget | undefined
        if (frame.daemon_public_key !== expectedKey || connectedTarget?.daemon_id !== target.daemon_id) { reject(Error("terminal relay identity changed")); return }
        this.setIceServers(frame.ice_servers)
        rpcStartedAt = performance.now()
        bodies.forEach((body, index) => socket.send(JSON.stringify({ kind: "client_request", request_id: String(index),
          target, encrypted_request: identity.encrypt(expectedKey, JSON.stringify(body)) })))
        return
      }
      if (frame.kind === "client_response") {
        const index = Number(frame.request_id)
        if (!Number.isSafeInteger(index) || index < 0 || index >= bodies.length || results.has(index)) { reject(Error("invalid terminal lease response")); return }
        if (frame.error || !frame.encrypted_response) { reject(Error("terminal lease refused")); return }
        results.set(index, JSON.parse(identity.decrypt(frame.encrypted_response as EncryptedRelayPayload, expectedKey)))
        if (results.size === bodies.length) {
          resolve({ bodies: bodies.map((_, i) => results.get(i)!), rpcRttMs: Math.max(0, performance.now() - rpcStartedAt) })
        }
        return
      }
      reject(Error("unexpected terminal relay frame"))
    }, socket => socket.send(JSON.stringify(buildRelayConnectFrame(this.input.token(), target))))
  }

  private proveWs(grant: WsGrant, expectedKey: string): Promise<WebSocket> {
    let challenge: string | null = null
    return this.exchange(grant.endpoint, { headers: { Origin: grant.paired_origin } }, (socket, frame, resolve, reject) => {
      if (frame.kind === "local_challenge" && challenge === null) {
        if (frame.kernel_id !== grant.kernel_id || frame.endpoint_epoch !== grant.endpoint_epoch || typeof frame.challenge !== "string") { reject(Error("terminal endpoint identity mismatch")); return }
        challenge = frame.challenge
        socket.send(JSON.stringify({ kind: "local_connect", proof: this.input.identity.encrypt(expectedKey, JSON.stringify({
          grant: grant.grant, challenge, origin: grant.paired_origin, kernel_id: grant.kernel_id, endpoint_epoch: grant.endpoint_epoch,
        })) }))
        return
      }
      if (frame.kind === "local_connected" && challenge !== null && frame.daemon_public_key === expectedKey) {
        const proof = JSON.parse(this.input.identity.decrypt(frame.proof as EncryptedRelayPayload, expectedKey))
        if (!isPlainRecord(proof) || proof.grant !== grant.grant || proof.challenge !== challenge) { reject(Error("terminal kernel proof mismatch")); return }
        resolve(socket); return
      }
      reject(Error("terminal direct proof refused"))
    })
  }

  private proveOnSocket(socket: WebSocket, grant: AnyGrant, expectedKey: string): Promise<WebSocket> {
    if (this.closed) {
      socket.terminate()
      return Promise.reject(Error("terminal direct client closed"))
    }
    return new Promise<WebSocket>((resolve, reject) => {
      this.pending.add(socket)
      let challenge: string | null = null
      let settled = false
      const timer = setTimeout(() => finish(Error("terminal direct proof timed out")), 5_000)
      timer.unref()
      const onMessage = (data: WebSocket.RawData) => {
        try {
          const raw = String(data)
          if (raw.length > 16 * 1024) throw Error("oversized handshake frame")
          const parsed = JSON.parse(raw)
          if (!isPlainRecord(parsed)) throw Error("invalid terminal direct handshake frame")
          const frame = parsed
          if (frame.kind === "local_challenge" && challenge === null) {
            if (frame.kernel_id !== grant.kernel_id || frame.endpoint_epoch !== grant.endpoint_epoch || typeof frame.challenge !== "string") {
              finish(Error("terminal endpoint identity mismatch")); return
            }
            challenge = frame.challenge
            socket.send(JSON.stringify({ kind: "local_connect", proof: this.input.identity.encrypt(expectedKey, JSON.stringify({
              grant: grant.grant, challenge, origin: grant.paired_origin, kernel_id: grant.kernel_id, endpoint_epoch: grant.endpoint_epoch,
            })) }))
            return
          }
          if (frame.kind === "local_connected" && challenge !== null && frame.daemon_public_key === expectedKey) {
            const proof = JSON.parse(this.input.identity.decrypt(frame.proof as EncryptedRelayPayload, expectedKey))
            if (!isPlainRecord(proof) || proof.grant !== grant.grant || proof.challenge !== challenge) {
              finish(Error("terminal kernel proof mismatch")); return
            }
            finish(null, socket)
            return
          }
          finish(Error("terminal direct proof refused"))
        } catch {
          finish(Error("invalid terminal direct handshake frame"))
        }
      }
      const onError = () => finish(Error("terminal direct channel error"))
      const onClose = () => finish(Error("terminal direct channel closed"))
      const finish = (error: Error | null, result?: WebSocket) => {
        if (settled) return
        settled = true
        clearTimeout(timer)
        this.pending.delete(socket)
        socket.off("message", onMessage); socket.off("error", onError); socket.off("close", onClose)
        socket.on("error", () => {})
        if (error) { socket.terminate(); reject(error) }
        else resolve(result!)
      }
      socket.on("message", onMessage); socket.once("error", onError); socket.once("close", onClose)
    })
  }

  private exchange<T>(url: string, options: WebSocket.ClientOptions,
    frame: (socket: WebSocket, body: Record<string, unknown>, resolve: (result: T) => void, reject: (error: Error) => void) => void,
    onOpen?: (socket: WebSocket) => void): Promise<T> {
    if (this.closed) return Promise.reject(Error("terminal direct client closed"))
    return new Promise<T>((resolve, reject) => {
      const socket = new WebSocket(url, { ...options, handshakeTimeout: 5_000, maxPayload: 2 * 1024 * 1024 })
      this.pending.add(socket)
      const timer = setTimeout(() => finish(Error("terminal authorization timed out")), 5_000)
      timer.unref()
      const onMessage = (data: WebSocket.RawData) => {
        try {
          const text = data.toString()
          if (text.length > 16 * 1024) throw Error("oversized authorization frame")
          const parsed = JSON.parse(text)
          if (!isPlainRecord(parsed)) throw Error("invalid terminal authorization frame")
          frame(socket, parsed, result => finish(null, result), error => finish(error))
        } catch { finish(Error("invalid terminal authorization frame")) }
      }
      const onError = () => finish(Error("terminal authorization unavailable"))
      const onClose = () => finish(Error("terminal authorization closed"))
      let settled = false
      const finish = (error: Error | null, result?: T) => {
        if (settled) return
        settled = true; clearTimeout(timer); this.pending.delete(socket)
        socket.off("message", onMessage); socket.off("error", onError); socket.off("close", onClose)
        // Prevent a late error between retiring a failed upgrade and close.
        socket.on("error", () => {})
        if (error || result !== socket) socket.terminate()
        if (error) reject(error); else resolve(result!)
      }
      socket.on("message", onMessage); socket.once("error", onError); socket.once("close", onClose)
      if (onOpen) socket.once("open", () => { try { onOpen(socket) } catch { onError() } })
    })
  }
}

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function isValidGrantExpiry(expiresAtMs: unknown, nowMs: number): boolean {
  return typeof expiresAtMs === "number" && Number.isFinite(expiresAtMs) && expiresAtMs > nowMs && expiresAtMs <= nowMs + 40_000
}

function validatePairedOrigin(pairedOrigin: string): void {
  if (typeof pairedOrigin !== "string") throw Error("invalid paired terminal Origin")
  const origin = new URL(pairedOrigin)
  if (origin.origin !== pairedOrigin || origin.username !== "" || origin.password !== "" || (origin.protocol !== "https:"
    && !(origin.protocol === "http:" && ["localhost", "127.0.0.1"].includes(origin.hostname)))) {
    throw Error("invalid paired terminal Origin")
  }
}
