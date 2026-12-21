// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import type { RelayEventFrame, RelayResponseFrame } from "./browser-kernel-transport.js"
// framing is socket-local and precedes decryption/correlation.
export const relayChunkBytes = 16 * 1024
export const relayBinaryHeaderBytes = 16
export const relayBinaryPayloadBytes = relayChunkBytes - relayBinaryHeaderBytes
export const relayMaxMessageBytes = 64 * 1024 * 1024
export function relayTransportUrl(value: string): string {
  const url = new URL(value)
  url.searchParams.set("chariox_transport", "chunks-v2")
  return url.href
}
// The relay selects one of these and answers with opaque binary event frames: the current generation (98: bounded
// binary replies) and the previous one (96: events only), as the relay it was pinned with may still speak v96.
export const relaySubprotocols = ["chariox-relay-binary-v98", "chariox-relay-binary-v96"]
export function openRelaySocket(relayUrl: string): WebSocket {
  const socket = new WebSocket(relayTransportUrl(relayUrl), relaySubprotocols)
  socket.binaryType = "arraybuffer"
  return socket
}
export const relayMaxTransfers = 4
export const relayMaxAssemblyBytes = 128 * 1024 * 1024
// Socket-local only: no payload inspection or request authority. A stalled
// transfer stops suppressing recovery after one second without valid bytes.
const utf8Encoder = new TextEncoder()
const utf8Decoder = new TextDecoder("utf-8", { fatal: true })
const transportChunkKeys = ["kind", "offset", "payload", "total_bytes", "transfer_id"] as const
const opaqueEventHeaderKeys = ["event_id", "kind", "nonce", "sender_public_key", "subscription_id"] as const
const opaqueResponseHeaderKeys = ["kind", "nonce", "request_id", "sender_public_key"] as const
function hasExactKeys(obj: Record<string, unknown>, keys: readonly string[]): boolean {
  let count = 0
  for (const key in obj) {
    if (Object.hasOwn(obj, key)) count += 1
  }
  if (count !== keys.length) return false
  for (let i = 0; i < keys.length; i += 1) {
    if (!Object.hasOwn(obj, keys[i]!)) return false
  }
  return true
}
function transportAckFrame(id: number, offset: number): string {
  return `{"kind":"transport_ack","transfer_id":${id},"offset":${offset}}`
}
const receivers = new WeakMap<object, RelayFrameReceiver>()
export function relayResponseInProgress(socket: object | null, graceMs = 1000): boolean { return !!socket && receivers.get(socket)?.receiving(graceMs) === true }
export function relayResponseRemainingGraceMs(socket: object | null, graceMs = 1000): number | null { return socket ? receivers.get(socket)?.remainingGraceMs(graceMs) ?? null : null }
// A 16 KiB chunk takes over a second below 128 kbit/s, so a request deadline that falls between two chunks must not read
// "idle". Requests keep waiting this long after the last valid chunk of a transfer that has not finished.
export const relayRequestProgressGraceMs = 15_000
export class RelayFrameReceiver {
  private progressAt = -Infinity
  constructor(socket?: object, private readonly now: () => number = () => performance.now()) { if (socket) receivers.set(socket, this) }
  receiving(graceMs = 1000): boolean { return (this.active.size + this.binaryActive.size) > 0 && this.now() - this.progressAt < graceMs }
  remainingGraceMs(graceMs = 1000): number | null {
    if ((this.active.size + this.binaryActive.size) === 0) return null
    const remaining = graceMs - (this.now() - this.progressAt)
    return remaining > 0 ? remaining : null
  }
  private active = new Map<number, { total: number; bytes: number; parts: string[] }>()
  private binaryActive = new Map<number, { total: number; bytes: number; parts: Uint8Array[] }>()
  private reserved = 0
  private lastId = 0
  receiveBinary(data: ArrayBuffer, receipt: (frame: string) => void): ArrayBuffer | null {
    const bytes = new Uint8Array(data)
    if (bytes.length < 4 || bytes[0] !== 67 || bytes[1] !== 88 || bytes[2] !== 66 || bytes[3] !== 49) return data
    if (bytes.length <= relayBinaryHeaderBytes || bytes.length > relayChunkBytes) throw Error("invalid binary transport chunk bounds")
    const header = new DataView(data), id = header.getUint32(4), offset = header.getUint32(8), total = header.getUint32(12)
    const payload = bytes.subarray(relayBinaryHeaderBytes)
    // Full non-final chunks bound fragment storage and receipt pressure.
    if (!id || !total || total > relayMaxMessageBytes || offset > total || payload.length !== Math.min(relayBinaryPayloadBytes, total - offset)) throw Error("invalid binary transport chunk bounds")
    if (this.active.has(id)) throw Error("transport payload type changed")
    if (!this.binaryActive.has(id)) {
      if (offset !== 0 || id <= this.lastId || this.active.size + this.binaryActive.size >= relayMaxTransfers || total > relayMaxAssemblyBytes - this.reserved) throw Error("invalid transport transfer start")
      this.lastId = id; this.reserved += total
      this.binaryActive.set(id, {total, bytes: 0, parts: []})
    }
    const active = this.binaryActive.get(id)!
    if (active.total !== total || active.bytes !== offset) throw Error("non-contiguous transport chunk")
    active.parts.push(payload); active.bytes += payload.length
    this.progressAt = this.now()
    let completed: ArrayBuffer | null = null
    if (active.bytes === total) {
      const assembled = new Uint8Array(total); let cursor = 0
      for (const part of active.parts) { assembled.set(part, cursor); cursor += part.length }
      if (assembled[0] === 67 && assembled[1] === 88 && assembled[2] === 66 && assembled[3] === 49) throw Error("nested transport frame")
      this.binaryActive.delete(id); this.reserved -= total
      completed = assembled.buffer
    }
    receipt(transportAckFrame(id, active.bytes))
    return completed
  }
  receive(data: unknown, receipt: (frame: string) => void): string | RelayEventFrame | RelayResponseFrame | null {
    if (data instanceof ArrayBuffer) { const bytes = this.receiveBinary(data, receipt); return bytes === null ? null : new Uint8Array(bytes)[3] === 50 ? receiveOpaqueResponse(bytes) : receiveOpaqueEvent(bytes) }
    if (typeof data !== "string") throw Error("invalid relay frame type")
    const text = data
    const frame: unknown = JSON.parse(text)
    if (!frame || typeof frame !== "object" || Array.isArray(frame)) throw Error("invalid relay frame")
    const value = frame as Record<string, unknown>
    if (value.kind === "transport_ack") throw Error("unexpected transport receipt")
    if (value.kind !== "transport_chunk") return text
    const { transfer_id: id, offset, total_bytes: total, payload } = value
    const integer = (n: unknown): n is number => typeof n === "number" && Number.isSafeInteger(n) && n >= 0 && n <= 0xffffffff
    if (!integer(id) || id === 0 || !integer(offset) || !integer(total)
        || total > relayMaxMessageBytes || typeof payload !== "string"
        || !hasExactKeys(value, transportChunkKeys)) throw Error("invalid transport chunk")
    const bytes = utf8Encoder.encode(payload).length
    if (bytes > relayChunkBytes) throw Error("invalid transport chunk bounds")
    if (total === 0) {
      if (offset !== 0 || payload !== "" || id <= this.lastId) throw Error("invalid transport checkpoint")
      this.lastId = id
      receipt(transportAckFrame(id, 0))
      return null
    }
    if (bytes === 0) throw Error("invalid transport chunk bounds")
    if (this.binaryActive.has(id)) throw Error("transport payload type changed")
    if (!this.active.has(id)) {
      if (offset !== 0 || id <= this.lastId || this.active.size + this.binaryActive.size >= relayMaxTransfers
          || total > relayMaxAssemblyBytes - this.reserved) throw Error("invalid transport transfer start")
      this.lastId = id; this.reserved += total
      this.active.set(id, { total, bytes: 0, parts: [] })
    }
    const active = this.active.get(id)!
    if (active.total !== total || active.bytes !== offset || bytes > total - active.bytes) throw Error("non-contiguous transport chunk")
    // Coalesce tiny fragments so an admitted byte budget also bounds array entries.
    const last = active.parts.length - 1
    if (last >= 0 && active.parts[last]!.length < relayChunkBytes) active.parts[last] += payload
    else active.parts.push(payload)
    active.bytes += bytes
    this.progressAt = this.now()
    let completed: string | null = null
    if (active.bytes === total) {
      completed = active.parts.join("")
      const parsed: unknown = JSON.parse(completed)
      if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)
          || (typeof (parsed as Record<string,unknown>).kind === "string" && String((parsed as Record<string,unknown>).kind).startsWith("transport_"))) throw Error("invalid assembled relay frame")
      this.active.delete(id); this.reserved -= total
    }
    receipt(transportAckFrame(id, active.bytes))
    return completed
  }
}

/** existing relay96 CXR1; routing metadata only. The ordinary
 * display event handler still authenticates sender, decrypts, and checks binding. */
const opaqueFrames = new WeakSet<object>()
/** Only the validated socket decoder produces these local objects. Admission is
 * still performed by the normal event handler, never by this framing marker. */
export function receivedOpaqueRelayFrame(data: unknown): RelayEventFrame | RelayResponseFrame | null {
  return typeof data === "object" && data !== null && opaqueFrames.has(data) ? data as RelayEventFrame | RelayResponseFrame : null
}
function receiveOpaqueEvent(data: ArrayBuffer): RelayEventFrame {
  const invalid = () => new Error("invalid opaque relay event")
  const bytes = new Uint8Array(data)
  if (bytes.length < 8 || bytes[0] !== 67 || bytes[1] !== 88 || bytes[2] !== 82 || bytes[3] !== 49) throw invalid()
  const length = new DataView(data).getUint32(4)
  if (length < 2 || length > 4096 || bytes.length < 8 + length + 16 || bytes.length - 8 - length > 1024 * 1024) throw invalid()
  let header: Record<string, unknown>
  try { header = JSON.parse(utf8Decoder.decode(bytes.subarray(8, 8 + length))) }
  catch { throw invalid() }
  if (!header || typeof header !== "object" || Array.isArray(header)
      || !hasExactKeys(header, opaqueEventHeaderKeys)
      || header.kind !== "client_event" || !Number.isSafeInteger(header.event_id) || (header.event_id as number) < 0
      || typeof header.subscription_id !== "string" || !header.subscription_id || header.subscription_id.length > 1024
      || typeof header.sender_public_key !== "string" || !header.sender_public_key || header.sender_public_key.length > 256
      || typeof header.nonce !== "string" || !/^[A-Za-z0-9+/]{16}$/.test(header.nonce)) throw invalid()
  const frame: RelayEventFrame = {kind:"client_event",subscription_id:header.subscription_id,event_id:header.event_id as number,
    encrypted_event:{sender_public_key:header.sender_public_key,nonce:header.nonce,ciphertext:bytes.subarray(8 + length)}}
  opaqueFrames.add(frame)
  return frame
}

function receiveOpaqueResponse(data: ArrayBuffer): RelayResponseFrame {
  const invalid = () => new Error("invalid opaque relay response"), bytes = new Uint8Array(data)
  if (bytes.length < 8 || bytes[0] !== 67 || bytes[1] !== 88 || bytes[2] !== 82 || bytes[3] !== 50
      || bytes.length > relayMaxMessageBytes) throw invalid()
  const length = new DataView(data).getUint32(4)
  if (length < 2 || length > 4096 || bytes.length < 8 + length + 16) throw invalid()
  let header: Record<string, unknown>
  try { header = JSON.parse(utf8Decoder.decode(bytes.subarray(8, 8 + length))) }
  catch { throw invalid() }
  if (!header || typeof header !== "object" || Array.isArray(header)
      || !hasExactKeys(header, opaqueResponseHeaderKeys)
      || header.kind !== "client_response" || typeof header.request_id !== "string" || !header.request_id || header.request_id.length > 1024
      || typeof header.sender_public_key !== "string" || !header.sender_public_key || header.sender_public_key.length > 256
      || typeof header.nonce !== "string" || !/^[A-Za-z0-9+/]{16}$/.test(header.nonce)) throw invalid()
  const frame: RelayResponseFrame = { kind: "client_response", request_id: header.request_id,
    encrypted_response: { sender_public_key: header.sender_public_key, nonce: header.nonce, ciphertext: bytes.subarray(8 + length) }, error: null }
  opaqueFrames.add(frame)
  return frame
}
