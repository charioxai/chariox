import { createHash, randomUUID } from "node:crypto"
import { constants, createReadStream, type Stats } from "node:fs"
import { resolve } from "node:path"
import { link, lstat, open, rename, rm, stat, type FileHandle } from "node:fs/promises"
import { CommandFailure } from "./agent-command-table.js"
import { terminalCwd } from "./app-install-file.js"
import { failureOf } from "./kernel-command-failure.js"
import { transferWindowed, FILE_CHUNK_BYTES } from "./kernel-file-window.js"

// The same name the kernel gives an unfinished upload, so a download resumes the way an upload does.
const PARTIAL_SUFFIX = ".chariox-partial"

export const FILES_VERBS = [
  "stat",
  "ls",
  "get",
  "put",
  "sync-create",
  "sync-list",
  "sync-status",
  "sync-pause",
  "sync-resume",
  "sync-remove",
] as const
export type FilesVerb = typeof FILES_VERBS[number]
export type SendRequest = (body: Record<string, unknown>) => Promise<unknown>

type RemoteStat = { path: string; exists: boolean; kind: string | null; size: number | null; sha256: string | null; partial_size: number | null; partial_upload_id: string | null }
type Transfer = { path: string; size: number; sha256: string; bytes_sent_or_received: number; resumed_from: number; elapsed_ms: number }

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function ownRecord(value: unknown, key: string): Record<string, unknown> | undefined {
  if (!isPlainRecord(value) || !Object.hasOwn(value, key)) return undefined
  const child = value[key]
  return isPlainRecord(child) ? child : undefined
}

function expectEnvelope(response: unknown, key: string): Record<string, unknown> {
  const payload = ownRecord(response, key)
  if (!payload) throw new CommandFailure("kernel_error", `the kernel returned an unexpected ${key} response`)
  return payload
}

async function remoteStat(send: SendRequest, path: string, withSha256: boolean): Promise<RemoteStat> {
  const envelope = expectEnvelope(await send({ StatKernelFile: { path, with_sha256: withSha256 } }), "KernelFileStat")
  const statRecord = ownRecord(envelope, "stat")
  if (!statRecord || !Object.hasOwn(statRecord, "exists") || typeof statRecord.exists !== "boolean") {
    throw new CommandFailure("kernel_error", "the kernel returned an unexpected KernelFileStat payload")
  }
  return statRecord as unknown as RemoteStat
}

async function statLocal(path: string): Promise<Stats | null> {
  try { return await stat(path) } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return null
    throw error
  }
}

async function sha256Of(path: string): Promise<string> {
  const hash = createHash("sha256")
  for await (const chunk of createReadStream(path)) hash.update(chunk)
  return hash.digest("hex")
}

async function sha256WithPrefix(path: string, size: number, prefixBytes: number): Promise<{ sha256: string; prefixSha256: string }> {
  if (prefixBytes <= 0 || prefixBytes === size) {
    const sha256 = await sha256Of(path)
    return { sha256, prefixSha256: prefixBytes === size ? sha256 : "" }
  }
  const full = createHash("sha256")
  const prefix = createHash("sha256")
  let remaining = prefixBytes
  for await (const chunk of createReadStream(path)) {
    const bytes = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk)
    full.update(bytes)
    if (remaining > 0) {
      const take = Math.min(remaining, bytes.length)
      prefix.update(take === bytes.length ? bytes : bytes.subarray(0, take))
      remaining -= take
    }
  }
  return { sha256: full.digest("hex"), prefixSha256: prefix.digest("hex") }
}

async function partialMatchesPrefix(send: SendRequest, partialPath: string, expectedSize: number, expectedSha256: string): Promise<boolean> {
  try {
    const partial = await remoteStat(send, partialPath, true)
    return partial.exists
      && partial.kind === "file"
      && partial.size === expectedSize
      && typeof partial.sha256 === "string"
      && partial.sha256.toLowerCase() === expectedSha256
  } catch (error) {
    const code = failureOf(error).code
    if (code.startsWith("file_") && code !== "file_state_protected") return false
    throw error
  }
}

// A replaced file keeps its permissions (a 0600 credentials file stays private); a new file gets
// what the user's umask gives any new file. Without --overwrite nothing that appeared at `localPath`
// meanwhile is replaced: a hard link fails on anything there, a dangling symlink included.
async function publishedMode(localPath: string, overwrite: boolean): Promise<number> {
  const existing = overwrite ? await statLocal(localPath) : null
  return existing ? existing.mode & 0o777 : 0o666 & ~process.umask()
}

async function publish(partialPath: string, localPath: string, overwrite: boolean): Promise<void> {
  if (overwrite) {
    await rename(partialPath, localPath)
    return
  }
  try { await link(partialPath, localPath) } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "EEXIST") throw new CommandFailure("file_exists", `${localPath} appeared while the download ran; the verified download is kept as ${partialPath}. Pass --overwrite to publish it over ${localPath}`)
    throw error
  }
  await rm(partialPath)
}

// The staging name is predictable, so in a directory others can write to it may be a planted link or
// someone else's file. Resume only a private regular file of ours; anything else is replaced.
async function openStaging(partialPath: string, size: number, allowResume = true): Promise<{ handle: FileHandle; resumedFrom: number }> {
  const untrusted = (detail: string) => new CommandFailure("file_staging_untrusted", `${partialPath} ${detail}; remove it and run the same command again`)
  const mine = (info: Stats) => info.isFile() && info.uid === process.geteuid?.() && (info.mode & 0o077) === 0
  const existing = await lstat(partialPath).catch(error => {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return null
    throw error
  })
  if (allowResume && existing && mine(existing) && existing.size <= size) {
    const handle = await open(partialPath, constants.O_RDWR | constants.O_APPEND | constants.O_NOFOLLOW)
    const opened = await handle.stat()
    if (mine(opened) && opened.ino === existing.ino && opened.dev === existing.dev) return { handle, resumedFrom: opened.size }
    await handle.close()
    throw untrusted("changed while it was being opened")
  }
  if (existing) await rm(partialPath).catch(() => { throw untrusted("is not a private file of yours and could not be removed") })
  const handle = await open(partialPath, constants.O_RDWR | constants.O_CREAT | constants.O_EXCL | constants.O_NOFOLLOW, 0o600).catch(() => { throw untrusted("appeared while the download started") })
  return { handle, resumedFrom: 0 }
}

async function hashOf(handle: FileHandle): Promise<string> {
  const hash = createHash("sha256")
  for await (const chunk of createReadStream("", { fd: handle.fd, start: 0, autoClose: false })) hash.update(chunk)
  return hash.digest("hex")
}

async function getFile(send: SendRequest, remotePath: string, localPath: string, overwrite: boolean): Promise<Transfer> {
  const started = Date.now()
  if (!overwrite && await statLocal(localPath)) throw new CommandFailure("file_exists", `${localPath} already exists; pass --overwrite to replace it`)
  const source = await remoteStat(send, remotePath, true)
  if (!source.exists) throw new CommandFailure("file_not_found", `${remotePath} does not exist on that kernel`)
  if (source.kind !== "file" || source.size === null || source.sha256 === null) throw new CommandFailure("file_not_a_file", `${remotePath} is not a regular file; use files ls for a directory`)
  const { size, sha256 } = source
  const partialPath = localPath + PARTIAL_SUFFIX
  const downloadAttempt = async (allowResume: boolean): Promise<Transfer> => {
    // Private while the bytes arrive; the published file gets its permissions below.
    const { handle: partial, resumedFrom } = await openStaging(partialPath, size, allowResume)
    let mismatchAfterResume = false
    try {
      // A small request is answered ahead of the chunks, so its round trip is the link's alone.
      const probed = Date.now()
      if (resumedFrom < size) await remoteStat(send, remotePath, false)
      await transferWindowed({
        size,
        from: resumedFrom,
        roundTripMs: Date.now() - probed,
        now: Date.now,
        request: async (offset, length) => {
          const chunk = expectEnvelope(await send({ ReadKernelFile: { path: remotePath, offset, length } }), "KernelFileChunk")
          if (!Object.hasOwn(chunk, "data_base64") || typeof chunk.data_base64 !== "string") {
            throw new CommandFailure("kernel_error", "the kernel returned an unexpected KernelFileChunk payload")
          }
          const bytes = Buffer.from(chunk.data_base64, "base64")
          if (bytes.length === 0) throw new CommandFailure("file_io_failed", `${remotePath} ended at ${offset} of ${size} bytes; run the same command again to continue`)
          return bytes
        },
        accept: bytes => partial.writeFile(bytes),
      })
      if (await hashOf(partial) !== sha256) {
        await rm(partialPath)
        if (resumedFrom > 0) mismatchAfterResume = true
        else throw new CommandFailure("file_hash_mismatch", `The download did not match the sha256 of ${remotePath}, so nothing was kept; run the same command again to download it afresh`)
      }
      if (!mismatchAfterResume) {
        // Permissions are set on the file we hold, and what is published must still be that file.
        await partial.chmod(await publishedMode(localPath, overwrite))
        const published = await lstat(partialPath)
        const held = await partial.stat()
        if (published.ino !== held.ino || published.dev !== held.dev) throw new CommandFailure("file_staging_untrusted", `${partialPath} was replaced during the download; remove it and run the same command again`)
      }
    } finally { await partial.close() }
    if (mismatchAfterResume) return downloadAttempt(false)
    await publish(partialPath, localPath, overwrite)
    return { path: localPath, size, sha256, bytes_sent_or_received: size - resumedFrom, resumed_from: resumedFrom, elapsed_ms: Date.now() - started }
  }
  return downloadAttempt(true)
}

async function putFile(send: SendRequest, localPath: string, remotePath: string, overwrite: boolean): Promise<Transfer> {
  const started = Date.now()
  const local = await statLocal(localPath)
  if (!local) throw new CommandFailure("file_not_found", `${localPath} does not exist on this computer`)
  if (!local.isFile()) throw new CommandFailure("file_not_a_file", `${localPath} is not a regular file`)
  const { size } = local
  // A small request is answered ahead of the chunks, so its round trip is the link's alone.
  const probed = Date.now()
  const target = await remoteStat(send, remotePath, false)
  const roundTripMs = Date.now() - probed
  const candidatePartial = (!target.exists || overwrite) && target.partial_size !== null && target.partial_size > 0 && target.partial_size <= size ? target.partial_size : 0
  const { sha256, prefixSha256 } = await sha256WithPrefix(localPath, size, candidatePartial)
  let resumedFrom = 0
  if (candidatePartial > 0 && await partialMatchesPrefix(send, (target.path || remotePath) + PARTIAL_SUFFIX, candidatePartial, prefixSha256)) {
    if (typeof target.partial_upload_id !== "string") throw new CommandFailure("file_upload_changed", `${remotePath} has no resumable upload identity; choose another destination and upload again`)
    resumedFrom = candidatePartial
  }
  const uploadAttempt = async (from: number, uploadId: string): Promise<Transfer> => {
    const source = await open(localPath, "r")
    let written!: { path: string; complete: boolean }
    const sendChunk = async (offset: number, bytes: Buffer) => {
      const reply = expectEnvelope(
        await send({ WriteKernelFile: { path: remotePath, upload_id: uploadId, offset, data_base64: bytes.toString("base64"), total_size: size, sha256, overwrite } }),
        "KernelFileWritten",
      )
      if (!Object.hasOwn(reply, "complete") || typeof reply.complete !== "boolean" || !Object.hasOwn(reply, "path") || typeof reply.path !== "string") {
        throw new CommandFailure("kernel_error", "the kernel returned an unexpected KernelFileWritten payload")
      }
      return reply as { path: string; complete: boolean }
    }
    // Chunks leave in file order even though the reads of them overlap: the next one may start
    // sending once this one has, without waiting for its answer.
    let previous: Promise<void> = Promise.resolve()
    const inOrder = <T>(chunk: (sent: () => void) => Promise<T>): Promise<T> => {
      const turn = previous
      let sent!: () => void
      previous = new Promise<void>(resolve => { sent = resolve })
      return turn.then(() => chunk(sent)).finally(sent)
    }
    try {
      if (from < size) {
        // The target puts chunks that arrive early behind the ones before them, so only the last answer can be the complete one.
        await transferWindowed({
          size,
          from,
          roundTripMs,
          now: Date.now,
          request: (offset, length) => inOrder(async sent => {
            const bytes = Buffer.alloc(length)
            const { bytesRead } = await source.read(bytes, 0, length, offset)
            if (bytesRead < length) throw new CommandFailure("file_io_failed", `${localPath} changed while it was being sent; run the same command again`)
            const reply = sendChunk(offset, bytes)
            sent()
            return Object.assign(await reply, { length })
          }),
          accept: async answer => { written = answer },
        })
      } else {
        // Everything is there already (or the file is empty): an empty last chunk asks the target to finish.
        written = await sendChunk(size, Buffer.alloc(0))
      }
    } finally { await source.close() }
    if (!written.complete) throw new CommandFailure("file_io_failed", `${remotePath} was not completed by the last chunk; run the same command again to continue`)
    return { path: written.path, size, sha256, bytes_sent_or_received: size - from, resumed_from: from, elapsed_ms: Date.now() - started }
  }
  const uploadId = resumedFrom > 0 ? target.partial_upload_id! : randomUUID()
  try {
    return await uploadAttempt(resumedFrom, uploadId)
  } catch (error) {
    // If a resumed partial changed before write and failed whole-file verification, the kernel has
    // already discarded it; retry once from offset 0 with a fresh attempt identity.
    if (resumedFrom > 0 && failureOf(error).code === "file_hash_mismatch") return uploadAttempt(0, randomUUID())
    throw error
  }
}

function parsePeerTargets(rawPeers: readonly string[]): { machine: string; path: string }[] {
  const targets: { machine: string; path: string }[] = []
  for (const raw of rawPeers) {
    const idx = raw.indexOf(":")
    const machine = idx > 0 ? raw.slice(0, idx).trim() : ""
    const path = idx > 0 ? raw.slice(idx + 1).trim() : ""
    if (!machine || !path) {
      throw new CommandFailure("usage", `--peer expects MACHINE:PATH (got ${raw})`)
    }
    targets.push({ machine, path })
  }
  if (targets.length === 0) {
    throw new CommandFailure("usage", "files sync-create requires at least one --peer MACHINE:PATH")
  }
  return targets
}

function requireNonBlankArg(value: string | undefined, label: string): string {
  if (!value || !value.trim()) throw new CommandFailure("usage", `${label} must not be empty`)
  return value
}

export async function runFilesVerb(
  verb: FilesVerb,
  [first, second]: readonly string[],
  flags: { sha256: boolean; overwrite: boolean; name?: string; peers?: readonly string[] },
  send: SendRequest,
): Promise<unknown> {
  switch (verb) {
    case "stat": return remoteStat(send, requireNonBlankArg(first, "path"), flags.sha256)
    case "ls": return expectEnvelope(await send({ ListKernelDirectory: { path: requireNonBlankArg(first, "path") } }), "KernelDirectoryListed")
    // The launcher runs from the repository; a relative local path means the agent's directory.
    case "get": return getFile(send, requireNonBlankArg(first, "remote path"), resolve(terminalCwd(), requireNonBlankArg(second, "local path")), flags.overwrite)
    case "put": return putFile(send, resolve(terminalCwd(), requireNonBlankArg(first, "local path")), requireNonBlankArg(second, "remote path"), flags.overwrite)
    case "sync-create": {
      const path = requireNonBlankArg(first, "path")
      if (flags.name !== undefined && !flags.name.trim()) throw new CommandFailure("usage", "--name must not be empty")
      const machines = parsePeerTargets(flags.peers ?? [])
      return expectEnvelope(await send({
        CreateFolderSync: {
          ...(flags.name ? { name: flags.name } : {}),
          path,
          machines,
        },
      }), "FolderSync")
    }
    case "sync-list":
      return expectEnvelope(await send({ ListFolderSyncs: {} }), "FolderSyncs")
    case "sync-status":
      return expectEnvelope(await send({ GetFolderSyncStatus: { sync_id: requireNonBlankArg(first, "sync id") } }), "FolderSync")
    case "sync-pause":
      return expectEnvelope(await send({ SetFolderSyncPaused: { sync_id: requireNonBlankArg(first, "sync id"), paused: true } }), "FolderSync")
    case "sync-resume":
      return expectEnvelope(await send({ SetFolderSyncPaused: { sync_id: requireNonBlankArg(first, "sync id"), paused: false } }), "FolderSync")
    case "sync-remove":
      return expectEnvelope(await send({ RemoveFolderSync: { sync_id: requireNonBlankArg(first, "sync id") } }), "FolderSyncRemoved")
  }
}
