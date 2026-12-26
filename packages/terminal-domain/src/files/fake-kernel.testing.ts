// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// An in-memory kernel that answers the file requests the way the OSS kernel's wire protocol defines them. Test support only.
import { createHash } from "node:crypto"
import type { KernelRequest } from "../platform/kernel-link.js"

type Fields = Record<string, any>
/** Jobs of every fake machine start in one order, as they would on one clock. */
let jobClock = 5000
interface Node { kind: "file" | "directory" | "symlink" | "other"; bytes: Uint8Array; revision: number; /** What a link points to, as the kernel lists it; absent for a broken link. */ targetKind?: "file" | "directory" | "other" }

const isAsciiDigit = (code: number): boolean => code >= 48 && code <= 57

function compareNamesNatural(a: string, b: string): number {
  let i = 0
  let j = 0
  while (i < a.length && j < b.length) {
    const aDigit = isAsciiDigit(a.charCodeAt(i))
    const bDigit = isAsciiDigit(b.charCodeAt(j))
    if (aDigit && bDigit) {
      let ai = i
      while (ai < a.length && isAsciiDigit(a.charCodeAt(ai))) ai += 1
      let bj = j
      while (bj < b.length && isAsciiDigit(b.charCodeAt(bj))) bj += 1
      let aSig = i
      while (aSig < ai && a.charCodeAt(aSig) === 48) aSig += 1
      let bSig = j
      while (bSig < bj && b.charCodeAt(bSig) === 48) bSig += 1
      const lenDiff = (ai - aSig) - (bj - bSig)
      if (lenDiff !== 0) return lenDiff
      const aNum = a.slice(aSig, ai), bNum = b.slice(bSig, bj)
      if (aNum !== bNum) return aNum < bNum ? -1 : 1
      i = ai
      j = bj
      continue
    }
    const ac = a[i]!.toLowerCase()
    const bc = b[j]!.toLowerCase()
    if (ac !== bc) return ac < bc ? -1 : 1
    i += 1
    j += 1
  }
  if (i < a.length) return 1
  if (j < b.length) return -1
  return a < b ? -1 : a > b ? 1 : 0
}

function compareFakeEntries(
  a: { readonly name: string; readonly kind: string; readonly target_kind?: string },
  b: { readonly name: string; readonly kind: string; readonly target_kind?: string },
): number {
  const rank = (entry: { readonly kind: string; readonly target_kind?: string }) => {
    const effective = entry.kind === "symlink" && entry.target_kind ? entry.target_kind : entry.kind
    return effective === "directory" ? 0 : effective === "file" ? 1 : 2
  }
  return rank(a) - rank(b) || compareNamesNatural(a.name, b.name)
}

export class FakeKernel {
  readonly home = "/home/me"
  readonly nodes = new Map<string, Node>([["/", { kind: "directory", bytes: new Uint8Array(0), revision: 1 }], ["/home", { kind: "directory", bytes: new Uint8Array(0), revision: 1 }], ["/home/me", { kind: "directory", bytes: new Uint8Array(0), revision: 1 }]])
  readonly partialIds = new Map<string, string>()
  readonly partials = new Map<string, Uint8Array>()
  readonly jobs: Fields[] = []
  readonly folderSyncs = new Map<string, Fields>()
  private folderSyncSeq = 0
  readonly requests: KernelRequest[] = []
  readonly reads: { path: string; offset: number; length: number }[] = []
  readonly writes: { path: string; uploadId: string; offset: number; length: number; overwrite: boolean; sha256: string | null }[] = []
  pageSize = 2000
  /** Every answer waits this long, so requests overlap. */
  delayMs = 0
  inFlight = 0
  maxInFlight = 0
  /** Fails the n-th write (1-based) with this message. */
  failWrite: { at: number; message: string } | null = null
  /** Fails the write that comes `after` writes from now. */
  failWriteAfter(after: number, message: string): void { this.failWrite = { at: this.writeCount + after, message } }
  private nextRevision = 2
  private nextJob = 1
  private writeCount = 0

  private readonly watchers = new Map<string, Set<() => void>>()
  readonly watch = (path: string, changed: () => void): (() => void) => {
    const key = this.resolve(path)
    let callbacks = this.watchers.get(key)
    if (!callbacks) { callbacks = new Set(); this.watchers.set(key, callbacks) }
    callbacks.add(changed)
    queueMicrotask(changed)
    return () => { callbacks.delete(changed); if (!callbacks.size) this.watchers.delete(key) }
  }
  invalidate(path?: string): void {
    for (const [key, callbacks] of this.watchers) if (!path || key === path || path.startsWith(key + "/")) for (const changed of callbacks) queueMicrotask(changed)
  }

  constructor(readonly name = "k") {}

  put(path: string, content: string | Uint8Array, kind: Node["kind"] = "file", targetKind?: Node["targetKind"]): void {
    const bytes = typeof content === "string" ? new TextEncoder().encode(content) : content
    this.mkdirs(path.slice(0, path.lastIndexOf("/")) || "/")
    this.nodes.set(path, { kind, bytes: kind === "directory" ? new Uint8Array(0) : bytes, revision: this.nextRevision++, ...(targetKind ? { targetKind } : {}) })
    this.invalidate(path)
  }

  mkdirs(path: string): void {
    let at = ""
    for (const part of path.split("/").filter(Boolean)) { at += "/" + part; if (!this.nodes.has(at)) this.nodes.set(at, { kind: "directory", bytes: new Uint8Array(0), revision: this.nextRevision++ }) }
  }

  text(path: string): string | undefined {
    const node = this.nodes.get(path)
    return node ? new TextDecoder().decode(node.bytes) : undefined
  }

  bytes(path: string): Uint8Array | undefined { return this.nodes.get(path)?.bytes }

  private resolve(path: string): string { return path === "~/" || path === "~" ? this.home : path.startsWith("~/") ? `${this.home}/${path.slice(2)}` : path }

  readonly send = async (request: KernelRequest): Promise<Record<string, unknown>> => {
    this.requests.push(request)
    this.inFlight++
    this.maxInFlight = Math.max(this.maxInFlight, this.inFlight)
    try {
      if (this.delayMs) await new Promise(resolve => setTimeout(resolve, this.delayMs))
      else await Promise.resolve()
      return this.handle(request)
    } finally { this.inFlight-- }
  }

  private handle(request: KernelRequest): Record<string, unknown> {
    const [method, params] = Object.entries(request)[0] as [string, Fields]
    switch (method) {
      case "StatKernelFile": return this.stat(params)
      case "ListKernelDirectory": return this.list(params)
      case "ReadKernelFile": return this.read(params)
      case "WriteKernelFile": return this.write(params)
      case "TrashKernelFiles": return this.trash(params)
      case "RestoreKernelTrash": return this.restore(params)
      case "StartFileTransfer": return this.startTransfer(params)
      case "ListFileTransfers": return { FileTransfers: { jobs: [...this.jobs].reverse() } }
      case "GetFileTransfer": return { FileTransfer: { job: this.job(params.job_id) } }
      case "CancelFileTransfer": { const job = this.job(params.job_id); if (!["done", "failed", "canceled"].includes(job.state)) { job.state = "canceled"; job.finished_ms = job.started_ms + 1 } return { FileTransfer: { job } } }
      case "ListFolderSyncs": return { FolderSyncs: { syncs: [...this.folderSyncs.values()] } }
      case "CreateFolderSync": {
        const syncId = `fsync-${++this.folderSyncSeq}`
        const path = this.resolve(params.path)
        const name = typeof params.name === "string" && params.name.trim() ? params.name.trim() : path.split("/").filter(Boolean).at(-1) ?? "Synced folder"
        const machines = Array.isArray(params.machines) ? params.machines as { machine: string; path: string }[] : []
        const sync = {
          sync_id: syncId, name, path, state: "synced", paused: false, machine_count: 1 + machines.length,
          peers: machines.map(m => ({ machine: m.machine, path: m.path, state: "synced", last_synced_ms: 1_797_300_000_000, error: null })),
          conflicts: [], pending_files: 0, last_synced_ms: 1_797_300_000_000,
        }
        this.folderSyncs.set(syncId, sync)
        return { FolderSync: { sync } }
      }
      case "SetFolderSyncPaused": {
        const syncId = String(params.sync_id)
        const sync = this.folderSyncs.get(syncId)
        if (!sync) throw Error(`Unknown synced folder ${syncId}`)
        const paused = params.paused === true
        const conflicts = Array.isArray(sync.conflicts) ? sync.conflicts : []
        const next = { ...sync, paused, state: paused ? "paused" : (conflicts.length > 0 ? "conflict" : "synced") }
        this.folderSyncs.set(syncId, next)
        return { FolderSync: { sync: next } }
      }
      case "RemoveFolderSync": {
        const syncId = String(params.sync_id)
        this.folderSyncs.delete(syncId)
        return { FolderSyncRemoved: { sync_id: syncId } }
      }
      default: throw Error(`Unknown request ${method}`)
    }
  }

  private stat(params: Fields) {
    const path = this.resolve(params.path)
    const staging = path.endsWith(".chariox-partial") ? this.partials.get(path.slice(0, -".chariox-partial".length)) : undefined
    if (staging) return { KernelFileStat: { stat: { path, exists: true, kind: "file", size: staging.length, modified_ms: 1, revision: "partial", mode: 0o600, sha256: params.with_sha256 ? createHash("sha256").update(staging).digest("hex") : null, partial_size: null } } }
    const node = this.nodes.get(path)
    const partial = this.partials.get(path)
    return { KernelFileStat: { stat: { path, exists: !!node, kind: node?.kind ?? null, size: node?.bytes.length ?? null, modified_ms: node ? 1000 + node.revision : null, revision: node ? `r${node.revision}` : null, mode: node ? 0o644 : null, sha256: node && params.with_sha256 ? createHash("sha256").update(node.bytes).digest("hex") : null, partial_size: partial?.length ?? null, partial_upload_id: partial ? this.partialIds.get(path) : null } } }
  }

  private list(params: Fields) {
    const path = this.resolve(params.path)
    const folder = this.nodes.get(path)
    if (folder?.kind !== "directory") throw Error(`${path} is not a folder.`)
    const prefix = path === "/" ? "/" : path + "/"
    const all = [...this.nodes.entries()].filter(([key]) => key.startsWith(prefix) && key.length > prefix.length && !key.slice(prefix.length).includes("/")).map(([key, node]) => ({ name: key.slice(prefix.length), kind: node.kind, ...(node.targetKind ? { target_kind: node.targetKind } : {}), size: node.bytes.length, modified_ms: 1000 + node.revision, revision: `r${node.revision}`, mode: 0o644 }))
    all.sort(compareFakeEntries)
    const entries = all.slice(params.offset, params.offset + this.pageSize)
    return { KernelDirectoryListed: { path, entries, truncated: params.offset + entries.length < all.length } }
  }

  private read(params: Fields) {
    if (params.length > 65536) throw Error("A read is at most 65536 bytes.")
    this.reads.push({ path: params.path, offset: params.offset, length: params.length })
    const node = this.nodes.get(this.resolve(params.path))
    if (!node || node.kind !== "file") throw Error(`${params.path} is not a file.`)
    const data = node.bytes.subarray(params.offset, params.offset + params.length)
    return { KernelFileChunk: { path: params.path, offset: params.offset, data_base64: Buffer.from(data).toString("base64"), size: node.bytes.length, eof: params.offset + params.length >= node.bytes.length } }
  }

  private write(params: Fields) {
    this.writeCount++
    if (this.failWrite?.at === this.writeCount) throw Error(this.failWrite.message)
    const data = Buffer.from(params.data_base64, "base64")
    if (data.length > 65536) throw Error("A write is at most 65536 bytes.")
    const path = this.resolve(params.path)
    if (typeof params.upload_id !== "string") throw Error("WriteKernelFile requires upload_id.")
    if (params.offset === 0) this.partialIds.set(path, params.upload_id)
    else if (params.upload_id !== this.partialIds.get(path)) throw Error("file_upload_changed")
    this.writes.push({ path, uploadId: params.upload_id, offset: params.offset, length: data.length, overwrite: params.overwrite, sha256: params.sha256 })
    if (this.nodes.has(path) && !params.overwrite) throw Object.assign(Error(`${path} already exists. Choose another name or replace it.`), { code: "file_exists" })
    if (params.offset === 0) this.partials.delete(path)
    const staged = this.partials.get(path) ?? new Uint8Array(0)
    if (params.offset !== staged.length) throw Object.assign(Error(`${path} has ${staged.length} bytes of this upload; continue at offset ${staged.length}.`), { code: "file_offset_mismatch" })
    const next = new Uint8Array(staged.length + data.length)
    next.set(staged)
    next.set(data, staged.length)
    if (next.length < params.total_size) { this.partials.set(path, next); return { KernelFileWritten: { path, received: next.length, complete: false, sha256: null } } }
    const sha256 = createHash("sha256").update(next).digest("hex")
    if (params.sha256 && params.sha256 !== sha256) { this.partials.delete(path); throw Error("The file arrived changed: its checksum differs.") }
    this.partials.delete(path)
    this.put(path, next)
    return { KernelFileWritten: { path, received: next.length, complete: true, sha256 } }
  }

  /** Where the kernel's Trash keeps what it was given. */
  readonly trashed = new Map<string, Map<string, Node>>()

  private trash(params: Fields) {
    const trashed: Fields[] = []
    const failed: Fields[] = []
    for (const raw of params.paths as string[]) {
      const path = this.resolve(raw)
      if (!this.nodes.has(path)) { failed.push({ path: raw, message: `${path} does not exist; check the path with a directory listing.` }); continue }
      const held = new Map<string, Node>()
      for (const [key, node] of [...this.nodes]) if (key === path || key.startsWith(path + "/")) { held.set(key, node); this.nodes.delete(key) }
      const trashPath = `${this.home}/.local/share/Trash/files/${path.slice(path.lastIndexOf("/") + 1)}`
      this.trashed.set(trashPath, held)
      trashed.push({ path, trash_path: trashPath })
    }
    if (!trashed.length) throw Object.assign(Error(failed[0]!.message), { code: "file_not_found" })
    this.invalidate(trashed[0]!.path.slice(0, trashed[0]!.path.lastIndexOf("/")) || "/")
    return { KernelFilesTrashed: { trashed, failed } }
  }

  private restore(params: Fields) {
    const restored: string[] = []
    const failed: Fields[] = []
    for (const item of params.items as { path: string; trash_path: string }[]) {
      const held = this.trashed.get(item.trash_path)
      if (!held) { failed.push({ path: item.path, message: `${item.path} is no longer in the Trash.` }); continue }
      if (this.nodes.has(item.path)) { failed.push({ path: item.path, message: `${item.path} is taken, so the item stays in the Trash. Move or rename what is there, then restore it again.` }); continue }
      this.mkdirs(item.path.slice(0, item.path.lastIndexOf("/")) || "/")
      for (const [key, node] of held) this.nodes.set(key, node)
      this.trashed.delete(item.trash_path)
      restored.push(item.path)
    }
    if (!restored.length) throw Object.assign(Error(failed[0]!.message), { code: "file_restore_conflict" })
    this.invalidate()
    return { KernelTrashRestored: { restored, failed } }
  }

  private job(id: string): Fields {
    const job = this.jobs.find(candidate => candidate.job_id === id)
    if (!job) throw Error(`There is no transfer ${id}.`)
    return job
  }

  private startTransfer(params: Fields) {
    const name = params.name ?? params.source.path.split("/").pop()
    const job = { job_id: `job-${this.nextJob}`, state: "copying", source: params.source, destination: "", delete_source: params.move, bytes_done: 0, bytes_total: 100, files_done: 0, files_total: 1, skipped: 0, current: name, sha256: null, error: null, started_ms: ++jobClock, finished_ms: null, request: params }
    this.nextJob++
    this.jobs.push(job)
    return { FileTransfer: { job } }
  }

  /** Moves a job on, as the kernel's copy would. */
  progress(jobId: string, change: Fields): void { Object.assign(this.job(jobId), change) }
}

/** Waits for `condition`, polling every few milliseconds. */
export async function until(condition: () => boolean, what = "the condition", ms = 2000): Promise<void> {
  const deadline = Date.now() + ms
  while (!condition()) {
    if (Date.now() > deadline) throw Error(`Timed out waiting for ${what}`)
    await new Promise(resolve => setTimeout(resolve, 2))
  }
}

export const sleep = (ms: number): Promise<void> => new Promise(resolve => setTimeout(resolve, ms))
