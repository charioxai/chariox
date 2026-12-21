import type { KernelSocketLane } from "./kernel-transport-frames.js"
import type { EncryptedRelayPayload } from "./kernel-transport-frames.js"
import { LocalIpcError } from "./local-ipc-error.js"

export type PendingKernelRequest = {
  resolve: (value: unknown) => void
  reject: (error: LocalIpcError) => void
  timeout: NodeJS.Timeout | null
  relayDecryptResponse: ((payload: EncryptedRelayPayload) => string) | null
  lane: KernelSocketLane
  socket?: object | undefined
  stallTimeoutMs: number
  deadlineMs: number
}

export type RegisteredKernelRequest<TResponse> = {
  readonly promise: Promise<TResponse>
  readonly setRelayDecryptResponse: (decryptResponse: (payload: EncryptedRelayPayload) => string) => void
  readonly reject: (error: LocalIpcError) => void
}

const MAX_TIMEOUT_MS = 2_147_483_647

export class KernelPendingRequestRegistry {
  private readonly pending = new Map<string, PendingKernelRequest>()

  constructor(private readonly timeoutMs: number) {}

  register<TResponse>(
    requestId: string,
    lane: KernelSocketLane,
    timeoutMs = this.timeoutMs,
    maximumWaitMs = timeoutMs,
    socket?: object,
  ): RegisteredKernelRequest<TResponse> {
    if (typeof requestId !== "string" || !requestId) {
      throw new Error("requestId must be a non-empty string")
    }
    if (this.pending.has(requestId)) {
      throw new Error(`duplicate pending kernel request: ${requestId}`)
    }
    if (!Number.isFinite(timeoutMs) || timeoutMs < 0) {
      throw new Error("timeoutMs must be a non-negative finite number")
    }
    if (!Number.isFinite(maximumWaitMs) || maximumWaitMs < 0) {
      throw new Error("maximumWaitMs must be a non-negative finite number")
    }

    let entry!: PendingKernelRequest
    const promise = new Promise<TResponse>((resolve, reject) => {
      // Zero disables the response timer for kernel-owned authorization waits.
      entry = {
        resolve: resolve as (value: unknown) => void,
        reject,
        timeout: null,
        relayDecryptResponse: null,
        lane,
        socket,
        stallTimeoutMs: timeoutMs,
        deadlineMs: Date.now() + Math.max(timeoutMs, maximumWaitMs),
      }
      this.pending.set(requestId, entry)
      if (timeoutMs !== 0) this.armTimeout(requestId, entry)
    })

    return {
      promise,
      setRelayDecryptResponse: (decryptResponse) => {
        if (this.pending.get(requestId) === entry) {
          entry.relayDecryptResponse = decryptResponse
        }
      },
      reject: (error) => {
        if (this.pending.get(requestId) !== entry) {
          return
        }
        const pending = this.take(requestId)
        if (pending) {
          pending.reject(error)
        }
      },
    }
  }

  // MP-08 / MP-10 / MP-11: chunks precede encrypted request correlation.
  // Validated progress refreshes only this socket's stall timers (never
  // another concurrent/draining carrier's), never the absolute request
  // deadline or kernel-owned authorization waits.
  noteTransportProgress(lane: KernelSocketLane, socket?: object): void {
    for (const [requestId, pending] of this.pending) {
      if (
        pending.lane === lane
        && pending.stallTimeoutMs !== 0
        && (!socket || !pending.socket || pending.socket === socket)
      ) {
        if (pending.timeout) clearTimeout(pending.timeout)
        this.armTimeout(requestId, pending)
      }
    }
  }

  private armTimeout(
    requestId: string,
    pending: PendingKernelRequest,
    fireAtMs = Math.min(Date.now() + pending.stallTimeoutMs, pending.deadlineMs),
  ): void {
    const remainingMs = Math.max(0, fireAtMs - Date.now())
    const delayMs = Math.min(remainingMs, MAX_TIMEOUT_MS)
    pending.timeout = setTimeout(() => {
      if (this.pending.get(requestId) !== pending) return
      if (Date.now() < fireAtMs) {
        this.armTimeout(requestId, pending, fireAtMs)
        return
      }
      this.pending.delete(requestId)
      pending.reject(new LocalIpcError("handle kernel response", "timed out", "request_timeout", true))
    }, delayMs)
  }

  take(requestId: string, socket?: object): PendingKernelRequest | null {
    const pending = this.pending.get(requestId)
    if (!pending) {
      return null
    }
    if (socket !== undefined && pending.socket !== undefined && pending.socket !== socket) {
      return null
    }
    if (pending.timeout) clearTimeout(pending.timeout)
    this.pending.delete(requestId)
    return pending
  }

  hasPending(lane: KernelSocketLane): boolean {
    for (const pending of this.pending.values()) {
      if (pending.lane === lane) return true
    }
    return false
  }

  hasPendingForSocket(socket: object): boolean {
    for (const pending of this.pending.values()) {
      if (pending.socket === socket) return true
    }
    return false
  }

  rejectForSocket(socket: object, message: string, code = "connection_closed"): void {
    const pendingEntries = Array.from(this.pending.entries())
      .filter(([, pending]) => pending.socket === socket)
    for (const [requestId] of pendingEntries) {
      this.pending.delete(requestId)
    }
    for (const [, pending] of pendingEntries) {
      if (pending.timeout) clearTimeout(pending.timeout)
      pending.reject(new LocalIpcError("kernel websocket", message, code, true))
    }
  }

  rejectMatching(message: string, lane?: KernelSocketLane, socket?: object): void {
    const pendingEntries = Array.from(this.pending.entries())
      .filter(([, pending]) => (!lane || pending.lane === lane) && (!socket || pending.socket === socket))
    for (const [requestId] of pendingEntries) {
      this.pending.delete(requestId)
    }
    for (const [, pending] of pendingEntries) {
      if (pending.timeout) clearTimeout(pending.timeout)
      pending.reject(new LocalIpcError("kernel websocket", message, "connection_closed", true))
    }
  }
}
