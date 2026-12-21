// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { TextPage } from "./api.js"
import { concatBytes } from "./base64.js"

const newline = 0x0a
/** How far past a page edge to look for the end of the line that crosses it. A line longer than this is cut at the edge. */
const maxLookAhead = 256 * 1024
/** A UTF-8 character is at most four bytes; the edge moves past the continuation bytes of a cut one. */
const maxContinuation = 3
/** What is read past the page at first; the rest of the look-ahead is read only for a line that is still open there. */
const firstLookAhead = 4096

export type ReadBytes = (offset: number, length: number) => Promise<Uint8Array>

/**
 * Page `index` of a text file of `size` bytes. The edge between page i-1 and page i is a function of the bytes near
 * i*pageBytes alone, so every page computes the same edge as its neighbour and the pages join with no gap, no repeated byte
 * and no byte lost:
 * - a line that crosses the nominal edge and ends within the look-ahead belongs to the page before it (lines stay whole);
 * - otherwise the edge stays where it is, so a line longer than the look-ahead is split there, and a multi-byte character
 *   the edge would cut goes whole to the page after it.
 * The look-ahead is the smaller of `maxLookAhead` and `pageBytes`, which keeps the edges in order. A page is read from
 * one byte before it to a few KiB after it, and further (never past the look-ahead) only while its last line is open.
 */
export async function readTextPage(read: ReadBytes, size: number, index: number, pageBytes: number): Promise<TextPage> {
  if (!Number.isInteger(pageBytes) || pageBytes < 1) throw Error("A page needs a size of at least one byte.")
  if (!Number.isInteger(index) || index < 0) throw Error("A page needs a number from 0.")
  const pages = Math.max(1, Math.ceil(size / pageBytes))
  if (index >= pages) throw Error(`This file has ${pages} page${pages === 1 ? "" : "s"}; there is no page ${index + 1}.`)
  if (size === 0) return { index, pages, startOffset: 0, endOffset: 0, text: "" }
  const lookAhead = Math.min(maxLookAhead, pageBytes)
  const from = Math.max(0, index * pageBytes - 1)
  const readPageBytes: ReadBytes = async (offset, length) => {
    const chunk = await read(offset, length)
    if (chunk.length !== length) throw Error("The file changed while reading. Reload it to read its current size.")
    return chunk
  }
  let bytes = await readPageBytes(from, Math.min(size, (index + 1) * pageBytes + Math.min(firstLookAhead, lookAhead)) - from)
  const ensure = async (upTo: number): Promise<void> => {
    const have = from + bytes.length
    if (have < upTo) bytes = concatBytes([bytes, await readPageBytes(have, upTo - have)])
  }
  const edge = async (nominal: number): Promise<number> => {
    if (nominal <= 0) return 0
    if (nominal >= size) return size
    if (bytes[nominal - 1 - from] === newline) return nominal
    const end = Math.min(size, nominal + lookAhead)
    for (let searched = nominal; searched < end;) {
      if (searched >= from + bytes.length) await ensure(end)
      const upTo = Math.min(end, from + bytes.length)
      const found = bytes.subarray(searched - from, upTo - from).indexOf(newline)
      if (found >= 0) return searched + found + 1
      searched = upTo
    }
    await ensure(Math.min(size, nominal + maxContinuation))
    let at = nominal
    for (const limit = Math.min(maxContinuation, pageBytes - 1); at - nominal < limit && at < size && ((bytes[at - from] ?? 0) & 0xc0) === 0x80;) at++
    return at
  }
  const startOffset = await edge(index * pageBytes)
  const endOffset = index + 1 === pages ? size : await edge((index + 1) * pageBytes)
  return { index, pages, startOffset, endOffset, text: new TextDecoder().decode(bytes.subarray(startOffset - from, endOffset - from)) }
}
