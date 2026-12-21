// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The kernel's file requests and how their answers are read. A refusal never gets here: the link rejects with the kernel's words.
import type { KernelId, KernelRequest } from "../platform/kernel-link.js"
import type { CreateFolderSyncInput, FileConflict, FileEntry, FileFailure, FileInfo, FileKind, FileTransfer, FileTransferState, FolderSync, FolderSyncPeer, FolderSyncState, RestoreResult, TrashedFile, TrashResult } from "./api.js"

/** The kernel refuses a read above this and writes above this; larger ranges are several requests. */
export const chunkBytes = 65536

type Fields = Record<string, unknown>

export const statRequest = (path: string, withSha256 = false): KernelRequest => ({ StatKernelFile: { path, with_sha256: withSha256 } })
/** Where the kernel stages the bytes of an unfinished upload to `path`; a stat of it, with the digest, says what is staged. */
export const stagingPathOf = (path: string): string => `${path}.chariox-partial`
export const listRequest = (path: string, offset: number): KernelRequest => ({ ListKernelDirectory: { path, offset } })
export const readRequest = (path: string, offset: number, length: number): KernelRequest => ({ ReadKernelFile: { path, offset, length } })
export const writeRequest = (write: { readonly path: string; readonly upload_id: string; readonly offset: number; readonly data_base64: string; readonly total_size: number; readonly sha256: string | null; readonly overwrite: boolean }): KernelRequest => ({ WriteKernelFile: write })
export const trashRequest = (paths: readonly string[]): KernelRequest => ({ TrashKernelFiles: { paths } })
export function restoreRequest(items: readonly TrashedFile[]): KernelRequest {
  const mapped: Array<{ path: string; trash_path: string }> = new Array(items.length)
  for (let i = 0; i < items.length; i += 1) {
    const item = items[i]!
    mapped[i] = { path: item.path, trash_path: item.trashPath }
  }
  return { RestoreKernelTrash: { items: mapped } }
}
export const listTransfersRequest = (): KernelRequest => ({ ListFileTransfers: null })
export const getTransferRequest = (jobId: string): KernelRequest => ({ GetFileTransfer: { job_id: jobId } })
export const cancelTransferRequest = (jobId: string): KernelRequest => ({ CancelFileTransfer: { job_id: jobId } })
export const startTransferRequest = (start: { readonly sourceKernel: string | null; readonly sourcePath: string; readonly folder: string; readonly name?: string; readonly conflict: FileConflict; readonly move: boolean }): KernelRequest => ({
  StartFileTransfer: { source: { kernel: start.sourceKernel, path: start.sourcePath }, destination_folder: start.folder, ...(start.name === undefined ? {} : { name: start.name }), conflict: start.conflict, move: start.move },
})
export const listFolderSyncsRequest = (): KernelRequest => ({ ListFolderSyncs: {} })
export const createFolderSyncRequest = (input: CreateFolderSyncInput): KernelRequest => ({
  CreateFolderSync: {
    ...(input.name ? { name: input.name } : {}),
    path: input.path,
    machines: input.machines.map(m => ({ machine: m.machine, path: m.path })),
    ...(input.ignorePatterns?.length ? { ignore_patterns: [...input.ignorePatterns] } : {}),
  },
})
export const setFolderSyncPausedRequest = (syncId: string, paused: boolean): KernelRequest => ({ SetFolderSyncPaused: { sync_id: syncId, paused } })
export const removeFolderSyncRequest = (syncId: string): KernelRequest => ({ RemoveFolderSync: { sync_id: syncId } })

function isFileKind(value: unknown): value is FileKind {
  return value === "file" || value === "directory" || value === "symlink" || value === "other"
}

function isTransferState(value: unknown): value is FileTransferState {
  return value === "scanning" || value === "copying" || value === "finishing" || value === "done" || value === "failed" || value === "canceled"
}

const folderSyncStates: readonly string[] = ["synced", "syncing", "offline", "conflict", "paused"]

function variant(response: Fields, name: string): Fields {
  const body = response[name]
  if (body === null || typeof body !== "object" || Array.isArray(body)) throw Error(`The machine did not answer with ${name}. Update the machine or try again.`)
  return body as Fields
}
const text = (value: unknown, what: string): string => { if (typeof value !== "string") throw Error(`The machine sent ${what} without its text. Update the machine or try again.`); return value }
const count = (value: unknown, what: string): number => { if (typeof value !== "number" || !Number.isFinite(value) || value < 0) throw Error(`The machine sent ${what} without a number. Update the machine or try again.`); return value }
const optionalCount = (value: unknown): number | null => typeof value === "number" && Number.isFinite(value) && value >= 0 ? value : null
const optionalText = (value: unknown): string | null => typeof value === "string" ? value : null
const kindOf = (value: unknown, what: string): FileKind => { if (!isFileKind(value)) throw Error(`The machine sent ${what} of an unknown kind. Update the machine or try again.`); return value }

/** The entry's path joined to its folder, with the folder's own separator. */
export function joinPath(folder: string, name: string): string {
  const separator = folder.includes("\\") && !folder.includes("/") ? "\\" : "/"
  return folder.endsWith(separator) ? folder + name : folder + separator + name
}

/** `null` when nothing exists at the path. */
export function parseStat(response: Fields): FileInfo | null {
  const stat = variant(response, "KernelFileStat").stat as Fields | undefined
  if (!stat || typeof stat !== "object") throw Error("The machine did not answer with the file's details. Update the machine or try again.")
  if (stat.exists !== true) return null
  return { path: text(stat.path, "a file"), kind: kindOf(stat.kind, "a file"), size: optionalCount(stat.size) ?? 0, modifiedMs: optionalCount(stat.modified_ms), revision: optionalText(stat.revision), mode: optionalCount(stat.mode) }
}

/** The partly received bytes of an upload to this path, if the kernel keeps any. */
export function parsePartialUpload(response: Fields): { size: number; id: string } | null {
  const stat = variant(response, "KernelFileStat").stat as Fields | undefined
  const size = optionalCount(stat?.partial_size)
  const id = optionalText(stat?.partial_upload_id)
  return size && id ? { size, id } : null
}

/** What the kernel holds of an unfinished upload: its length and the sha256 of those bytes; null when nothing is staged. */
export function parseStaged(response: Fields): { readonly size: number; readonly sha256: string } | null {
  const stat = variant(response, "KernelFileStat").stat as Fields | undefined
  if (!stat || stat.exists !== true) return null
  const size = optionalCount(stat.size)
  const sha256 = optionalText(stat.sha256)
  return size === null || sha256 === null ? null : { size, sha256 }
}

export interface DirectoryPage { readonly path: string; readonly entries: readonly FileEntry[]; readonly truncated: boolean }

export function parseDirectory(response: Fields): DirectoryPage {
  const body = variant(response, "KernelDirectoryListed")
  const path = text(body.path, "a folder")
  if (!Array.isArray(body.entries)) throw Error("The machine did not send the folder's entries. Update the machine or try again.")
  const rawEntries = body.entries as Fields[]
  const separator = path.includes("\\") && !path.includes("/") ? "\\" : "/"
  const prefix = path.endsWith(separator) ? path : path + separator
  const entries: FileEntry[] = new Array(rawEntries.length)
  for (let i = 0; i < rawEntries.length; i += 1) {
    const raw = rawEntries[i]!
    const name = text(raw?.name, "an entry")
    // A link is shown as what it points to, as a file manager does; one that points to nothing stays a link.
    const kind = raw.kind === "symlink" && raw.target_kind !== undefined && raw.target_kind !== null ? kindOf(raw.target_kind, name) : kindOf(raw.kind, name)
    entries[i] = { name, path: prefix + name, kind, size: optionalCount(raw.size) ?? 0, modifiedMs: optionalCount(raw.modified_ms), revision: optionalText(raw.revision) ?? "", mode: optionalCount(raw.mode) ?? 0 }
  }
  return { path, entries, truncated: body.truncated === true }
}

export interface FileChunk { readonly bytes: string; readonly eof: boolean }
export function parseChunk(response: Fields): FileChunk {
  const body = variant(response, "KernelFileChunk")
  return { bytes: text(body.data_base64, "a chunk"), eof: body.eof === true }
}

export interface WriteResult { readonly path: string; readonly complete: boolean; readonly sha256: string | null }
export function parseWritten(response: Fields): WriteResult {
  const body = variant(response, "KernelFileWritten")
  return { path: text(body.path, "an upload"), complete: body.complete === true, sha256: optionalText(body.sha256) }
}

function parseFailures(raw: unknown): readonly FileFailure[] {
  if (!Array.isArray(raw)) throw Error("The machine did not say what it could not do. Update the machine or try again.")
  const out: FileFailure[] = new Array(raw.length)
  for (let i = 0; i < raw.length; i += 1) {
    const item = raw[i] as Fields | undefined
    out[i] = { path: text(item?.path, "an item"), message: text(item?.message, "an item") }
  }
  return out
}

export function parseTrashed(response: Fields): TrashResult {
  const body = variant(response, "KernelFilesTrashed")
  if (!Array.isArray(body.trashed)) throw Error("The machine did not say what it moved to the Trash. Update the machine or try again.")
  const rawTrashed = body.trashed as Fields[]
  const trashed: TrashedFile[] = new Array(rawTrashed.length)
  for (let i = 0; i < rawTrashed.length; i += 1) {
    const item = rawTrashed[i]
    trashed[i] = { path: text(item?.path, "an item"), trashPath: text(item?.trash_path, "an item") }
  }
  return { trashed, failed: parseFailures(body.failed) }
}

export function parseRestored(response: Fields): RestoreResult {
  const body = variant(response, "KernelTrashRestored")
  if (!Array.isArray(body.restored)) throw Error("The machine did not say what it put back. Update the machine or try again.")
  const rawRestored = body.restored
  const restored: string[] = new Array(rawRestored.length)
  for (let i = 0; i < rawRestored.length; i += 1) {
    restored[i] = text(rawRestored[i], "an item")
  }
  return { restored, failed: parseFailures(body.failed) }
}

function parseJob(kernelId: KernelId, raw: Fields): FileTransfer {
  if (!raw || typeof raw !== "object") throw Error("The machine sent a transfer without its details. Update the machine or try again.")
  const state = raw.state
  if (!isTransferState(state)) throw Error("The machine sent a transfer in an unknown state. Update the machine or try again.")
  const source = (raw.source ?? {}) as Fields
  return {
    kernelId, jobId: text(raw.job_id, "a transfer"), state,
    sourceKernel: optionalText(source.kernel), sourcePath: text(source.path, "a transfer"), destination: optionalText(raw.destination) ?? "",
    move: raw.delete_source === true, bytesDone: optionalCount(raw.bytes_done) ?? 0, bytesTotal: optionalCount(raw.bytes_total) ?? 0,
    filesDone: optionalCount(raw.files_done) ?? 0, filesTotal: optionalCount(raw.files_total) ?? 0, skipped: optionalCount(raw.skipped) ?? 0,
    current: optionalText(raw.current), sha256: optionalText(raw.sha256), error: optionalText(raw.error),
    startedMs: count(raw.started_ms, "a transfer"), finishedMs: optionalCount(raw.finished_ms),
  }
}

export const parseTransfer = (kernelId: KernelId, response: Fields): FileTransfer => parseJob(kernelId, variant(response, "FileTransfer").job as Fields)

/** Newest first, as the kernel lists them. */
export function parseTransfers(kernelId: KernelId, response: Fields): readonly FileTransfer[] {
  const jobs = variant(response, "FileTransfers").jobs
  if (!Array.isArray(jobs)) throw Error("The machine did not send its transfers. Update the machine or try again.")
  const out: FileTransfer[] = new Array(jobs.length)
  for (let i = 0; i < jobs.length; i += 1) {
    out[i] = parseJob(kernelId, jobs[i] as Fields)
  }
  return out.sort((a, b) => b.startedMs - a.startedMs)
}

export const transferFinished = (transfer: FileTransfer): boolean =>
  transfer.state === "done" || transfer.state === "failed" || transfer.state === "canceled"

function folderSyncStateOf(value: unknown): FolderSyncState {
  if (typeof value !== "string" || !folderSyncStates.includes(value)) throw Error("The machine sent an unknown folder sync state. Update the machine or try again.")
  return value as FolderSyncState
}

function parseFolderSyncRecord(raw: Fields): FolderSync {
  if (!raw || typeof raw !== "object") throw Error("The machine sent a synced folder without its details. Update the machine or try again.")
  const peersRaw = Array.isArray(raw.peers) ? raw.peers : []
  const peers: FolderSyncPeer[] = peersRaw.map((peer: Fields) => ({
    machine: text(peer?.machine, "a synced machine"),
    path: text(peer?.path, "a synced folder path"),
    state: folderSyncStateOf(peer?.state),
    lastSyncedMs: optionalCount(peer?.last_synced_ms),
    error: optionalText(peer?.error),
  }))
  const conflicts = Array.isArray(raw.conflicts) ? raw.conflicts.filter((item): item is string => typeof item === "string") : []
  return {
    syncId: text(raw.sync_id, "a synced folder"),
    name: text(raw.name, "a synced folder"),
    path: text(raw.path, "a synced folder"),
    state: folderSyncStateOf(raw.state),
    paused: raw.paused === true,
    machineCount: optionalCount(raw.machine_count) ?? 1 + peers.length,
    peers,
    conflicts,
    pendingFiles: optionalCount(raw.pending_files) ?? 0,
    lastSyncedMs: optionalCount(raw.last_synced_ms),
  }
}

export const parseFolderSync = (response: Fields): FolderSync => parseFolderSyncRecord(variant(response, "FolderSync").sync as Fields)

export function parseFolderSyncs(response: Fields): readonly FolderSync[] {
  const syncs = variant(response, "FolderSyncs").syncs
  if (!Array.isArray(syncs)) throw Error("The machine did not send its synced folders. Update the machine or try again.")
  return syncs.map(sync => parseFolderSyncRecord(sync as Fields))
}

export const parseFolderSyncRemoved = (response: Fields): string => text(variant(response, "FolderSyncRemoved").sync_id, "a removed synced folder")
