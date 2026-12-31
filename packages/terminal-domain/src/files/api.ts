// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Files: the owner's files on a machine, as the web window uses them. The kernel owns the behaviour (listing,
// paging, transfers, the protected state, conflicts); this layer only asks and keeps what it was told.
import type { KernelId } from "../platform/kernel-link.js"
import type { Store } from "../store.js"

/** The kernel has nothing at the path: it was never there or was removed. A reader shows that calmly, not as a failure. */
export class FileMissing extends Error {
  constructor(readonly path: string) { super(`There is no file or folder at ${path} any more.`) }
}

/** Only a structured kernel refusal can invalidate a previously identified file after a byte read. */
export function filePathRefusal(error: unknown): "missing" | "kind" | null {
  if (error instanceof FileMissing) return "missing"
  if (!(error instanceof Error) || !("code" in error)) return null
  return error.code === "file_not_found" ? "missing" : error.code === "file_not_a_file" ? "kind" : null
}

export type FileKind = "file" | "directory" | "symlink" | "other"

/** One entry of a listing. `path` is absolute. */
export interface FileEntry {
  readonly name: string
  readonly path: string
  readonly kind: FileKind
  readonly size: number
  readonly modifiedMs: number | null
  /** Changes whenever the file is written or replaced. */
  readonly revision: string
  readonly mode: number
}

/** Folders first, then files, each by name (case-insensitive); links and special files last. */
export interface FolderListing {
  readonly path: string
  readonly entries: readonly FileEntry[]
}

export interface FileInfo {
  readonly path: string
  readonly kind: FileKind
  readonly size: number
  readonly modifiedMs: number | null
  readonly revision: string | null
  readonly mode: number | null
}

/** What the viewer shows a file as. `binary.type` is a short human label ("ZIP archive", "Binary data"). */
export type FileFormat =
  | { readonly kind: "text"; readonly language: string | null }
  | { readonly kind: "markdown" }
  | { readonly kind: "image"; readonly mime: string }
  | { readonly kind: "pdf" }
  | { readonly kind: "binary"; readonly type: string }

/** A file as the viewer opens it: what the kernel says it is and the format its name and first bytes give. Never its contents. */
export interface OpenedFile {
  readonly info: FileInfo
  readonly format: FileFormat
}

export type FileTransferState = "scanning" | "copying" | "finishing" | "done" | "failed" | "canceled"
export const finishedTransferStates: readonly FileTransferState[] = ["done", "failed", "canceled"]

export type FolderSyncState = "synced" | "syncing" | "offline" | "conflict" | "paused"

export interface FolderSyncPeer {
  readonly machine: string
  readonly path: string
  readonly state: FolderSyncState
  readonly lastSyncedMs: number | null
  readonly error: string | null
}

/** A plain folder kept in sync between paired machines over encrypted relay_peer. */
export interface FolderSync {
  readonly syncId: string
  readonly name: string
  readonly path: string
  readonly state: FolderSyncState
  readonly paused: boolean
  readonly machineCount: number
  readonly peers: readonly FolderSyncPeer[]
  readonly conflicts: readonly string[]
  readonly pendingFiles: number
  readonly lastSyncedMs: number | null
}

export interface CreateFolderSyncInput {
  readonly name?: string
  readonly path: string
  readonly machines: readonly { readonly machine: string; readonly path: string }[]
  readonly ignorePatterns?: readonly string[]
}

/** A transfer job of the kernel that receives the copy (`kernelId`); the kernel keeps it after the window closes. */
export interface FileTransfer {
  readonly kernelId: KernelId
  readonly jobId: string
  readonly state: FileTransferState
  /** The machine the bytes come from (a kernel reference); null when it is the destination itself. */
  readonly sourceKernel: string | null
  readonly sourcePath: string
  /** Where the item lands, once settled; "" before. */
  readonly destination: string
  readonly move: boolean
  readonly bytesDone: number
  readonly bytesTotal: number
  readonly filesDone: number
  readonly filesTotal: number
  readonly skipped: number
  readonly current: string | null
  readonly sha256: string | null
  /** Why it ended without a copy, and what to do next; the kernel's own words. */
  readonly error: string | null
  readonly startedMs: number
  readonly finishedMs: number | null
}

export type FileConflict = "fail" | "replace" | "keep_both" | "skip"

/** A file or folder put on the clipboard: a reference, never bytes. */
export interface ClipboardItem {
  readonly kernelId: KernelId
  readonly path: string
  readonly name: string
  readonly kind: "file" | "directory"
}
export interface FilesClipboard {
  readonly mode: "copy" | "cut"
  readonly items: readonly ClipboardItem[]
}

/** What the window needs to say about a paste that has a name clash: the choice is asked once per item, or once for all. */
export interface PasteClash {
  readonly item: ClipboardItem
  /** The path that is taken at the destination. */
  readonly existing: string
}

/** A page of a text file. `text` holds whole lines; offsets are bytes of the file. */
export interface TextPage {
  readonly index: number
  readonly pages: number
  readonly startOffset: number
  readonly endOffset: number
  readonly text: string
}

export interface TransferProgress {
  readonly done: number
  readonly total: number
}

/** An item that was moved to the machine's Trash: where it was and where it is now. */
export interface TrashedFile {
  readonly path: string
  readonly trashPath: string
}

/** An item of a Trash or Restore request that the kernel did not do, with its reason. */
export interface FileFailure {
  readonly path: string
  readonly message: string
}

export interface TrashResult {
  readonly trashed: readonly TrashedFile[]
  readonly failed: readonly FileFailure[]
}

export interface RestoreResult {
  /** The original paths that are back. */
  readonly restored: readonly string[]
  readonly failed: readonly FileFailure[]
}

/** One machine's files. Created and kept by the registry; windows of one machine share it. */
export interface KernelFiles {
  readonly kernelId: KernelId
  /** The home folder, absolute; read once. */
  home(): Promise<string>
  /** The folder as the kernel lists it (all pages); `~` and `~/x` are accepted. A later call for a folder already read answers from the cache and refreshes it behind. */
  list(path: string): Promise<FolderListing>
  /** Reads the folder from the kernel now (never from the cache), keeps it, and tells the folder's watchers if it changed. */
  refresh(path: string): Promise<FolderListing>
  /** The last listing of `path` this model holds, for a window that wants something to draw at once. */
  cached(path: string): FolderListing | undefined
  /** A fresh observation must start after the call, even when a watcher already has a stat in flight. */
  stat(path: string, options?: { readonly fresh: boolean }): Promise<FileInfo>
  /** `length` bytes from `offset`, read in the kernel's 64 KiB requests with several in flight. */
  readRange(path: string, offset: number, length: number, signal?: AbortSignal): Promise<Uint8Array<ArrayBuffer>>
  /** The whole file, refused above `maxBytes` (an image or a PDF preview). */
  readAll(path: string, size: number, maxBytes: number, signal?: AbortSignal, progress?: (read: TransferProgress) => void): Promise<Uint8Array<ArrayBuffer>>
  /** Stats `path` (or takes the `known` info of a change the watcher reported), reads its first bytes and detects its format; keeps the answer in the data layer as `files.file` and returns it. A file that is gone loses its record and rejects with `FileMissing`. */
  open(path: string, detect: DetectFormat, known?: FileInfo): Promise<OpenedFile>
  /** The first bytes of a file, enough for `detectFormat`. */
  head(path: string): Promise<Uint8Array<ArrayBuffer>>
  /** Page `index` of a text file of `size` bytes, `pageBytes` each; a page starts at the first line that begins in it and ends at its last line's end. */
  textPage(path: string, size: number, index: number, pageBytes: number, signal?: AbortSignal): Promise<TextPage>
  /** Keeps the folder's listing in the data layer current (an agent added, removed or rewrote a file), calling `changed` when its entries change. Polls while the document is visible; returns the stop. */
  watchFolder(path: string, changed?: (listing: FolderListing) => void): () => void
  /** Calls `changed` with the new info when the kind or revision changes, including changes since the supplied observation, or `gone` when removed. */
  watchFile(path: string, changed: (info: FileInfo) => void, gone: () => void, observed?: FileInfo | null): () => void
  /** Uploads `file` into `folder` on this machine in the kernel's write requests (browser -> relay -> kernel). Resumes an unfinished upload of the same name. Rejects with the kernel's words. */
  upload(file: File, folder: string, options: { readonly conflict: FileConflict; readonly signal?: AbortSignal; readonly progress?: (sent: TransferProgress) => void; readonly discardPartialOnFailure?: boolean }): Promise<{ readonly path: string }>
  /** Downloads a file of this machine as a Blob (kernel -> relay -> browser). */
  download(path: string, size: number, options?: { readonly signal?: AbortSignal; readonly progress?: (read: TransferProgress) => void }): Promise<Blob>
  /** The transfers this machine receives, newest first; polled while one is running. */
  readonly transfers: Store<readonly FileTransfer[]>
  refreshTransfers(): Promise<void>
  cancelTransfer(jobId: string): Promise<void>
  /** Moves files and folders to the machine's own Trash (never a permanent delete). The folders they were in are read again. Rejects with the kernel's words when none could be moved. */
  trash(paths: readonly string[]): Promise<TrashResult>
  /** Puts trashed items back at their original paths; one whose path is taken stays in the Trash and is reported as failed. Rejects with the kernel's words when none came back. */
  restore(items: readonly TrashedFile[]): Promise<RestoreResult>
  /** Starts a copy or move of `source` (on `sourceKernel`, a kernel reference) into `folder` on this machine. */
  startTransfer(request: { readonly sourceKernel: KernelId; readonly sourcePath: string; readonly folder: string; readonly name?: string; readonly conflict: FileConflict; readonly move: boolean }): Promise<FileTransfer>
  /** Plain folders kept in sync with paired machines on this machine. */
  readonly folderSyncs: Store<readonly FolderSync[]>
  refreshFolderSyncs(): Promise<void>
  createFolderSync(input: CreateFolderSyncInput): Promise<FolderSync>
  setFolderSyncPaused(syncId: string, paused: boolean): Promise<FolderSync>
  removeFolderSync(syncId: string): Promise<string>
}

/** Every machine's files plus what is shared between Files windows: the clipboard and the transfers started here. */
export interface FilesRegistryApi {
  forKernel(kernelId: KernelId): KernelFiles
  readonly clipboard: Store<FilesClipboard | null>
  copy(items: readonly ClipboardItem[]): void
  cut(items: readonly ClipboardItem[]): void
  clearClipboard(): void
  /** Whether `folder` on `kernelId` already holds an entry of this name (the cached listing is used when fresh), so the window can ask Replace / Keep both / Skip. */
  clashes(kernelId: KernelId, folder: string, items: readonly ClipboardItem[]): Promise<readonly PasteClash[]>
  /** Pastes the snapshot checked by the caller. A cut consumes the shared clipboard only when that snapshot is still current. */
  paste(kernelId: KernelId, folder: string, clipboard: FilesClipboard, options: { readonly conflict: FileConflict; readonly perItem?: ReadonlyMap<string, FileConflict> }): Promise<readonly FileTransfer[]>
  close(): void
}

/** Format of a file from its name and first bytes. */
export type DetectFormat = (name: string, head: Uint8Array) => FileFormat
