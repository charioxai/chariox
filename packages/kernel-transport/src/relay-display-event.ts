// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// Pinned from OSS PR #893 d43db50e23035e5b1c65343a1b93917e6ed64634,
// packages/kernel-client/src/browser-relay-crypto.ts (decodeDisplayEvent).
// This is the display plaintext format, independent of relay peer framing.
export const browserDisplayBinaryEventMinimumProtocol = 466
const utf8Decoder = new TextDecoder()
const segmentListKeys = ["tiles", "stripes"] as const

// Returns null for non-display plaintext. Each `data:[offset,length]` becomes a
// view of the raw payload; segments must be contiguous and cover it exactly.
export function decodeDisplayEvent(bytes: Uint8Array): Record<string, unknown> | null {
  if (bytes.length < 8 || bytes[0] !== 0x43 || bytes[1] !== 0x58 || bytes[2] !== 0x44 || bytes[3] !== 0x31) return null
  const size = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength).getUint32(4)
  if (size < 2 || size > 64 * 1024 || 8 + size > bytes.length) throw new Error("invalid display event header")
  const event = JSON.parse(utf8Decoder.decode(bytes.subarray(8, 8 + size))) as Record<string, unknown>
  const frame = event.frame as Record<string, unknown> | undefined
  if (event.event !== "kernel_browser_frame" || typeof frame !== "object" || frame === null) throw new Error("invalid display event")
  const payload = bytes.subarray(8 + size)
  let cursor = 0
  const take = (segment: unknown) => {
    if (typeof segment !== "object" || segment === null) throw new Error("invalid display segment")
    const value = segment as Record<string, unknown>
    if (!("data" in value)) return
    const [offset, length] = Array.isArray(value.data) ? value.data : []
    if (offset !== cursor || !Number.isSafeInteger(length) || length < 1 || cursor + length > payload.length) {
      throw new Error("invalid display segment")
    }
    value.data = payload.subarray(cursor, cursor + length)
    cursor += length
  }
  take(frame)
  for (const key of segmentListKeys) {
    const list = frame[key]
    if (Array.isArray(list)) for (const segment of list) take(segment)
  }
  if (cursor !== payload.length) throw new Error("display payload not covered")
  return event
}
