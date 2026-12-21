// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import {
  decryptRelayPayload,
  encryptRelayPayloadWithKeypair,
  type EncryptedRelayPayload,
  type RelayKeypair,
} from "./relay-crypto.js"

const displayProtocol = "chariox-display-v1"
const fragmentBytes = 64 * 1024
const messageBytes = 4 * 1024 * 1024
const encryptedPacketBytes = 128 * 1024
const utf8Encoder = new TextEncoder()
const utf8Decoder = new TextDecoder("utf-8", { fatal: true })
const packetKeys = ["ciphertext", "nonce", "sender_public_key"] as const
const fragmentKeys = [
  "data_base64",
  "final_fragment",
  "kind",
  "protocol",
  "sender",
  "sequence",
  "stream_id",
] as const

export type BrowserRoomDisplayMessage = {
  readonly kind: "text" | "binary"
  readonly data: Uint8Array
}

type BrowserRoomDisplayFragment = {
  readonly protocol: string
  readonly stream_id: string
  readonly sender: "kernel" | "viewer"
  readonly sequence: number
  readonly kind: "text" | "binary"
  readonly final_fragment: boolean
  readonly data_base64: string
}

export class BrowserRoomDisplayChannel {
  private sendSequence = 0
  private receiveSequence = 0
  private partialKind: BrowserRoomDisplayMessage["kind"] | null = null
  private partial: Uint8Array[] = []
  private partialBytes = 0
  private failed = false

  constructor(
    private readonly keypair: RelayKeypair,
    private readonly peerPublicKey: string,
    private readonly streamId: string,
  ) {
    if (!streamId || streamId.length > 128) {
      throw new Error("invalid display stream identity")
    }
  }

  async encodeText(text: string): Promise<readonly string[]> {
    return this.encode("text", utf8Encoder.encode(text))
  }

  async decode(packetText: string): Promise<BrowserRoomDisplayMessage | null> {
    try {
      return await this.decodeFragment(packetText)
    } catch (error) {
      this.failed = true
      this.partial = []
      this.partialBytes = 0
      this.partialKind = null
      throw error
    }
  }

  private async encode(
    kind: BrowserRoomDisplayMessage["kind"],
    data: Uint8Array,
  ): Promise<readonly string[]> {
    if (this.failed || data.byteLength > messageBytes) {
      throw new Error("closed display channel or oversized message")
    }
    const count = Math.max(1, Math.ceil(data.byteLength / fragmentBytes))
    if (!Number.isSafeInteger(this.sendSequence + count)) {
      throw new Error("display sequence exhausted")
    }
    const packets: string[] = []
    for (let index = 0; index < count; index += 1) {
      const start = index * fragmentBytes
      const end = Math.min(start + fragmentBytes, data.byteLength)
      const fragment: BrowserRoomDisplayFragment = {
        protocol: displayProtocol,
        stream_id: this.streamId,
        sender: "viewer",
        sequence: this.sendSequence + index,
        kind,
        final_fragment: index + 1 === count,
        data_base64: bytesToBase64(data.subarray(start, end)),
      }
      const payload = await encryptRelayPayloadWithKeypair(
        this.peerPublicKey,
        this.keypair,
        JSON.stringify(fragment),
      )
      const packet = JSON.stringify(payload)
      if (utf8Encoder.encode(packet).byteLength > encryptedPacketBytes) {
        throw new Error("encrypted display packet is oversized")
      }
      packets.push(packet)
    }
    this.sendSequence += count
    return packets
  }

  private async decodeFragment(packetText: string): Promise<BrowserRoomDisplayMessage | null> {
    if (this.failed || utf8Encoder.encode(packetText).byteLength > encryptedPacketBytes) {
      throw new Error("closed display channel or oversized packet")
    }
    const packet = exactObject(packetText, packetKeys)
    if (
      typeof packet.sender_public_key !== "string"
      || packet.sender_public_key !== this.peerPublicKey
      || typeof packet.nonce !== "string"
      || packet.nonce.length > 24
      || typeof packet.ciphertext !== "string"
    ) {
      throw new Error("unexpected display peer or malformed packet")
    }
    const plaintext = await decryptRelayPayload(
      this.keypair.privateKey,
      packet as EncryptedRelayPayload,
    )
    const fragment = exactObject(plaintext, fragmentKeys)
    if (
      fragment.protocol !== displayProtocol
      || fragment.stream_id !== this.streamId
      || fragment.sender !== "kernel"
      || fragment.sequence !== this.receiveSequence
      || (fragment.kind !== "text" && fragment.kind !== "binary")
      || typeof fragment.final_fragment !== "boolean"
      || typeof fragment.data_base64 !== "string"
    ) {
      throw new Error("display stream, direction, or sequence mismatch")
    }
    const data = base64ToBytes(fragment.data_base64)
    if (
      data.byteLength > fragmentBytes
      || this.partialBytes + data.byteLength > messageBytes
      || (!fragment.final_fragment && data.byteLength === 0)
      || (this.partialKind !== null && this.partialKind !== fragment.kind)
    ) {
      throw new Error("invalid or oversized display message fragments")
    }
    this.receiveSequence += 1
    this.partialKind = fragment.kind
    this.partial.push(data)
    this.partialBytes += data.byteLength
    if (!fragment.final_fragment) return null

    const messageData = concatBytes(this.partial, this.partialBytes)
    const kind = this.partialKind
    this.partial = []
    this.partialBytes = 0
    this.partialKind = null
    if (!kind) throw new Error("display message kind is missing")
    if (kind === "text") {
      utf8Decoder.decode(messageData)
    }
    return { kind, data: messageData }
  }
}

function exactObject(source: string, expectedKeys: readonly string[]): Record<string, unknown> {
  let value: unknown
  try {
    value = JSON.parse(source)
  } catch {
    throw new Error("invalid encrypted display JSON")
  }
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    throw new Error("invalid encrypted display object")
  }
  const record = value as Record<string, unknown>
  let count = 0
  for (const key in record) {
    if (Object.hasOwn(record, key)) count += 1
  }
  if (count !== expectedKeys.length) {
    throw new Error("unexpected encrypted display fields")
  }
  for (let i = 0; i < expectedKeys.length; i += 1) {
    if (!Object.hasOwn(record, expectedKeys[i]!)) {
      throw new Error("unexpected encrypted display fields")
    }
  }
  return record
}

function base64ToBytes(value: string): Uint8Array {
  if (!/^(?:[A-Za-z0-9+/]{4})*(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?$/.test(value)) {
    throw new Error("invalid display bytes")
  }
  let binary: string
  try {
    binary = atob(value)
  } catch {
    throw new Error("invalid display bytes")
  }
  const bytes = new Uint8Array(binary.length)
  for (let index = 0; index < binary.length; index += 1) {
    bytes[index] = binary.charCodeAt(index)
  }
  return bytes
}

function bytesToBase64(bytes: Uint8Array): string {
  let binary = ""
  for (let index = 0; index < bytes.length; index += 16384) {
    binary += String.fromCharCode(...bytes.subarray(index, index + 16384))
  }
  return btoa(binary)
}

function concatBytes(chunks: readonly Uint8Array[], byteLength: number): Uint8Array {
  if (chunks.length === 1) return chunks[0]!
  const result = new Uint8Array(byteLength)
  let offset = 0
  for (const chunk of chunks) {
    result.set(chunk, offset)
    offset += chunk.byteLength
  }
  return result
}
