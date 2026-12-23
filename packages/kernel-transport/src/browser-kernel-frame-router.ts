// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import { receivedOpaqueRelayFrame } from "./browser-relay-frame-transport.js"
import { stampDisplayReceive } from "./browser-display-receive-timing.js"
import type { KernelSocketLane } from "./browser-kernel-request-correlation.js"
import {
  parseFrame,
  type RelayCloseFrame,
  type RelayConnectedFrame,
  type RelayEventFrame,
  type RelayResponseFrame,
  type SocketCloseDiagnostic,
} from "./browser-kernel-transport.js"

type BrowserKernelTransportLog = (
  level: "debug" | "info" | "warn",
  event: string,
  fields: Record<string, unknown>,
) => void

export class BrowserKernelFrameRouter {
  constructor(private readonly dependencies: {
    readonly handleRelayEvent: (frame: RelayEventFrame, lane: KernelSocketLane) => Promise<void>
    readonly handleRelayResponse: (frame: RelayResponseFrame) => Promise<void>
    readonly handleRelayConnected?: (frame: RelayConnectedFrame, lane: KernelSocketLane) => boolean
    readonly handleSocketClosed: (
      lane: KernelSocketLane,
      message: string,
      diagnostic?: SocketCloseDiagnostic,
    ) => void
    readonly rejectPending: (message: string, lane?: KernelSocketLane) => void
    readonly pendingCount: (lane?: KernelSocketLane) => number
    readonly logTransport: BrowserKernelTransportLog
  }) {}

  async handle(data: unknown, lane: KernelSocketLane, receivedAt?: number): Promise<void> {
    const opaque = receivedOpaqueRelayFrame(data)
    const frame = opaque ?? parseFrame<RelayResponseFrame | RelayEventFrame | RelayCloseFrame | RelayConnectedFrame>(data)
    if (!frame) {
      this.rejectInvalidFrame(lane, null)
      return
    }
    if (frame.kind === "client_connected" && this.dependencies.handleRelayConnected?.(frame, lane)) return
    if (isRelayCloseFrame(frame)) {
      this.dependencies.logTransport("warn", "relay_websocket_close_frame", {
        lane,
        reason: frame.reason,
        kernelReload: frame.kernel_reload === true,
        pendingRequestCount: this.dependencies.pendingCount(lane),
      })
      this.dependencies.handleSocketClosed(lane, frame.reason, frame.kernel_reload === true ? { kernelReload: true } : undefined)
      return
    }
    const event = opaque?.kind === "client_event" ? opaque : isRelayEventFrame(frame) ? frame : null
    if (event) {
      stampDisplayReceive(event, receivedAt)
      await this.dependencies.handleRelayEvent(event, lane)
      return
    }
    if (isRelayResponseFrame(frame)) {
      await this.dependencies.handleRelayResponse(frame)
      return
    }
    this.rejectInvalidFrame(lane, frame)
  }

  private rejectInvalidFrame(
    lane: KernelSocketLane,
    frame: { readonly kind?: unknown } | null,
  ): void {
    this.dependencies.logTransport("warn", "relay_websocket_invalid_frame", {
      lane,
      frameKind: typeof frame?.kind === "string" ? frame.kind : null,
    })
    this.dependencies.rejectPending("invalid kernel websocket frame", lane)
  }
}

function isRelayCloseFrame(frame: unknown): frame is RelayCloseFrame {
  const candidate = frameRecord(frame)
  return candidate?.kind === "close" && typeof candidate.reason === "string"
}

function isRelayEventFrame(frame: unknown): frame is RelayEventFrame {
  const candidate = frameRecord(frame)
  return candidate?.kind === "client_event"
    && isNonEmptyString(candidate.subscription_id)
    && isRelayEventId(candidate.event_id)
    && isEncryptedRelayPayload(candidate.encrypted_event)
}

function isRelayResponseFrame(frame: unknown): frame is RelayResponseFrame {
  const candidate = frameRecord(frame)
  const hasError = candidate?.error !== null && candidate?.error !== undefined
  const hasEncryptedResponse = candidate?.encrypted_response !== null && candidate?.encrypted_response !== undefined
  return candidate?.kind === "client_response"
    && isNonEmptyString(candidate.request_id)
    && hasError !== hasEncryptedResponse
    && (
      candidate.error === null
      || candidate.error === undefined
      || isRelayRequestError(candidate.error)
    )
    && (
      candidate.encrypted_response === null
      || candidate.encrypted_response === undefined
      || isEncryptedRelayPayload(candidate.encrypted_response)
    )
}

function frameRecord(value: unknown): Record<string, unknown> | null {
  return value && typeof value === "object" ? value as Record<string, unknown> : null
}

function isEncryptedRelayPayload(value: unknown): boolean {
  if (!value || typeof value !== "object") {
    return false
  }
  const payload = value as Record<string, unknown>
  return isNonEmptyString(payload.sender_public_key)
    && isNonEmptyString(payload.nonce)
    && (isNonEmptyString(payload.ciphertext) || payload.ciphertext instanceof Uint8Array && payload.ciphertext.byteLength >= 16)
}

function isRelayRequestError(value: unknown): boolean {
  if (!value || typeof value !== "object") {
    return false
  }
  const error = value as Record<string, unknown>
  return typeof error.message === "string"
    && (error.code === undefined || error.code === null || typeof error.code === "string")
    && (error.retryable === undefined || typeof error.retryable === "boolean")
}

function isRelayEventId(value: unknown): boolean {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0
}

function isNonEmptyString(value: unknown): value is string {
  return typeof value === "string" && value.length > 0
}
