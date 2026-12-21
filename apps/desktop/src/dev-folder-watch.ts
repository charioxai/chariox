// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Client-side developer folder watcher, deterministic dev-pack bundler (matching OSS `dev_bundle.rs`),
// and signed `.cxapp` release package reader for hosted/remote kernels (Stage 1 Plan Section 4.4).
// Pure local filesystem + SHA-256 packaging: zero sockets, zero proxying (`no-runtime-proxy` clean).
import { spawn } from "node:child_process"
import { createHash } from "node:crypto"
import { constants as fsConstants, watch, type FSWatcher } from "node:fs"
import { access, lstat, open, readdir, realpath, stat } from "node:fs/promises"
import { resolve } from "node:path"
import { fileURLToPath } from "node:url"

export const MAX_DEV_PACK_BYTES = 16 * 1024 * 1024
export const MAX_DEV_PACK_FILES = 1024
const READ_CHUNK_BYTES = 64 * 1024
const TAR_BLOCK = 512
export const PACKAGE_CONTROL_ORDER = ["manifest.json", "integrity.json", "signatures/publisher.sig"] as const

export interface DevPackFile {
  readonly path: string
  readonly digest: string
  readonly size: number
  readonly bodyBase64: string
}

export interface DevPackBundle {
  readonly appId: string
  readonly directory: string
  readonly digest: string
  readonly totalBytes: number
  readonly files: readonly DevPackFile[]
  /** True only for already-signed `.cxapp` release packages (non-empty `integrity.json` & `signatures/publisher.sig`). */
  readonly signed?: boolean
  /** Canonical uncompressed USTAR tar archive bytes encoded in base64 (matching OSS `packages/app-package/src/dev_bundle.rs`). */
  readonly packageBase64: string
}

export interface ParsedUstarEntry {
  readonly path: string
  readonly bytes: Buffer
}

const ignoredDirectoryNames = new Set(["target", "node_modules", ".git", "dist", ".turbo", ".cache"])

function coded(code: string, message: string): Error & { code: string } {
  return Object.assign(new Error(message), { code })
}

/** Canonical JSON with recursively sorted object keys matching OSS `chariox_app_package::json::canonical`. */
export function canonicalJson(value: unknown): string {
  if (value === null || typeof value !== "object") return JSON.stringify(value)
  if (Array.isArray(value)) return `[${value.map(item => canonicalJson(item)).join(",")}]`
  const record = value as Record<string, unknown>
  const keys = Object.keys(record).sort()
  return `{${keys.filter(key => record[key] !== undefined).map(key => `${JSON.stringify(key)}:${canonicalJson(record[key])}`).join(",")}}`
}

function writeAscii(target: Uint8Array, offset: number, value: string, maxLen: number): void {
  const bytes = Buffer.from(value, "utf8")
  if (bytes.length > maxLen) throw coded("invalid_dev_folder", `Archive path exceeds USTAR field limit: ${value}`)
  bytes.copy(target, offset)
}

function writeOctal(target: Uint8Array, offset: number, length: number, value: number): void {
  const octal = value.toString(8).padStart(length - 1, "0")
  if (octal.length > length - 1) throw coded("invalid_dev_folder", `Value exceeds USTAR octal field: ${value}`)
  Buffer.from(`${octal}\0`, "ascii").copy(target, offset)
}

/** Strict UTF-8 lexical code-point comparator matching Rust `BTreeMap<String, _>` / `str::cmp` (never `localeCompare`). */
export function compareUtf8Paths(a: string, b: string): number {
  return a < b ? -1 : a > b ? 1 : 0
}

function buildCanonicalUstarHeader(path: string, size: number): Buffer {
  const header = Buffer.alloc(TAR_BLOCK, 0)
  const pathBytes = Buffer.from(path, "utf8")
  if (pathBytes.length <= 100) {
    pathBytes.copy(header, 0)
  } else {
    const slash = path.lastIndexOf("/", 155)
    if (slash <= 0 || path.length - slash - 1 > 100) {
      throw coded("invalid_dev_folder", `Path cannot be represented in USTAR: ${path}`)
    }
    writeAscii(header, 0, path.slice(slash + 1), 100)
    writeAscii(header, 345, path.slice(0, slash), 155)
  }
  writeOctal(header, 100, 8, 0o644)
  writeOctal(header, 108, 8, 0)
  writeOctal(header, 116, 8, 0)
  writeOctal(header, 124, 12, size)
  writeOctal(header, 136, 12, 0)
  header.fill(0x20, 148, 156)
  header[156] = 0x30 // '0' regular file
  Buffer.from("ustar\0", "ascii").copy(header, 257)
  Buffer.from("00", "ascii").copy(header, 263)
  let checksum = 0
  for (let i = 0; i < TAR_BLOCK; i++) checksum += header[i]!
  // Match Rust `tar 0.4.46` (`Header::set_cksum`): 7 zero-padded octal digits + NUL.
  writeOctal(header, 148, 8, checksum)
  return header
}

/** Encodes sorted entries as a canonical uncompressed USTAR archive matching OSS `chariox-app-package`. */
export function encodeCanonicalUstar(entries: readonly { readonly path: string; readonly bytes: Buffer }[]): Buffer {
  const ordered = [...entries].sort((a, b) => {
    const ai = PACKAGE_CONTROL_ORDER.indexOf(a.path as (typeof PACKAGE_CONTROL_ORDER)[number])
    const bi = PACKAGE_CONTROL_ORDER.indexOf(b.path as (typeof PACKAGE_CONTROL_ORDER)[number])
    if (ai !== -1 || bi !== -1) return (ai === -1 ? 99 : ai) - (bi === -1 ? 99 : bi)
    return compareUtf8Paths(a.path, b.path)
  })
  const parts: Buffer[] = []
  for (const entry of ordered) {
    parts.push(buildCanonicalUstarHeader(entry.path, entry.bytes.length))
    parts.push(entry.bytes)
    const pad = (TAR_BLOCK - (entry.bytes.length % TAR_BLOCK)) % TAR_BLOCK
    if (pad > 0) parts.push(Buffer.alloc(pad, 0))
  }
  parts.push(Buffer.alloc(TAR_BLOCK * 2, 0))
  return Buffer.concat(parts)
}

function readCString(buf: Buffer, start: number, length: number): string {
  const slice = buf.subarray(start, start + length)
  const nul = slice.indexOf(0)
  return (nul === -1 ? slice : slice.subarray(0, nul)).toString("utf8")
}

/** Parses entries from an uncompressed USTAR archive (validating block alignment and bounds). */
export function parseCanonicalUstar(archive: Buffer): readonly ParsedUstarEntry[] {
  if (archive.length < TAR_BLOCK * 2 || archive.length % TAR_BLOCK !== 0) {
    throw coded("invalid_package", "Package is not a valid 512-byte aligned USTAR archive")
  }
  const entries: ParsedUstarEntry[] = []
  let offset = 0
  while (offset + TAR_BLOCK <= archive.length) {
    const header = archive.subarray(offset, offset + TAR_BLOCK)
    if (header.every(byte => byte === 0)) break
    const magic = header.subarray(257, 263).toString("ascii")
    if (magic !== "ustar\0" && magic !== "ustar ") {
      throw coded("invalid_package", "Package header is missing USTAR magic")
    }
    const name = readCString(header, 0, 100)
    const prefix = readCString(header, 345, 155)
    const fullPath = prefix ? `${prefix}/${name}` : name
    const sizeText = readCString(header, 124, 12).trim()
    const size = Number.parseInt(sizeText, 8)
    if (!Number.isSafeInteger(size) || size < 0) {
      throw coded("invalid_package", `Invalid USTAR size for ${fullPath}`)
    }
    offset += TAR_BLOCK
    if (offset + size > archive.length) {
      throw coded("invalid_package", `Truncated USTAR entry: ${fullPath}`)
    }
    const data = Buffer.from(archive.subarray(offset, offset + size))
    entries.push({ path: fullPath, bytes: data })
    const padded = Math.ceil(size / TAR_BLOCK) * TAR_BLOCK
    offset += padded
  }
  return entries
}

/** Returns true for generated/dependency/dotfile paths that must never trigger dev pushes (docs/APPS_DEV_PUSH.md). */
export function isIgnoredDevPath(relativePath: string): boolean {
  const normalized = relativePath.replace(/\\/g, "/").replace(/^\/+/, "")
  if (!normalized) return true
  const segments = normalized.split("/")
  for (const segment of segments) {
    if (!segment || segment.startsWith(".") || ignoredDirectoryNames.has(segment)) return true
  }
  const leaf = segments.at(-1)!
  if (leaf.endsWith("~") || leaf.endsWith(".swp") || leaf.endsWith(".tmp")) return true
  return false
}

function sha256Hex(bytes: Buffer | string): string {
  return `sha256:${createHash("sha256").update(bytes).digest("hex")}`
}

/**
 * Anchored single-file bounded reader for `.cxapp` release packages: opens strictly with
 * `O_RDONLY | O_NOFOLLOW | O_NONBLOCK`, validates via fd-bound `fstat()` that the opened descriptor
 * is a regular file, and reads strictly up to `maxBytes`.
 */
async function readFileAnchoredBounded(
  filePath: string,
  maxBytes: number,
  errorCode: string,
  errorMessage: string,
  label: string,
): Promise<Buffer> {
  if (maxBytes < 0) throw coded(errorCode, errorMessage)
  const openFlags = fsConstants.O_RDONLY | (fsConstants.O_NOFOLLOW ?? 0) | (fsConstants.O_NONBLOCK ?? 0)
  let handle: Awaited<ReturnType<typeof open>>
  try {
    handle = await open(filePath, openFlags)
  } catch (error) {
    const code = (error as NodeJS.ErrnoException)?.code
    if (code === "ELOOP") {
      throw coded(errorCode, `Symlink rejected during anchored read: ${label}`)
    }
    throw error
  }
  try {
    const fdStat = await handle.stat()
    if (!fdStat.isFile()) {
      throw coded(errorCode, `Expected regular file for ${label}`)
    }
    const chunks: Buffer[] = []
    let total = 0
    for (;;) {
      const remaining = maxBytes - total + 1
      const toRead = Math.min(READ_CHUNK_BYTES, remaining)
      const buf = Buffer.allocUnsafe(toRead)
      const { bytesRead } = await handle.read(buf, 0, toRead, null)
      if (bytesRead === 0) break
      total += bytesRead
      if (total > maxBytes) throw coded(errorCode, errorMessage)
      chunks.push(buf.subarray(0, bytesRead))
    }
    return chunks.length === 1 ? chunks[0]! : Buffer.concat(chunks, total)
  } finally {
    await handle.close()
  }
}

export interface PackDevFolderOptions {
  /** Test seam fired immediately after each verified directory descriptor is opened via `openat(O_DIRECTORY | O_NOFOLLOW)`. */
  readonly onDirectoryOpened?: (relativeDir: string) => void | Promise<void>
}

interface AnchoredPackResult {
  readonly appJsonBytes: Buffer
  readonly files: readonly { readonly path: string; readonly bytes: Buffer }[]
}

const nativeOpenAtHelperPath = fileURLToPath(new URL("./chariox-openat-pack", import.meta.url))
const RESERVED_CONTROL_FILES = new Set<string>(PACKAGE_CONTROL_ORDER)

function parseNativeOpenAtOutput(buf: Buffer): AnchoredPackResult {
  if (buf.length < 5) {
    throw coded("invalid_dev_folder", "Native openat-pack helper returned truncated output")
  }
  const tag = buf[0]!
  let offset = 1
  const readU32 = () => {
    if (offset + 4 > buf.length) throw coded("invalid_dev_folder", "Native openat-pack helper returned truncated header")
    const val = buf.readUInt32BE(offset)
    offset += 4
    return val
  }
  const readBytes = (len: number) => {
    if (offset + len > buf.length) throw coded("invalid_dev_folder", "Native openat-pack helper returned truncated payload")
    const slice = Buffer.from(buf.subarray(offset, offset + len))
    offset += len
    return slice
  }
  if (tag === 0x01) {
    const code = readBytes(readU32()).toString("utf8")
    const message = readBytes(readU32()).toString("utf8")
    throw coded(code || "invalid_dev_folder", message || "Anchored dev pack failed")
  }
  if (tag !== 0x00) {
    throw coded("invalid_dev_folder", `Native openat-pack helper returned unknown tag ${tag}`)
  }
  const appJsonBytes = readBytes(readU32())
  const fileCount = readU32()
  const files: { readonly path: string; readonly bytes: Buffer }[] = []
  for (let i = 0; i < fileCount; i++) {
    const path = readBytes(readU32()).toString("utf8")
    const bytes = readBytes(readU32())
    files.push({ path, bytes })
  }
  return { appJsonBytes, files }
}

async function readDevFolderViaNativeBinary(
  rootReal: string,
  options?: PackDevFolderOptions,
): Promise<AnchoredPackResult> {
  const hook = options?.onDirectoryOpened
  return await new Promise<AnchoredPackResult>((resolvePack, rejectPack) => {
    const child = spawn(
      nativeOpenAtHelperPath,
      [rootReal, String(MAX_DEV_PACK_BYTES), String(MAX_DEV_PACK_FILES), hook ? "1" : "0"],
      { stdio: ["pipe", "pipe", "pipe"] },
    )
    const stdoutChunks: Buffer[] = []
    let stderrBuf = ""
    let hookChain: Promise<void> = Promise.resolve()
    let settled = false

    const finishErr = (error: Error) => {
      if (settled) return
      settled = true
      try { child.kill() } catch { /* ignore */ }
      rejectPack(error)
    }

    child.stdout.on("data", chunk => { stdoutChunks.push(Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk)) })
    child.stderr.on("data", chunk => {
      stderrBuf += String(chunk)
      if (!hook) return
      let newlineIdx = stderrBuf.indexOf("\n")
      while (newlineIdx !== -1) {
        const line = stderrBuf.slice(0, newlineIdx)
        stderrBuf = stderrBuf.slice(newlineIdx + 1)
        if (line.startsWith("DIR_OPENED:")) {
          const relDir = line.slice("DIR_OPENED:".length)
          hookChain = hookChain
            .then(() => hook(relDir))
            .then(() => {
              if (!child.stdin.destroyed) child.stdin.write("\n")
            })
            .catch(err => finishErr(err instanceof Error ? err : new Error(String(err))))
        }
        newlineIdx = stderrBuf.indexOf("\n")
      }
    })
    child.once("error", error => finishErr(coded("source_unavailable", `Native openat-pack helper failed: ${error.message}`)))
    child.once("close", code => {
      if (settled) return
      settled = true
      const raw = Buffer.concat(stdoutChunks)
      if (raw.length === 0) {
        rejectPack(coded("invalid_dev_folder", `Native openat-pack helper exited (${code ?? "signal"}): ${stderrBuf.trim() || "no output"}`))
        return
      }
      try {
        resolvePack(parseNativeOpenAtOutput(raw))
      } catch (error) {
        rejectPack(error instanceof Error ? error : new Error(String(error)))
      }
    })
  })
}

async function readDevFolderLinuxProcFd(
  rootReal: string,
  options?: PackDevFolderOptions,
): Promise<AnchoredPackResult> {
  const dirFlags = fsConstants.O_RDONLY | (fsConstants.O_DIRECTORY ?? 0)
  const dirNoFollowFlags = dirFlags | (fsConstants.O_NOFOLLOW ?? 0)
  const fileFlags = fsConstants.O_RDONLY | (fsConstants.O_NOFOLLOW ?? 0) | (fsConstants.O_NONBLOCK ?? 0)

  const readViaDirFd = async (dirFd: number, name: string, limit: number, label: string, missingCode = "invalid_dev_folder"): Promise<Buffer> => {
    let handle: Awaited<ReturnType<typeof open>>
    try {
      handle = await open(`/proc/self/fd/${dirFd}/${name}`, fileFlags)
    } catch (error) {
      const code = (error as NodeJS.ErrnoException)?.code
      if (code === "ELOOP") throw coded("invalid_dev_folder", `Symlink rejected inside App folder: ${label}`)
      if (code === "ENOENT" && missingCode === "source_unavailable") {
        throw coded("source_unavailable", `App folder must contain ${label}`)
      }
      throw coded("invalid_dev_folder", `Cannot open ${label}`)
    }
    try {
      const st = await handle.stat()
      if (!st.isFile()) throw coded("invalid_dev_folder", `Expected regular file for ${label}`)
      const chunks: Buffer[] = []
      let total = 0
      for (;;) {
        const rem = limit - total + 1
        const toRead = Math.min(READ_CHUNK_BYTES, rem)
        const buf = Buffer.allocUnsafe(toRead)
        const { bytesRead } = await handle.read(buf, 0, toRead, null)
        if (bytesRead === 0) break
        total += bytesRead
        if (total > limit) throw coded("invalid_dev_folder", `Dev bundle exceeds ${MAX_DEV_PACK_BYTES} byte limit`)
        chunks.push(buf.subarray(0, bytesRead))
      }
      return chunks.length === 1 ? chunks[0]! : Buffer.concat(chunks, total)
    } finally {
      await handle.close()
    }
  }

  let rootHandle: Awaited<ReturnType<typeof open>>
  try {
    rootHandle = await open(rootReal, dirFlags)
  } catch {
    throw coded("source_unavailable", `App folder does not exist: ${rootReal}`)
  }
  try {
    const appJsonBytes = await readViaDirFd(rootHandle.fd, "app.json", MAX_DEV_PACK_BYTES, "app.json", "source_unavailable")
    let bundleHandle: Awaited<ReturnType<typeof open>>
    try {
      bundleHandle = await open(`/proc/self/fd/${rootHandle.fd}/bundle`, dirNoFollowFlags)
    } catch (error) {
      const code = (error as NodeJS.ErrnoException)?.code
      if (code === "ELOOP" || code === "ENOTDIR") {
        throw coded("invalid_dev_folder", "Symlinked or non-directory bundle/ rejected")
      }
      throw coded("source_unavailable", "App folder must contain a ready-to-package bundle/ directory")
    }
    const files: { readonly path: string; readonly bytes: Buffer }[] = []
    let totalBytes = 0
    const visited = new Set<string>()
    const walk = async (curHandle: Awaited<ReturnType<typeof open>>, prefix: string): Promise<void> => {
      const st = await curHandle.stat()
      const key = `${st.dev}:${st.ino}`
      if (visited.has(key)) return
      visited.add(key)
      await options?.onDirectoryOpened?.(prefix ? `bundle/${prefix}` : "bundle")
      const entries = (await readdir(`/proc/self/fd/${curHandle.fd}`)).sort(compareUtf8Paths)
      for (const name of entries) {
        const rel = prefix ? `${prefix}/${name}` : name
        if (isIgnoredDevPath(rel)) continue
        if (RESERVED_CONTROL_FILES.has(rel)) {
          throw coded("invalid_dev_folder", `bundle/ must not contain reserved package control file: ${rel}`)
        }
        const entryStat = await lstat(`/proc/self/fd/${curHandle.fd}/${name}`)
        if (entryStat.isSymbolicLink()) {
          throw coded("invalid_dev_folder", `Symlink rejected inside App folder: bundle/${rel}`)
        }
        if (entryStat.isDirectory()) {
          let childHandle: Awaited<ReturnType<typeof open>>
          try {
            childHandle = await open(`/proc/self/fd/${curHandle.fd}/${name}`, dirNoFollowFlags)
          } catch (error) {
            const code = (error as NodeJS.ErrnoException)?.code
            if (code === "ELOOP" || code === "ENOTDIR") {
              throw coded("invalid_dev_folder", `Symlinked or replaced ancestor directory rejected: bundle/${rel}`)
            }
            throw error
          }
          try {
            await walk(childHandle, rel)
          } finally {
            await childHandle.close()
          }
        } else if (entryStat.isFile()) {
          if (files.length >= MAX_DEV_PACK_FILES) {
            throw coded("invalid_dev_folder", `Dev bundle exceeds ${MAX_DEV_PACK_FILES} files`)
          }
          const bytes = await readViaDirFd(curHandle.fd, name, MAX_DEV_PACK_BYTES - totalBytes, `bundle/${rel}`)
          totalBytes += bytes.length
          files.push({ path: rel, bytes })
        }
      }
    }
    try {
      await walk(bundleHandle, "")
    } finally {
      await bundleHandle.close()
    }
    return { appJsonBytes, files }
  } finally {
    await rootHandle.close()
  }
}

async function readDevFolderDirFdAnchored(
  rootReal: string,
  options?: PackDevFolderOptions,
): Promise<AnchoredPackResult> {
  const hasNativeBinary = await access(nativeOpenAtHelperPath, fsConstants.X_OK).then(() => true, () => false)
  if (hasNativeBinary) {
    return await readDevFolderViaNativeBinary(rootReal, options)
  }
  if (process.platform === "linux") {
    return await readDevFolderLinuxProcFd(rootReal, options)
  }
  throw coded(
    "source_unavailable",
    `Chariox Desktop native openat-pack helper is missing at ${nativeOpenAtHelperPath}. Rebuild @chariox/desktop before packing folders.`,
  )
}

/**
 * Validates and deterministically packs a local App developer folder (`app.json` + `bundle/`)
 * into the exact canonical unsigned dev transport layout expected by OSS `packages/app-package/src/dev_bundle.rs`:
 *   1. `manifest.json` (canonical sorted-key JSON from `app.json`)
 *   2. `integrity.json` (empty)
 *   3. `signatures/publisher.sig` (empty)
 *   4..N. payload files with paths relative to `bundle/` (never `bundle/...` or `app.json`).
 *
 * All directory traversal and file reads are bound to verified directory file descriptors via `openat(2)`
 * (`O_DIRECTORY | O_NOFOLLOW` + `O_NOFOLLOW | O_NONBLOCK`), preventing concurrent ancestor swaps from
 * redirecting reads outside the selected folder.
 */
export async function packDevFolder(directory: string, options?: PackDevFolderOptions): Promise<DevPackBundle> {
  const resolvedDir = resolve(directory)
  let rootReal: string
  try {
    rootReal = await realpath(resolvedDir)
  } catch {
    throw coded("source_unavailable", `App folder does not exist: ${directory}`)
  }

  const anchored = await readDevFolderDirFdAnchored(rootReal, options)
  const appJsonRaw = anchored.appJsonBytes

  let parsedAppJson: Record<string, unknown>
  try {
    const parsed = JSON.parse(appJsonRaw.toString("utf8")) as unknown
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) throw new Error("not object")
    parsedAppJson = parsed as Record<string, unknown>
  } catch {
    throw coded("invalid_dev_folder", "app.json must be a valid JSON object")
  }
  const appId = typeof parsedAppJson.appId === "string" ? parsedAppJson.appId
    : typeof parsedAppJson.app_id === "string" ? parsedAppJson.app_id : ""
  if (!appId.trim()) {
    throw coded("invalid_dev_folder", "app.json must declare appId")
  }

  const canonicalManifestBytes = Buffer.from(canonicalJson(parsedAppJson), "utf8")
  let totalBytes = canonicalManifestBytes.length
  if (totalBytes > MAX_DEV_PACK_BYTES) {
    throw coded("invalid_dev_folder", `Dev bundle exceeds ${MAX_DEV_PACK_BYTES} byte limit`)
  }
  const payloadFiles: DevPackFile[] = anchored.files.map(file => {
    const { bytes } = file
    totalBytes += bytes.length
    if (totalBytes > MAX_DEV_PACK_BYTES) {
      throw coded("invalid_dev_folder", `Dev bundle exceeds ${MAX_DEV_PACK_BYTES} byte limit`)
    }
    return {
      path: file.path,
      digest: sha256Hex(bytes),
      size: bytes.length,
      bodyBase64: bytes.toString("base64"),
    }
  })
  payloadFiles.sort((a, b) => compareUtf8Paths(a.path, b.path))

  const archiveEntries: { readonly path: string; readonly bytes: Buffer }[] = [
    { path: "manifest.json", bytes: canonicalManifestBytes },
    { path: "integrity.json", bytes: Buffer.alloc(0) },
    { path: "signatures/publisher.sig", bytes: Buffer.alloc(0) },
    ...payloadFiles.map(file => ({ path: file.path, bytes: Buffer.from(file.bodyBase64, "base64") })),
  ]
  const archiveBytes = encodeCanonicalUstar(archiveEntries)
  return {
    appId: appId.trim(),
    directory: rootReal,
    digest: sha256Hex(archiveBytes),
    totalBytes,
    files: payloadFiles,
    signed: false,
    packageBase64: archiveBytes.toString("base64"),
  }
}

/**
 * Reads an already-signed `.cxapp` release package for `Register` (`source: "register"`).
 * Explicitly refuses unsigned folders or unsigned dev bundles with actionable signing guidance.
 */
export async function readSignedCxappPackage(packagePath: string): Promise<DevPackBundle> {
  const resolvedPath = resolve(packagePath)
  let pathStat: Awaited<ReturnType<typeof lstat>>
  try {
    pathStat = await lstat(resolvedPath)
  } catch {
    throw coded("source_unavailable", `Signed .cxapp package does not exist: ${packagePath}`)
  }
  if (pathStat.isDirectory()) {
    throw coded(
      "unsigned_package",
      "Register requires an already-signed .cxapp release package. Sign this folder first with `chariox-app-package pack` and provide the .cxapp file path.",
    )
  }
  if (pathStat.isSymbolicLink()) {
    throw coded("invalid_package", "Symlinks are not permitted for signed .cxapp packages")
  }
  const archiveBytes = await readFileAnchoredBounded(
    resolvedPath,
    MAX_DEV_PACK_BYTES,
    "invalid_package",
    `Signed .cxapp package exceeds ${MAX_DEV_PACK_BYTES} byte limit`,
    packagePath,
  )
  const entries = parseCanonicalUstar(archiveBytes)
  if (
    entries.length < 3
    || entries[0]!.path !== "manifest.json"
    || entries[1]!.path !== "integrity.json"
    || entries[2]!.path !== "signatures/publisher.sig"
  ) {
    throw coded(
      "invalid_package",
      "Signed .cxapp package must begin with manifest.json, integrity.json, and signatures/publisher.sig.",
    )
  }
  if (entries[1]!.bytes.length === 0 || entries[2]!.bytes.length === 0) {
    throw coded(
      "unsigned_package",
      "Register requires an already-signed .cxapp release package. Sign this folder first with `chariox-app-package pack`.",
    )
  }
  let parsedManifest: Record<string, unknown>
  try {
    const parsed = JSON.parse(entries[0]!.bytes.toString("utf8")) as unknown
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) throw new Error("not object")
    parsedManifest = parsed as Record<string, unknown>
  } catch {
    throw coded("invalid_package", "Signed .cxapp package contains invalid manifest.json")
  }
  const appId = typeof parsedManifest.appId === "string" ? parsedManifest.appId
    : typeof parsedManifest.app_id === "string" ? parsedManifest.app_id : ""
  if (!appId.trim()) {
    throw coded("invalid_package", "Signed .cxapp manifest.json must declare appId")
  }
  return {
    appId: appId.trim(),
    directory: resolvedPath,
    digest: sha256Hex(archiveBytes),
    totalBytes: archiveBytes.length,
    files: entries.slice(3).map(entry => ({
      path: entry.path,
      digest: sha256Hex(entry.bytes),
      size: entry.bytes.length,
      bodyBase64: entry.bytes.toString("base64"),
    })),
    signed: true,
    packageBase64: archiveBytes.toString("base64"),
  }
}

export interface WatchDevFolderOptions {
  readonly directory: string
  readonly debounceMs?: number
  readonly onPush: (bundle: DevPackBundle) => Promise<void>
  readonly onError?: (error: Error, info?: { readonly fatal: boolean }) => void
}

export interface DevFolderWatcher {
  /** Triggers an immediate serialized pack & push (respecting single-flight). */
  trigger(): Promise<void>
  /** Stops watching the folder and cancels pending debounced pushes. */
  close(): void
}

/** Validates that `directory` exists and is a watchable folder before attaching a live watcher. */
export async function validateWatchDirectory(directory: string): Promise<string> {
  const resolved = resolve(directory)
  let dirStat: Awaited<ReturnType<typeof stat>>
  try {
    dirStat = await stat(resolved)
  } catch {
    throw coded("source_unavailable", `App folder does not exist: ${directory}`)
  }
  if (!dirStat.isDirectory()) {
    throw coded("invalid_dev_folder", `Watch target is not a folder: ${directory}`)
  }
  return realpath(resolved)
}

/**
 * Watches a local App folder for hosted/remote kernels: ignores build/dependency/temp paths,
 * debounces rapid editor writes, keeps strictly one push in flight at a time, and schedules
 * one trailing push if another save lands while a push is in progress.
 * Throws synchronously if `fs.watch` cannot attach so callers fail loudly before reporting watch active.
 */
export function watchDevFolder(options: WatchDevFolderOptions): DevFolderWatcher {
  const debounceMs = Math.max(0, options.debounceMs ?? 120)
  const resolvedDir = resolve(options.directory)
  let closed = false
  let inFlight = false
  let pendingAgain = false
  let debounceTimer: ReturnType<typeof setTimeout> | null = null
  let currentRun: Promise<void> | null = null

  const clearDebounce = () => {
    if (debounceTimer !== null) {
      clearTimeout(debounceTimer)
      debounceTimer = null
    }
  }

  const runPush = async (): Promise<void> => {
    if (closed) return
    if (inFlight) {
      pendingAgain = true
      return
    }
    inFlight = true
    try {
      do {
        pendingAgain = false
        if (closed) break
        try {
          const packed = await packDevFolder(resolvedDir)
          if (!closed) await options.onPush(packed)
        } catch (error) {
          if (!closed) options.onError?.(error instanceof Error ? error : new Error(String(error)), { fatal: false })
        }
      } while (pendingAgain && !closed)
    } finally {
      inFlight = false
    }
  }

  const schedule = () => {
    if (closed) return
    if (inFlight) {
      pendingAgain = true
      return
    }
    clearDebounce()
    debounceTimer = setTimeout(() => {
      debounceTimer = null
      currentRun = runPush()
    }, debounceMs)
  }

  let fsWatcher: FSWatcher | null = watch(resolvedDir, { recursive: true }, (_eventType, filename) => {
    if (closed) return
    if (typeof filename === "string" && isIgnoredDevPath(filename)) return
    schedule()
  })
  fsWatcher.on("error", error => {
    if (!closed) options.onError?.(error instanceof Error ? error : new Error(String(error)), { fatal: true })
  })

  return {
    trigger: async () => {
      clearDebounce()
      const promise = runPush()
      currentRun = promise
      await promise
    },
    close: () => {
      closed = true
      pendingAgain = false
      clearDebounce()
      fsWatcher?.close()
      fsWatcher = null
      void currentRun
    },
  }
}
