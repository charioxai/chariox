// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
let utf8Encoder: InstanceType<typeof TextEncoder> | undefined
let utf8Decoder: InstanceType<typeof TextDecoder> | undefined

function scalarLength(text: string): number {
  let count = 0
  for (let i = 0; i < text.length; i++) {
    const code = text.charCodeAt(i)
    if (code >= 0xd800 && code <= 0xdbff && i + 1 < text.length) {
      const next = text.charCodeAt(i + 1)
      if (next >= 0xdc00 && next <= 0xdfff) i++
    }
    count++
  }
  return count
}

// MP-08 / MP-10, protocol 508: decode compact rows before fragment/replay admission.
export function expandHistoryPageSequences(value: unknown): unknown[] {
  if (!value || typeof value !== "object") return [value]
  const page = value as Record<string, unknown>
  if (page.sequence_byte_lengths === undefined) return [value]
  const entry = page.entry as Record<string, unknown> | null
  if (!entry || typeof entry.text !== "string" || page.fragment_start !== 0
      || page.fragment_end !== page.total_chars || scalarLength(entry.text) !== page.total_chars) {
    throw new Error("malformed complete history sequence range")
  }
  if (!Array.isArray(page.sequence_byte_lengths)) throw new Error("malformed history row boundaries")
  const lengths = page.sequence_byte_lengths
  const indices = page.sequence_indices ?? lengths.map((_, i) => Number(page.entry_index) + i)
  if (!Array.isArray(indices) || indices.length !== lengths.length
      || indices[0] !== page.entry_index || indices.at(-1) !== page.sequence_end
      || indices.some((n, i) => !Number.isSafeInteger(n) || n < 0 || (i > 0 && n <= indices[i - 1]))) {
    throw new Error("malformed history row identities")
  }
  const encoded = (utf8Encoder ??= new TextEncoder()).encode(entry.text)
  let totalBytes = 0
  for (const length of lengths) {
    if (!Number.isSafeInteger(length) || (length as number) < 0) {
      throw new Error("malformed terminal output sequence range")
    }
    totalBytes += length as number
  }
  if (lengths.length === 0 || totalBytes !== encoded.byteLength) {
    throw new Error("malformed terminal output sequence range")
  }
  const decoder = utf8Decoder ??= new TextDecoder("utf-8", { fatal: true })
  const { sequence_end: _end, sequence_byte_lengths: _lengths, sequence_indices: _indices, ...single } = page
  let offset = 0
  return lengths.map((length, index) => {
    const byteLength = length as number
    const text = decoder.decode(encoded.subarray(offset, offset + byteLength))
    offset += byteLength
    const chars = scalarLength(text)
    return { ...single, entry_index: indices[index], fragment_start: 0, fragment_end: chars, total_chars: chars, entry: { ...entry, text } }
  })
}
