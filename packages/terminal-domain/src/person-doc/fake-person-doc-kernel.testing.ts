// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A kernel's copy of the person document as local 1026 keeps it (OSS docs/PROTOCOL.md, "The person document"), for tests: every entry is
// checked, an entry it already holds takes no sequence, and an answer carries the entries after `after` less the ones the request brought.
// Its asset store is local 1031's ("Person assets"): `PersonDocSynced.missing`, ReadPersonAsset and WritePersonAsset with their chunk rules.
import { createHash } from "node:crypto"

import {
  PERSON_ASSET_CHUNK_BYTES,
  PERSON_ASSET_ERRORS,
  personDocAssetHashes,
  personDocHash,
  resolvePersonDoc,
  validatePersonDocEntry,
  type PersonDocEntry,
  type PersonDocPreview,
} from "@chariox/kernel-client/person-doc"

import type { KernelId, KernelRequest } from "../platform/kernel-link.js"
import type { PersonDocKernels } from "./person-doc-carrier.js"

const refused = (code: string, message: string) => Object.assign(new Error(message), { code, kernelRefused: true })
const stampKey = (entry: PersonDocEntry) => `${entry.stamp.ms}.${entry.stamp.n}.${entry.stamp.r}`

export class FakePersonDocKernel {
  readonly held: { readonly entry: PersonDocEntry; readonly sequence: number }[] = []
  readonly requests: { readonly after: number; readonly entries: readonly PersonDocEntry[] }[] = []
  sequence = 0
  /** A kernel that is not the person's answers `not_owner`. */
  owner = true
  /** The next request fails on the way, as a dropped link does. */
  failNext = false
  /** The files the kernel holds, by sha256, and the uploads it has part of. */
  readonly files = new Map<string, Uint8Array>()
  readonly partial = new Map<string, Uint8Array>()
  /** Every asset request that reached the kernel, in order: `read <sha> <offset>` or `write <sha> <offset>`. */
  readonly assetRequests: string[] = []
  /** A kernel whose owner changed refuses the person's files with `not_owner` while its document still syncs. */
  assetOwner = true
  /** Answers a read with these bytes instead of the file's: what a broken disk or a wrong copy sends. */
  corrupt: Uint8Array | null = null
  /** What an agent shows on this kernel's open clients (`chariox.appearance_preview`). */
  private preview: PersonDocPreview | null = null
  private readonly moved = new Set<(data: unknown) => void>()

  constructor(readonly kernelId: KernelId) {}

  /** An agent on this kernel writes its own entries, as `chariox.appearance_set` does. */
  write(entries: readonly PersonDocEntry[]) { this.merge(entries) }

  handle(request: KernelRequest): unknown {
    const asset = request as { readonly ReadPersonAsset?: { readonly sha256: string; readonly offset: number }; readonly WritePersonAsset?: { readonly sha256: string; readonly size: number; readonly offset: number; readonly data_base64: string } }
    if (asset.ReadPersonAsset) return this.read(asset.ReadPersonAsset)
    if (asset.WritePersonAsset) return this.writeAsset(asset.WritePersonAsset)
    const sync = (request as { readonly SyncPersonDoc?: { readonly after: number; readonly entries: readonly unknown[] } }).SyncPersonDoc
    if (!sync) throw new Error(`the fake kernel only syncs the person document, not ${Object.keys(request).join(", ")}`)
    if (this.failNext) { this.failNext = false; throw new Error("Kernel request timed out") }
    // Every request that reached the kernel is recorded, the ones it refuses too: what a kernel that is not the person's was sent counts.
    this.requests.push({ after: sync.after, entries: sync.entries as readonly PersonDocEntry[] })
    if (!this.owner) throw refused("not_owner", "Only the kernel's owner may sync the person document")
    const entries = sync.entries.map((input, index) => {
      const checked = validatePersonDocEntry(input)
      if (!checked.ok) throw refused("person_doc_entry_refused", `entry ${index} refused (${checked.refusal})`)
      return checked.entry
    })
    this.merge(entries)
    const brought = new Set(entries.map(stampKey))
    return { PersonDocSynced: { entries: this.held.filter(item => item.sequence > sync.after && !brought.has(stampKey(item.entry))).map(item => item.entry), sequence: this.sequence, missing: this.missing() } }
  }

  /** The files the kernel's document refers to that it does not hold, sorted. */
  missing(): string[] {
    return personDocAssetHashes(resolvePersonDoc(this.held.map(item => item.entry))).filter(hash => !this.files.has(hash))
  }

  private assetRequest(line: string) {
    this.assetRequests.push(line)
    if (!this.owner || !this.assetOwner) throw refused("not_owner", "Only the kernel's owner may move the person's files")
  }

  private read({ sha256, offset }: { readonly sha256: string; readonly offset: number }) {
    this.assetRequest(`read ${sha256} ${offset}`)
    const file = this.corrupt ?? this.files.get(sha256)
    if (!file) throw refused(PERSON_ASSET_ERRORS.notFound, `This kernel does not hold ${sha256}`)
    const data = file.subarray(offset, offset + PERSON_ASSET_CHUNK_BYTES)
    return { PersonAssetChunk: { sha256, offset, data_base64: Buffer.from(data).toString("base64"), size: file.length, eof: offset + data.length >= file.length } }
  }

  private writeAsset({ sha256, size, offset, data_base64: dataBase64 }: { readonly sha256: string; readonly size: number; readonly offset: number; readonly data_base64: string }) {
    this.assetRequest(`write ${sha256} ${offset}`)
    if (this.files.has(sha256)) return { PersonAssetWritten: { sha256, received: size, complete: true } }
    const data = Buffer.from(dataBase64, "base64")
    if (data.length > PERSON_ASSET_CHUNK_BYTES) throw refused(PERSON_ASSET_ERRORS.chunkTooLarge, `A chunk is at most ${PERSON_ASSET_CHUNK_BYTES} bytes`)
    const held = this.partial.get(sha256) ?? new Uint8Array(0)
    if (offset > held.length) throw refused(PERSON_ASSET_ERRORS.offsetMismatch, `Continue at offset ${held.length}`)
    const next = new Uint8Array(Math.max(held.length, offset + data.length))
    next.set(held); next.set(data, offset)
    if (next.length < size) { this.partial.set(sha256, next); return { PersonAssetWritten: { sha256, received: next.length, complete: false } } }
    this.partial.delete(sha256)
    if (createHash("sha256").update(next).digest("hex") !== sha256) throw refused(PERSON_ASSET_ERRORS.hashMismatch, `The file does not hash to ${sha256}; nothing of it was kept`)
    this.files.set(sha256, next)
    return { PersonAssetWritten: { sha256, received: size, complete: true } }
  }

  watch(moved: (data: unknown) => void): () => void {
    this.moved.add(moved)
    moved(this.resource())
    return () => { this.moved.delete(moved) }
  }

  /** An agent shows a preview, or it ends (null): the resource moves without a new entry. */
  show(preview: PersonDocPreview | null) {
    this.preview = preview
    for (const moved of [...this.moved]) moved(this.resource())
  }

  hash(): Promise<string> { return personDocHash(this.held.map(item => item.entry)) }

  /** The kernel loses its copy (its state directory was reset). */
  reset() { this.held.splice(0); this.sequence = 0 }

  private merge(entries: readonly PersonDocEntry[]) {
    const known = new Set(this.held.map(item => stampKey(item.entry)))
    let changed = false
    for (const entry of entries) {
      if (known.has(stampKey(entry))) continue
      known.add(stampKey(entry))
      this.held.push({ entry, sequence: ++this.sequence })
      changed = true
    }
    if (changed) for (const moved of [...this.moved]) moved(this.resource())
  }

  private resource() { return { sequence: this.sequence, preview: this.preview } }
}

/** The carrier's view of some fake kernels: each listed kernel is ready at `protocol` until a test changes it. */
export function fakePersonDocKernels(kernels: readonly FakePersonDocKernel[], protocol: number | null = 1024) {
  const listeners = new Set<() => void>()
  const ready = new Map<KernelId, number | null>(kernels.map(kernel => [kernel.kernelId, protocol]))
  const byId = new Map(kernels.map(kernel => [kernel.kernelId, kernel]))
  const port: PersonDocKernels = {
    ready: () => new Map(ready),
    onChange: listener => { listeners.add(listener); return () => { listeners.delete(listener) } },
    send: async (kernel, request) => byId.get(kernel)!.handle(request),
    watch: (kernel, moved) => byId.get(kernel)!.watch(moved),
  }
  return {
    port,
    set(kernel: KernelId, state: number | null | "down") {
      if (state === "down") ready.delete(kernel); else ready.set(kernel, state)
      for (const listener of [...listeners]) listener()
    },
  }
}
