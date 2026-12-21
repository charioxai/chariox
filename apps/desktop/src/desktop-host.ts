// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Two-process Chariox Desktop host coordinator:
// 1) Trusted local loopback host serving built Web OS + `/assets/app-view-host/` on a durable 127.0.0.1:<port>.
// 2) Dedicated hardened Chromium renderer process with a durable private (`0o700`) profile and
//    a private `0o600` POST bootstrap file (zero credentials on Chromium's command line).
// Enforces single-instance ownership per `dataDir` via an OS kernel process-owned lock (Darwin `O_EXLOCK`
// open-file-description lock / Linux abstract Unix domain socket) that releases automatically on exit or
// SIGKILL without lockfile unlinking, and never silently overwrites `desktop-state.json` on port collision
// so enrolled origin & IndexedDB identity stay intact.
import { execFileSync } from "node:child_process"
import { createHash, randomBytes, timingSafeEqual } from "node:crypto"
import { chmodSync, closeSync, constants as fsConstants, ftruncateSync, openSync, writeSync } from "node:fs"
import { chmod, link, mkdir, open, readFile, realpath, rename, rm, unlink, writeFile } from "node:fs/promises"
import { connect as connectNetSocket, createServer as createNetServer, type Server as NetServer, type Socket as NetSocket } from "node:net"
import { basename, extname, join, resolve } from "node:path"
import type { Duplex } from "node:stream"

import {
  defaultDesktopDataDir,
  launchRestrictedChromium,
  type LaunchedChromium,
} from "./chromium-launcher.js"
import {
  computeDesktopCliRequestProof,
  computeDesktopHostChallengeProof,
  DESKTOP_CONTROL_CHALLENGE_PATH,
  DESKTOP_CONTROL_OPEN_WITH_PATH,
  startDesktopLoopbackServer,
  type DesktopLocalKernelConfig,
  type DesktopLoopbackRequestRecord,
  type DesktopLoopbackServer,
  type DesktopOpenWithFile,
} from "./loopback-server.js"

export const DESKTOP_STATE_FILE = "desktop-state.json"
export const DESKTOP_LOCK_FILE = "desktop.lock"
export const DESKTOP_LOCK_SALT_FILE = "desktop-lock.salt"
export const DESKTOP_CHROMIUM_PID_FILE = "desktop-chromium.pid"
// Darwin BSD `O_EXLOCK` (sys/fcntl.h): atomically acquires an exclusive non-blocking `flock(2)` on the
// open file description during `open(2)`, automatically released by the kernel on close or SIGKILL.
const DARWIN_O_EXLOCK = 0x20
export const DESKTOP_CONTROL_FILE = "desktop-control.json"
const MAX_OPEN_WITH_FILES = 8
const MAX_OPEN_WITH_FILE_BYTES = 512 * 1024
const MAX_OPEN_WITH_TOTAL_BYTES = 512 * 1024

const mimeByExtension: Readonly<Record<string, string>> = {
  ".csv": "text/csv",
  ".html": "text/html",
  ".jpeg": "image/jpeg",
  ".jpg": "image/jpeg",
  ".json": "application/json",
  ".md": "text/markdown",
  ".pdf": "application/pdf",
  ".png": "image/png",
  ".svg": "image/svg+xml",
  ".txt": "text/plain",
}

export interface PersistedDesktopState {
  readonly port: number
  readonly allowedRelayHosts?: readonly string[]
}

export interface DesktopControlRecord {
  readonly pid: number
  readonly port: number
  readonly controlToken: string
}

function isProcessAlive(pid: number): boolean {
  if (!Number.isInteger(pid) || pid <= 0) return false
  try {
    process.kill(pid, 0)
    return true
  } catch (error) {
    const code = (error as NodeJS.ErrnoException | undefined)?.code
    return code === "EPERM"
  }
}

export async function readPersistedDesktopState(statePath: string): Promise<PersistedDesktopState | null> {
  let raw: string
  try {
    raw = await readFile(statePath, "utf8")
  } catch (error) {
    if ((error as NodeJS.ErrnoException | undefined)?.code === "ENOENT") return null
    throw new Error(`Could not read Chariox Desktop state file at ${statePath}: ${error instanceof Error ? error.message : String(error)}`)
  }
  let parsed: Partial<PersistedDesktopState>
  try {
    parsed = JSON.parse(raw) as Partial<PersistedDesktopState>
  } catch (error) {
    throw new Error(`Chariox Desktop state file at ${statePath} is corrupt: ${error instanceof Error ? error.message : String(error)}`)
  }
  if (typeof parsed.port !== "number" || !Number.isInteger(parsed.port) || parsed.port < 1024 || parsed.port > 65535) {
    throw new Error(`Chariox Desktop state file at ${statePath} has an invalid port`)
  }
  const allowedRelayHosts = Array.isArray(parsed.allowedRelayHosts)
    ? parsed.allowedRelayHosts.filter((h): h is string => typeof h === "string" && h.trim().length > 0)
    : undefined
  return {
    port: parsed.port,
    ...(allowedRelayHosts && allowedRelayHosts.length > 0 ? { allowedRelayHosts } : {}),
  }
}

export async function writePersistedDesktopStateAtomic(statePath: string, state: PersistedDesktopState): Promise<void> {
  const tmpPath = `${statePath}.tmp-${process.pid}-${randomBytes(6).toString("hex")}`
  try {
    await writeFile(tmpPath, JSON.stringify(state, null, 2) + "\n", { encoding: "utf8", mode: 0o600 })
    await chmod(tmpPath, 0o600).catch(() => undefined)
    await rename(tmpPath, statePath)
  } catch (error) {
    await rm(tmpPath, { force: true }).catch(() => undefined)
    throw error
  }
}

async function writeControlRecordAtomic(controlPath: string, record: DesktopControlRecord): Promise<void> {
  const tmpPath = `${controlPath}.tmp-${process.pid}-${randomBytes(6).toString("hex")}`
  try {
    await writeFile(tmpPath, JSON.stringify(record, null, 2) + "\n", { encoding: "utf8", mode: 0o600 })
    await chmod(tmpPath, 0o600).catch(() => undefined)
    await rename(tmpPath, controlPath)
  } catch (error) {
    await rm(tmpPath, { force: true }).catch(() => undefined)
    throw error
  }
}

export async function readLiveControlRecord(dataDir: string): Promise<DesktopControlRecord | null> {
  const controlPath = join(resolve(dataDir), DESKTOP_CONTROL_FILE)
  try {
    const parsed = JSON.parse(await readFile(controlPath, "utf8")) as Partial<DesktopControlRecord>
    if (
      typeof parsed.pid === "number"
      && typeof parsed.port === "number"
      && Number.isInteger(parsed.port)
      && parsed.port >= 1024
      && parsed.port <= 65535
      && typeof parsed.controlToken === "string"
      && parsed.controlToken.length >= 16
      && isProcessAlive(parsed.pid)
    ) {
      return { pid: parsed.pid, port: parsed.port, controlToken: parsed.controlToken }
    }
  } catch {
    // No active Desktop host control record.
  }
  return null
}

function controlConstantTimeEquals(a: string, b: string): boolean {
  const bufA = Buffer.from(a, "utf8")
  const bufB = Buffer.from(b, "utf8")
  if (bufA.length !== bufB.length) return false
  return timingSafeEqual(bufA, bufB)
}

interface PinnedLoopbackHttpClient {
  readonly socket: NetSocket
  isClosed(): boolean
  postJson(path: string, payload: string, extraHeaders?: Record<string, string>): Promise<{ readonly status: number; readonly body: string }>
  close(): void
}

function decodeChunkedBody(buf: Buffer): { readonly body: Buffer; readonly consumed: number } | null {
  const parts: Buffer[] = []
  let offset = 0
  while (true) {
    const lineEnd = buf.indexOf("\r\n", offset)
    if (lineEnd === -1) return null
    const sizeHex = buf.subarray(offset, lineEnd).toString("ascii").split(";")[0]!.trim()
    const chunkSize = Number.parseInt(sizeHex, 16)
    if (!Number.isFinite(chunkSize) || chunkSize < 0) {
      throw new Error("Malformed chunked HTTP response from Chariox Desktop")
    }
    offset = lineEnd + 2
    if (chunkSize === 0) {
      const trailerEnd = buf.indexOf("\r\n", offset)
      if (trailerEnd === -1) return null
      return { body: Buffer.concat(parts), consumed: trailerEnd + 2 }
    }
    if (buf.length < offset + chunkSize + 2) return null
    parts.push(buf.subarray(offset, offset + chunkSize))
    offset += chunkSize + 2
  }
}

function tryParseHttpResponse(buf: Buffer): { readonly status: number; readonly body: string; readonly consumed: number } | null {
  const headerEnd = buf.indexOf("\r\n\r\n")
  if (headerEnd === -1) return null
  const headerText = buf.subarray(0, headerEnd).toString("latin1")
  const lines = headerText.split("\r\n")
  const statusMatch = /^HTTP\/1\.[01]\s+(\d{3})\b/.exec(lines[0] ?? "")
  if (!statusMatch) throw new Error("Malformed HTTP status line from Chariox Desktop")
  const status = Number.parseInt(statusMatch[1]!, 10)
  let contentLength: number | null = null
  let isChunked = false
  for (let i = 1; i < lines.length; i++) {
    const colon = lines[i]!.indexOf(":")
    if (colon === -1) continue
    const key = lines[i]!.slice(0, colon).trim().toLowerCase()
    const value = lines[i]!.slice(colon + 1).trim().toLowerCase()
    if (key === "content-length") {
      const parsed = Number.parseInt(value, 10)
      if (Number.isFinite(parsed) && parsed >= 0) contentLength = parsed
    } else if (key === "transfer-encoding" && value.includes("chunked")) {
      isChunked = true
    }
  }
  const bodyStart = headerEnd + 4
  if (isChunked) {
    const decoded = decodeChunkedBody(buf.subarray(bodyStart))
    if (!decoded) return null
    return { status, body: decoded.body.toString("utf8"), consumed: bodyStart + decoded.consumed }
  }
  if (contentLength === null) {
    throw new Error("Missing Content-Length in HTTP response from Chariox Desktop")
  }
  if (buf.length < bodyStart + contentLength) return null
  return {
    status,
    body: buf.subarray(bodyStart, bodyStart + contentLength).toString("utf8"),
    consumed: bodyStart + contentLength,
  }
}

async function openPinnedLoopbackHttpClient(port: number, timeoutMs = 5000): Promise<PinnedLoopbackHttpClient> {
  const socket = connectNetSocket({ host: "127.0.0.1", port })
  socket.setNoDelay(true)
  let closed = false
  let closeError: Error | null = null
  let buffer: Buffer = Buffer.alloc(0)

  socket.on("close", () => { closed = true })
  socket.on("end", () => { closed = true })
  socket.on("error", err => {
    closed = true
    closeError = err
  })

  await new Promise<void>((resolveConnect, rejectConnect) => {
    const timer = setTimeout(() => {
      socket.destroy()
      rejectConnect(new Error(`Timed out connecting to Chariox Desktop on 127.0.0.1:${port}`))
    }, timeoutMs)
    const onConnect = () => {
      clearTimeout(timer)
      socket.removeListener("error", onErr)
      resolveConnect()
    }
    const onErr = (err: Error) => {
      clearTimeout(timer)
      socket.removeListener("connect", onConnect)
      rejectConnect(err)
    }
    socket.once("connect", onConnect)
    socket.once("error", onErr)
  })

  return {
    socket,
    isClosed: () => closed || socket.destroyed || !socket.writable || socket.readableEnded,
    postJson(path, payload, extraHeaders) {
      return new Promise((resolveReq, rejectReq) => {
        if (closed || socket.destroyed || !socket.writable || socket.readableEnded) {
          rejectReq(closeError ?? new Error(`Authenticated Chariox Desktop connection on 127.0.0.1:${port} closed before sending ${path}`))
          return
        }
        const payloadBytes = Buffer.from(payload, "utf8")
        const headerLines = [
          `POST ${path} HTTP/1.1`,
          `Host: 127.0.0.1:${port}`,
          "Connection: keep-alive",
          "Content-Type: application/json",
          `Content-Length: ${payloadBytes.length}`,
          ...Object.entries(extraHeaders ?? {}).map(([k, v]) => `${k}: ${v}`),
          "",
          "",
        ]
        const rawRequest = Buffer.concat([Buffer.from(headerLines.join("\r\n"), "latin1"), payloadBytes])

        let settled = false
        const cleanup = () => {
          clearTimeout(timer)
          socket.removeListener("data", onData)
          socket.removeListener("error", onError)
          socket.removeListener("close", onClose)
          socket.removeListener("end", onClose)
        }
        const finishError = (err: Error) => {
          if (settled) return
          settled = true
          cleanup()
          rejectReq(err)
        }
        const onData = (chunk: Buffer) => {
          buffer = buffer.length === 0 ? chunk : Buffer.concat([buffer, chunk])
          try {
            const parsed = tryParseHttpResponse(buffer)
            if (!parsed) return
            buffer = buffer.subarray(parsed.consumed)
            settled = true
            cleanup()
            resolveReq({ status: parsed.status, body: parsed.body })
          } catch (err) {
            finishError(err instanceof Error ? err : new Error(String(err)))
          }
        }
        const onError = (err: Error) => finishError(err)
        const onClose = () => finishError(closeError ?? new Error(`Authenticated Chariox Desktop connection on 127.0.0.1:${port} closed before response`))
        const timer = setTimeout(() => {
          socket.destroy()
          finishError(new Error(`Timed out communicating with Chariox Desktop on 127.0.0.1:${port}`))
        }, timeoutMs)

        socket.on("data", onData)
        socket.once("error", onError)
        socket.once("close", onClose)
        socket.once("end", onClose)
        socket.write(rawRequest)
      })
    },
    close() {
      closed = true
      if (!socket.destroyed) socket.destroy()
    },
  }
}

export interface ForwardOpenWithDeps {
  /** Optional test hook executed after host challenge succeeds and files are read, immediately before writing Step 2 on the pinned socket. */
  readonly beforeUpload?: () => void | Promise<void>
}

/**
 * If a live Chariox Desktop instance already owns `dataDir`, opens ONE explicit loopback TCP socket,
 * mutually authenticates the listening host on that exact socket via HMAC-SHA256 challenge-response
 * BEFORE reading or sending any credentials or file bytes, and writes Step 2 directly to that same
 * socket (never allowing an HTTP agent to dial a replacement TCP connection to a rogue listener).
 * Returns `{ forwarded: false }` when no live Desktop instance owns `dataDir`.
 */
export async function forwardOpenWithToRunningDesktop(
  dataDir: string,
  openWith: DesktopOpenWithStartup,
  deps?: ForwardOpenWithDeps,
): Promise<{ readonly forwarded: true; readonly deliveryId: string; readonly port: number } | { readonly forwarded: false }> {
  const live = await readLiveControlRecord(dataDir)
  if (!live) return { forwarded: false }

  let client: PinnedLoopbackHttpClient
  try {
    client = await openPinnedLoopbackHttpClient(live.port)
  } catch (error) {
    const code = (error as NodeJS.ErrnoException | undefined)?.code
    if (code === "ECONNREFUSED" && !isProcessAlive(live.pid)) {
      return { forwarded: false }
    }
    throw error
  }

  try {
    // Step 1: Challenge the listener on this exact TCP socket BEFORE reading files or sending any secret/token.
    const clientNonce = randomBytes(32).toString("hex")
    let challengeRes: { readonly status: number; readonly body: string }
    try {
      challengeRes = await client.postJson(
        DESKTOP_CONTROL_CHALLENGE_PATH,
        JSON.stringify({ clientNonce }),
      )
    } catch (error) {
      const code = (error as NodeJS.ErrnoException | undefined)?.code
      if (code === "ECONNREFUSED" && !isProcessAlive(live.pid)) {
        return { forwarded: false }
      }
      throw error
    }
    if (challengeRes.status !== 200) {
      throw new Error(
        `Refused --open-with forward: listener on 127.0.0.1:${live.port} failed Chariox Desktop host authentication (HTTP ${challengeRes.status})`,
      )
    }
    let serverNonce = ""
    let hostProof = ""
    try {
      const parsed = JSON.parse(challengeRes.body) as { serverNonce?: unknown; hostProof?: unknown }
      serverNonce = typeof parsed.serverNonce === "string" ? parsed.serverNonce : ""
      hostProof = typeof parsed.hostProof === "string" ? parsed.hostProof : ""
    } catch {
      // handled below
    }
    const expectedHostProof = serverNonce
      ? computeDesktopHostChallengeProof(live.controlToken, clientNonce, serverNonce)
      : ""
    if (!serverNonce || !hostProof || !controlConstantTimeEquals(hostProof, expectedHostProof)) {
      throw new Error(
        `Refused --open-with forward: listener on 127.0.0.1:${live.port} failed Chariox Desktop host authentication (invalid HMAC proof)`,
      )
    }

    // Step 2: Host identity verified on this exact TCP socket; NOW read files and send HMAC-signed request on THIS socket ONLY.
    const files = await readOpenWithFiles(openWith.filePaths)
    if (deps?.beforeUpload) {
      await deps.beforeUpload()
    }
    if (client.isClosed()) {
      throw new Error(`Authenticated Chariox Desktop connection on 127.0.0.1:${live.port} closed before sending files`)
    }
    const payload = JSON.stringify({
      installationId: openWith.installationId,
      files,
      ...(openWith.targetWindowId ? { targetWindowId: openWith.targetWindowId } : {}),
    })
    const bodyHash = createHash("sha256").update(payload, "utf8").digest("hex")
    const clientProof = computeDesktopCliRequestProof(live.controlToken, serverNonce, bodyHash)

    const response = await client.postJson(DESKTOP_CONTROL_OPEN_WITH_PATH, payload, {
      "X-Chariox-Control-Nonce": serverNonce,
      "X-Chariox-Control-Proof": clientProof,
    })

    if (response.status !== 200) {
      let reason = `HTTP ${response.status}`
      try {
        const parsed = JSON.parse(response.body) as { error?: string }
        if (parsed.error) reason = parsed.error
      } catch {
        // keep status reason
      }
      throw new Error(`Running Chariox Desktop rejected --open-with forward: ${reason}`)
    }

    const parsed = JSON.parse(response.body) as { queued?: boolean; deliveryId?: string }
    if (!parsed.queued || typeof parsed.deliveryId !== "string" || !parsed.deliveryId) {
      throw new Error("Running Chariox Desktop returned an unexpected --open-with forward response")
    }
    return { forwarded: true, deliveryId: parsed.deliveryId, port: live.port }
  } finally {
    client.close()
  }
}

interface AcquiredDesktopLock {
  readonly lockPath: string
  release(): Promise<void>
}

const inProcessHeldDataDirs = new Set<string>()

/** Persists a private 16-byte random hex salt inside `0o700` `dataDir` so Linux abstract lock names are unguessable by other local users. */
export async function readOrCreateLockSalt(realDataDir: string): Promise<string> {
  const saltPath = join(realDataDir, DESKTOP_LOCK_SALT_FILE)
  const readValid = async (): Promise<string | null> => {
    try {
      const raw = (await readFile(saltPath, "utf8")).trim()
      return /^[0-9a-f]{32}$/.test(raw) ? raw : null
    } catch {
      return null
    }
  }
  const existing = await readValid()
  if (existing) return existing
  const generated = randomBytes(16).toString("hex")
  const tmpPath = join(realDataDir, `.${DESKTOP_LOCK_SALT_FILE}.tmp-${process.pid}-${randomBytes(6).toString("hex")}`)
  const handle = await open(tmpPath, "wx", 0o600)
  try {
    try {
      await handle.writeFile(`${generated}\n`, "utf8")
      await handle.chmod(0o600).catch(() => undefined)
      await handle.sync()
    } finally {
      await handle.close()
    }
    try {
      // Hard-link atomically after fsync so a crash can never leave an empty desktop-lock.salt,
      // and concurrent starters never overwrite the first published salt.
      await link(tmpPath, saltPath)
      return generated
    } catch (error) {
      if ((error as NodeJS.ErrnoException | undefined)?.code !== "EEXIST") throw error
      const raced = await readValid()
      if (raced) return raced
      throw new Error(`Chariox Desktop lock salt at ${saltPath} is unreadable or corrupt`)
    }
  } finally {
    await unlink(tmpPath).catch(() => undefined)
  }
}

interface RecordedChromiumProcess {
  readonly pid: number
  readonly startedAt: string
  readonly profileDir: string
}

function inspectProcessIdentity(pid: number): { readonly startedAt: string; readonly args: string } | null {
  if (!Number.isInteger(pid) || pid <= 1) return null
  try {
    const out = execFileSync("ps", ["-ww", "-o", "lstart=,args=", "-p", String(pid)], {
      encoding: "utf8",
      stdio: ["ignore", "pipe", "ignore"],
    }).trim()
    if (!out) return null
    // `lstart` outputs 5 space-separated tokens (e.g. `Thu Dec  4 11:02:10 2026`), followed by `args`.
    const match = /^(\S+\s+\S+\s+\d+\s+\d{2}:\d{2}:\d{2}\s+\d{4})\s+(.*)$/.exec(out)
    if (!match) return null
    return { startedAt: match[1]!.replace(/\s+/g, " ").trim(), args: match[2]! }
  } catch {
    return null
  }
}

async function writeRecordedChromiumPid(pidPath: string, record: RecordedChromiumProcess): Promise<void> {
  const tmpPath = `${pidPath}.tmp-${process.pid}-${randomBytes(6).toString("hex")}`
  try {
    await writeFile(tmpPath, JSON.stringify(record) + "\n", { encoding: "utf8", mode: 0o600 })
    await chmod(tmpPath, 0o600).catch(() => undefined)
    await rename(tmpPath, pidPath)
  } catch (error) {
    await rm(tmpPath, { force: true }).catch(() => undefined)
    throw error
  }
}

async function clearRecordedChromiumPid(pidPath: string, expectedPid: number): Promise<void> {
  try {
    const raw = await readFile(pidPath, "utf8")
    const parsed = JSON.parse(raw) as Partial<RecordedChromiumProcess>
    if (parsed.pid !== expectedPid) return
  } catch {
    return
  }
  await rm(pidPath, { force: true }).catch(() => undefined)
}

/**
 * After acquiring the exclusive host lock, terminates any orphaned Chromium child left behind
 * by a previous crashed Desktop host. Verifies exact `(pid, lstart, profileDir)` before sending
 * signals by exact PID only (never by name or process group).
 */
async function reclaimOrphanedChromium(dataDir: string, profileDir: string): Promise<void> {
  const pidPath = join(dataDir, DESKTOP_CHROMIUM_PID_FILE)
  let recorded: Partial<RecordedChromiumProcess>
  try {
    recorded = JSON.parse(await readFile(pidPath, "utf8")) as Partial<RecordedChromiumProcess>
  } catch {
    return
  }
  const pid = recorded.pid
  const expectedStart = typeof recorded.startedAt === "string" ? recorded.startedAt.trim() : ""
  const expectedProfile = typeof recorded.profileDir === "string" ? recorded.profileDir : ""
  if (typeof pid !== "number" || !Number.isInteger(pid) || pid <= 1 || pid === process.pid || !expectedStart || expectedProfile !== profileDir) {
    await rm(pidPath, { force: true }).catch(() => undefined)
    return
  }
  const matches = () => {
    const live = inspectProcessIdentity(pid)
    return live !== null && live.startedAt === expectedStart && live.args.includes(profileDir)
  }
  if (!matches()) {
    await rm(pidPath, { force: true }).catch(() => undefined)
    return
  }
  try { process.kill(pid, "SIGTERM") } catch { /* already gone */ }
  const termDeadline = Date.now() + 2_000
  while (Date.now() < termDeadline) {
    if (!matches()) break
    await new Promise(resolveDelay => setTimeout(resolveDelay, 50))
  }
  if (matches()) {
    try { process.kill(pid, "SIGKILL") } catch { /* already gone */ }
    const killDeadline = Date.now() + 1_000
    while (Date.now() < killDeadline) {
      if (!matches()) break
      await new Promise(resolveDelay => setTimeout(resolveDelay, 25))
    }
  }
  await rm(pidPath, { force: true }).catch(() => undefined)
}

async function acquireLinuxKernelSocketLock(realDataDir: string, lockPath: string): Promise<AcquiredDesktopLock> {
  const uid = typeof process.getuid === "function" ? String(process.getuid()) : "u"
  const salt = await readOrCreateLockSalt(realDataDir)
  const digest = createHash("sha256").update(`${realDataDir}\0${salt}`).digest("hex").slice(0, 32)
  const abstractName = `\0chariox-desktop-lock-${uid}-${digest}`
  const server: NetServer = createNetServer(socket => { socket.destroy() })
  await new Promise<void>((resolveListen, rejectListen) => {
    const onError = (error: NodeJS.ErrnoException) => {
      server.removeListener("listening", onListening)
      if (error.code === "EADDRINUSE") {
        rejectListen(new Error(`Chariox Desktop is already running for ${realDataDir}. Close the existing window before starting another instance.`))
        return
      }
      rejectListen(error)
    }
    const onListening = () => {
      server.removeListener("error", onError)
      resolveListen()
    }
    server.once("error", onError)
    server.once("listening", onListening)
    server.listen(abstractName)
  })
  server.unref()
  // Record current owner metadata strictly for diagnostics AFTER holding the kernel socket lock (never unlinked).
  await writeFile(lockPath, JSON.stringify({ pid: process.pid, startedAt: Date.now() }) + "\n", { mode: 0o600 }).catch(() => undefined)
  await chmod(lockPath, 0o600).catch(() => undefined)
  let released = false
  return {
    lockPath,
    release: async () => {
      if (released) return
      released = true
      inProcessHeldDataDirs.delete(realDataDir)
      await new Promise<void>(resolveClose => server.close(() => resolveClose()))
    },
  }
}

function acquireDarwinKernelFdLock(realDataDir: string, lockPath: string): AcquiredDesktopLock {
  const flags = fsConstants.O_CREAT | fsConstants.O_RDWR | DARWIN_O_EXLOCK | fsConstants.O_NONBLOCK
  let fd: number
  try {
    fd = openSync(lockPath, flags, 0o600)
  } catch (error) {
    const code = (error as NodeJS.ErrnoException | undefined)?.code
    if (code === "EAGAIN" || code === "EWOULDBLOCK") {
      throw new Error(`Chariox Desktop is already running for ${realDataDir}. Close the existing window before starting another instance.`)
    }
    throw error
  }
  try {
    try { chmodSync(lockPath, 0o600) } catch { /* ignore */ }
    const payload = Buffer.from(JSON.stringify({ pid: process.pid, startedAt: Date.now() }) + "\n", "utf8")
    ftruncateSync(fd, 0)
    writeSync(fd, payload, 0, payload.length, 0)
  } catch (error) {
    try { closeSync(fd) } catch { /* ignore */ }
    throw error
  }
  let released = false
  return {
    lockPath,
    release: async () => {
      if (released) return
      released = true
      inProcessHeldDataDirs.delete(realDataDir)
      // NEVER unlink `desktop.lock`: closing the fd releases the OS kernel flock cleanly with zero unlink race.
      try { closeSync(fd) } catch { /* already closed */ }
    },
  }
}

async function acquireDesktopLock(dataDir: string): Promise<AcquiredDesktopLock> {
  const realDataDir = await realpath(dataDir)
  const lockPath = join(realDataDir, DESKTOP_LOCK_FILE)
  if (inProcessHeldDataDirs.has(realDataDir)) {
    throw new Error(`Chariox Desktop is already running for ${realDataDir}. Close the existing window before starting another instance.`)
  }
  inProcessHeldDataDirs.add(realDataDir)
  try {
    if (process.platform === "darwin") {
      return acquireDarwinKernelFdLock(realDataDir, lockPath)
    }
    if (process.platform === "linux") {
      return await acquireLinuxKernelSocketLock(realDataDir, lockPath)
    }
    // Fallback for non-Darwin/Linux platforms: bind a private Unix domain socket or fail closed.
    throw new Error(`Unsupported platform for Chariox Desktop OS lock: ${process.platform}`)
  } catch (error) {
    inProcessHeldDataDirs.delete(realDataDir)
    throw error
  }
}

export interface DesktopOpenWithStartup {
  readonly installationId: string
  readonly filePaths: readonly string[]
  readonly targetWindowId?: string
}

/**
 * Reads OS Open With file paths locally (bounded, basename-only, `O_RDONLY | O_NOFOLLOW | O_NONBLOCK`)
 * so raw host paths never cross into the browser and FIFOs without writers fail immediately instead of blocking startup.
 */
export async function readOpenWithFiles(filePaths: readonly string[]): Promise<readonly DesktopOpenWithFile[]> {
  if (filePaths.length === 0) return []
  if (filePaths.length > MAX_OPEN_WITH_FILES) {
    throw new Error(`At most ${MAX_OPEN_WITH_FILES} --open-with files are allowed at once`)
  }
  const out: DesktopOpenWithFile[] = []
  let totalBytes = 0
  const openFlags = fsConstants.O_RDONLY | (fsConstants.O_NOFOLLOW ?? 0) | (fsConstants.O_NONBLOCK ?? 0)
  for (const rawPath of filePaths) {
    const resolved = resolve(rawPath)
    const handle = await open(resolved, openFlags)
    try {
      const info = await handle.stat()
      if (!info.isFile()) throw new Error(`--open-with path is not a regular file: ${basename(resolved)}`)
      const remaining = Math.min(MAX_OPEN_WITH_FILE_BYTES, MAX_OPEN_WITH_TOTAL_BYTES - totalBytes)
      const buf = Buffer.allocUnsafe(remaining + 1)
      let readTotal = 0
      while (readTotal <= remaining) {
        const { bytesRead } = await handle.read(buf, readTotal, remaining + 1 - readTotal, null)
        if (bytesRead === 0) break
        readTotal += bytesRead
      }
      if (readTotal > remaining) {
        throw new Error(`--open-with file exceeds ${MAX_OPEN_WITH_FILE_BYTES / 1024} KB limit: ${basename(resolved)}`)
      }
      totalBytes += readTotal
      const name = basename(resolved)
      const mimeType = mimeByExtension[extname(name).toLowerCase()]
      out.push({
        name,
        bodyBase64: buf.subarray(0, readTotal).toString("base64"),
        ...(mimeType ? { mimeType } : {}),
      })
    } finally {
      await handle.close()
    }
  }
  return out
}

export interface DesktopHostOptions {
  readonly webDistRoot: string
  /** Private durable data directory (`0o700`) storing Chromium `profile/`, exclusive lockfile, and persisted loopback port. Defaults to `~/.chariox/desktop`. */
  readonly dataDir?: string
  readonly chromiumExecutablePath?: string
  readonly headless?: boolean
  readonly extraChromiumArgs?: readonly string[]
  /** Optional explicit relay/control-plane hostnames to enforce via `--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE ...`. */
  readonly allowedRelayHosts?: readonly string[]
  readonly localKernel?: DesktopLocalKernelConfig
  readonly onRequest?: (record: DesktopLoopbackRequestRecord) => void
  /** Optional OS Open With files passed on startup (`--open-with` + `--open-with-app`). */
  readonly openWith?: DesktopOpenWithStartup
  /** Optional upstream socket connector for the authenticated `wss://` relay bridge (used by tests). */
  readonly connectRelayBridgeSocket?: (target: URL) => Duplex
}

export interface DesktopHostDeps {
  readonly writeState?: (statePath: string, state: PersistedDesktopState) => Promise<void>
}

export interface RunningDesktopHost {
  readonly dataDir: string
  readonly loopback: DesktopLoopbackServer
  readonly browser: LaunchedChromium
  close(): Promise<void>
}

export async function startDesktopHost(options: DesktopHostOptions, deps?: DesktopHostDeps): Promise<RunningDesktopHost> {
  const dataDir = resolve(options.dataDir ?? defaultDesktopDataDir())
  await mkdir(dataDir, { recursive: true, mode: 0o700 })
  await chmod(dataDir, 0o700).catch(() => undefined)

  const lock = await acquireDesktopLock(dataDir)
  let loopback: DesktopLoopbackServer | null = null
  let bootstrapToRemove: string | null = null

  try {
    const profileDir = join(dataDir, "profile")
    await reclaimOrphanedChromium(dataDir, profileDir)
    const statePath = join(dataDir, DESKTOP_STATE_FILE)
    const savedState = await readPersistedDesktopState(statePath)

    const onNonceConsumed = () => {
      if (bootstrapToRemove) {
        const target = bootstrapToRemove
        bootstrapToRemove = null
        void rm(target, { force: true }).catch(() => undefined)
      }
    }

    const resolvedAllowedRelayHosts = (() => {
      const hosts = new Set<string>()
      if (savedState?.allowedRelayHosts) {
        for (const host of savedState.allowedRelayHosts) hosts.add(host)
      }
      if (options.allowedRelayHosts) {
        for (const host of options.allowedRelayHosts) hosts.add(host)
      }
      if (options.localKernel?.relayUrl) {
        try {
          const host = new URL(options.localKernel.relayUrl).hostname
          if (host && host !== "127.0.0.1" && host !== "localhost" && host !== "::1" && host !== "[::1]") {
            hosts.add(host)
          }
        } catch {
          // Invalid relayUrl is surfaced by the terminal when connecting.
        }
      }
      return hosts.size > 0 ? [...hosts] : undefined
    })()

    // Only strict loopback-only Chromium launches (`MAP * ~NOTFOUND` with only loopback exclusions)
    // may attest `"av1-restricted-chromium"` for untrusted App admission.
    const containment = resolvedAllowedRelayHosts ? ("desktop-shell" as const) : ("av1-restricted-chromium" as const)

    const baseServerOptions = {
      webDistRoot: options.webDistRoot,
      containment,
      ...(options.localKernel ? { localKernel: options.localKernel } : {}),
      ...(options.onRequest ? { onRequest: options.onRequest } : {}),
      ...(options.connectRelayBridgeSocket ? { connectRelayBridgeSocket: options.connectRelayBridgeSocket } : {}),
      onNonceConsumed,
    }

    // Preserve the enrolled origin/IndexedDB identity strictly: if a saved port is occupied by another service,
    // fail loudly without overwriting `desktop-state.json` or binding a random port that would strand local data.
    try {
      loopback = await startDesktopLoopbackServer({
        ...baseServerOptions,
        port: savedState ? savedState.port : 0,
      })
    } catch (error) {
      if (savedState) {
        const code = (error as NodeJS.ErrnoException | undefined)?.code
        throw new Error(
          `Chariox Desktop could not bind its saved loopback port 127.0.0.1:${savedState.port} (${code ?? "bind failed"}). `
          + `Free port ${savedState.port} so your enrolled Desktop origin and local data stay intact; ${DESKTOP_STATE_FILE} was left unchanged.`,
        )
      }
      throw error
    }

    const persistState = deps?.writeState ?? writePersistedDesktopStateAtomic
    await persistState(statePath, {
      port: loopback.port,
      ...(resolvedAllowedRelayHosts ? { allowedRelayHosts: resolvedAllowedRelayHosts } : {}),
    })

    if (options.openWith && options.openWith.filePaths.length > 0) {
      const files = await readOpenWithFiles(options.openWith.filePaths)
      loopback.dispatchOpenWith({
        installationId: options.openWith.installationId,
        files,
        ...(options.openWith.targetWindowId ? { targetWindowId: options.openWith.targetWindowId } : {}),
      })
    }

    const controlPath = join(dataDir, DESKTOP_CONTROL_FILE)
    await writeControlRecordAtomic(controlPath, {
      pid: process.pid,
      port: loopback.port,
      controlToken: loopback.controlToken,
    })

    const browser = await launchRestrictedChromium({
      launchBootstrap: {
        launchEndpoint: loopback.launchEndpoint,
        launchNonce: loopback.launchNonce,
        privateDir: dataDir,
      },
      profileDir,
      ...(options.chromiumExecutablePath !== undefined ? { executablePath: options.chromiumExecutablePath } : {}),
      ...(options.headless !== undefined ? { headless: options.headless } : {}),
      ...(resolvedAllowedRelayHosts !== undefined ? { allowedRelayHosts: resolvedAllowedRelayHosts } : {}),
      ...(options.extraChromiumArgs !== undefined ? { extraArgs: options.extraChromiumArgs } : {}),
    })
    bootstrapToRemove = browser.bootstrapFilePath ?? null
    const chromiumPidPath = join(dataDir, DESKTOP_CHROMIUM_PID_FILE)
    const identity = inspectProcessIdentity(browser.pid)
    if (identity) {
      await writeRecordedChromiumPid(chromiumPidPath, {
        pid: browser.pid,
        startedAt: identity.startedAt,
        profileDir,
      }).catch(() => undefined)
    }
    void browser.exited.then(() => clearRecordedChromiumPid(chromiumPidPath, browser.pid)).catch(() => undefined)

    const boundLoopback = loopback
    let closed = false
    const close = async (): Promise<void> => {
      if (closed) return
      closed = true
      try {
        await browser.close().catch(() => undefined)
        await clearRecordedChromiumPid(chromiumPidPath, browser.pid)
        if (bootstrapToRemove) {
          await rm(bootstrapToRemove, { force: true }).catch(() => undefined)
          bootstrapToRemove = null
        }
        await boundLoopback.close().catch(() => undefined)
      } finally {
        await rm(controlPath, { force: true }).catch(() => undefined)
        await lock.release().catch(() => undefined)
      }
    }

    return { dataDir, loopback: boundLoopback, browser, close }
  } catch (error) {
    if (bootstrapToRemove) {
      await rm(bootstrapToRemove, { force: true }).catch(() => undefined)
      bootstrapToRemove = null
    }
    await rm(join(dataDir, DESKTOP_CONTROL_FILE), { force: true }).catch(() => undefined)
    if (loopback) {
      await loopback.close().catch(() => undefined)
    }
    await lock.release().catch(() => undefined)
    throw error
  }
}
