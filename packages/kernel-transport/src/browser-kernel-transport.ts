// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import { parseInstant } from "@chariox/time"

import type { DecryptableRelayPayload } from "./relay-crypto.js"
import type { RelayRequestError } from "./browser-kernel-request-correlation.js"

export type RelayTarget = {
  readonly daemon_id?: string | null
}

export type RelayIceServer = {
  readonly urls: readonly string[]
  readonly username?: string
  readonly credential?: string
  readonly expires_at_ms?: number
}

export type RelayConnectedFrame = {
  readonly kind: "client_connected"
  readonly target: RelayTarget
  readonly daemon_public_key: string
  readonly ice_servers?: readonly RelayIceServer[]
}

export type RelayCloseFrame = {
  readonly kind: "close"
  readonly reason: string
  /** The kernel left for a hot reload and is back on the relay within about a second. */
  readonly kernel_reload?: boolean
}

export type RelayResponseFrame = {
  readonly kind: "client_response"
  readonly request_id: string
  readonly encrypted_response: DecryptableRelayPayload | null
  readonly error: RelayRequestError | null
}

export type RelayEventFrame = {
  readonly kind: "client_event"
  readonly subscription_id: string
  readonly event_id: number
  readonly encrypted_event: DecryptableRelayPayload
}

export type SocketCloseDiagnostic = {
  readonly code?: number
  readonly reason?: string
  readonly wasClean?: boolean
  readonly readyState?: number
  readonly kernelReload?: boolean
}

export function parseFrame<T>(data: unknown): T | null {
  try {
    return JSON.parse(typeof data === "string" ? data : String(data)) as T
  } catch {
    return null
  }
}

/** A relay URL for logs: no query, which may carry a capability, and never the raw text of a URL that does not parse. */
export function redactedRelayUrl(value: string): string {
  try {
    const url = new URL(value)
    return `${url.protocol}//${url.host}${url.pathname}`
  } catch {
    return "[invalid relay URL]"
  }
}

export function relayTokenExpiresAtMs(value: string): number {
  return parseInstant(value)?.getTime() ?? 0
}

export function closeDiagnostic(event: CloseEvent, socket: WebSocket): SocketCloseDiagnostic {
  return {
    code: event.code,
    reason: event.reason,
    wasClean: event.wasClean,
    readyState: socket.readyState,
  }
}

export function webSocketErrorMessage(event: Event): string {
  if ("message" in event && typeof event.message === "string" && event.message.length > 0) {
    return `kernel websocket error: ${event.message}`
  }
  return "kernel websocket error"
}
