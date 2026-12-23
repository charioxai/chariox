// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import type { RoomTerminalTarget } from "@chariox/kernel-client/room-terminal"
import type { RoomTerminalSummary } from "@chariox/kernel-client/room-terminal-types"
import type { RoomTerminalFollow, RoomTerminalPush, RoomTerminalStreamHandlers } from "./room-terminal-stream.js"
import { createRelayKeypair, decryptRelayEvent, type DecryptableRelayPayload, type RelayKeypair } from "./relay-crypto.js"
import type { BrowserKernelRequestCorrelation } from "./browser-kernel-request-correlation.js"
import type { RelayEventFrame, RelayTarget } from "./browser-kernel-transport.js"

/** The kernel protocol (Landing 10) that pushes a Room terminal's output on a `room_terminal` subscription. */
export const roomTerminalStreamProtocolVersion = 1006

/** The relay refuses a subscription without a session id; the kernel's own terminals have no Room, so they name the kernel-wide
 * sentinel, as the Room list and the kernel's resources do. The kernel reads the scope, not this id. */
export const kernelTerminalSentinel = "__kernel_terminal__"

/** The kernel sends a heartbeat every 5 s while a terminal is quiet; three missed ones are a lost stream. */
const quietLimitMs = 15_000

type Stream = {
  readonly keypair: RelayKeypair
  readonly peer: string
  readonly handlers: RoomTerminalStreamHandlers
  drawn: Promise<void>
  quiet: ReturnType<typeof setTimeout> | null
  lastActivityAt: number
  finish(error?: Error): void
}

/**
 * Room terminal streams on the control socket. Each shown terminal holds one subscription from the offset it has drawn;
 * the kernel pushes every page as one event instead of answering one read request per page. A stream that is lost is
 * not resumed here: the view subscribes again from the offset it reached.
 */
export class BrowserKernelRoomTerminalStreams {
  private readonly streams = new Map<string, Stream>()

  constructor(private readonly deps: {
    ensureSocket(): Promise<WebSocket>
    daemonPublicKey(): string | null
    target(): RelayTarget
    pending: BrowserKernelRequestCorrelation
    createRelayKeypair?: () => Promise<RelayKeypair>
    decryptEvent?: (privateKey: CryptoKey, payload: DecryptableRelayPayload) => Promise<unknown>
    quietLimitMs?: number
  }) {}

  owns(relayId: string): boolean { return this.streams.has(relayId) }

  /** Pushes the output after `fromOffset`, each page once the previous one is drawn, and the Room's terminals when they change. */
  follow(target: RoomTerminalTarget, terminalId: string, fromOffset: number, handlers: RoomTerminalStreamHandlers): RoomTerminalFollow {
    const relayId = crypto.randomUUID()
    let stop = () => {}
    const ended = new Promise<void>((resolve, reject) => {
      let open = true
      const finish = (error?: Error) => {
        if (!open) return
        open = false
        const stream = this.streams.get(relayId)
        if (stream?.quiet) clearTimeout(stream.quiet)
        this.streams.delete(relayId)
        void (stream?.drawn ?? Promise.resolve()).then(() => error ? reject(error) : resolve(), reject)
      }
      stop = () => { const stream = this.streams.get(relayId); finish(); if (stream) void this.unsubscribe(relayId, stream) }
      void this.subscribe(relayId, target, terminalId, fromOffset, handlers, finish, () => open).catch(error => finish(error instanceof Error ? error : new Error(String(error))))
    })
    return { ended, stop: () => stop() }
  }

  async handle(frame: RelayEventFrame, peer: string | null): Promise<void> {
    const stream = this.streams.get(frame.subscription_id)
    if (!stream || stream.peer !== peer || frame.encrypted_event.sender_public_key !== peer) return
    stream.lastActivityAt = Date.now()
    const decrypted = (this.deps.decryptEvent ?? decryptRelayEvent)(stream.keypair.privateKey, frame.encrypted_event)
    // Pages decrypt side by side but are drawn in the order the kernel sent them.
    stream.drawn = stream.drawn.then(async () => {
      if (this.streams.get(frame.subscription_id) !== stream) return
      const event = streamEvent(await decrypted as Record<string, unknown>)
      if (!event) return
      if ("terminals" in event) { stream.handlers.terminals(event.terminals, event.unavailable); return }
      const push = event.push
      await stream.handlers.output(push)
      // The kernel sends nothing after a gap or after a terminal's last page.
      if (push.gap || push.terminal?.status.state === "ended" && push.nextOffset >= push.terminal.output_offset) stream.finish()
    }).catch(error => stream.finish(error instanceof Error ? error : new Error(String(error))))
    await stream.drawn
  }

  /** The control socket closed: every stream is lost and its view subscribes again. */
  disconnected(): void {
    for (const stream of [...this.streams.values()]) stream.finish(new Error("The kernel link was lost."))
  }

  private async subscribe(relayId: string, target: RoomTerminalTarget, terminalId: string, fromOffset: number, handlers: RoomTerminalStreamHandlers, finish: (error?: Error) => void, wanted: () => boolean): Promise<void> {
    // A stop that lands while the socket or the key is being made finds no stream to unsubscribe: nothing is created after it.
    const socket = await this.deps.ensureSocket()
    if (!wanted()) return
    const peer = this.deps.daemonPublicKey()
    if (!peer) throw new Error("The kernel's relay key is missing.")
    const keypair = await (this.deps.createRelayKeypair ?? createRelayKeypair)()
    if (!wanted()) return
    const stream: Stream = { keypair, peer, handlers, drawn: Promise.resolve(), quiet: null, lastActivityAt: Date.now(), finish }
    // Events may arrive right behind the answer: the stream takes them from the moment it asks.
    this.streams.set(relayId, stream)
    this.watchQuiet(stream, this.deps.quietLimitMs ?? quietLimitMs)
    await this.exchange(socket, keypair, peer, "RoomTerminalSubscribe", {
      kind: "client_subscribe", subscription_id: relayId, target: this.deps.target(), session_id: target.kernelTerminal ? kernelTerminalSentinel : target.sessionId,
      attachment_id: !target.kernelTerminal && target.hostAgent ? `${terminalId}@${target.hostAgent}` : terminalId,
      client_public_key: keypair.publicKeyBase64, subscription_scope: target.kernelTerminal ? "kernel_terminal" : "room_terminal", resume_from_event_id: fromOffset,
    })
  }

  private async unsubscribe(relayId: string, stream: Stream): Promise<void> {
    const socket = await this.deps.ensureSocket().catch(() => null)
    if (!socket || socket.readyState !== WebSocket.OPEN) return
    await this.exchange(socket, stream.keypair, stream.peer, "RoomTerminalUnsubscribe", { kind: "client_unsubscribe", subscription_id: relayId, client_public_key: stream.keypair.publicKeyBase64 }).catch(() => {})
  }

  /** One timer per silence window, re-armed for what is left of it; not one per chunk. */
  private watchQuiet(stream: Stream, delayMs: number): void {
    const limit = this.deps.quietLimitMs ?? quietLimitMs
    stream.quiet = setTimeout(() => {
      stream.quiet = null
      const silentMs = Date.now() - stream.lastActivityAt
      if (silentMs >= limit) {
        stream.finish(new Error("The Room terminal stream went quiet."))
      } else {
        this.watchQuiet(stream, limit - silentMs)
      }
    }, delayMs)
  }

  private exchange(socket: WebSocket, keypair: RelayKeypair, peer: string, kind: string, frame: object): Promise<unknown> {
    const requestId = crypto.randomUUID()
    return new Promise((resolve, reject) => {
      this.deps.pending.register({ lane: "control", requestId, requestKind: kind, resolve, reject, relayPrivateKey: keypair.privateKey, relayDaemonPublicKey: peer, timeoutMs: 30_000, timeoutMessage: "The kernel did not answer the Room terminal stream." })
      try { socket.send(JSON.stringify({ ...frame, request_id: requestId })) }
      catch (error) { this.deps.pending.delete(requestId); reject(error) }
    })
  }
}

/** A page of output or the Room's terminals; nothing for a heartbeat; an ended or unknown stream is an error. */
function streamEvent(event: Record<string, unknown>): { readonly push: RoomTerminalPush } | { readonly terminals: readonly RoomTerminalSummary[]; readonly unavailable: readonly { readonly host_agent: string; readonly message: string }[] } | null {
  if (event.event === "heartbeat") return null
  if (event.event === "room_terminal_stream_ended") throw new Error(typeof event.message === "string" ? event.message : "The kernel ended the Room terminal stream.")
  if (event.event === "room_terminals_listed" && Array.isArray(event.terminals)) return { terminals: event.terminals as RoomTerminalSummary[], unavailable: Array.isArray(event.unavailable) ? event.unavailable as { host_agent: string; message: string }[] : [] }
  if (event.event !== "room_terminal_output" || !(event.bytes instanceof Uint8Array) || typeof event.next_offset !== "number") throw new Error("The kernel sent an unknown Room terminal stream event.")
  const terminal = event.terminal as RoomTerminalSummary | undefined
  return { push: { data: event.bytes, nextOffset: event.next_offset, gap: event.gap === true, ...(terminal ? { terminal } : {}) } }
}
