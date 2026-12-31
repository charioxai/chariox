// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {
  expectRoomTerminalResult,
  listRoomTerminalsRequest,
  openRoomTerminalRequest,
  readRoomTerminalOutputRequest,
  resizeRoomTerminalRequest,
  roomTerminalInputRequest,
  roomTerminalSnapshotRequest,
  RoomTerminalRefusedError,
  type RoomTerminalTarget,
} from "@chariox/kernel-client/room-terminal"
import { refusedByKernel, type RoomTerminalFollow, type RoomTerminalStreamHandlers } from "@chariox/terminal-domain"
import type { RoomTerminalSummary } from "@chariox/kernel-client/room-terminal-types"

export type RoomTerminalKernelClient = {
  send<T>(request: unknown, options?: { readonly timeoutMs?: number; readonly signal?: AbortSignal; /** The caller's own identity for the request: the same one on every retry lets the kernel recognise it. */ readonly commandIdentity?: { readonly commandId: string } }): Promise<T>
  /** The kernel pushes the output after `fromOffset`, each page once the previous one is drawn, and the Room's terminals when they change. */
  followRoomTerminal(target: RoomTerminalTarget, terminalId: string, fromOffset: number, handlers: RoomTerminalStreamHandlers): RoomTerminalFollow
}

/** The view's tabs: while a terminal streams, its stream keeps them current. */
export type RoomTerminalTabs = {
  streamedBy(): { take(terminals: readonly RoomTerminalSummary[], unavailable: readonly { readonly host_agent: string; readonly message: string }[]): void; end(): void }
}

/**
 * What the session draws into: the emulator, or a fake in tests. `write` settles once the screen has taken the bytes.
 * `reset` clears the screen and keeps it unpainted while the session rebuilds it from the kernel's output, so the person never sees the lines scroll by; `ready` paints what was drawn, at once.
 * `replayed` marks output the program wrote long ago: the screen takes it in but sends no answers to the questions it holds (cursor position, colours), which only the live program was waiting for.
 */
export type RoomTerminalScreen = {
  reset(): void
  ready(): void
  write(data: Uint8Array, replayed?: boolean): Promise<void>
}

export type RoomTerminalSessionDeps = {
  /** The current link to the kernel, as soon as there is one; when it rejects, the session tries again after a pause. */
  readonly client: () => Promise<RoomTerminalKernelClient>
  readonly target: RoomTerminalTarget
  readonly terminalId: string
  readonly screen: RoomTerminalScreen
  /** Every answer carries the terminal's driver and status. */
  readonly onSummary: (summary: RoomTerminalSummary) => void
  readonly tabs: RoomTerminalTabs
  /** Pause between retries while the kernel is away. */
  readonly retryDelayMs?: (attempt: number) => Promise<void>
  /** When the screen was pre-painted from cached output up to this byte offset, follow directly from here instead of wiping and replaying from 0. */
  readonly initialOffset?: number
  /** Resolves once any cached warm-reopen replay write has finished parsing so live output and gap resets always come strictly after it. */
  readonly initialReady?: Promise<void>
  /** Receives retained/snapshot output so warm re-opens can repaint before the live stream attaches. */
  readonly onOutput?: (data: Uint8Array, nextOffset: number, reset: boolean) => void
  /** Initial PTY dimensions reported by the kernel so the first fit skips a redundant Resize RPC (and SIGWINCH prompt redraw). */
  readonly initialSize?: { readonly cols: number; readonly rows: number }
}

/** The kernel refuses an input request larger than this. */
const maxInputBytes = 64 * 1024

/** `data` in the pieces the kernel accepts, in order; a piece never ends inside a UTF-8 character. */
export function inputPieces(data: Uint8Array): Uint8Array[] {
  const pieces: Uint8Array[] = []
  for (let start = 0; start < data.length;) {
    let end = Math.min(start + maxInputBytes, data.length)
    for (let back = 0; back < 3 && end < data.length && (data[end]! & 0xc0) === 0x80; back += 1) end -= 1
    if ((data[end]! & 0xc0) === 0x80 && end < data.length) end = Math.min(start + maxInputBytes, data.length)
    pieces.push(data.subarray(start, end))
    start = end
  }
  return pieces
}

/** The kernel answered and did not apply the request (a lost connection is not that): repeating it, even under the same command identity, is handed the same answer. */
const refused = (error: unknown) => error instanceof RoomTerminalRefusedError || refusedByKernel(error)

/** A refusal is for the log, never for the screen: the person sees the terminal as it was. */
const logRefusal = (what: string, error: unknown) => console.warn(`The kernel refused a Room terminal ${what}`, error instanceof Error ? error.message : String(error))

const readTimeoutMs = 15_000

const defaultRetryDelay = (attempt: number) => new Promise<void>(resolve => setTimeout(resolve, Math.min(250 * 2 ** attempt, 3000)))

export function bytesOfBase64(base64: string): Uint8Array {
  const binary = atob(base64)
  const bytes = new Uint8Array(binary.length)
  for (let index = 0; index < binary.length; index += 1) bytes[index] = binary.charCodeAt(index)
  return bytes
}

/**
 * One terminal drawn in one place. It draws the output the kernel retained, then the kernel pushes what the program
 * writes. A lost connection keeps what is on screen: the stream resumes at the offset reached, and the screen is rebuilt
 * from a snapshot only when the kernel no longer holds that offset. Being away is never reported.
 */
export class RoomTerminalSession {
  private offset = 0
  /** The terminal as the kernel last described it; a pushed page carries it only when it changed. */
  private summary: RoomTerminalSummary | null = null
  private stopped = false
  private visible = true
  private resumeRead: (() => void) | null = null
  private stopFollowing: (() => void) | null = null
  private inputChain: Promise<void> = Promise.resolve()
  private readonly abort = new AbortController()
  private sentSize = ""
  /** A size the kernel refused (the worker was away): it is sent again as soon as the terminal answers, so the screen and the program never stay at different sizes. */
  private refusedSize: { readonly cols: number; readonly rows: number } | null = null

  constructor(private readonly deps: RoomTerminalSessionDeps) {
    if (deps.initialOffset && deps.initialOffset > 0) this.offset = deps.initialOffset
    if (deps.initialSize && deps.initialSize.cols > 0 && deps.initialSize.rows > 0) {
      this.sentSize = `${deps.initialSize.cols}x${deps.initialSize.rows}`
    }
  }

  start(): void { void this.run() }

  stop(): void {
    this.stopped = true
    this.abort.abort()
    this.stopFollowing?.()
    this.resumeRead?.(); this.resumeRead = null
  }

  /** A hidden terminal receives nothing; it keeps the program running and the emulator's offset. */
  setVisible(visible: boolean): void {
    this.visible = visible
    if (visible) { this.resumeRead?.(); this.resumeRead = null }
    else this.stopFollowing?.()
  }

  private async whenVisible(): Promise<boolean> {
    while (!this.visible && !this.stopped) await new Promise<void>(resolve => { this.resumeRead = resolve })
    return !this.stopped
  }

  /** Each piece keeps one command identity across its retries: a try whose answer was lost is then recognised by the kernel, not run twice. */
  input(data: Uint8Array): void {
    for (const piece of inputPieces(data)) {
      const commandIdentity = { commandId: crypto.randomUUID() }
      this.inputChain = this.inputChain.then(async () => {
        await this.untilAnswered(async client => {
          expectRoomTerminalResult(await client.send(roomTerminalInputRequest(this.deps.target, this.deps.terminalId, piece), { commandIdentity }), "input")
        })
      })
    }
  }

  /** The kernel keeps one size for the terminal, shared by every client; the last one to say wins. `force` repeats the size already sent. */
  resize(cols: number, rows: number, force = false): void {
    const size = `${cols}x${rows}`
    if (!force && size === this.sentSize) return
    this.sentSize = size
    this.refusedSize = null
    this.inputChain = this.inputChain.then(async () => {
      const applied = await this.untilAnswered(async client => {
        expectRoomTerminalResult(await client.send(resizeRoomTerminalRequest(this.deps.target, this.deps.terminalId, { cols, rows })), "resized")
      })
      if (!applied && this.sentSize === size) this.refusedSize = { cols, rows }
    })
  }

  private reapplyRefusedSize(): void {
    const size = this.refusedSize
    if (!size) return
    this.refusedSize = null
    this.sentSize = ""
    this.resize(size.cols, size.rows)
  }

  private async run(): Promise<void> {
    if (this.deps.initialReady) {
      await this.deps.initialReady.catch(() => {})
      if (this.stopped) return
    }
    let attempt = 0
    // A new view draws the terminal's whole retained output, so lines that scrolled off are there too; the snapshot only fills in when the kernel no longer holds the start.
    // A warm view already painted from cached output resumes live follow directly at that offset, falling back to snapshot if the kernel rotated past it.
    let sync: "replay" | "snapshot" | null = this.offset > 0 ? null : "replay"
    while (!this.stopped) {
      if (!await this.whenVisible()) return
      try {
        const client = await this.deps.client()
        if (this.stopped) return
        if (sync) {
          const rebuilt = await this.rebuild(client, sync)
          if (this.stopped || rebuilt === "ended") return
          sync = null
        }
        const end = await this.follow(client)
        if (this.stopped || end === "ended") return
        attempt = 0
        if (end === "gap") sync = "snapshot"
      } catch (error) {
        // A refusal is read like a lost connection: the home kernel refuses reads while a worker is away, and the open tab must pick up again when it is back. The Room's list closes the tab of a terminal that is gone.
        if (this.stopped) return
        if (attempt === 0 && refused(error)) logRefusal("read", error)
        await (this.deps.retryDelayMs ?? defaultRetryDelay)(attempt)
        attempt += 1
      }
    }
  }

  /** Draw what the kernel pushes until the terminal ends, the kernel no longer holds the offset, or the view is hidden. A lost stream rejects. */
  private async follow(client: RoomTerminalKernelClient): Promise<"ended" | "gap" | "hidden"> {
    let end: "ended" | "gap" | "hidden" = "hidden"
    // The terminal has just answered: a size it refused while it was away is sent again.
    this.reapplyRefusedSize()
    const tabs = this.deps.tabs.streamedBy()
    // A follow that fails at once must hand the list back to polling too.
    try {
      const stream = client.followRoomTerminal(this.deps.target, this.deps.terminalId, this.offset, {
        output: async push => {
          if (this.stopped) return
          this.reapplyRefusedSize()
          if (push.gap) { end = "gap"; return }
          if (await this.take(push.data, push.nextOffset, push.terminal) === "ended") end = "ended"
        },
        terminals: (terminals, unavailable) => tabs.take(terminals, unavailable),
      })
      this.stopFollowing = () => stream.stop()
      await stream.ended
    } finally { this.stopFollowing = null; tabs.end() }
    return end
  }

  /** Draw the screen again off-screen and paint it once: from the retained output, or from a snapshot where the kernel no longer holds the start of it. "ended": the terminal ended and nothing is left to read. */
  private async rebuild(client: RoomTerminalKernelClient, from: "replay" | "snapshot"): Promise<"live" | "ended"> {
    try {
      if (from === "snapshot") {
        await this.syncFromSnapshot(client)
        return "live"
      }
      const replayed = await this.replay(client)
      if (this.stopped) return "live"
      if (replayed === "gap") await this.syncFromSnapshot(client)
      if (replayed !== "ended") return "live"
      // A terminal that ended with a restarted kernel keeps its screen but has no retained output: the snapshot holds what it showed.
      if (this.offset === 0) await this.syncFromSnapshot(client)
      return "ended"
    } finally {
      this.deps.screen.ready()
    }
  }

  /** Draw one page of output. "ended": the terminal has ended and its output is read to the end. */
  private async take(data: Uint8Array, nextOffset: number, terminal: RoomTerminalSummary | undefined, replayed = false): Promise<"more" | "ended"> {
    const readFrom = this.offset
    this.offset = nextOffset
    this.deps.onOutput?.(data, nextOffset, false)
    if (data.length) await this.deps.screen.write(data, replayed)
    if (terminal) { this.summary = terminal; this.deps.onSummary(terminal) }
    // Every page says so once the terminal has ended; the output it left is read to its end first.
    const known = this.summary
    return known?.status.state === "ended" && (this.offset >= known.output_offset || this.offset === readFrom) ? "ended" : "more"
  }

  /** Rebuild the screen from the start of the kernel's retained output, without waiting for new output. */
  private async replay(client: RoomTerminalKernelClient): Promise<"caught_up" | "gap" | "ended"> {
    this.deps.screen.reset()
    this.offset = 0
    this.deps.onOutput?.(new Uint8Array(0), 0, true)
    for (;;) {
      if (!await this.whenVisible()) return "caught_up"
      const { output } = expectRoomTerminalResult(await client.send(readRoomTerminalOutputRequest(this.deps.target, this.deps.terminalId, this.offset, 0), { timeoutMs: readTimeoutMs, signal: this.abort.signal }), "output")
      if (this.stopped) return "caught_up"
      if (output.gap) return "gap"
      const readFrom = this.offset
      if (await this.take(bytesOfBase64(output.data_base64), output.next_offset, output.terminal, true) === "ended") return "ended"
      if (this.offset >= output.terminal.output_offset || this.offset === readFrom) return "caught_up"
    }
  }

  private async syncFromSnapshot(client: RoomTerminalKernelClient): Promise<void> {
    if (!await this.whenVisible()) return
    const { snapshot } = expectRoomTerminalResult(await client.send(roomTerminalSnapshotRequest(this.deps.target, this.deps.terminalId), { signal: this.abort.signal }), "snapshot")
    if (this.stopped) return
    this.deps.screen.reset()
    this.offset = snapshot.output_offset
    const bytes = bytesOfBase64(snapshot.screen_ansi_base64)
    this.deps.onOutput?.(bytes, snapshot.output_offset, true)
    await this.deps.screen.write(bytes)
    this.summary = snapshot.terminal
    this.deps.onSummary(snapshot.terminal)
  }

  /** Repeat `operation` until the kernel answers; a refusal drops it. `false`: the kernel refused it. */
  private async untilAnswered(operation: (client: RoomTerminalKernelClient) => Promise<void>): Promise<boolean> {
    for (let attempt = 0; !this.stopped; attempt += 1) {
      try {
        const client = await this.deps.client()
        if (this.stopped) return true
        await operation(client)
        return true
      } catch (error) {
        if (this.stopped) return true
        if (refused(error)) { logRefusal("input", error); return false }
        await (this.deps.retryDelayMs ?? defaultRetryDelay)(attempt)
      }
    }
    return true
  }
}

/**
 * Lists or opens the first terminal on `client` and captures its initial prompt bytes so a newly opening
 * Terminal window can paint with its tab and prompt already ready.
 */
export async function prepareTerminalOnClient(options: {
  readonly client: RoomTerminalKernelClient
  readonly target: RoomTerminalTarget
  readonly getOpenSize: () => Promise<{ readonly cols: number; readonly rows: number }>
  readonly isCancelled: () => boolean
  readonly onTerminals: (terminals: readonly RoomTerminalSummary[]) => void
  readonly alreadyCached: (terminal: RoomTerminalSummary) => boolean
  readonly onFirstOutput: (terminal: RoomTerminalSummary, data: Uint8Array, nextOffset: number) => void
  readonly onStream: (stop: () => void) => void
}): Promise<void> {
  const listed = expectRoomTerminalResult(await options.client.send(listRoomTerminalsRequest(options.target)), "listed")
  if (options.isCancelled()) return
  let terminals = listed.terminals
  let active = terminals.find(t => t.status.state === "running") ?? terminals[0]
  if (!active || terminals.every(t => t.status.state === "ended")) {
    const size = await options.getOpenSize()
    if (options.isCancelled()) return
    const opened = expectRoomTerminalResult(await options.client.send(openRoomTerminalRequest(options.target, size)), "opened")
    active = opened.terminal
    terminals = [...terminals, active]
  }
  options.onTerminals(terminals)
  if (options.isCancelled() || options.alreadyCached(active) || active.status.state === "ended") return
  await new Promise<void>(resolve => {
    let settled = false
    const finish = () => { if (settled) return; settled = true; resolve() }
    const stream = options.client.followRoomTerminal(options.target, active.terminal_id, 0, {
      output: async push => {
        if (options.isCancelled()) { stream.stop(); finish(); return }
        if (!push.gap && push.data.length > 0) {
          options.onFirstOutput(active, push.data, push.nextOffset)
          finish()
        }
      },
      terminals: () => {},
    })
    options.onStream(() => stream.stop())
    if (options.isCancelled()) { stream.stop(); finish(); return }
    void stream.ended.then(finish, finish)
  })
}
