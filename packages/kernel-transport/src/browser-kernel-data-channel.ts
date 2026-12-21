// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
/*
 * protocol 917: the direct carrier over a WebRTC data channel.
 * The offer and answer travel inside the encrypted relay request that mints
 * the grant, so the DTLS fingerprints securing the channel were exchanged end
 * to end. The channel then carries the same grant/key handshake and encrypted
 * relay client frames as the WebSocket carrier did; this class gives it the
 * WebSocket surface the lane code already speaks.
 *
 * Wire: every message is binary, one kind byte then payload. Text frames
 * longer than one fragment span several MORE messages and a LAST.
 */

import { relayMaxMessageBytes } from "./browser-relay-frame-transport.js"
import { medianMs } from "./browser-kernel-path-speed.js"
import type { RelayIceServer } from "./browser-kernel-transport.js"

const frameLast = 0
const frameMore = 1
const framePing = 2
const framePong = 3
const frameLastEmpty = new Uint8Array([frameLast])
const framePingBytes = new Uint8Array([framePing])
const framePongBytes = new Uint8Array([framePong])
const fragmentBytes = 16 * 1024
/** The kernel sends a response as one text frame: the relay's largest message, base64-wrapped in JSON. */
const maxMessageBytes = Math.ceil(relayMaxMessageBytes / 3) * 4 + 64 * 1024
const gatherTimeoutMs = 1_500
/**
 * A symmetric NAT never connects: the lane gives way to the relay well inside
 * 5 s (TR-15). The shaped hosted path (60 ms RTT) connects in under 1.5 s. The
 * budget covers the whole attempt (lease, ICE gathering, grant, connect), and
 * the channel itself gets as long to connect once it exists.
 */
export const directAttemptBudgetMs = 3_000
/** ICE "disconnected" this long means the path is gone; the lane falls back. */
const disconnectedGraceMs = 2_500
/**
 * The kernel sends at least a keepalive every second, so this much silence
 * means the path is gone (UDP dropped, network changed) well before ICE
 * consent gives up; the lane falls back to the relay (TR-16).
 */
const silenceLimitMs = 2_500

export type DataChannelOffer = { readonly peer: RTCPeerConnection; readonly channel: RTCDataChannel; readonly sdp: string }

/** Every Chariox relay answers STUN Binding requests on this UDP port. */
const relayStunPort = 3478

/**
 * The STUN responders on the relay hosts this tab uses. A browser behind NAT
 * learns its public address from them, so a kernel behind another NAT can
 * reach it.
 */
export function relayStunServers(relayUrls: readonly string[]): RTCIceServer[] {
  const hosts = new Set<string>()
  for (const relayUrl of relayUrls) {
    try { hosts.add(new URL(relayUrl).hostname) } catch { /* not a URL: no STUN host */ }
  }
  return [...hosts].filter(Boolean).map(host => ({ urls: `stun:${host}:${relayStunPort}` }))
}

function formatIceHost(host: string): string {
  return host.includes(":") && !host.startsWith("[") ? `[${host}]` : host
}

function substituteEmptyIceHost(url: string, fallbackHost: string | null): string | null {
  const match = /^(stun|turn)::(.*)$/i.exec(url)
  if (!match) return url
  if (!fallbackHost) return null
  return `${match[1]}:${formatIceHost(fallbackHost)}:${match[2]}`
}

const turnExpirySafetyMarginMs = 15_000

/**
 * Resolves empty-host relay ICE URLs (`stun::3478`, `turn::3478?transport=udp`)
 * immediately against the exact connected `issuingRelayUrl` that produced the
 * credentials, so multi-relay tabs never pair secondary credentials with the
 * primary relay's hostname.
 */
export function resolveRelayIceServersForEndpoint(
  issuingRelayUrl: string,
  serverIceServers: readonly RelayIceServer[],
): RelayIceServer[] {
  let host: string | null = null
  try {
    host = new URL(issuingRelayUrl).hostname || null
  } catch {
    host = null
  }
  const out: RelayIceServer[] = []
  for (const entry of serverIceServers) {
    const resolvedUrls = (entry.urls ?? [])
      .map(url => substituteEmptyIceHost(url, host))
      .filter((url): url is string => Boolean(url))
    if (resolvedUrls.length === 0) continue
    out.push({
      urls: resolvedUrls,
      ...(entry.username ? { username: entry.username } : {}),
      ...(entry.credential ? { credential: entry.credential } : {}),
      ...(entry.expires_at_ms !== undefined ? { expires_at_ms: entry.expires_at_ms } : {}),
    })
  }
  return out
}

/** Returns true when at least one TURN entry in `servers` is expired or within the safety margin. */
export function hasExpiredTurnCredentials(
  servers: readonly RelayIceServer[],
  nowMs = Date.now(),
): boolean {
  let sawTurn = false
  let hasFreshTurn = false
  for (const entry of servers) {
    const isTurn = (entry.urls ?? []).some(u => /^turns?:/i.test(u))
    if (!isTurn) continue
    sawTurn = true
    if (entry.expires_at_ms === undefined || entry.expires_at_ms > nowMs + turnExpirySafetyMarginMs) {
      hasFreshTurn = true
    }
  }
  return sawTurn && !hasFreshTurn
}

/**
 * Combines relay-issued ICE servers (short-lived TURN/UDP credentials + STUN)
 * with the fallback STUN responders derived from `relayUrls`. Expired TURN
 * entries are filtered out so stale credentials are never handed to WebRTC.
 */
export function resolveRelayIceServers(
  relayUrls: readonly string[],
  serverIceServers?: readonly RelayIceServer[],
  nowMs = Date.now(),
): RTCIceServer[] {
  const fallbackStun = relayStunServers(relayUrls)
  if (!serverIceServers || serverIceServers.length === 0) {
    return fallbackStun
  }
  let primaryHost: string | null = null
  for (const relayUrl of relayUrls) {
    try {
      const host = new URL(relayUrl).hostname
      if (host) { primaryHost = host; break }
    } catch { /* ignore invalid URL */ }
  }
  const out: RTCIceServer[] = []
  const seenUrls = new Set<string>()
  for (const entry of serverIceServers) {
    if (entry.expires_at_ms !== undefined && entry.expires_at_ms <= nowMs + turnExpirySafetyMarginMs) {
      continue
    }
    const resolvedUrls = (entry.urls ?? [])
      .map(url => substituteEmptyIceHost(url, primaryHost))
      .filter((url): url is string => Boolean(url))
    if (resolvedUrls.length === 0) continue
    for (const url of resolvedUrls) seenUrls.add(url)
    const server: RTCIceServer = { urls: resolvedUrls.length === 1 ? resolvedUrls[0]! : resolvedUrls }
    if (entry.username) server.username = entry.username
    if (entry.credential) server.credential = entry.credential
    out.push(server)
  }
  for (const stun of fallbackStun) {
    const url = typeof stun.urls === "string" ? stun.urls : stun.urls[0]
    if (url && !seenUrls.has(url)) out.push(stun)
  }
  return out.length > 0 ? out : fallbackStun
}

export function dataChannelSupported(): boolean {
  return typeof globalThis.RTCPeerConnection === "function"
}

/** Creates the peer and its one ordered channel; resolves once host candidates are in the offer. */
export async function createDataChannelOffer(iceServers: readonly RTCIceServer[] = [], gatherMs = gatherTimeoutMs): Promise<DataChannelOffer> {
  const peer = new RTCPeerConnection({ iceServers: [...iceServers] })
  const channel = peer.createDataChannel("chariox", { ordered: true })
  channel.binaryType = "arraybuffer"
  try {
    await peer.setLocalDescription(await peer.createOffer())
    await new Promise<void>((resolve) => {
      if (peer.iceGatheringState === "complete") { resolve(); return }
      const timer = setTimeout(done, gatherMs)
      function done() { clearTimeout(timer); peer.removeEventListener("icegatheringstatechange", changed); resolve() }
      function changed() { if (peer.iceGatheringState === "complete") done() }
      peer.addEventListener("icegatheringstatechange", changed)
    })
    const sdp = peer.localDescription?.sdp
    if (!sdp) throw new Error("browser produced no WebRTC offer")
    return { peer, channel, sdp }
  } catch (error) {
    peer.close()
    throw error
  }
}

/** A data channel behind the WebSocket members the lane code uses. */
export class DataChannelSocket extends EventTarget {
  static readonly CONNECTING = 0
  static readonly OPEN = 1
  static readonly CLOSING = 2
  static readonly CLOSED = 3
  readonly CONNECTING = 0
  readonly OPEN = 1
  readonly CLOSING = 2
  readonly CLOSED = 3
  readonly url = "webrtc:"
  readonly protocol = ""
  readonly extensions = ""
  binaryType: BinaryType = "arraybuffer"
  readyState = DataChannelSocket.CONNECTING
  private parts: Uint8Array[] = []
  private partBytes = 0
  private connectTimer: ReturnType<typeof setTimeout> | undefined
  private graceTimer: ReturnType<typeof setTimeout> | undefined
  private silenceTimer: ReturnType<typeof setTimeout> | undefined
  private lastReceivedMs = 0
  private pingWaiter: ((rttMs: number | null) => void) | null = null
  private pingStartedAtMs = 0
  private pingSerial: Promise<void> = Promise.resolve()
  private readonly encoder = new TextEncoder()
  private readonly decoder = new TextDecoder("utf-8", { fatal: true })

  constructor(private readonly peer: RTCPeerConnection, private readonly channel: RTCDataChannel, connectMs = directAttemptBudgetMs) {
    super()
    channel.binaryType = "arraybuffer"
    channel.addEventListener("open", () => {
      clearTimeout(this.connectTimer)
      if (this.readyState !== DataChannelSocket.CONNECTING) return
      this.readyState = DataChannelSocket.OPEN
      this.lastReceivedMs = Date.now()
      this.watchSilence(silenceLimitMs)
      this.dispatchEvent(new Event("open"))
    })
    channel.addEventListener("message", (event) => { this.lastReceivedMs = Date.now(); this.receive(event.data) })
    channel.addEventListener("close", () => this.finish(1006, "direct data channel closed"))
    channel.addEventListener("error", () => this.fail("direct data channel failed"))
    peer.addEventListener("connectionstatechange", () => {
      const state = peer.connectionState
      if (state === "failed" || state === "closed") this.fail(`direct path ${state}`)
      else if (state === "disconnected") {
        this.graceTimer ??= setTimeout(() => this.fail("direct path disconnected"), disconnectedGraceMs)
      } else if (state === "connected") { clearTimeout(this.graceTimer); this.graceTimer = undefined }
    })
    this.connectTimer = setTimeout(() => this.fail("direct path did not connect"), connectMs)
  }

  /** The lane code only sends text frames. */
  send(data: string): void {
    if (this.readyState !== DataChannelSocket.OPEN) throw new DOMException("data channel is not open", "InvalidStateError")
    const bytes = this.encoder.encode(data)
    if (bytes.length === 0) { this.channel.send(frameLastEmpty); return }
    for (let offset = 0; offset < bytes.length; offset += fragmentBytes) {
      const chunk = bytes.subarray(offset, offset + fragmentBytes)
      const fragment = new Uint8Array(chunk.length + 1)
      fragment[0] = offset + fragmentBytes < bytes.length ? frameMore : frameLast
      fragment.set(chunk, 1)
      this.channel.send(fragment)
    }
  }

  get bufferedAmount(): number { return this.channel.bufferedAmount }

  /** Measures end-to-end RTT over this data channel using binary PING/PONG frames. */
  async measureRttMs(samples = 3, timeoutMs = 1_500): Promise<number | null> {
    if (this.readyState !== DataChannelSocket.OPEN) return null
    const count = Math.max(1, Math.floor(samples))
    const rtts: number[] = []
    for (let i = 0; i < count; i += 1) {
      const sample = await this.singlePingRttMs(timeoutMs)
      if (sample === null) break
      rtts.push(sample)
    }
    return medianMs(rtts)
  }

  private singlePingRttMs(timeoutMs: number): Promise<number | null> {
    const run = async (): Promise<number | null> => {
      if (this.readyState !== DataChannelSocket.OPEN) return null
      return await new Promise<number | null>((resolve) => {
        let settled = false
        const finish = (value: number | null) => {
          if (settled) return
          settled = true
          clearTimeout(timer)
          if (this.pingWaiter === finish) this.pingWaiter = null
          resolve(value)
        }
        const timer = setTimeout(() => finish(null), timeoutMs)
        this.pingWaiter = finish
        this.pingStartedAtMs = performance.now()
        try {
          this.channel.send(framePingBytes)
        } catch {
          finish(null)
        }
      })
    }
    const next = this.pingSerial.then(run, run)
    this.pingSerial = next.then(() => undefined, () => undefined)
    return next
  }

  close(code = 1000, reason = ""): void {
    this.finish(code, reason)
  }

  private receive(data: unknown): void {
    if (!(data instanceof ArrayBuffer) || data.byteLength === 0) { this.fail("direct carrier sent an invalid frame"); return }
    const bytes = new Uint8Array(data)
    const kind = bytes[0]
    if (kind === framePing) { if (this.readyState === DataChannelSocket.OPEN) this.channel.send(framePongBytes); return }
    if (kind === framePong) {
      const waiter = this.pingWaiter
      if (waiter) {
        this.pingWaiter = null
        waiter(Math.max(0, performance.now() - this.pingStartedAtMs))
      }
      return
    }
    if (kind !== frameMore && kind !== frameLast) { this.fail("direct carrier sent an unknown frame"); return }
    if (kind === frameLast && this.parts.length === 0) {
      const payload = bytes.subarray(1)
      if (payload.length > maxMessageBytes) { this.fail("direct carrier frame is too large"); return }
      let text: string
      try { text = this.decoder.decode(payload) } catch { this.fail("direct carrier frame is not text"); return }
      this.dispatchEvent(new MessageEvent("message", { data: text }))
      return
    }
    this.parts.push(bytes.subarray(1))
    this.partBytes += bytes.length - 1
    if (this.partBytes > maxMessageBytes) { this.fail("direct carrier frame is too large"); return }
    if (kind === frameMore) return
    const whole = new Uint8Array(this.partBytes)
    let offset = 0
    for (const part of this.parts) { whole.set(part, offset); offset += part.length }
    this.parts.length = 0
    this.partBytes = 0
    let text: string
    try { text = this.decoder.decode(whole) } catch { this.fail("direct carrier frame is not text"); return }
    this.dispatchEvent(new MessageEvent("message", { data: text }))
  }

  /** One timer per silence window, re-armed for what is left of it; not one per message. */
  private watchSilence(delayMs: number): void {
    this.silenceTimer = setTimeout(() => {
      if (this.readyState !== DataChannelSocket.OPEN) return
      const silentMs = Date.now() - this.lastReceivedMs
      if (silentMs >= silenceLimitMs) this.fail("direct path silent")
      else this.watchSilence(silenceLimitMs - silentMs)
    }, delayMs)
  }

  private fail(reason: string): void {
    if (this.readyState === DataChannelSocket.CLOSED) return
    this.dispatchEvent(new Event("error"))
    this.finish(1006, reason)
  }

  private finish(code: number, reason: string): void {
    if (this.readyState === DataChannelSocket.CLOSED) return
    this.readyState = DataChannelSocket.CLOSED
    clearTimeout(this.connectTimer)
    clearTimeout(this.graceTimer)
    clearTimeout(this.silenceTimer)
    const waiter = this.pingWaiter
    this.pingWaiter = null
    waiter?.(null)
    try { this.channel.close() } catch { /* already closed */ }
    this.peer.close()
    this.dispatchEvent(new DataChannelCloseEvent(code, reason))
  }
}

/** The close event the lane code reads (`code`, `reason`), as a WebSocket would dispatch it. */
class DataChannelCloseEvent extends Event {
  readonly wasClean: boolean
  constructor(readonly code: number, readonly reason: string) {
    super("close")
    this.wasClean = code === 1000
  }
}

export function measureDirectSocketRttMs(
  socket: WebSocket | null,
  samples = 3,
  timeoutMs = 1_500,
): Promise<number | null> {
  const candidate = socket as { measureRttMs?: (samples?: number, timeoutMs?: number) => Promise<number | null> } | null
  if (!candidate || typeof candidate.measureRttMs !== "function") return Promise.resolve(null)
  return candidate.measureRttMs(samples, timeoutMs)
}
