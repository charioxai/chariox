// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Lazy-registered Files resources (kept out of the cold Room bundle until Files loads).
import type { FileEntry, FileFormat, FileInfo, FileTransfer, FileTransferState, FolderListing, FolderSync, FolderSyncPeer, FolderSyncState, OpenedFile } from "../files/api.js"
import { parseFolderSyncs } from "../files/requests.js"
import { mergeValue } from "./merge.js"
import { defineResource, noParams, pathParams } from "./resource.js"
import { isRecord } from "./sanitize.js"

const fileKinds: readonly string[] = ["file", "directory", "symlink", "other"]
const transferStates: readonly string[] = ["scanning", "copying", "finishing", "done", "failed", "canceled"]
const folderSyncStates: readonly string[] = ["synced", "syncing", "offline", "conflict", "paused"]
const finiteNumber = (value: unknown): value is number => typeof value === "number" && Number.isFinite(value)
const nullableText = (value: unknown): string | null | undefined => value === null ? null : typeof value === "string" ? value : undefined

function fileInfo(value: unknown): FileInfo | null {
  if (!isRecord(value) || typeof value.path !== "string" || !fileKinds.includes(String(value.kind)) || !finiteNumber(value.size)) return null
  if (!(value.modifiedMs === null || finiteNumber(value.modifiedMs)) || !(value.revision === null || typeof value.revision === "string") || !(value.mode === null || finiteNumber(value.mode))) return null
  return { path: value.path, kind: value.kind as FileInfo["kind"], size: value.size, modifiedMs: value.modifiedMs, revision: value.revision, mode: value.mode }
}

function fileFormat(value: unknown): FileFormat | null {
  if (!isRecord(value)) return null
  switch (value.kind) {
    case "text": return value.language === null || typeof value.language === "string" ? { kind: "text", language: value.language } : null
    case "markdown": case "pdf": return { kind: value.kind }
    case "image": return typeof value.mime === "string" ? { kind: "image", mime: value.mime } : null
    case "binary": return typeof value.type === "string" ? { kind: "binary", type: value.type } : null
    default: return null
  }
}

function fileEntry(value: unknown): FileEntry | null {
  if (!isRecord(value) || typeof value.name !== "string" || typeof value.path !== "string" || !fileKinds.includes(String(value.kind))) return null
  if (!finiteNumber(value.size) || typeof value.revision !== "string" || !finiteNumber(value.mode) || !(value.modifiedMs === null || finiteNumber(value.modifiedMs))) return null
  return { name: value.name, path: value.path, kind: value.kind as FileEntry["kind"], size: value.size, modifiedMs: value.modifiedMs, revision: value.revision, mode: value.mode }
}

/** A folder of a machine as the kernel listed it: names, kinds, sizes and times. Never file contents, which can hold secrets. */
export const filesFolderResource = defineResource<FolderListing, { readonly path: string }>({
  name: "files.folder", scope: "kernel", params: pathParams, cache: "persist", maxBytes: 1024 * 1024, limit: 80, schema: 1, revision: "kernel-feed", feed: "file_changes",
  owners: ["files", "room"],
  sanitize: value => {
    if (!isRecord(value) || typeof value.path !== "string" || !Array.isArray(value.entries)) return undefined
    const entries = value.entries.map(fileEntry)
    return entries.every(entry => entry !== null) ? { path: value.path, entries: entries as FileEntry[] } : undefined
  },
  merge: mergeValue,
})

/** A file of a machine as the viewer opens it: what the kernel says it is and its format. Never file contents, which can hold secrets. */
export const filesFileResource = defineResource<OpenedFile, { readonly path: string }>({
  name: "files.file", scope: "kernel", params: pathParams, cache: "persist", maxBytes: 4 * 1024, limit: 80, schema: 1, revision: "kernel-feed", feed: "file_changes",
  owners: ["files", "room"],
  sanitize: value => {
    const info = isRecord(value) ? fileInfo(value.info) : null, format = isRecord(value) ? fileFormat(value.format) : null
    return info && format ? { info, format } : undefined
  },
  merge: mergeValue,
})

/** Where a machine's home folder is, so a reload opens the Files window in the folder it will show. */
export const filesHomeResource = defineResource<{ readonly path: string }, undefined>({
  name: "files.home", scope: "kernel", params: noParams, cache: "persist", maxBytes: 4 * 1024, schema: 1, revision: "kernel-poll", feed: null,
  owners: ["files", "room"],
  sanitize: value => isRecord(value) && typeof value.path === "string" && value.path !== "" ? { path: value.path } : undefined,
  merge: mergeValue,
})

function transfer(value: unknown): FileTransfer | null {
  if (!isRecord(value) || typeof value.kernelId !== "string" || typeof value.jobId !== "string" || !transferStates.includes(String(value.state))) return null
  const numbers = [value.bytesDone, value.bytesTotal, value.filesDone, value.filesTotal, value.skipped, value.startedMs]
  const sourceKernel = nullableText(value.sourceKernel), current = nullableText(value.current), sha256 = nullableText(value.sha256), error = nullableText(value.error)
  if (!numbers.every(finiteNumber) || typeof value.sourcePath !== "string" || typeof value.destination !== "string" || typeof value.move !== "boolean") return null
  if (sourceKernel === undefined || current === undefined || sha256 === undefined || error === undefined || !(value.finishedMs === null || finiteNumber(value.finishedMs))) return null
  return {
    kernelId: value.kernelId as FileTransfer["kernelId"], jobId: value.jobId, state: value.state as FileTransferState, sourceKernel, sourcePath: value.sourcePath, destination: value.destination, move: value.move,
    bytesDone: value.bytesDone as number, bytesTotal: value.bytesTotal as number, filesDone: value.filesDone as number, filesTotal: value.filesTotal as number, skipped: value.skipped as number,
    current, sha256, error, startedMs: value.startedMs as number, finishedMs: value.finishedMs,
  }
}

function folderSyncPeer(value: unknown): FolderSyncPeer | null {
  if (!isRecord(value) || typeof value.machine !== "string" || typeof value.path !== "string" || !folderSyncStates.includes(String(value.state))) return null
  const lastSyncedMs = value.lastSyncedMs === null ? null : finiteNumber(value.lastSyncedMs) ? value.lastSyncedMs : undefined
  const error = nullableText(value.error)
  if (lastSyncedMs === undefined || error === undefined) return null
  return { machine: value.machine, path: value.path, state: value.state as FolderSyncState, lastSyncedMs, error }
}

function folderSyncRecord(value: unknown): FolderSync | null {
  if (!isRecord(value) || typeof value.syncId !== "string" || typeof value.name !== "string" || typeof value.path !== "string" || !folderSyncStates.includes(String(value.state))) return null
  if (typeof value.paused !== "boolean" || !finiteNumber(value.machineCount) || !finiteNumber(value.pendingFiles) || !Array.isArray(value.peers) || !Array.isArray(value.conflicts)) return null
  const lastSyncedMs = value.lastSyncedMs === null ? null : finiteNumber(value.lastSyncedMs) ? value.lastSyncedMs : undefined
  if (lastSyncedMs === undefined) return null
  const peers = value.peers.map(folderSyncPeer)
  if (peers.some(peer => peer === null)) return null
  if (!value.conflicts.every((entry): entry is string => typeof entry === "string")) return null
  return {
    syncId: value.syncId, name: value.name, path: value.path, state: value.state as FolderSyncState, paused: value.paused,
    machineCount: value.machineCount, peers: peers as FolderSyncPeer[], conflicts: [...value.conflicts], pendingFiles: value.pendingFiles, lastSyncedMs,
  }
}

/** Synced folders on a machine and their live state; updated through the kernel resource feed and remembered across reloads. */
export const filesFolderSyncsResource = defineResource<readonly FolderSync[], undefined>({
  name: "files.folder_syncs", scope: "kernel", params: noParams, cache: "persist", maxBytes: 256 * 1024, schema: 1, revision: "kernel-feed", feed: "folder_syncs",
  owners: ["files", "room"],
  sanitize: value => {
    try {
      if (Array.isArray(value)) {
        if (value.length > 200) return undefined
        const parsed = value.map(folderSyncRecord)
        return parsed.every(sync => sync !== null) ? parsed as FolderSync[] : undefined
      }
      if (isRecord(value) && Array.isArray(value.syncs)) {
        if (value.syncs.length > 200) return undefined
        return parseFolderSyncs({ FolderSyncs: value })
      }
      return undefined
    } catch { return undefined }
  },
  merge: mergeValue,
})

/** The copy and move jobs a machine reported, as last heard; the next read replaces them. */
export const filesTransfersResource = defineResource<readonly FileTransfer[], undefined>({
  name: "files.transfers", scope: "kernel", params: noParams, cache: "persist", maxBytes: 256 * 1024, schema: 1, revision: "kernel-poll", feed: null,
  owners: ["files", "room"],
  sanitize: value => {
    if (!Array.isArray(value) || value.length > 200) return undefined
    const jobs = value.map(transfer)
    return jobs.every(job => job !== null) ? jobs as FileTransfer[] : undefined
  },
  merge: mergeValue,
})
