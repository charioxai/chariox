// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import type { DecryptableRelayPayload } from "./relay-crypto.js"
import { decryptRelayEvent } from "./relay-crypto.js"
import {
  type BrowserKernelRequestCorrelation,
  type PendingKernelRequest,
  type RelayRequestError,
} from "./browser-kernel-request-correlation.js"
import { BrowserKernelRequestError } from "./browser-kernel-errors.js"
import type { RelayResponseFrame } from "./browser-kernel-transport.js"

type BrowserKernelTransportLog = (
  level: "debug" | "info" | "warn",
  event: string,
  fields: Record<string, unknown>,
) => void

/** The decoded reply: a mirror packet's bytes stay bytes instead of going through a JSON text. */
type RelayPayloadDecryptor = (
  privateKey: CryptoKey,
  payload: DecryptableRelayPayload,
) => Promise<unknown>

const maxRefusalStreaks = 64

export class BrowserKernelRelayResponseHandler {
  private readonly decryptPayload: RelayPayloadDecryptor
  private readonly nowMs: () => number
  /** Failures of a request kind that the kernel keeps refusing, counted per identical refusal: the first one warns, the rest are counted. */
  private readonly refusals = new Map<string, { readonly requestKind: string; failures: number }>()

  constructor(private readonly dependencies: {
    readonly pendingRequests: BrowserKernelRequestCorrelation
    readonly logTransport: BrowserKernelTransportLog
    readonly recoverRelayRequest?: (
      pending: PendingKernelRequest,
      error: RelayRequestError,
    ) => Promise<boolean>
    readonly decryptPayload?: RelayPayloadDecryptor
    readonly nowMs?: () => number
  }) {
    this.decryptPayload = dependencies.decryptPayload ?? decryptRelayEvent
    this.nowMs = dependencies.nowMs ?? (() => Date.now())
  }

  async handle(frame: RelayResponseFrame): Promise<void> {
    const expected = this.dependencies.pendingRequests.peek(frame.request_id)
    if (frame.encrypted_response && expected && (!expected.relayDaemonPublicKey
      || frame.encrypted_response.sender_public_key !== expected.relayDaemonPublicKey)) {
      this.dependencies.logTransport("warn", "relay_response_peer_mismatch", {requestId: frame.request_id})
      return
    }
    const pending = this.dependencies.pendingRequests.take(frame.request_id)
    if (!pending) {
      this.dependencies.logTransport("debug", "relay_response_unmatched_request", {
        requestId: frame.request_id,
        hasError: Boolean(frame.error),
        hasEncryptedResponse: Boolean(frame.encrypted_response),
      })
      return
    }
    const rttMs = Math.max(0, this.nowMs() - pending.createdAtMs)
    if (frame.error) {
      const expectedFailure = pending.expectedFailure
      if (expectedFailure && (expectedFailure instanceof RegExp
        ? expectedFailure.test(frame.error.message)
        : expectedFailure(frame.error.message, frame.error.code))) {
        this.dependencies.logTransport("debug", "relay_request_answered_with_expected_failure", { lane: pending.lane, requestId: pending.requestId, requestKind: pending.requestKind, rttMs })
        pending.reject(new BrowserKernelRequestError(frame.error))
        return
      }
      const refusal = this.countRefusal(pending.requestKind, frame.error)
      if (refusal > 1) {
        this.dependencies.logTransport("debug", "relay_request_failed_again", { lane: pending.lane, requestId: pending.requestId, requestKind: pending.requestKind, failures: refusal })
      } else {
        this.dependencies.logTransport("warn", "relay_request_failed", {
          lane: pending.lane,
          requestId: pending.requestId,
          commandId: pending.commandId ?? null,
          requestKind: pending.requestKind,
          ageMs: rttMs,
          rttMs,
          code: frame.error.code ?? null,
          retryable: frame.error.retryable === true,
          message: frame.error.message,
        })
      }
      if (await this.dependencies.recoverRelayRequest?.(pending, frame.error)) {
        return
      }
      pending.reject(new BrowserKernelRequestError(frame.error))
      return
    }
    if (!pending.relayPrivateKey || !frame.encrypted_response) {
      this.dependencies.logTransport("warn", "relay_request_empty_response", {
        lane: pending.lane,
        requestId: pending.requestId,
        commandId: pending.commandId ?? null,
        requestKind: pending.requestKind,
        ageMs: rttMs,
        rttMs,
      })
      pending.reject(new Error("kernel response envelope was empty"))
      return
    }
    try {
      const response = await this.decryptPayload(pending.relayPrivateKey, frame.encrypted_response)
      this.dependencies.logTransport("debug", "relay_request_succeeded", {
        lane: pending.lane,
        requestId: pending.requestId,
        commandId: pending.commandId ?? null,
        requestKind: pending.requestKind,
        ageMs: rttMs,
        rttMs,
      })
      this.logRecovery(pending.requestKind)
      pending.resolve(response)
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error)
      this.dependencies.logTransport("warn", "relay_request_decode_failed", {
        lane: pending.lane,
        requestId: pending.requestId,
        commandId: pending.commandId ?? null,
        requestKind: pending.requestKind,
        ageMs: rttMs,
        rttMs,
        message,
      })
      pending.reject(error instanceof Error ? error : new Error(message))
    }
  }

  private countRefusal(requestKind: string, error: RelayRequestError): number {
    const code = error.code ?? null
    const codeKey = code === null ? "n" : `s${code.length}:${code}`
    const key = `${requestKind.length}:${requestKind}|${codeKey}|${error.message}`
    const refusal = this.refusals.get(key) ?? { requestKind, failures: 0 }
    refusal.failures += 1
    this.refusals.set(key, refusal)
    // Messages that carry ids never repeat; keep the newest few streaks only.
    if (this.refusals.size > maxRefusalStreaks) this.refusals.delete(this.refusals.keys().next().value!)
    return refusal.failures
  }

  private logRecovery(requestKind: string): void {
    if (this.refusals.size === 0) return
    for (const [key, refusal] of this.refusals) {
      if (refusal.requestKind !== requestKind) continue
      this.refusals.delete(key)
      this.dependencies.logTransport("info", "relay_request_recovered", { requestKind, failures: refusal.failures })
    }
  }
}
