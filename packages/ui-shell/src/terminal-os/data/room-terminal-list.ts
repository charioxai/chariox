// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { refusedByKernel } from "@chariox/terminal-domain"
import {
  closeRoomTerminalRequest,
  expectRoomTerminalResult,
  listRoomTerminalsRequest,
  openRoomTerminalRequest,
  RoomTerminalRefusedError,
  type RoomTerminalTarget,
} from "@chariox/kernel-client/room-terminal"
import type { RoomTerminalDriver, RoomTerminalOutcome, RoomTerminalStatus, RoomTerminalSummary, TerminalActor } from "@chariox/kernel-client/room-terminal-types"
import type { RoomTerminalKernelClient } from "./room-terminal-session.js"
import { pollWhileVisible } from "../visible-poll.js"

/** `refusal` is the kernel's own sentence for the last list or open it refused; it clears when one succeeds. A refused list is still an answer: the view is loaded and can open a terminal. */
export type RoomTerminalListState = { readonly loaded: boolean; readonly terminals: readonly RoomTerminalSummary[]; readonly refusal: string | null; /** What the kernel said of machines it could not list (their terminals may exist); the rest of the list is as usual. */ readonly notices: readonly string[]; /** True while a view that has not loaded its terminals cannot get an answer: a read the kernel never answered, or no link to it for two reads. The view says so and offers to try again; any answer clears it. After the terminals loaded, a failed read stays silent. */ readonly loadFailed: boolean }

/** The sentence the kernel refused with, without the transport's own prefix and the code and retry note it appends. */
export const refusalText = (error: unknown): string | null => {
  if (!(error instanceof RoomTerminalRefusedError) && !refusedByKernel(error)) return null
  return (error as Error).message.replace(/^local transport `[^`]*` failed: /, "").replace(/ \(code=[a-z_]+(?: retryable=(?:true|false))?\)$/, "")
}

const EMPTY_NOTICES: readonly string[] = []

function extractMessages(unavailable: readonly { readonly message: string }[] | undefined): readonly string[] {
  if (!unavailable || unavailable.length === 0) return EMPTY_NOTICES
  const messages = new Array<string>(unavailable.length)
  for (let i = 0; i < unavailable.length; i++) messages[i] = unavailable[i]!.message
  return messages
}

function sameStringList(left: readonly string[], right: readonly string[]): boolean {
  if (left === right) return true
  if (left.length !== right.length) return false
  for (let i = 0; i < left.length; i++) if (left[i] !== right[i]) return false
  return true
}

function sameActor(left: TerminalActor, right: TerminalActor): boolean {
  if (left === right) return true
  if (left.kind !== right.kind) return false
  return left.kind === "user" || left.agent_id === (right as { readonly kind: "agent"; readonly agent_id: string }).agent_id
}

function sameDriver(left: RoomTerminalDriver, right: RoomTerminalDriver): boolean {
  if (left === right) return true
  if (left.state !== right.state) return false
  return left.state === "free" || sameActor(left.driven_by, (right as { readonly state: "busy"; readonly driven_by: TerminalActor }).driven_by)
}

function sameOutcome(left: RoomTerminalOutcome, right: RoomTerminalOutcome): boolean {
  if (left === right) return true
  if (left.reason !== right.reason) return false
  if (left.reason === "memory_limit") return left.limit_bytes === (right as { readonly reason: "memory_limit"; readonly limit_bytes: number }).limit_bytes
  if (left.reason === "program_exited") {
    const r = right as { readonly reason: "program_exited"; readonly exit_code: number | null; readonly signal: string | null }
    return left.exit_code === r.exit_code && left.signal === r.signal
  }
  return true
}

function sameStatus(left: RoomTerminalStatus, right: RoomTerminalStatus): boolean {
  if (left === right) return true
  if (left.state !== right.state) return false
  if (left.state === "running") return true
  const r = right as Extract<RoomTerminalStatus, { readonly state: "ended" }>
  return left.description === r.description && sameOutcome(left.outcome, r.outcome)
}

function sameTerminalSummary(left: RoomTerminalSummary, right: RoomTerminalSummary): boolean {
  return left === right || (
    left.terminal_id === right.terminal_id
    && left.scope === right.scope
    && left.session_id === right.session_id
    && left.title === right.title
    && left.program === right.program
    && left.working_directory === right.working_directory
    && left.cols === right.cols
    && left.rows === right.rows
    && left.user_interacted === right.user_interacted
    && left.created_at_ms === right.created_at_ms
    && left.output_offset === right.output_offset
    && left.dropped_input_bytes === right.dropped_input_bytes
    && left.host_agent === right.host_agent
    && sameStatus(left.status, right.status)
    && sameDriver(left.driver, right.driver)
    && sameActor(left.opened_by, right.opened_by)
  )
}

const runsProgram = (terminal: RoomTerminalSummary) => terminal.status.state === "running" && terminal.driver.state === "busy"

/**
 * The terminals the kernel holds for a Room. While a shown terminal streams, its stream carries them when they change;
 * otherwise the list is read again every few seconds while a view shows it and the tab is shown. A hidden tab asks
 * nothing and a failing kernel is asked less often. Terminals keep the order they first appeared in; only new ones are added.
 */
export class RoomTerminalList {
  private current: RoomTerminalListState
  /** Reads in a row that found no link to the kernel. */
  private linkless = 0
  private readonly listeners = new Set<() => void>()
  private stopPolling: (() => void) | null = null
  private stopped = false
  /** Terminals the person closed, each with those that stood before it: never shown again unless the kernel refuses. */
  private readonly closing = new Map<string, ReadonlySet<string>>()
  /** The order of the tabs with the closed ones still in it, so that several that come back keep their places. */
  private order: string[] = []
  private notices: readonly string[] = []
  /** Streams that keep the list current now. */
  private streams = 0

  constructor(private readonly deps: { readonly client: () => Pick<RoomTerminalKernelClient, "send"> | null; readonly target: RoomTerminalTarget; readonly intervalMs?: number; /** Remembered terminals from the client data layer: shown on frame 0 while the live list loads without triggering auto-open. */ readonly initial?: readonly RoomTerminalSummary[]; /** Called with each authoritative terminal list so the data layer remembers it across reloads. */ readonly onTerminals?: (terminals: readonly RoomTerminalSummary[]) => void }) {
    this.current = { loaded: false, terminals: deps.initial ? [...deps.initial] : [], refusal: null, notices: [], loadFailed: false }
  }

  /** Applies remembered terminals if the store hydrated after construction and no live answer has arrived yet. */
  seed(terminals: readonly RoomTerminalSummary[]): void {
    if (this.stopped || this.current.loaded || this.current.terminals.length > 0 || terminals.length === 0) return
    this.current = { ...this.current, terminals: [...terminals], loadFailed: false }
    for (const listener of this.listeners) listener()
  }

  get state(): RoomTerminalListState { return this.current }

  subscribe(listener: () => void): () => void {
    this.listeners.add(listener)
    return () => { this.listeners.delete(listener) }
  }

  // A poll answered after a stream took over is older than what the stream brought.
  // While a stream keeps the tabs, it also carries the machines the kernel could not ask: nothing is read.
  start(): void {
    if (this.stopped) return
    this.stopPolling ??= pollWhileVisible(async () => { if (this.streams === 0) await this.read(() => this.streams === 0) }, { intervalMs: this.deps.intervalMs ?? 3000 })
  }

  /** Pauses background polling while the terminal view is hidden (e.g. minimized on phone) without tearing down streams or state. */
  pause(): void {
    this.stopPolling?.()
    this.stopPolling = null
  }

  /** A terminal's stream keeps the list current until it ends. */
  streamedBy(): { take(terminals: readonly RoomTerminalSummary[], unavailable: readonly { readonly host_agent: string; readonly message: string }[]): void; end(): void } {
    this.streams += 1
    let open = true
    return {
      take: (terminals, unavailable) => { if (open && !this.stopped) { this.notices = extractMessages(unavailable); this.set(terminals) } },
      end: () => { if (open) { open = false; this.streams -= 1 } },
    }
  }

  stop(): void {
    this.stopped = true
    this.pause()
  }

  /** Reads the list now; away or refused, it keeps what it last showed and the polling asks again later. */
  async refresh(): Promise<void> { await this.read().catch(() => {}) }

  private async read(current = () => true): Promise<void> {
    const client = this.deps.client()
    if (!client) { this.linkless += 1; if (this.linkless >= 2) this.setLoadFailed(); return }
    this.linkless = 0
    let terminals: readonly RoomTerminalSummary[]
    let notices: readonly string[]
    try {
      const listed = expectRoomTerminalResult(await client.send(listRoomTerminalsRequest(this.deps.target)), "listed")
      terminals = listed.terminals
      notices = extractMessages(listed.unavailable)
    } catch (error) {
      // The kernel answered and said no (a worker too old, say): the view shows its sentence. A lost link says nothing.
      const refusal = refusalText(error)
      if (refusal !== null && !this.stopped && current()) this.refuse(refusal)
      else if (refusal === null && !this.stopped && current()) this.setLoadFailed()
      throw error
    }
    if (!this.stopped && current()) { this.notices = notices; this.set(terminals) }
  }

  /** The new terminal runs on the machine of `hostAgent` (a Room agent), else on the Room's own kernel. */
  async open(size: { readonly cols: number; readonly rows: number }, hostAgent?: string): Promise<RoomTerminalSummary | null> {
    const client = this.deps.client()
    if (!client) return null
    const { terminal } = expectRoomTerminalResult(await client.send(openRoomTerminalRequest(hostAgent ? { ...this.deps.target, hostAgent } : this.deps.target, size)), "opened")
    const next: RoomTerminalSummary[] = []
    for (let i = 0; i < this.current.terminals.length; i++) {
      const known = this.current.terminals[i]!
      if (known.terminal_id !== terminal.terminal_id) next.push(known)
    }
    next.push(terminal)
    this.set(next)
    return terminal
  }

  /**
   * Closes a terminal. It leaves with the press, and stands in its place again when the kernel does not close it.
   * With `unlessBusy` a terminal whose program runs stays and the answer is "busy": the person is asked first.
   */
  async close(terminalId: string, unlessBusy = false): Promise<"closed" | "busy"> {
    const client = this.deps.client()
    if (!client) throw new Error("No link to the machine.")
    const closed = this.current.terminals.find(known => known.terminal_id === terminalId)
    if (unlessBusy && closed && runsProgram(closed)) return "busy"
    const shown = this.current.terminals.map(known => known.terminal_id)
    this.order = this.closing.size === 0 ? shown : [...this.order, ...shown.filter(id => !this.order.includes(id))]
    this.closing.set(terminalId, new Set(this.order.slice(0, Math.max(0, this.order.indexOf(terminalId)))))
    this.put(this.current.terminals.filter(known => known.terminal_id !== terminalId))
    const back = (terminal = closed) => {
      const before = this.closing.get(terminalId)
      this.closing.delete(terminalId)
      if (!terminal || this.stopped) return
      const at = this.current.terminals.reduce((after, known, index) => before?.has(known.terminal_id) ? index + 1 : after, 0)
      this.put([...this.current.terminals.slice(0, at), terminal, ...this.current.terminals.slice(at)])
    }
    try {
      if (unlessBusy) {
        // The list is up to three seconds old; a program started since then still counts. A list that does not come leaves what was known.
        const listed = await client.send(listRoomTerminalsRequest(this.deps.target)).then(answer => expectRoomTerminalResult(answer, "listed"), () => null)
        const now = listed?.terminals.find(known => known.terminal_id === terminalId)
        if (now && runsProgram(now)) { back(now); return "busy" }
        // Every machine answered and none has it any more: somebody else closed it.
        if (listed && !now && !listed.unavailable?.length) return "closed"
      }
      // The kernel routes by `host_agent`: a terminal on a worker is closed through that worker.
      const hostAgent = closed?.host_agent
      expectRoomTerminalResult(await client.send(closeRoomTerminalRequest(hostAgent ? { ...this.deps.target, hostAgent } : this.deps.target, terminalId)), "closed")
      return "closed"
    } catch (error) {
      back()
      throw error
    }
  }

  /** Only a view that has not loaded says so: once terminals are remembered, a read that fails stays silent and the next one retries. */
  private setLoadFailed(): void {
    if (this.current.loaded || this.current.loadFailed || this.current.terminals.length > 0) return
    this.current = { ...this.current, loadFailed: true }
    for (const listener of this.listeners) listener()
  }

  private refuse(refusal: string): void {
    if (this.current.loaded && this.current.refusal === refusal && this.current.notices.length === 0 && !this.current.loadFailed) return
    this.current = { ...this.current, loaded: true, refusal, notices: EMPTY_NOTICES, loadFailed: false }
    for (const listener of this.listeners) listener()
  }

  private put(terminals: readonly RoomTerminalSummary[]): void {
    this.current = { ...this.current, terminals }
    this.deps.onTerminals?.(terminals)
    for (const listener of this.listeners) listener()
  }

  private set(all: readonly RoomTerminalSummary[]): void {
    // A list read before the kernel closed one still names it; an id is never given twice.
    const listed = this.closing.size === 0 ? all : all.filter(terminal => !this.closing.has(terminal.terminal_id))
    const byId = new Map<string, RoomTerminalSummary>()
    for (let i = 0; i < listed.length; i++) {
      const terminal = listed[i]!
      byId.set(terminal.terminal_id, terminal)
    }
    const keptIds = new Set<string>()
    const nextTerminals: RoomTerminalSummary[] = []
    const previous = this.current.terminals
    let terminalsChanged = false
    for (let i = 0; i < previous.length; i++) {
      const known = previous[i]!
      const updated = byId.get(known.terminal_id)
      if (!updated) { terminalsChanged = true; continue }
      keptIds.add(known.terminal_id)
      if (sameTerminalSummary(known, updated)) {
        nextTerminals.push(known)
      } else {
        terminalsChanged = true
        nextTerminals.push(updated)
      }
    }
    for (let i = 0; i < listed.length; i++) {
      const terminal = listed[i]!
      if (!keptIds.has(terminal.terminal_id)) {
        keptIds.add(terminal.terminal_id)
        terminalsChanged = true
        nextTerminals.push(terminal)
      }
    }
    if (!terminalsChanged && nextTerminals.length !== previous.length) terminalsChanged = true
    const noticesChanged = !sameStringList(this.current.notices, this.notices)
    const resolved = terminalsChanged ? nextTerminals : previous
    if (!terminalsChanged && !noticesChanged && this.current.loaded && this.current.refusal === null && !this.current.loadFailed) return
    this.current = {
      loaded: true,
      terminals: resolved,
      refusal: null,
      notices: noticesChanged ? this.notices : this.current.notices,
      loadFailed: false,
    }
    this.deps.onTerminals?.(resolved)
    for (const listener of this.listeners) listener()
  }
}
