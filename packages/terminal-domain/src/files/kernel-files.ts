// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { createStore, type Store } from "../store.js"
import { createDataStore, type DataStore } from "../data/store.js"
import { filesFileResource, filesFolderResource, filesFolderSyncsResource, filesHomeResource, filesTransfersResource } from "../data/files-resources.js"
import type { KernelId, KernelRequest } from "../platform/kernel-link.js"
import { retryDelayAfter, withRetryJitter } from "@chariox/kernel-transport/retry-delays"
import { FileMissing, filePathRefusal, finishedTransferStates, type CreateFolderSyncInput, type DetectFormat, type FileConflict, type FileEntry, type FileInfo, type FileTransfer, type FolderListing, type FolderSync, type KernelFiles, type OpenedFile, type RestoreResult, type TextPage, type TransferProgress, type TrashedFile, type TrashResult } from "./api.js"
import { concatBytes, decodeBase64, encodeBase64 } from "./base64.js"
import { pageVisible, poll, runInOrder, throwIfAborted } from "./concurrency.js"
import {
  cancelTransferRequest, chunkBytes, createFolderSyncRequest, joinPath, listFolderSyncsRequest, listRequest, listTransfersRequest, parseChunk, parseDirectory, parseFolderSync, parseFolderSyncRemoved, parseFolderSyncs, parsePartialUpload, parseRestored, parseStat, parseTrashed, parseTransfer, parseTransfers, parseWritten,
  parseStaged, readRequest, removeFolderSyncRequest, restoreRequest, setFolderSyncPausedRequest, stagingPathOf, startTransferRequest, statRequest, trashRequest, writeRequest,
} from "./requests.js"
import { Sha256 } from "./sha256.js"
import { readTextPage } from "./text-page.js"

export type SendToKernel = (request: KernelRequest) => Promise<Record<string, unknown>>
export interface FilesModelOptions {
  /** How often running transfers are asked again; idle files and folders use native events. */
  readonly pollMs?: number
  /** Kernel native file change subscription, shared across this machine’s windows. */
  readonly watch?: (path: string, changed: () => void) => () => void
  /** Whether polling is worth its requests now; by default while the page is not hidden. */
  readonly visible?: () => boolean
  /** The client data layer the listings, the home folder and the transfers are kept in, so a window draws what was remembered at once. A model with none keeps them in memory only. */
  readonly data?: DataStore
  /** Why the machine certainly cannot be reached now (its words), or null; an action refuses at once with it, a read waits for the machine. */
  readonly away?: () => string | null
  /** Files up to this size are sent with their sha256 for the kernel to check; 64 MiB unless a test says otherwise. */
  readonly checksumLimitBytes?: number
  /** Marks a Files action started by the person on the affected machine(s) so watch events read at once until 0.5 s after it answers or finishes. */
  readonly ownChange?: (kernels: readonly KernelId[]) => { readonly flush: () => void; readonly end: () => void }
}

const readsInFlight = 8
const writesInFlight = 4
const headBytes = 8192
/** The kernel checks an upload against its checksum; hashing a bigger file whole would hold it all in memory. */
const defaultChecksumLimitBytes = 64 * 1024 * 1024

/** The longest pause before a read that failed after a native change is tried again. */
const longestReadPauseMs = 5_000

/**
 * A native change is announced once, and no timer reads files behind it: a read that fails must therefore be tried again
 * until it works. `run` starts a read now (a new change does that too); `cancel` ends the retries.
 */
function consumeChanges(read: () => Promise<void>, what: string): { readonly run: () => void; readonly cancel: () => void } {
  let timer: ReturnType<typeof setTimeout> | undefined
  let failures = 0
  let cancelled = false
  const run = (): void => {
    clearTimeout(timer)
    timer = undefined
    if (cancelled) return
    read().then(() => { failures = 0 }, error => {
      console.warn(`Files ${what} refresh failed`, error)
      if (cancelled) return
      timer = setTimeout(run, withRetryJitter(Math.min(retryDelayAfter(++failures), longestReadPauseMs)))
    })
  }
  return { run, cancel: () => { cancelled = true; clearTimeout(timer); timer = undefined } }
}

const canonicalPath = (path: string): string => path === "/" ? "/" : path.replace(/\/+$/, "") || "/"
/** The kernel reads `~` as the home folder only with a slash; every other folder path uses no trailing slash so cache keys match `pathChain`. */
const onKernel = (path: string): string => path === "~" || path === "~/" ? "~/" : canonicalPath(path)
const sameEntries = (a: readonly FileEntry[], b: readonly FileEntry[]): boolean =>
  a.length === b.length && a.every((entry, index) => { const other = b[index]!; return entry.name === other.name && entry.size === other.size && entry.revision === other.revision && entry.kind === other.kind })
const newestFirst = (a: FileTransfer, b: FileTransfer): number => b.startedMs - a.startedMs
const transferRunning = (transfer: FileTransfer): boolean => !finishedTransferStates.includes(transfer.state)

function hex(bytes: ArrayBuffer): string {
  return [...new Uint8Array(bytes)].map(byte => byte.toString(16).padStart(2, "0")).join("")
}

/** "name.ext" -> "name (2).ext", "archive" -> "archive (2)"; a leading dot is part of the name. */
function numberedName(name: string, number: number): string {
  const dot = name.lastIndexOf(".")
  return dot > 0 ? `${name.slice(0, dot)} (${number})${name.slice(dot)}` : `${name} (${number})`
}

/** One machine's files, asked through the kernel's file requests. Windows of the machine share it. */
export class KernelFilesModel implements KernelFiles {
  readonly transfers: Store<readonly FileTransfer[]> = createStore<readonly FileTransfer[]>([])
  readonly folderSyncs: Store<readonly FolderSync[]> = createStore<readonly FolderSync[]>([])
  private readonly pollMs: number
  private readonly visible: () => boolean
  private readonly checksumLimitBytes: number
  private readonly data: DataStore
  private readonly away: () => string | null
  private readonly ownChange: (kernels: readonly KernelId[]) => { readonly flush: () => void; readonly end: () => void }
  private readonly ownTransfers = new Map<string, () => void>()
  private homeFolder: Promise<string> | null = null
  private readonly listing = new Map<string, Promise<FolderListing>>()
  private readonly folderWatches = new Map<string, { readonly changed: Set<(listing: FolderListing) => void>; readonly stop: () => void }>()
  private readonly statting = new Map<string, Promise<FileInfo | null>>()
  private transferListing: Promise<void> | null = null
  private transferChanges = 0
  private stopTransferPolling: (() => void) | null = null
  private readonly unsubscribeTransfers: () => void
  private folderSyncListing: Promise<void> | null = null
  private readonly unsubscribeFolderSyncs: () => void
  private readonly fileWatches = new Set<() => void>()
  private readonly openings = new Map<string, number>()
  private readonly headHandoff = new Map<string, { readonly size: number; readonly bytes: Uint8Array<ArrayBuffer> }>()
  private readonly watchPath: (path: string, changed: () => void) => () => void
  private closed = false

  constructor(readonly kernelId: KernelId, private readonly send: SendToKernel, options: FilesModelOptions = {}) {
    this.watchPath = options.watch ?? (() => { throw Error("A native Files watch service is required.") })
    this.pollMs = options.pollMs ?? 1000
    this.visible = options.visible ?? pageVisible
    this.checksumLimitBytes = options.checksumLimitBytes ?? defaultChecksumLimitBytes
    this.data = options.data ?? createDataStore({ principal: null, persistence: null })
    this.away = options.away ?? (() => null)
    this.ownChange = options.ownChange ?? (() => ({ flush: () => {}, end: () => {} }))
    this.unsubscribeTransfers = this.transfers.subscribe(() => { this.data.put(filesTransfersResource, this.kernelId, undefined, this.transfers.get()); this.syncTransferPolling() })
    this.unsubscribeFolderSyncs = this.folderSyncs.subscribe(() => { this.data.put(filesFolderSyncsResource, this.kernelId, undefined, this.folderSyncs.get()) })
  }

  home(): Promise<string> {
    if (!this.homeFolder) {
      const reading = this.statNow("~/").then(info => {
        if (!info) throw Error("The machine did not say where the home folder is.")
        const home = canonicalPath(info.path)
        this.data.put(filesHomeResource, this.kernelId, undefined, { path: home })
        return home
      })
      this.homeFolder = reading
      reading.catch(() => { if (this.homeFolder === reading) this.homeFolder = null })
    }
    return this.homeFolder
  }

  list(path: string): Promise<FolderListing> {
    const known = this.cached(path)
    if (!known) return this.refresh(path)
    this.refresh(path).catch(() => { /* what is on screen stays; the folder's watchers and the next read report a folder that is gone */ })
    return Promise.resolve(known)
  }

  /** Reads the folder from the kernel (all its pages), keeps it and tells its watchers when it changed. */
  refresh(path: string): Promise<FolderListing> {
    const key = onKernel(path)
    const running = this.listing.get(key)
    if (running) return running
    const reading = this.readFolder(key).finally(() => { this.listing.delete(key) })
    this.listing.set(key, reading)
    return reading
  }

  cached(path: string): FolderListing | undefined {
    const view = this.data.view(filesFolderResource, this.kernelId, { path: onKernel(path) })
    return view.state === "data" ? view.data : undefined
  }

  private async readFolder(key: string): Promise<FolderListing> {
    const entries: FileEntry[] = []
    let folder = key
    for (let offset = 0;;) {
      const page = parseDirectory(await this.send(listRequest(key, offset)))
      folder = canonicalPath(page.path)
      entries.push(...page.entries)
      offset += page.entries.length
      if (!page.truncated) break
      if (page.entries.length === 0) throw Error(`The machine stopped listing ${key} before its end. Try again.`)
    }
    const listing: FolderListing = { path: folder, entries }
    this.keep(key, listing)
    return this.cached(key) ?? listing
  }

  private keep(key: string, listing: FolderListing): void {
    for (const name of new Set([key, listing.path])) {
      const before = this.cached(name)
      this.data.put(filesFolderResource, this.kernelId, { path: name }, listing)
      if (before && !sameEntries(before.entries, listing.entries)) for (const changed of [...(this.folderWatches.get(name)?.changed ?? [])]) changed(this.cached(name) ?? listing)
    }
  }

  async stat(path: string, options?: { readonly fresh: boolean }): Promise<FileInfo> {
    const key = onKernel(path)
    if (options?.fresh) {
      // The old reply can describe the row before it was selected. Only the next read confirms the choice.
      const prior = this.statting.get(key)
      if (prior) await prior.catch(() => undefined)
    }
    const info = await this.statNow(key)
    if (!info) throw new FileMissing(path)
    return info
  }

  async open(path: string, detect: DetectFormat, known?: FileInfo): Promise<OpenedFile> {
    const key = onKernel(path)
    // Opens of one path finish in any order; only the newest one writes, so a late answer about an older state never replaces a newer one.
    const mine = (this.openings.get(key) ?? 0) + 1
    this.openings.set(key, mine)
    try {
      const info = known ?? await this.stat(key)
      const head = await this.head(key)
      const opened: OpenedFile = { info, format: detect(key.slice(key.lastIndexOf("/") + 1), head) }
      if (this.openings.get(key) === mine) {
        this.data.put(filesFileResource, this.kernelId, { path: key }, opened)
        if (head.length === info.size && info.size <= headBytes) {
          if (this.headHandoff.size >= 4) {
            const oldest = this.headHandoff.keys().next().value
            if (oldest !== undefined) this.headHandoff.delete(oldest)
          }
          this.headHandoff.set(key, { size: info.size, bytes: head })
        } else {
          this.headHandoff.delete(key)
        }
      }
      return opened
    } catch (error) {
      if (filePathRefusal(error) && this.openings.get(key) === mine) {
        this.data.forget(filesFileResource, this.kernelId, { path: key })
        this.headHandoff.delete(key)
      }
      throw error
    }
  }

  /** One stat per path at a time; several watchers of a file share it. */
  private statNow(path: string): Promise<FileInfo | null> {
    const key = onKernel(path)
    const running = this.statting.get(key)
    if (running) return running
    const reading = this.send(statRequest(key)).then(parseStat).finally(() => { this.statting.delete(key) })
    this.statting.set(key, reading)
    return reading
  }

  /** The bytes in order, as the kernel's chunks; several chunk requests are in flight. */
  private async readParts(path: string, offset: number, length: number, signal?: AbortSignal, progress?: (read: TransferProgress) => void): Promise<Uint8Array<ArrayBuffer>[]> {
    if (!Number.isInteger(offset) || offset < 0 || !Number.isInteger(length) || length < 0) throw Error("Read a whole number of bytes from a place in the file.")
    throwIfAborted(signal)
    let read = 0
    const chunks = await runInOrder(Math.ceil(length / chunkBytes), readsInFlight, async index => {
      const want = Math.min(chunkBytes, length - index * chunkBytes)
      const parts: Uint8Array[] = []
      let got = 0
      for (let eof = false; got < want && !eof;) {
        const chunk = parseChunk(await this.send(readRequest(path, offset + index * chunkBytes + got, want - got)))
        const bytes = decodeBase64(chunk.bytes)
        parts.push(bytes)
        got += bytes.length
        eof = chunk.eof || bytes.length === 0
        read += bytes.length
        progress?.({ done: read, total: length })
      }
      return { bytes: concatBytes(parts), complete: got === want }
    }, signal)
    const ordered: Uint8Array<ArrayBuffer>[] = []
    for (const chunk of chunks) { ordered.push(chunk.bytes); if (!chunk.complete) break }
    return ordered
  }

  async readRange(path: string, offset: number, length: number, signal?: AbortSignal): Promise<Uint8Array<ArrayBuffer>> {
    return concatBytes(await this.readParts(path, offset, length, signal))
  }

  async readAll(path: string, size: number, maxBytes: number, signal?: AbortSignal, progress?: (read: TransferProgress) => void): Promise<Uint8Array<ArrayBuffer>> {
    if (size > maxBytes) throw Error(`This file is too large to open here (${size} bytes, the limit is ${maxBytes}). Download it instead.`)
    return concatBytes(await this.readParts(path, 0, size, signal, progress))
  }

  head(path: string): Promise<Uint8Array<ArrayBuffer>> {
    return this.readRange(path, 0, headBytes)
  }

  textPage(path: string, size: number, index: number, pageBytes: number, signal?: AbortSignal): Promise<TextPage> {
    const key = onKernel(path)
    if (index === 0) {
      const handed = this.headHandoff.get(key)
      if (handed) {
        this.headHandoff.delete(key)
        if (handed.size === size && handed.bytes.length === size) {
          return readTextPage(async (offset, length) => handed.bytes.subarray(offset, offset + length), size, 0, pageBytes)
        }
      }
    }
    return readTextPage((offset, length) => this.readRange(path, offset, length, signal), size, index, pageBytes)
  }

  watchFolder(path: string, changed: (listing: FolderListing) => void = () => {}): () => void {
    const key = onKernel(path)
    let watch = this.folderWatches.get(key)
    if (!watch) {
      const changes = new Set<(listing: FolderListing) => void>()
      let reading = false
      let dirty = false
      const refresh = async (): Promise<void> => {
        dirty = true
        if (reading) return
        reading = true
        try {
          while (dirty) {
            dirty = false
            // A write may race a read already in flight. Wait for that read,
            // then fetch the invalidation rather than sharing its older answer.
            const pending = this.listing.get(key)
            if (pending) await pending.catch(() => {})
            await this.refresh(key)
          }
        } finally { reading = false }
      }
      const consume = consumeChanges(refresh, "folder")
      const unwatch = this.watchPath(key, consume.run)
      watch = { changed: changes, stop: () => { unwatch(); consume.cancel() } }
      this.folderWatches.set(key, watch)
    }
    const { changed: watchers } = watch
    watchers.add(changed)
    return () => {
      watchers.delete(changed)
      const current = this.folderWatches.get(key)
      if (current?.changed === watchers && watchers.size === 0) { current.stop(); this.folderWatches.delete(key) }
    }
  }

  watchFile(path: string, changed: (info: FileInfo) => void, gone: () => void, observed?: FileInfo | null): () => void {
    let known = observed
    let stopped = false
    let reading = false
    let dirty = false
    let unwatch = (): void => {}
    let cancel = (): void => {}
    const stop = (): void => { stopped = true; unwatch(); cancel(); this.fileWatches.delete(stop) }
    const refresh = async (): Promise<void> => {
      if (stopped) return
      if (reading) { dirty = true; return }
      reading = true
      try {
        do {
          dirty = false
          const info = await this.statNow(path)
          if (stopped) return
          if (!info) { this.headHandoff.delete(onKernel(path)); stop(); gone(); return }
          const before = known
          known = info
          if (before !== undefined && (!before || before.kind !== info.kind || before.revision !== info.revision || before.size !== info.size || before.modifiedMs !== info.modifiedMs)) {
            this.headHandoff.delete(onKernel(path))
            changed(info)
          }
        } while (dirty && !stopped)
      } finally { reading = false }
    }
    const consume = consumeChanges(refresh, "file")
    cancel = consume.cancel
    unwatch = this.watchPath(onKernel(path), consume.run)
    this.fileWatches.add(stop)
    consume.run()
    return stop
  }

  /** An action on a machine that certainly cannot be reached fails at once, in the words of its connection; a read waits for the machine. */
  private refuseIfAway(): void {
    const reason = this.away()
    if (reason !== null) throw Error(reason)
  }

  async upload(file: File, folder: string, options: { readonly conflict: FileConflict; readonly signal?: AbortSignal; readonly progress?: (sent: TransferProgress) => void; readonly discardPartialOnFailure?: boolean }): Promise<{ readonly path: string }> {
    const { conflict, signal, progress, discardPartialOnFailure = false } = options
    this.refuseIfAway()
    throwIfAborted(signal)
    const name = conflict === "keep_both" ? await this.freeName(folder, file.name) : file.name
    const target = joinPath(onKernel(folder), name)
    const probe = await this.send(statRequest(target))
    if (conflict === "skip") {
      const existing = parseStat(probe)
      if (existing) return { path: existing.path }
    }
    const partial = parsePartialUpload(probe)
    const resume = partial && await this.verifiedPrefix(target, file, partial.size, signal)
    const offset = resume ? partial.size : 0
    const uploadId = resume ? partial.id : crypto.randomUUID()
    const sha256 = file.size <= this.checksumLimitBytes ? await digestOf(file, file.size, this.checksumLimitBytes, signal) : null
    throwIfAborted(signal)
    const own = this.ownChange([this.kernelId])
    try {
      progress?.({ done: offset, total: file.size })
      let sent = offset
      let wroteAnyChunk = false
      const inFlight = new Set<Promise<unknown>>()
      // Chunks are read from the file as fast as it gives them, but go out in file order: the kernel takes a chunk only at or after what it already holds.
      let previousIssued: Promise<void> = Promise.resolve()
      let written: readonly ReturnType<typeof parseWritten>[]
      try {
        written = await runInOrder(Math.max(1, Math.ceil((file.size - offset) / chunkBytes)), writesInFlight, async index => {
          const at = offset + index * chunkBytes
          const after = previousIssued
          let issued!: () => void
          previousIssued = new Promise<void>(resolve => { issued = resolve })
          let pending: Promise<Record<string, unknown>>
          let length = 0
          try {
            const bytes = new Uint8Array(await file.slice(at, Math.min(file.size, at + chunkBytes)).arrayBuffer())
            await after
            throwIfAborted(signal)
            wroteAnyChunk = true
            pending = this.send(writeRequest({ path: target, upload_id: uploadId, offset: at, data_base64: encodeBase64(bytes), total_size: file.size, sha256, overwrite: conflict === "replace" }))
            inFlight.add(pending)
            void pending.finally(() => { inFlight.delete(pending) }).catch(() => {})
            length = bytes.length
          } finally { issued() }
          const result = parseWritten(await pending)
          sent += length
          progress?.({ done: sent, total: file.size })
          return result
        }, signal)
      } catch (error) {
        if (discardPartialOnFailure && wroteAnyChunk && this.away() === null) {
          await this.discardPartialUpload(target, [...inFlight])
        }
        throw error
      }
      const finished = written.find(result => result.complete)
      if (!finished) throw Error(`The machine has not received all of ${file.name}. Upload it again to continue where it stopped.`)
      if (sha256 && finished.sha256 && finished.sha256 !== sha256) throw Error(`${file.name} arrived changed (its checksum differs). Upload it again.`)
      return { path: finished.path }
    } finally {
      own.end()
    }
  }

  /**
   * Drops staged `.chariox-partial` bytes on the machine after an aborted or failed prompt upload
   * without touching OS Trash: writing 0 bytes at offset 0 unlinks any previous partial, and an
   * impossible expected sha256 makes the kernel remove the 0-byte staging file and keep nothing.
   */
  private async discardPartialUpload(target: string, pendingChunks: readonly Promise<unknown>[]): Promise<void> {
    if (pendingChunks.length > 0) {
      await Promise.race([
        Promise.allSettled(pendingChunks),
        new Promise<void>(resolve => {
          const timer = setTimeout(resolve, 2_000)
          timer.unref?.()
        }),
      ])
    }
    const cleanup = this.send(writeRequest({
      path: target,
      upload_id: crypto.randomUUID(),
      offset: 0,
      data_base64: "",
      total_size: 0,
      sha256: "0000000000000000000000000000000000000000000000000000000000000000",
      overwrite: true,
    })).catch(() => {
      // Expected file_hash_mismatch (nothing kept) or link already offline.
    })
    let timer: ReturnType<typeof setTimeout> | undefined
    await Promise.race([
      cleanup,
      new Promise<void>(resolve => {
        timer = setTimeout(resolve, 3_000)
        timer.unref?.()
      }),
    ])
    if (timer !== undefined) clearTimeout(timer)
  }

  /** Resume only the attempt identified by stat and only when its staged bytes match the source file. */
  private async verifiedPrefix(target: string, file: File, staged: number, signal: AbortSignal | undefined): Promise<boolean> {
    if (staged > file.size) return false
    const held = parseStaged(await this.send(statRequest(stagingPathOf(target), true)))
    if (!held || held.size !== staged) return false
    return await digestOf(file, staged, this.checksumLimitBytes, signal) === held.sha256
  }

  /** `name (2).ext`, `name (3).ext`... the first the folder does not hold. */
  private async freeName(folder: string, name: string): Promise<string> {
    const taken = new Set((await this.refresh(folder)).entries.map(entry => entry.name))
    if (!taken.has(name)) return name
    for (let number = 2;; number++) { const candidate = numberedName(name, number); if (!taken.has(candidate)) return candidate }
  }

  async download(path: string, size: number, options: { readonly signal?: AbortSignal; readonly progress?: (read: TransferProgress) => void } = {}): Promise<Blob> {
    this.refuseIfAway()
    return new Blob(await this.readParts(path, 0, size, options.signal, options.progress))
  }

  async refreshTransfers(): Promise<void> {
    if (this.closed) return
    if (this.transferListing) return this.transferListing
    const changes = this.transferChanges
    const listing = this.send(listTransfersRequest()).then(response => {
      const listed = parseTransfers(this.kernelId, response)
      // A transfer started or canceled while the list was on its way is newer than the list.
      this.transfers.update(current => changes === this.transferChanges ? listed : [...listed.map(job => current.find(known => known.jobId === job.jobId && !transferRunning(known)) ?? job), ...current.filter(known => !listed.some(job => job.jobId === known.jobId))].sort(newestFirst))
      const current = this.transfers.get()
      for (const [jobId, endOwnChange] of [...this.ownTransfers]) {
        const seen = current.find(job => job.jobId === jobId)
        if (!seen || !transferRunning(seen)) {
          this.ownTransfers.delete(jobId)
          endOwnChange()
        }
      }
    }).finally(() => { this.transferListing = null })
    this.transferListing = listing
    return listing
  }

  async cancelTransfer(jobId: string): Promise<void> {
    this.refuseIfAway()
    const job = parseTransfer(this.kernelId, await this.send(cancelTransferRequest(jobId)))
    if (!transferRunning(job)) {
      const endOwnChange = this.ownTransfers.get(jobId)
      if (endOwnChange) {
        this.ownTransfers.delete(jobId)
        endOwnChange()
      }
    }
    this.keepTransfer(job)
  }

  async startTransfer(request: { readonly sourceKernel: KernelId; readonly sourcePath: string; readonly folder: string; readonly name?: string; readonly conflict: FileConflict; readonly move: boolean }): Promise<FileTransfer> {
    this.refuseIfAway()
    const targets: readonly KernelId[] = request.move && request.sourceKernel !== this.kernelId ? [this.kernelId, request.sourceKernel] : [this.kernelId]
    const own = this.ownChange(targets)
    let handedOff = false
    try {
      const job = parseTransfer(this.kernelId, await this.send(startTransferRequest({
        sourceKernel: request.sourceKernel === this.kernelId ? null : request.sourceKernel, sourcePath: request.sourcePath, folder: onKernel(request.folder),
        ...(request.name === undefined ? {} : { name: request.name }), conflict: request.conflict, move: request.move,
      })))
      if (!this.closed && transferRunning(job)) {
        this.ownTransfers.get(job.jobId)?.()
        this.ownTransfers.set(job.jobId, own.end)
        handedOff = true
        own.flush()
      }
      this.keepTransfer(job)
      return job
    } finally {
      if (!handedOff) own.end()
    }
  }

  async trash(paths: readonly string[]): Promise<TrashResult> {
    this.refuseIfAway()
    const own = this.ownChange([this.kernelId])
    let result: TrashResult
    try {
      result = parseTrashed(await this.send(trashRequest(paths.map(onKernel))))
    } finally {
      own.end()
    }
    await this.readAgain(result.trashed.map(item => item.path))
    return result
  }

  async restore(items: readonly TrashedFile[]): Promise<RestoreResult> {
    this.refuseIfAway()
    const own = this.ownChange([this.kernelId])
    let result: RestoreResult
    try {
      result = parseRestored(await this.send(restoreRequest(items)))
    } finally {
      own.end()
    }
    await this.readAgain(result.restored)
    return result
  }

  /** Reads again the folders that hold these paths, so the window shows what the kernel just did. */
  private async readAgain(paths: readonly string[]): Promise<void> {
    const folders = new Set(paths.map(path => path.slice(0, path.lastIndexOf("/")) || "/"))
    await Promise.all([...folders].map(folder => this.refresh(folder).catch(() => { /* a folder that is gone is reported by its watchers */ })))
    if (this.folderSyncs.get().some(sync => paths.some(path => path === sync.path || path.startsWith(`${sync.path}/`)))) {
      void this.refreshFolderSyncs().catch(() => { /* feed or next panel open catches up */ })
    }
  }

  private keepTransfer(job: FileTransfer): void {
    this.transferChanges++
    this.transfers.update(current => [job, ...current.filter(known => known.jobId !== job.jobId)].sort(newestFirst))
  }

  /** Polls while a transfer is running, and only then. */
  private syncTransferPolling(): void {
    const running = !this.closed && this.transfers.get().some(transferRunning)
    if (running && !this.stopTransferPolling) this.stopTransferPolling = poll(() => this.refreshTransfers(), this.pollMs, this.visible, false)
    else if (!running && this.stopTransferPolling) { this.stopTransferPolling(); this.stopTransferPolling = null }
  }

  /** Applies a push snapshot from the kernel resource feed without polling. */
  showFolderSyncs(syncs: readonly FolderSync[]): void {
    if (this.closed) return
    this.folderSyncs.update(() => syncs)
  }

  async refreshFolderSyncs(): Promise<void> {
    if (this.closed) return
    if (this.folderSyncListing) return this.folderSyncListing
    const listing = this.send(listFolderSyncsRequest()).then(response => {
      const listed = parseFolderSyncs(response)
      this.folderSyncs.update(() => listed)
    }).finally(() => { this.folderSyncListing = null })
    this.folderSyncListing = listing
    return listing
  }

  async createFolderSync(input: CreateFolderSyncInput): Promise<FolderSync> {
    this.refuseIfAway()
    const sync = parseFolderSync(await this.send(createFolderSyncRequest(input)))
    this.keepFolderSync(sync)
    return sync
  }

  async setFolderSyncPaused(syncId: string, paused: boolean): Promise<FolderSync> {
    this.refuseIfAway()
    const sync = parseFolderSync(await this.send(setFolderSyncPausedRequest(syncId, paused)))
    this.keepFolderSync(sync)
    return sync
  }

  async removeFolderSync(syncId: string): Promise<string> {
    this.refuseIfAway()
    const removed = parseFolderSyncRemoved(await this.send(removeFolderSyncRequest(syncId)))
    this.folderSyncs.update(current => current.filter(sync => sync.syncId !== removed))
    return removed
  }

  private keepFolderSync(sync: FolderSync): void {
    this.folderSyncs.update(current => [sync, ...current.filter(known => known.syncId !== sync.syncId)].sort((a, b) => a.name.localeCompare(b.name)))
  }

  close(): void {
    this.closed = true
    for (const endOwnChange of this.ownTransfers.values()) endOwnChange()
    this.ownTransfers.clear()
    this.unsubscribeTransfers()
    this.unsubscribeFolderSyncs()
    this.stopTransferPolling?.()
    this.stopTransferPolling = null
    for (const watch of this.folderWatches.values()) watch.stop()
    this.folderWatches.clear()
    for (const stop of [...this.fileWatches]) stop()
  }
}

const hashSliceBytes = 4 * 1024 * 1024

/** sha256 of the first `length` bytes of `file`: in one call while that is small, else piece by piece so a large prefix is never held whole. */
async function digestOf(file: File, length: number, wholeLimit: number, signal: AbortSignal | undefined): Promise<string> {
  const subtle = (globalThis as { crypto?: { subtle?: { digest(algorithm: string, data: ArrayBuffer): Promise<ArrayBuffer> } } }).crypto?.subtle
  if (subtle && length <= wholeLimit) return hex(await subtle.digest("SHA-256", await file.slice(0, length).arrayBuffer()))
  const hasher = new Sha256()
  for (let at = 0; at < length; at += hashSliceBytes) {
    throwIfAborted(signal)
    hasher.update(new Uint8Array(await file.slice(at, Math.min(length, at + hashSliceBytes)).arrayBuffer()))
  }
  return hasher.hex()
}
