// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
export type KernelSocketLane = "control" | "event" | "inventory_event"

export type RelayRequestError = {
  readonly message: string
  readonly code?: string | null
  readonly retryable?: boolean
}

export type ExpectedRelayFailure = RegExp | ((message: string, code?: string | null) => boolean)

export type PendingKernelRequest = {
  readonly lane: KernelSocketLane
  readonly requestId: string
  readonly commandId?: string
  readonly request?: unknown
  readonly requestKind: string
  readonly createdAtMs: number
  readonly timeoutMs: number
  readonly timeoutMessage: string
  /** A failure the caller handles is an answer, not a transport problem. */
  readonly expectedFailure?: ExpectedRelayFailure
  readonly resolve: (value: unknown) => void
  readonly reject: (error: Error) => void
  readonly timeout: ReturnType<typeof setTimeout> | null
  relayPrivateKey: CryptoKey | null
  relayDaemonPublicKey?: string | null
}

export type PendingKernelRequestInput = Omit<PendingKernelRequest, "createdAtMs" | "timeout"> & {
  readonly createdAtMs?: number
}

export type PendingKernelRequestLog = (pending: PendingKernelRequest) => void
export type PendingKernelRequestPredicate = (pending: PendingKernelRequest) => boolean

// A response still arriving on its lane keeps its request alive: a 3 MB catalog needs about 50 s at 512 kbit/s.
// The deadline then applies to the silence after the last bytes. One hard cap bounds a transfer that never ends.
const progressRecheckMs = 1_000
const progressExtensionCapMs = 10 * 60_000

export type BrowserKernelRequestCorrelationOptions = {
  /** True while a response for this lane is arriving in pieces. */
  readonly receiving?: (lane: KernelSocketLane) => boolean
}

export class BrowserKernelRequestCorrelation {
  private readonly pending = new Map<string, PendingKernelRequest>()

  constructor(private readonly options: BrowserKernelRequestCorrelationOptions = {}) {}

  register(input: PendingKernelRequestInput): void {
    const existing = this.pending.get(input.requestId)
    if (existing) {
      if (existing.timeout) clearTimeout(existing.timeout)
      existing.reject(new Error("kernel request replaced by duplicate request id"))
    }
    const timeout = this.requestTimeout(
      input.requestId,
      input.timeoutMs,
      input.timeoutMessage,
      input.reject,
    )
    this.pending.set(input.requestId, {
      lane: input.lane,
      requestId: input.requestId,
      commandId: input.commandId,
      request: input.request,
      requestKind: input.requestKind,
      createdAtMs: input.createdAtMs ?? Date.now(),
      timeoutMs: input.timeoutMs,
      timeoutMessage: input.timeoutMessage,
      ...(input.expectedFailure ? { expectedFailure: input.expectedFailure } : {}),
      resolve: input.resolve,
      reject: input.reject,
      timeout,
      relayPrivateKey: input.relayPrivateKey,
      relayDaemonPublicKey: input.relayDaemonPublicKey,
    })
  }

  delete(requestId: string): void {
    const pending = this.pending.get(requestId)
    if (!pending) {
      return
    }
    if (pending.timeout) clearTimeout(pending.timeout)
    this.pending.delete(requestId)
  }

  peek(requestId: string): PendingKernelRequest | null {
    return this.pending.get(requestId) ?? null
  }

  take(requestId: string): PendingKernelRequest | null {
    const pending = this.pending.get(requestId)
    if (!pending) {
      return null
    }
    if (pending.timeout) clearTimeout(pending.timeout)
    this.pending.delete(requestId)
    return pending
  }

  count(lane?: KernelSocketLane): number {
    if (!lane) return this.pending.size
    let total = 0
    for (const pending of this.pending.values()) {
      if (pending.lane === lane) total += 1
    }
    return total
  }

  list(lane?: KernelSocketLane): PendingKernelRequest[] {
    if (!lane) return Array.from(this.pending.values())
    const matching: PendingKernelRequest[] = []
    for (const pending of this.pending.values()) {
      if (pending.lane === lane) matching.push(pending)
    }
    return matching
  }

  rebindTransport(
    requestId: string,
    next: { readonly requestId: string; readonly relayPrivateKey: CryptoKey | null; readonly relayDaemonPublicKey?: string | null },
  ): PendingKernelRequest | null {
    const pending = this.pending.get(requestId)
    if (!pending) {
      return null
    }
    this.pending.delete(requestId)
    if (pending.timeout) clearTimeout(pending.timeout)
    const existing = this.pending.get(next.requestId)
    if (existing) {
      this.pending.delete(next.requestId)
      if (existing.timeout) clearTimeout(existing.timeout)
      existing.reject(new Error("kernel request replaced by duplicate request id"))
    }
    const remainingTimeoutMs = pending.timeoutMs === 0 ? 0 : Math.max(
      1,
      pending.timeoutMs - Math.max(0, Date.now() - pending.createdAtMs),
    )
    const rebound = {
      ...pending,
      requestId: next.requestId,
      relayPrivateKey: next.relayPrivateKey,
      relayDaemonPublicKey: next.relayDaemonPublicKey,
      timeout: this.requestTimeout(
        next.requestId,
        remainingTimeoutMs,
        pending.timeoutMessage,
        pending.reject,
      ),
    }
    this.pending.set(next.requestId, rebound)
    return rebound
  }

  rejectAll(message: string, lane?: KernelSocketLane, log?: PendingKernelRequestLog): void {
    const entries: PendingKernelRequest[] = []
    for (const pending of this.pending.values()) {
      if (!lane || pending.lane === lane) entries.push(pending)
    }
    for (const pending of entries) {
      this.pending.delete(pending.requestId)
      if (pending.timeout) clearTimeout(pending.timeout)
      log?.(pending)
      pending.reject(new Error(message))
    }
  }

  rejectWhere(predicate: PendingKernelRequestPredicate, message: string, log?: PendingKernelRequestLog): number {
    const entries: PendingKernelRequest[] = []
    for (const pending of this.pending.values()) {
      if (predicate(pending)) entries.push(pending)
    }
    for (const pending of entries) {
      this.pending.delete(pending.requestId)
      if (pending.timeout) clearTimeout(pending.timeout)
      log?.(pending)
      pending.reject(new Error(message))
    }
    return entries.length
  }

  private requestTimeout(
    requestId: string,
    timeoutMs: number,
    timeoutMessage: string,
    reject: (error: Error) => void,
  ): ReturnType<typeof setTimeout> | null {
    if (timeoutMs === 0) return null
    return setTimeout(() => this.expire(requestId, timeoutMessage, reject), timeoutMs)
  }

  private expire(requestId: string, timeoutMessage: string, reject: (error: Error) => void): void {
    const pending = this.pending.get(requestId)
    if (pending && this.options.receiving?.(pending.lane) && Date.now() - pending.createdAtMs < progressExtensionCapMs) {
      this.pending.set(requestId, { ...pending, timeout: setTimeout(() => this.expire(requestId, timeoutMessage, reject), progressRecheckMs) })
      return
    }
    this.pending.delete(requestId)
    reject(new Error(timeoutMessage))
  }
}

const allowedKernelBrowserSummaryOps = new Set([
  "state", "open", "navigate", "close", "stop", "input",
  "display_capture", "display_subscribe", "display_next", "display_ack",
  "mirror_subscribe", "mirror_next", "mirror_close", "mirror_input",
])
const kernelBrowserSummaryKeys = ["wire", "after_sequence", "wait_ms"] as const

export function requestKind(request: unknown): string {
  if (!request || typeof request !== "object") {
    return "unknown"
  }
  for (const key in request as Record<string, unknown>) {
    if (Object.hasOwn(request as object, key)) {
      return key
    }
  }
  return "unknown"
}

export function safeRequestSummary(request: unknown): Record<string, unknown> | null {
  if (!request || typeof request !== "object") {
    return null
  }
  const envelope = request as Record<string, unknown>
  if(envelope.KernelBrowser&&typeof envelope.KernelBrowser==='object'){
    const command=(envelope.KernelBrowser as {command?:Record<string,unknown>}).command
    if(command&&typeof command.op==='string'&&allowedKernelBrowserSummaryOps.has(command.op)){
      const summary:Record<string,unknown>={op:command.op}
      for(const key of kernelBrowserSummaryKeys)if(Number.isSafeInteger(command[key])&&Number(command[key])>=0)summary[key]=command[key]
      return summary
    }
    return null
  }
  if (envelope.CreateSession && typeof envelope.CreateSession === "object") {
    const payload = envelope.CreateSession as Record<string, unknown>
    const defaults = payload.agent_defaults && typeof payload.agent_defaults === "object"
      ? payload.agent_defaults as Record<string, unknown>
      : {}
    return {
      workspace_id: payload.workspace_id ?? null,
      worktree_id: payload.worktree_id ?? null,
      has_alias: typeof payload.alias === "string" && payload.alias.trim().length > 0,
      provider: defaults.provider ?? null,
      model: defaults.model ?? null,
      effort: defaults.effort ?? null,
      execution_mode: defaults.execution_mode ?? null,
      permission_level: defaults.permission_level ?? null,
    }
  }
  if (envelope.AttachToSession && typeof envelope.AttachToSession === "object") {
    const payload = envelope.AttachToSession as Record<string, unknown>
    return {
      session_id: payload.session_id ?? null,
      capability_level: payload.capability_level ?? null,
    }
  }
  if (envelope.CreateWorkspaceDirectory && typeof envelope.CreateWorkspaceDirectory === "object") {
    const payload = envelope.CreateWorkspaceDirectory as Record<string, unknown>
    return { directory: payload.directory ?? payload.path ?? null }
  }
  if (envelope.RunAgentUtility && typeof envelope.RunAgentUtility === "object") {
    const payload = envelope.RunAgentUtility as Record<string, unknown>
    return {
      session_id: payload.session_id ?? null,
      agent_id: payload.agent_id ?? null,
      kind: payload.kind ?? null,
    }
  }
  if (envelope.CreateWorkspaceWorktree && typeof envelope.CreateWorkspaceWorktree === "object") {
    const payload = envelope.CreateWorkspaceWorktree as Record<string, unknown>
    return { directory: payload.directory ?? payload.path ?? null }
  }
  if (envelope.DeleteWorkspaceWorktree && typeof envelope.DeleteWorkspaceWorktree === "object") {
    const payload = envelope.DeleteWorkspaceWorktree as Record<string, unknown>
    return { worktree_id: payload.worktree_id ?? null, force: payload.force ?? false }
  }
  return null
}

export function relayRequestErrorMessage(error: RelayRequestError): string {
  const suffix = [
    error.code ? `code=${error.code}` : null,
    error.retryable === true ? "retryable=true" : error.retryable === false ? "retryable=false" : null,
  ].filter(Boolean).join(" ")
  return suffix.length > 0 ? `${error.message} (${suffix})` : error.message
}
