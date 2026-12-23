// Shared WebRTC DataChannel client socket for CLI and native provider TUIs.
// Delegates ICE/STUN/TURN/DTLS/SCTP to `chariox-kernel --rtc-dial` over stdio
// NDJSON so CLI, TUI, and kernel-to-kernel share one str0m implementation with
// zero local listening ports and zero extra JS crypto/WebRTC dependencies.
import { EventEmitter } from "node:events"
import { spawn, type ChildProcess } from "node:child_process"
import { accessSync, constants, existsSync } from "node:fs"
import { dirname, join, resolve } from "node:path"
import { createInterface } from "node:readline"
import { fileURLToPath } from "node:url"
import WebSocket from "ws"

export type RelayIceServer = {
  readonly urls: readonly string[]
  readonly username?: string
  readonly credential?: string
  readonly expires_at_ms?: number
}

export type TerminalRtcOffer = {
  readonly sdp: string
  readonly acceptAnswer: (answerSdp: string) => Promise<TerminalRtcSocket>
  readonly cancel: () => void
}

function isExecutable(candidate: string): boolean {
  try {
    accessSync(candidate, constants.X_OK)
    return true
  } catch {
    return false
  }
}

export function resolveCharioxKernelBinary(): string | null {
  const fromEnv = process.env.CHARIOX_KERNEL_BIN?.trim()
  if (fromEnv && isExecutable(fromEnv)) return fromEnv
  const binName = process.platform === "win32" ? "chariox-kernel.exe" : "chariox-kernel"
  const sibling = join(dirname(process.execPath), binName)
  if (isExecutable(sibling)) return sibling
  const here = dirname(fileURLToPath(import.meta.url))
  for (const rel of [
    "../../../target/debug",
    "../../../target/release",
    "../../../../target/debug",
    "../../../../target/release",
  ]) {
    const candidate = resolve(here, rel, binName)
    if (existsSync(candidate) && isExecutable(candidate)) return candidate
  }
  const pathEnv = process.env.PATH ?? ""
  for (const dir of pathEnv.split(process.platform === "win32" ? ";" : ":")) {
    if (!dir) continue
    const candidate = join(dir, binName)
    if (isExecutable(candidate)) return candidate
  }
  return null
}

export function relayStunUrls(relayUrl: string): string[] {
  try {
    const parsed = new URL(relayUrl)
    if (!parsed.hostname) return []
    const host = parsed.hostname.includes(":") && !parsed.hostname.startsWith("[")
      ? `[${parsed.hostname}]`
      : parsed.hostname
    return [`stun:${host}:3478`]
  } catch {
    return []
  }
}

export class TerminalRtcSocket extends EventEmitter {
  static readonly CONNECTING = WebSocket.CONNECTING
  static readonly OPEN = WebSocket.OPEN
  static readonly CLOSING = WebSocket.CLOSING
  static readonly CLOSED = WebSocket.CLOSED
  readonly CONNECTING = WebSocket.CONNECTING
  readonly OPEN = WebSocket.OPEN
  readonly CLOSING = WebSocket.CLOSING
  readonly CLOSED = WebSocket.CLOSED

  readyState: number = WebSocket.OPEN
  private nextPingId = 1
  private readonly pingWaiters = new Map<number, (rttMs: number | null) => void>()
  private readonly bufferedMessages: Buffer[] = []
  private flushScheduled = false
  private usesTurn: boolean
  private turnExpiresAtMs: number | null
  private shutdownKillTimer: NodeJS.Timeout | null = null

  constructor(
    private readonly child: ChildProcess,
    initialPath: { usesTurn?: boolean; turnExpiresAtMs?: number | null } = {},
  ) {
    super()
    this.usesTurn = initialPath.usesTurn === true
    this.turnExpiresAtMs = typeof initialPath.turnExpiresAtMs === "number" && Number.isFinite(initialPath.turnExpiresAtMs)
      ? initialPath.turnExpiresAtMs
      : null
    this.child.once("exit", () => {
      if (this.shutdownKillTimer) {
        clearTimeout(this.shutdownKillTimer)
        this.shutdownKillTimer = null
      }
    })
    this.on("newListener", (eventName: string | symbol) => {
      if (eventName === "message" && this.bufferedMessages.length > 0 && !this.flushScheduled) {
        this.flushScheduled = true
        queueMicrotask(() => {
          this.flushScheduled = false
          while (this.readyState === WebSocket.OPEN && this.listenerCount("message") > 0 && this.bufferedMessages.length > 0) {
            this.emit("message", this.bufferedMessages.shift()!)
          }
        })
      }
    })
  }

  /** Returns the active TURN allocation's credential expiry ONLY when the selected ICE path actually uses TURN. */
  activeTurnExpiresAtMs(): number | null {
    return this.usesTurn ? this.turnExpiresAtMs : null
  }

  /** Internal: delivers events from the `--rtc-dial` stdout reader. */
  handleBridgeEvent(event: Record<string, unknown>): void {
    if (!event || typeof event !== "object" || Array.isArray(event)) return
    if (event.event === "path") {
      this.usesTurn = event.uses_turn === true
      this.turnExpiresAtMs = typeof event.turn_expires_at_ms === "number" && Number.isFinite(event.turn_expires_at_ms)
        ? event.turn_expires_at_ms
        : null
      return
    }
    if (event.event === "message" && typeof event.text === "string") {
      if (this.readyState === WebSocket.OPEN) {
        const buf = Buffer.from(event.text, "utf8")
        if (this.listenerCount("message") > 0 && this.bufferedMessages.length === 0) {
          this.emit("message", buf)
        } else {
          this.bufferedMessages.push(buf)
        }
      }
      return
    }
    if (event.event === "pong" && typeof event.id === "number") {
      const rtt = typeof event.rtt_ms === "number" && Number.isFinite(event.rtt_ms) ? event.rtt_ms : null
      const waiter = this.pingWaiters.get(event.id)
      if (waiter) {
        this.pingWaiters.delete(event.id)
        waiter(rtt)
      }
      if (rtt !== null && this.readyState === WebSocket.OPEN) {
        this.emit("pong")
      }
      return
    }
    if (event.event === "close" || event.event === "error") {
      const reason = typeof event.reason === "string"
        ? event.reason
        : typeof event.message === "string"
          ? event.message
          : "direct channel closed"
      this.finish(1006, reason)
    }
  }

  send(data: string | Buffer): void {
    if (this.readyState !== WebSocket.OPEN || !this.child.stdin || this.child.stdin.destroyed) {
      throw new Error("terminal WebRTC data channel is not open")
    }
    const text = typeof data === "string" ? data : data.toString("utf8")
    this.child.stdin.write(`${JSON.stringify({ cmd: "send", text })}\n`)
  }

  ping(): void {
    if (this.readyState !== WebSocket.OPEN || !this.child.stdin || this.child.stdin.destroyed) return
    const id = this.nextPingId++
    this.child.stdin.write(`${JSON.stringify({ cmd: "ping", id })}\n`)
  }

  async measureRttMs(samples = 3, timeoutMs = 1_500): Promise<number | null> {
    if (this.readyState !== WebSocket.OPEN) return null
    const safeSamples = typeof samples === "number" && Number.isFinite(samples)
      ? Math.min(32, Math.max(1, Math.trunc(samples)))
      : 1
    const safeTimeoutMs = typeof timeoutMs === "number" && Number.isFinite(timeoutMs) && timeoutMs > 0
      ? Math.min(2_147_483_647, Math.trunc(timeoutMs))
      : 1_500
    const rtts: number[] = []
    for (let i = 0; i < safeSamples; i += 1) {
      const sample = await this.singlePingRttMs(safeTimeoutMs)
      if (sample === null) break
      rtts.push(sample)
    }
    if (rtts.length === 0) return null
    rtts.sort((a, b) => a - b)
    const mid = Math.floor(rtts.length / 2)
    return rtts.length % 2 === 1 ? rtts[mid]! : (rtts[mid - 1]! + rtts[mid]!) / 2
  }

  private singlePingRttMs(timeoutMs: number): Promise<number | null> {
    if (this.readyState !== WebSocket.OPEN || !this.child.stdin || this.child.stdin.destroyed) {
      return Promise.resolve(null)
    }
    const id = this.nextPingId++
    return new Promise<number | null>((resolve) => {
      const timer = setTimeout(() => {
        this.pingWaiters.delete(id)
        resolve(null)
      }, timeoutMs)
      timer.unref()
      this.pingWaiters.set(id, (rttMs) => {
        clearTimeout(timer)
        resolve(rttMs)
      })
      try {
        this.child.stdin!.write(`${JSON.stringify({ cmd: "ping", id })}\n`)
      } catch {
        clearTimeout(timer)
        this.pingWaiters.delete(id)
        resolve(null)
      }
    })
  }

  close(code = 1000, reason = "", graceMs = 500): void {
    if (this.readyState === WebSocket.CLOSED) return
    this.readyState = WebSocket.CLOSED
    const safeGraceMs = typeof graceMs === "number" && Number.isFinite(graceMs) && graceMs >= 0
      ? Math.min(60_000, Math.trunc(graceMs))
      : 500
    for (const waiter of this.pingWaiters.values()) waiter(null)
    this.pingWaiters.clear()
    let sentClose = false
    try {
      if (this.child.stdin && !this.child.stdin.destroyed) {
        this.child.stdin.write(`${JSON.stringify({ cmd: "close" })}\n`)
        this.child.stdin.end()
        sentClose = true
      }
    } catch { /* ignore */ }
    if (sentClose && this.child.exitCode === null && !this.child.killed) {
      this.shutdownKillTimer = setTimeout(() => {
        this.shutdownKillTimer = null
        try { this.child.stdin?.destroy() } catch { /* ignore */ }
        try { if (this.child.exitCode === null && !this.child.killed) this.child.kill("SIGTERM") } catch { /* ignore */ }
      }, safeGraceMs)
      this.shutdownKillTimer.unref()
    } else {
      try { this.child.stdin?.destroy() } catch { /* ignore */ }
      try { if (this.child.exitCode === null && !this.child.killed) this.child.kill("SIGTERM") } catch { /* ignore */ }
    }
    this.emit("close", code, Buffer.from(reason, "utf8"))
  }

  terminate(): void {
    this.finish(1006, "terminated")
  }

  finish(code: number, reason: string): void {
    if (this.shutdownKillTimer) {
      clearTimeout(this.shutdownKillTimer)
      this.shutdownKillTimer = null
    }
    if (this.readyState === WebSocket.CLOSED) return
    this.readyState = WebSocket.CLOSED
    for (const waiter of this.pingWaiters.values()) waiter(null)
    this.pingWaiters.clear()
    try { this.child.stdin?.destroy() } catch { /* ignore */ }
    try { if (this.child.exitCode === null && !this.child.killed) this.child.kill("SIGTERM") } catch { /* ignore */ }
    this.emit("close", code, Buffer.from(reason, "utf8"))
  }
}

/** Spawns `chariox-kernel --rtc-dial`, gathers an SDP offer, and returns an offer handle. */
export async function createTerminalRtcOffer(
  stunUrls: readonly string[],
  timeoutMs = 4_000,
  iceServers: readonly RelayIceServer[] = [],
  relayUrl?: string,
): Promise<TerminalRtcOffer | null> {
  const binary = resolveCharioxKernelBinary()
  if (!binary) return null
  const child = spawn(binary, ["--rtc-dial"], {
    stdio: ["pipe", "pipe", "ignore"],
    windowsHide: true,
  })
  const lines = createInterface({ input: child.stdout })
  let activeSocket: TerminalRtcSocket | null = null
  let offerResolve: ((sdp: string) => void) | null = null
  let offerReject: ((error: Error) => void) | null = null
  let openResolve: ((socket: TerminalRtcSocket) => void) | null = null
  let openReject: ((error: Error) => void) | null = null

  const killChild = () => {
    try { child.stdin?.destroy() } catch { /* ignore */ }
    try { if (child.exitCode === null && !child.killed) child.kill("SIGTERM") } catch { /* ignore */ }
  }

  const closeChildGracefully = () => {
    let sentClose = false
    try {
      if (child.stdin && !child.stdin.destroyed) {
        child.stdin.write(`${JSON.stringify({ cmd: "close" })}\n`)
        child.stdin.end()
        sentClose = true
      }
    } catch { /* ignore */ }
    if (!sentClose || child.exitCode !== null || child.killed) {
      killChild()
      return
    }
    const timer = setTimeout(killChild, 300)
    timer.unref()
    child.once("exit", () => clearTimeout(timer))
  }

  lines.on("line", (raw) => {
    let parsed: unknown
    try {
      parsed = JSON.parse(raw)
    } catch {
      return
    }
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return
    const event = parsed as Record<string, unknown>
    if (activeSocket) {
      activeSocket.handleBridgeEvent(event)
      return
    }
    if (event.event === "offer" && typeof event.sdp === "string") {
      offerResolve?.(event.sdp)
      offerResolve = null
      offerReject = null
      return
    }
    if (event.event === "open") {
      activeSocket = new TerminalRtcSocket(child, {
        usesTurn: event.uses_turn === true,
        turnExpiresAtMs: typeof event.turn_expires_at_ms === "number" ? event.turn_expires_at_ms : null,
      })
      openResolve?.(activeSocket)
      openResolve = null
      openReject = null
      return
    }
    if (event.event === "error" || event.event === "close") {
      const msg = typeof event.message === "string"
        ? event.message
        : typeof event.reason === "string"
          ? event.reason
          : "terminal rtc dialer failed"
      offerReject?.(new Error(msg))
      openReject?.(new Error(msg))
      offerResolve = null; offerReject = null
      openResolve = null; openReject = null
      killChild()
    }
  })

  child.once("exit", () => {
    lines.close()
    if (activeSocket) {
      activeSocket.finish(1006, "terminal rtc dialer exited")
    } else {
      offerReject?.(new Error("terminal rtc dialer exited"))
      openReject?.(new Error("terminal rtc dialer exited"))
      offerResolve = null; offerReject = null
      openResolve = null; openReject = null
    }
  })
  child.once("error", (err) => {
    lines.close()
    if (activeSocket) {
      activeSocket.finish(1006, err.message)
    } else {
      offerReject?.(err)
      openReject?.(err)
      offerResolve = null; offerReject = null
      openResolve = null; openReject = null
    }
  })

  const safeTimeoutMs = typeof timeoutMs === "number" && Number.isFinite(timeoutMs) && timeoutMs > 0
    ? Math.min(2_147_483_147, Math.trunc(timeoutMs))
    : 4_000
  const offerSdp = await new Promise<string>((resolveOffer, rejectOffer) => {
    offerResolve = resolveOffer
    offerReject = rejectOffer
    const timer = setTimeout(() => {
      offerResolve = null; offerReject = null
      killChild()
      rejectOffer(new Error("terminal rtc offer timed out"))
    }, safeTimeoutMs)
    timer.unref()
    const origResolve = resolveOffer
    offerResolve = (sdp) => { clearTimeout(timer); origResolve(sdp) }
    const origReject = rejectOffer
    offerReject = (err) => { clearTimeout(timer); origReject(err) }
    child.stdin.write(`${JSON.stringify({
      cmd: "offer",
      stun_urls: stunUrls,
      ice_servers: iceServers,
      relay_url: relayUrl,
      timeout_ms: safeTimeoutMs,
    })}\n`)
  })

  return {
    sdp: offerSdp,
    acceptAnswer: (answerSdp: string) => new Promise<TerminalRtcSocket>((resolveOpen, rejectOpen) => {
      const timer = setTimeout(() => {
        openResolve = null; openReject = null
        killChild()
        rejectOpen(new Error("terminal rtc connect timed out"))
      }, safeTimeoutMs + 500)
      timer.unref()
      openResolve = (socket) => { clearTimeout(timer); resolveOpen(socket) }
      openReject = (err) => { clearTimeout(timer); rejectOpen(err) }
      try {
        child.stdin.write(`${JSON.stringify({ cmd: "answer", sdp: answerSdp })}\n`)
      } catch (err) {
        clearTimeout(timer)
        killChild()
        rejectOpen(err instanceof Error ? err : new Error(String(err)))
      }
    }),
    cancel: closeChildGracefully,
  }
}
