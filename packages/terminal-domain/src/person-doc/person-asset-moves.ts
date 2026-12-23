// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// One file moved over one kernel link, in local 1031's chunks (OSS docs/PROTOCOL.md, "Person assets"): an upload with WritePersonAsset that
// continues at the bytes the kernel already has, and a read with ReadPersonAsset whose bytes must hash to the name they were asked by.
import {
  PERSON_ASSET_CHUNK_BYTES,
  PERSON_ASSET_ERRORS,
  PERSON_ASSET_MAX_BYTES,
  readPersonAssetChunk,
  readPersonAssetRequest,
  readPersonAssetWritten,
  writePersonAssetRequest,
} from "@chariox/kernel-client/person-doc"

import type { KernelId, KernelRequest } from "../platform/kernel-link.js"

export type SendToKernel = (kernel: KernelId, request: KernelRequest) => Promise<unknown>

/** The lowercase hex sha256 of `bytes`, as asset references name files. */
export async function personAssetSha256(bytes: Uint8Array<ArrayBuffer>): Promise<string> {
  const digest = await crypto.subtle.digest("SHA-256", bytes)
  return Array.from(new Uint8Array(digest), byte => byte.toString(16).padStart(2, "0")).join("")
}

/** Bytes that are not the file their name says: `person_asset_hash_mismatch`, as the kernel refuses such an upload. */
export const hashMismatch = (sha256: string, where: string) =>
  Object.assign(new Error(`${where} does not hash to ${sha256}; nothing of it was kept`), { code: PERSON_ASSET_ERRORS.hashMismatch })

/**
 * Uploads `bytes` (which hash to `sha256`) one chunk at a time. Each answer's `received` is where the next chunk starts, so an upload an
 * earlier page or a dropped link interrupted continues where the kernel is: the first chunk goes again and the kernel answers with what it has.
 */
export async function uploadPersonAsset(send: SendToKernel, kernel: KernelId, sha256: string, bytes: Uint8Array<ArrayBuffer>): Promise<void> {
  let offset = 0
  for (;;) {
    const end = Math.min(offset + PERSON_ASSET_CHUNK_BYTES, bytes.length)
    const answer = await send(kernel, writePersonAssetRequest(sha256, bytes.length, offset, base64(bytes.subarray(offset, end))))
    const written = readPersonAssetWritten((answer as { readonly PersonAssetWritten?: unknown } | null)?.PersonAssetWritten)
    if (written.sha256 !== sha256) throw new Error(`kernel ${kernel} answered an upload of ${sha256} for ${written.sha256}`)
    if (written.complete) return
    if (written.received <= offset || written.received >= bytes.length) {
      throw new Error(`kernel ${kernel} holds ${written.received} of ${bytes.length} bytes of ${sha256} after a chunk at ${offset}; the upload starts again later`)
    }
    offset = written.received
  }
}

/** Reads the whole file `sha256` from `kernel`; refuses one over the per-file limit and bytes that do not hash to `sha256`. */
export async function readPersonAssetFrom(send: SendToKernel, kernel: KernelId, sha256: string): Promise<Uint8Array<ArrayBuffer>> {
  let bytes: Uint8Array<ArrayBuffer> | null = null
  let offset = 0
  for (;;) {
    const answer = await send(kernel, readPersonAssetRequest(sha256, offset))
    const chunk = readPersonAssetChunk((answer as { readonly PersonAssetChunk?: unknown } | null)?.PersonAssetChunk)
    if (chunk.sha256 !== sha256 || chunk.offset !== offset) throw new Error(`kernel ${kernel} answered a read of ${sha256} at ${offset} with ${chunk.sha256} at ${chunk.offset}`)
    if (chunk.size === 0) throw new Error(`kernel ${kernel} holds ${sha256} at 0 bytes; a person asset cannot be empty`)
    if (chunk.size > PERSON_ASSET_MAX_BYTES) throw new Error(`kernel ${kernel} holds ${sha256} at ${chunk.size} bytes, over the 64 MiB a file may have`)
    bytes ??= new Uint8Array(chunk.size)
    const data = unbase64(chunk.dataBase64)
    if (chunk.size !== bytes.length || offset + data.length > bytes.length || (data.length === 0 && !chunk.eof)) {
      throw new Error(`kernel ${kernel} sent a chunk of ${sha256} that does not fit its ${bytes.length} bytes at ${offset}`)
    }
    bytes.set(data, offset)
    offset += data.length
    if (chunk.eof) break
  }
  if (offset !== bytes.length) throw new Error(`kernel ${kernel} ended ${sha256} at ${offset} of ${bytes.length} bytes`)
  if (await personAssetSha256(bytes) !== sha256) throw hashMismatch(sha256, `the file kernel ${kernel} sent`)
  return bytes
}

function base64(bytes: Uint8Array<ArrayBuffer>): string {
  let binary = ""
  for (let index = 0; index < bytes.length; index += 0x8000) binary += String.fromCharCode(...bytes.subarray(index, index + 0x8000))
  return btoa(binary)
}

function unbase64(text: string): Uint8Array<ArrayBuffer> {
  const binary = atob(text)
  const bytes = new Uint8Array(binary.length)
  for (let index = 0; index < binary.length; index++) bytes[index] = binary.charCodeAt(index)
  return bytes
}
