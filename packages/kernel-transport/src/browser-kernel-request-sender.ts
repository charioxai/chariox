// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import { waitsForKernelAuthorization } from "./kernel-authorization-request-policy.js"
import { isRecoverableControlRequest } from "./browser-kernel-control-recovery.js"
import { webFeatureMinimumProtocolVersion } from "./web-feature-protocol.js"
import {
  encryptRelayPayload,
  encryptRelayPayloadWithKeypair,
  type EncryptedRelayPayload,
  type RelayKeypair,
} from "./relay-crypto.js"
import { BrowserKernelStreamReads } from "./browser-kernel-stream-reads.js"
import type { RelayTarget } from "./browser-kernel-transport.js"
import type { InitialRelayBinding } from "./browser-kernel-initial-request.js"
import {
  requestKind,
  safeRequestSummary,
  type ExpectedRelayFailure,
  type BrowserKernelRequestCorrelation,
  type KernelSocketLane,
} from "./browser-kernel-request-correlation.js"

// Slice start can cold-build the managed Linux image before returning the
// worker kernel endpoint. Keep control requests open long enough for first-run
// provisioning while lifecycle progress remains request/response based.
const requestTimeoutMs = 600_000
// A person's input that names no deadline of its own waits this long for the kernel to come back.
const inputWaitBudgetMs = 8_000
export const relayCommandEnvelopeMinimumProtocolVersion = 148

const mirrorOps = new Set([
  "mirror_subscribe", "mirror_next", "mirror_close", "mirror_input",
  "navigate", "open", "close", "show_tab", "resize", "input",
])

const browserInputOps = new Set(["input", "display_input", "mirror_input"])
const utf8Encoder = new TextEncoder()

const displayControlOps = new Set([
  "display_subscribe", "display_next", "display_ack", "display_attach",
  "display_park", "display_film", "display_suspend", "display_resume", "display_input", "unsubscribe",
])

function kernelBrowserRequestIdPrefix(request: unknown): string {
  type Cmd = { op?: unknown; command?: Cmd }
  const outer = (request as { KernelBrowser?: { command?: Cmd } })?.KernelBrowser?.command
  const command = outer?.op === "room" ? outer.command : outer
  const op = command?.op
  if (typeof op !== "string") return ""
  if (mirrorOps.has(op)) return "kb-mirror:"
  if (displayControlOps.has(op)) return "kb-display-ctl:"
  return ""
}

export type BrowserKernelRequestOptions = {
  /** Caller-owned identity for reconciling an uncertain delivery of the exact same request. */
  readonly commandIdentity?: BrowserKernelRequestIdentity
  readonly timeoutMs?: number
  readonly retryOnTimeout?: boolean
  /** A failure the caller handles is not reported as a transport problem. */
  readonly expectedFailure?: ExpectedRelayFailure
  readonly orderingKey?: string
  readonly signal?: AbortSignal
  /** Synchronous admission at the actual write, including replay. */
  readonly beforeSend?: (binding: { connectionId: string; target: RelayTarget }) => void
  /** notification after a physical write; never an admission hook. */
  readonly onWritten?: () => void
}

export type BrowserKernelRequestIdentity = {
  readonly commandId: string
}

type BrowserKernelTransportLog = (
  level: "debug" | "info" | "warn",
  event: string,
  fields: Record<string, unknown>,
) => void

type RelayPayloadEncryptor = (
  peerPublicKeyBase64: string,
  plaintext: string,
) => Promise<{ readonly keypair: RelayKeypair; readonly payload: EncryptedRelayPayload }>

type PendingControlRequest = ReturnType<BrowserKernelRequestCorrelation["list"]>[number]
type PreparedTransport = {requestId:string;keypair:RelayKeypair;payload:EncryptedRelayPayload;daemonPublicKey:string;plaintext:string;requestJson:string}

function browserInputOrderingKey(request:unknown):string|undefined {
  type InputCommand = { op?: string; tab_id?: string; generation?: number }
  const outer = (request as { KernelBrowser?: { command?: InputCommand & { command?: InputCommand } } } | null)?.KernelBrowser?.command
  const command = outer?.op === "room" ? outer.command : outer
  if(!command||typeof command.op!=='string'||!browserInputOps.has(command.op)
    ||typeof command.tab_id!=='string'||!Number.isSafeInteger(command.generation))return undefined
  return 'browser-input:'+JSON.stringify([command.tab_id,command.generation])
}

export class BrowserKernelRequestSender {
  private readonly preparedTransports = new Map<string,PreparedTransport>()
  private readonly identityTransports = new WeakMap<BrowserKernelRequestIdentity,PreparedTransport>()
  private readonly preparationTails = new Map<string, Promise<void>>()
  // Commands awaiting a request-bound relay target, and the exact target of the
  // most recent frame written for each. Replay/rebind overwrites the target so the
  // value reflects the daemon that actually served the successful response.
  private readonly trackedCommands = new Set<string>()
  private readonly lastServingTargetByCommand = new Map<string, RelayTarget>()
  private readonly connectionIds = new WeakMap<WebSocket, string>()
  private readonly targetRoutes = new WeakMap<RelayTarget, string>()
  private nextConnectionId = 0
  private readonly writeGuards = new Map<string, NonNullable<BrowserKernelRequestOptions["beforeSend"]>>()
  // Connection and relay target each pending command was last written to.
  // Replay resends only commands whose route changed: a long-poll still pending
  // on the live route would otherwise run again in the kernel on every replay.
  private readonly writtenOn = new Map<string, string>()
  private replayRoute: string | null = null
  // ordered requests (a person's keys, clicks) by key and first-write order;
  // a reconnect replays them in that order, never behind a later one of the same key.
  private readonly orderingKeys = new Map<string, string>()
  /** Absolute expiry (ms) of each person's key; checked at every physical write, replays included. */
  private readonly inputDeadlines = new Map<string, number>()
  private readonly writeOrder = new Map<string, number>()
  private readonly writtenSocket = new Map<string, WebSocket>()
  private nextWriteOrder = 0
  private readonly streamReads = new BrowserKernelStreamReads(commandId => (this.writtenSocket.get(commandId)?.readyState ?? WebSocket.OPEN) !== WebSocket.OPEN)

  private get lane(): Extract<KernelSocketLane, "control" | "inventory_event"> { return this.dependencies.lane ?? "control" }

  private targetRoute(target: RelayTarget): string {
    let serialized = this.targetRoutes.get(target)
    if (serialized === undefined) {
      serialized = JSON.stringify(target)
      this.targetRoutes.set(target, serialized)
    }
    return serialized
  }

  private route(socket: WebSocket, target: RelayTarget): string {
    return `${this.connectionId(socket)} ${this.targetRoute(target)}`
  }

  private connectionId(socket: WebSocket): string {
    let id = this.connectionIds.get(socket)
    if (!id) {
      id = String(++this.nextConnectionId)
      this.connectionIds.set(socket, id)
    }
    return id
  }

  constructor(private readonly dependencies: {
    /** The socket lane this sender writes on; only the control lane's requests are ever replayed. */
    readonly lane?: Extract<KernelSocketLane, "control" | "inventory_event">
    readonly ensureControlSocket: () => Promise<WebSocket>
    readonly controlDaemonPublicKey: () => string | null
    readonly requireRelayTarget: () => RelayTarget
    readonly supportsCommandEnvelope: () => boolean
    readonly localDaemonProtocolVersion?: () => number | undefined
    readonly pendingRequests: BrowserKernelRequestCorrelation
    readonly logTransport: BrowserKernelTransportLog
    /** Arm liveness only after correlation exists and a control frame is written. */
    readonly onRequestWritten?: () => void
    readonly encryptRelayPayload?: RelayPayloadEncryptor
    readonly requestId?: () => string
    readonly commandId?: () => string
    /** Waits between control-socket attempts of a person's input (tests inject it). */
    readonly wait?: (ms: number) => Promise<void>
    /** Clock for a person's input deadline, counted from the moment it was sent (tests inject it). */
    readonly now?: () => number
    /** Install request-bound event keys before writing. On failed writes, undo
     * preparation; restore the previous key only when restoring its pending request. */
    readonly requestPrepared?: (request: unknown, privateKey: CryptoKey) => void | ((restorePrevious: boolean) => void)
    /** Registered displays keep their sender identity through credits/replay. */
    readonly prepareRequestKeypair?: (request: unknown, socket: WebSocket, beforeWrite: () => void) => Promise<RelayKeypair | undefined>
    readonly initialBinding?: (request: unknown) => Promise<InitialRelayBinding | null>
  }) {}

  createCommandIdentity(): BrowserKernelRequestIdentity {
    return {
      commandId: this.dependencies.commandId?.() ?? crypto.randomUUID(),
    }
  }

  canReplayCommands(): boolean {
    return this.dependencies.supportsCommandEnvelope()
  }

  /** automatic Local recovery may move only recoverable reads. */
  canReplayPendingControlRequests(): boolean {
    return this.canReplayCommands()
      && this.dependencies.pendingRequests.list("control").every(isRecoverableControlRequest)
  }

  async send<TResponse>(
    request: unknown,
    options: BrowserKernelRequestOptions = {},
    identity: BrowserKernelRequestIdentity = this.createCommandIdentity(),
  ): Promise<TResponse> {
    return this.streamReads.run(request, identity.commandId, options.signal, () => this.sendNow<TResponse>(request, options, identity))
  }

  private async sendNow<TResponse>(
    request: unknown,
    options: BrowserKernelRequestOptions,
    identity: BrowserKernelRequestIdentity,
  ): Promise<TResponse> {
    if (options.signal?.aborted) {
      throw requestAbortError()
    }
    if (options.beforeSend) this.writeGuards.set(identity.commandId, options.beforeSend)
    let requestId: string | null = null
    let settled = false
    let removeAbortListener = (): void => {}
    let resolveResponse!: (value: TResponse) => void
    let rejectResponse!: (error: Error) => void
    const response = new Promise<TResponse>((resolve, reject) => {
      resolveResponse = (value) => {
        if (settled) return
        settled = true
        removeAbortListener()
        resolve(value)
      }
      rejectResponse = (error) => {
        if (settled) return
        settled = true
        removeAbortListener()
        reject(error)
      }
    })
    if (options.signal) {
      const abort = () => {
        if (requestId) this.dependencies.pendingRequests.delete(requestId)
        rejectResponse(requestAbortError())
      }
      options.signal.addEventListener("abort", abort, { once: true })
      removeAbortListener = () => options.signal?.removeEventListener("abort", abort)
    }
    const inputKey=browserInputOrderingKey(request),orderingKey=inputKey??options.orderingKey
    if (inputKey) this.orderingKeys.set(identity.commandId, inputKey)
    // A person's key expires a fixed time after it was sent: queueing behind earlier keys and slow socket
    // attempts count, so a stale key is never written after connectivity returns.
    const sentAt = this.now(), deadline = sentAt + (options.timeoutMs ?? inputWaitBudgetMs), expired = () => inputKey !== undefined && this.now() > deadline
    if (inputKey) this.inputDeadlines.set(identity.commandId, deadline)
    const prepare = async (): Promise<void> => {
      if (expired()) throw new Error("Browser input expired while waiting for the kernel")
      const initial = this.dependencies.initialBinding ? await this.dependencies.initialBinding(request) : null
      let socket: WebSocket
      try { socket = await (initial?.socket ?? this.dependencies.ensureControlSocket()) } catch (error) {
        if (!inputKey) throw error
        socket = await this.controlSocketAfterFailure(error, options, sentAt)
      }
      if (expired()) throw new Error("Browser input expired while waiting for the kernel")
      if (options.signal?.aborted) throw requestAbortError()
      requireOpenSocket(socket, this.lane)
      const commandId = identity.commandId
      const daemonPublicKey = initial?.publicKey ?? this.dependencies.controlDaemonPublicKey()
      if (!daemonPublicKey) {
        throw new Error("relay daemon public key is missing")
      }
      const keypair = this.dependencies.prepareRequestKeypair ? await this.dependencies.prepareRequestKeypair(request, socket, () => {
        if (options.signal?.aborted) throw requestAbortError()
        options.beforeSend?.({ connectionId: this.connectionId(socket), target: this.dependencies.requireRelayTarget() })
      }) : undefined
      const requestJson = JSON.stringify(request)
      const plaintext = this.dependencies.supportsCommandEnvelope()
        ? (requestJson === undefined
          ? `{"command_id":${JSON.stringify(commandId)}}`
          : `{"command_id":${JSON.stringify(commandId)},"request":${requestJson}}`)
        : requestJson
      // Protocol 627 bounds ciphertext to 12 MiB, including the AES-GCM tag.
      // Refuse before uploading bytes that could only be rejected by the kernel.
      const fastUpperBoundBytes = plaintext.length * 3 + 16
      const ciphertextBytes = fastUpperBoundBytes > 768 * 1024
        ? utf8Encoder.encode(plaintext).byteLength + 16
        : fastUpperBoundBytes
      if (ciphertextBytes > 12 * 1024 * 1024) {
        throw new Error("Prompt and attachments exceed the 12 MiB relay request limit. Attach smaller files or use file.transfer.")
      }
      const protocol = this.dependencies.localDaemonProtocolVersion?.()
      if ((protocol ?? 0) < webFeatureMinimumProtocolVersion
        && ciphertextBytes > 768 * 1024) {
        throw new Error(`Requests above 768 KiB require confirmed kernel protocol ${webFeatureMinimumProtocolVersion} or newer (this kernel: ${protocol ?? "unknown"}). Upgrade or reconnect, or use file.transfer.`)
      }
      const cached=this.identityTransports.get(identity)
      if(cached&&cached.requestJson!==requestJson)throw new Error("Kernel command identity reused for a different request")
      // A protocol-envelope downgrade is a new wire attempt after an explicit
      // rejection. Transport/deadline retries of the same command keep its binding.
      const prior=cached?.plaintext===plaintext?cached:undefined
      requestId=prior?.requestId ?? this.dependencies.requestId?.() ?? `${kernelBrowserRequestIdPrefix(request)}${crypto.randomUUID()}`
      if(prior&&keypair&&keypair.privateKey!==prior.keypair.privateKey)throw new Error("Browser display sender identity changed; reopen the view")
      const encrypted=prior&&prior.daemonPublicKey===daemonPublicKey?prior:prior
        ? {keypair:prior.keypair,payload:await encryptRelayPayloadWithKeypair(daemonPublicKey,prior.keypair,plaintext)}
        : keypair ? {keypair,payload:await encryptRelayPayloadWithKeypair(daemonPublicKey,keypair,plaintext)}
        : await (this.dependencies.encryptRelayPayload ?? encryptRelayPayload)(daemonPublicKey,plaintext)
      if (options.signal?.aborted) throw requestAbortError()
      if (expired()) throw new Error("Browser input expired while waiting for the kernel")
      const prepared={...encrypted,daemonPublicKey,requestId,requestJson,plaintext}
      this.preparedTransports.set(commandId,prepared)
      this.identityTransports.set(identity,prepared)
      const kind = requestKind(request)
      let undoPrepared: void | ((restorePrevious: boolean) => void) = undefined
      try {
        undoPrepared = this.dependencies.requestPrepared?.(request, encrypted.keypair.privateKey)
        this.dependencies.pendingRequests.register({
          lane: this.lane,
          requestId,
          commandId,
          request,
          requestKind: kind,
          resolve: value => {
            if(initial) void initial.admitted.then(ok => { if(ok) resolveResponse(value as TResponse) }).catch(rejectResponse)
            else resolveResponse(value as TResponse)
          },
          reject: error => {
            if(initial) void initial.admitted.then(ok => { if(ok) rejectResponse(error) }).catch(rejectResponse)
            else rejectResponse(error)
          },
          relayPrivateKey: encrypted.keypair.privateKey,
          relayDaemonPublicKey: daemonPublicKey,
          timeoutMs: waitsForKernelAuthorization(request) ? 0 : inputKey ? Math.max(1, deadline - this.now()) : options.timeoutMs ?? requestTimeoutMs,
          timeoutMessage: "kernel request timed out",
          ...(options.expectedFailure ? { expectedFailure: options.expectedFailure } : {}),
        })
        if (options.signal?.aborted) {
          this.dependencies.pendingRequests.delete(requestId)
          throw requestAbortError()
        }
        // Earlier input of this key still pending from a lost connection goes first.
        const lost = inputKey ? this.ordered(inputKey, pending => this.writtenSocket.get(pending.commandId!)?.readyState !== WebSocket.OPEN) : []
        if (lost.length) await this.replayAll(lost, socket)
        if (expired()) throw new Error("Browser input expired while waiting for the kernel")
        requireOpenSocket(socket, this.lane)
        const target = this.dependencies.requireRelayTarget()
        initial?.assertCurrent()
        options.beforeSend?.({ connectionId: this.connectionId(socket), target })
        socket.send(JSON.stringify({
          kind: "client_request",
          request_id: requestId,
          target,
          encrypted_request: encrypted.payload,
        }))
        this.dependencies.onRequestWritten?.()
        this.writtenOn.set(commandId, this.route(socket, target))
        if (!this.writeOrder.has(commandId)) this.writeOrder.set(commandId, ++this.nextWriteOrder)
        this.writtenSocket.set(commandId, socket)
        try { options.onWritten?.() } catch {
          // A notification cannot undo a write or discard its eventual reply.
          this.dependencies.logTransport("warn", "relay_request_write_observer_failed", { requestKind: requestKind(request) })
        }
        this.noteServingTarget(commandId, target)
        if(initial && !await initial.admitted) {
          // A rotated peer cannot decrypt the speculative request. Retire its
          // correlation and retry through the admitted key with the SAME command
          // identity; ordinary replay/idempotence policy remains authoritative.
          // No cached reply can exist for it, so the retry binds a fresh response key.
          undoPrepared?.(false)
          this.dependencies.pendingRequests.delete(requestId)
          this.preparedTransports.delete(commandId)
          this.identityTransports.delete(identity)
          return prepare()
        }
        this.dependencies.logTransport("debug", "relay_request_sent", {
          lane: this.lane,
          requestId,
          commandId,
          requestKind: kind,
          request: safeRequestSummary(request),
        })
      } catch (error) {
        undoPrepared?.(false)
        this.dependencies.pendingRequests.delete(requestId)
        rejectResponse(error instanceof Error ? error : new Error(String(error)))
      }
    }
    try {
      // Preserve physical gesture order through asynchronous encryption. Only
      // preparation/write is serial; responses and display credits stay parallel.
      if (orderingKey) {
        await this.prepareInOrder(orderingKey, prepare)
      } else {
        await prepare()
      }
    } catch (error) {
      rejectResponse(error instanceof Error ? error : new Error(String(error)))
    }
    return response.finally(() => {this.writeGuards.delete(identity.commandId);this.preparedTransports.delete(identity.commandId);this.writtenOn.delete(identity.commandId);this.orderingKeys.delete(identity.commandId);this.inputDeadlines.delete(identity.commandId);this.writeOrder.delete(identity.commandId);this.writtenSocket.delete(identity.commandId)})
  }

  /**
   * Sends a control request and returns the response together with the exact relay
   * target that served it. The target is captured from the frame actually written,
   * so it reflects any control-lane replay/rebind onto a different daemon rather
   * than the target sampled before the request was sent.
   */
  async sendTracked<TResponse>(
    request: unknown,
    options: BrowserKernelRequestOptions = {},
    identity: BrowserKernelRequestIdentity = this.createCommandIdentity(),
  ): Promise<{ readonly response: TResponse; readonly relayTarget: RelayTarget }> {
    this.trackedCommands.add(identity.commandId)
    try {
      const response = await this.send<TResponse>(request, options, identity)
      const relayTarget = this.lastServingTargetByCommand.get(identity.commandId)
      if (!relayTarget) {
        throw new Error("successful kernel request has no recorded relay target")
      }
      return { response, relayTarget }
    } finally {
      this.trackedCommands.delete(identity.commandId)
      this.lastServingTargetByCommand.delete(identity.commandId)
    }
  }

  private noteServingTarget(commandId: string, target: RelayTarget): void {
    if (this.trackedCommands.has(commandId)) {
      this.lastServingTargetByCommand.set(commandId, target)
    }
  }

  // a person's key waits out a relay/kernel blip (up to its own deadline) instead of
  // failing at once. The ordered preparation chain keeps later keys behind it: no holes in typed text.
  private now(): number { return (this.dependencies.now ?? Date.now)() }

  private inputExpired(commandId: string): boolean {
    const deadline = this.inputDeadlines.get(commandId)
    return deadline !== undefined && this.now() > deadline
  }

  private expireInput(pending: PendingControlRequest): false {
    this.dependencies.pendingRequests.delete(pending.requestId)
    pending.reject(new Error("Browser input expired while waiting for the kernel"))
    return false
  }

  private async controlSocketAfterFailure(failure: unknown, options: BrowserKernelRequestOptions, sentAt: number): Promise<WebSocket> {
    const budgetMs = options.timeoutMs ?? inputWaitBudgetMs, wait = this.dependencies.wait ?? (ms => new Promise<void>(resolve => setTimeout(resolve, ms)))
    let waited = 0, error = failure
    // Spent = the waits so far, or the time since the key was sent when that is more (queued behind earlier keys, slow attempts).
    const spent = () => Math.max(waited, this.now() - sentAt)
    for (let step = 250; ; step = Math.min(step * 2, 1000)) {
      if (options.signal?.aborted || (error instanceof Error && /stale/.test(error.message)) || spent() + step > budgetMs) throw error
      await wait(step)
      waited += step
      try { return await this.dependencies.ensureControlSocket() } catch (next) { error = next }
    }
  }

  private async prepareInOrder(key: string, prepare: () => Promise<void>): Promise<void> {
    const previous = this.preparationTails.get(key) ?? Promise.resolve()
    const current = previous.catch(() => undefined).then(prepare)
    const tail = current.then(() => undefined, () => undefined)
    this.preparationTails.set(key, tail)
    try {
      await current
    } finally {
      if (this.preparationTails.get(key) === tail) {
        this.preparationTails.delete(key)
      }
    }
  }

  unreplayedControlRequestCount(interruptedIds?: ReadonlySet<string>): number {
    let total = 0
    for (const pending of this.dependencies.pendingRequests.list("control")) {
      if (pending.commandId && pending.request !== undefined
        && (!interruptedIds || interruptedIds.has(pending.commandId))
        && this.writtenOn.get(pending.commandId) !== this.replayRoute) {
        total += 1
      }
    }
    return total
  }

  private readonly byWriteOrder = (a: { commandId?: string }, b: { commandId?: string }) =>
    (this.writeOrder.get(a.commandId ?? "") ?? Number.MAX_SAFE_INTEGER) - (this.writeOrder.get(b.commandId ?? "") ?? Number.MAX_SAFE_INTEGER)

  /** The written requests of one ordering key, in first-write order. */
  private ordered(key: string, select: (pending: PendingControlRequest) => boolean): PendingControlRequest[] {
    return this.dependencies.pendingRequests.list("control").filter(pending => pending.commandId && this.orderingKeys.get(pending.commandId) === key
      && this.writeOrder.has(pending.commandId) && select(pending)).sort(this.byWriteOrder)
  }

  private async replayAll(requests: PendingControlRequest[], socket: WebSocket): Promise<number> {
    if (!this.dependencies.supportsCommandEnvelope()) return 0
    const daemonPublicKey = this.dependencies.controlDaemonPublicKey()
    if (!daemonPublicKey) throw new Error("relay daemon public key is missing")
    const live = this.route(socket, this.dependencies.requireRelayTarget())
    let replayed = 0
    for (const pending of requests) if (await this.replayOne(pending, socket, daemonPublicKey, live)) replayed += 1
    return replayed
  }

  private async replayOne(pending: PendingControlRequest, socket: WebSocket, daemonPublicKey: string, live: string): Promise<boolean> {
    const commandId = pending.commandId
    if (!commandId || this.writtenOn.get(commandId) === live) {
      return false
    }
    // Kernel command deduplication can return the ORIGINAL request id and
    // encrypted reply. Preserve both correlation and sender key across replay.
    const requestId = pending.requestId
    const prepared = this.preparedTransports.get(commandId)
    if (!prepared) return false
    if (this.inputExpired(commandId)) return this.expireInput(pending)
    // Display credit must still re-register its route and enforce its binding
    // before replay. Registration retains the original sender identity.
    let registeredKeypair: RelayKeypair | undefined
    try {
      registeredKeypair = await this.dependencies.prepareRequestKeypair?.(pending.request,socket,() => {
        this.writeGuards.get(commandId)?.({connectionId:this.connectionId(socket),target:this.dependencies.requireRelayTarget()})
      })
    } catch (error) {
      this.dependencies.pendingRequests.delete(requestId)
      pending.reject(error instanceof Error ? error : new Error(String(error)))
      return false
    }
    if (registeredKeypair && registeredKeypair.privateKey !== prepared.keypair.privateKey) {
      this.dependencies.pendingRequests.delete(requestId)
      pending.reject(new Error("Browser display sender identity changed; reopen the view"))
      return false
    }
    const encrypted = prepared.daemonPublicKey === daemonPublicKey ? prepared : {
      keypair: prepared.keypair,
      payload: await encryptRelayPayloadWithKeypair(
        daemonPublicKey,
        prepared.keypair,
        prepared.requestJson === undefined
          ? `{"command_id":${JSON.stringify(commandId)}}`
          : `{"command_id":${JSON.stringify(commandId)},"request":${prepared.requestJson}}`,
      ),
      daemonPublicKey,
    }
    if (this.inputExpired(commandId)) return this.expireInput(pending)
    requireOpenSocket(socket, "control")
    const rebound = this.dependencies.pendingRequests.rebindTransport(pending.requestId, {
      requestId,
      relayPrivateKey: encrypted.keypair.privateKey,
      relayDaemonPublicKey: daemonPublicKey,
    })
    if (!rebound) {
      return false
    }
    let target: RelayTarget
    let undoPrepared: void | ((restorePrevious: boolean) => void) = undefined
    try {
      undoPrepared = this.dependencies.requestPrepared?.(pending.request, encrypted.keypair.privateKey)
      requireOpenSocket(socket, "control")
      target = this.dependencies.requireRelayTarget()
      this.writeGuards.get(commandId)?.({ connectionId: this.connectionId(socket), target })
      socket.send(JSON.stringify({
        kind: "client_request",
        request_id: requestId,
        target,
        encrypted_request: encrypted.payload,
      }))
      this.dependencies.onRequestWritten?.()
      this.writtenOn.set(commandId, this.route(socket, target))
      this.writtenSocket.set(commandId, socket)
    } catch (error) {
      undoPrepared?.(!this.writeGuards.has(commandId))
      if (this.writeGuards.has(commandId)) {
        this.dependencies.pendingRequests.delete(requestId)
        pending.reject(error instanceof Error ? error : new Error(String(error)))
        return false
      }
      this.dependencies.pendingRequests.rebindTransport(requestId, {
        requestId: pending.requestId,
        relayPrivateKey: pending.relayPrivateKey,
        relayDaemonPublicKey: pending.relayDaemonPublicKey,
      })
      throw error
    }
    this.noteServingTarget(commandId, target)
    this.dependencies.logTransport("info", "relay_request_replayed", {
      lane: "control",
      requestId,
      previousRequestId: pending.requestId,
      commandId,
      requestKind: pending.requestKind,
      replayCount: 1,
    })
    return true
  }

  async replayPendingControlRequests(interruptedIds?: ReadonlySet<string>): Promise<number> {
    this.dependencies.pendingRequests.rejectWhere(
      pending => pending.lane === "control" && waitsForKernelAuthorization(pending.request)
        && (!interruptedIds || interruptedIds.has(pending.commandId ?? pending.requestId)),
      "Connection changed while awaiting kernel authorization. Review the request before trying again; it was not replayed.",
    )
    // A join can change the very link carrying its reply. Read status before another attempt.
    this.dependencies.pendingRequests.rejectWhere(pending => {
      const command = (pending.request as { Device?: { command?: { op?: string; action?: string } } } | undefined)?.Device?.command
      return pending.lane === "control" && command?.op === "wifi" && command.action === "connect"
        && (!interruptedIds || interruptedIds.has(pending.commandId ?? pending.requestId))
    }, "The connection changed. Check Wi-Fi status before trying again.")
    // An in-flight App view lease heartbeat is ephemeral: replaying it after an outage can hit a
    // reaped view with user_domain_not_granted while AppViewSession reconciles via ListUserAppViews.
    this.dependencies.pendingRequests.rejectWhere(pending => {
      const call = (pending.request as { CallUserAppView?: { method?: string } } | undefined)?.CallUserAppView
      return pending.lane === "control" && call?.method === "chariox.lease"
        && (!interruptedIds || interruptedIds.has(pending.commandId ?? pending.requestId))
    }, "Connection changed while renewing App view lease.")
    // Protocol 409 acceptance releases a one-shot payload. A lost reply must
    // never cause a new take, even when other control commands can replay.
    this.dependencies.pendingRequests.rejectWhere(
      pending => pending.lane === "control" && pending.requestKind === "AcceptAppHostAction"
        && (!interruptedIds || interruptedIds.has(pending.commandId ?? pending.requestId)),
      "Connection changed while accepting the App request. No action was taken here. Review the current request; acceptance is never replayed.",
    )
    // shared display opens/resumes allocate a fresh delivery grant.
    // A lost reply is uncertain; the current Room binding must be admitted again.
    this.dependencies.pendingRequests.rejectWhere(pending=>{
      const request=pending.request as {GetSliceDisplayEndpoint?:{shared_display?:unknown};KernelBrowser?:{command?:{op?:string}}}|undefined
      return pending.lane==="control" && !!pending.commandId && this.writtenOn.has(pending.commandId)
        && (!interruptedIds || interruptedIds.has(pending.commandId))
        && (!!request?.GetSliceDisplayEndpoint?.shared_display || ["display_suspend","display_resume"].includes(request?.KernelBrowser?.command?.op??""))
    },"Room display connection changed while delivery was being admitted; reopen the Room display")
    // These commands have no transport replay guarantee. A lost reply is an
    // explicit failure, never permission to issue a second mutation.
    this.dependencies.pendingRequests.rejectWhere(
      pending => pending.lane === "control"
        && (pending.requestKind === "ControlAppWorker" || pending.requestKind === "UninstallApp" || pending.requestKind === "OwnerVault"),
      "Connection changed before the kernel confirmed this command. It was not replayed. Check the result before trying again.",
    )
    if (!this.dependencies.supportsCommandEnvelope()) {
      return 0
    }
    const pendingRequests = this.dependencies.pendingRequests
      .list("control")
      .filter((pending) => pending.commandId && pending.request !== undefined
        && (!interruptedIds || interruptedIds.has(pending.commandId)))
    if (pendingRequests.length === 0) {
      return 0
    }
    const socket = await this.dependencies.ensureControlSocket()
    requireOpenSocket(socket, "control")
    const daemonPublicKey = this.dependencies.controlDaemonPublicKey()
    if (!daemonPublicKey) {
      throw new Error("relay daemon public key is missing")
    }
    const live = this.route(socket, this.dependencies.requireRelayTarget())
    this.replayRoute = live

    let replayed = 0
    const keys = new Set<string>()
    for (const pending of pendingRequests.sort(this.byWriteOrder)) {
      // A person's ordered input replays in its key's chain, never behind a later write of that key.
      const key = pending.commandId ? this.orderingKeys.get(pending.commandId) : undefined
      if (key) keys.add(key)
      else if (await this.replayOne(pending, socket, daemonPublicKey, live)) replayed += 1
    }
    for (const key of keys) await this.prepareInOrder(key, async () => { replayed += await this.replayAll(this.ordered(key, pending => !interruptedIds || interruptedIds.has(pending.commandId!)), socket) })
    return replayed
  }
}

function requestAbortError(): DOMException {
  return new DOMException("kernel request was cancelled", "AbortError")
}

function requireOpenSocket(socket: WebSocket, lane: KernelSocketLane): void {
  if (socket.readyState !== WebSocket.OPEN) {
    throw new Error(`kernel ${lane} socket is not open`)
  }
}
