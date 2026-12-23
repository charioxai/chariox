// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import { notePageFrameBytes } from "./page-network-progress.js"
import { RelayFrameReceiver, openRelaySocket } from "./browser-relay-frame-transport.js"
import { claimEarlyRelaySocket } from "./early-relay-socket.js"
import type { KernelSocketLane } from "./browser-kernel-request-correlation.js"
import {
  closeDiagnostic,
  parseFrame,
  redactedRelayUrl,
  webSocketErrorMessage,
  type RelayCloseFrame,
  type RelayConnectedFrame,
  type RelayIceServer,
  type RelayTarget,
  type SocketCloseDiagnostic,
} from "./browser-kernel-transport.js"

export type BrowserKernelSocketLog = (
  level: "debug" | "info" | "warn",
  event: string,
  fields: Record<string, unknown>,
) => void

const relayHandshakeTimeoutMs = 10_000
const socketIdentities = new WeakMap<WebSocket, string>()
const requestedSocketCloses = new WeakMap<WebSocket, string>()

/**
 * A kernel that is down is retried for as long as it stays down. Its first failed connect warns; the retries after it
 * go to the trace (debug) with an info summary at each power of ten, and the connect that ends the outage says how many failed.
 */
const connectFailureStreaks = new Map<string, number>()
const streakKey = (lane: KernelSocketLane, target: RelayTarget) => `${lane}|${JSON.stringify(target)}`
const isPowerOfTen = (count: number) => count >= 10 && /^10*$/.test(String(count))

export function requestBrowserKernelSocketClose(
  socket: WebSocket,
  lane: KernelSocketLane,
  reason: string,
  logTransport: BrowserKernelSocketLog,
): void {
  requestedSocketCloses.set(socket, reason)
  logTransport("info", "relay_websocket_close_requested", {
    lane, socketId: socketIdentities.get(socket), reason, utc: new Date().toISOString(),
  })
  socket.close()
}

export type OpenBrowserKernelWebSocketInput = {
  readonly lane: KernelSocketLane
  readonly relayUrl: string
  readonly relayToken: string
  readonly target: RelayTarget
  readonly attempt: number
  readonly targetForLogs: RelayTarget
  readonly logTransport: BrowserKernelSocketLog
  readonly onSettled: () => void
  readonly onConnected: (socket: WebSocket, daemonPublicKey: string, iceServers?: readonly RelayIceServer[]) => void
  readonly onActivity?: () => void
  readonly onMessage: (data: unknown, receivedAt?: number) => void
  readonly onClosed: (socket: WebSocket, message: string, diagnostic: SocketCloseDiagnostic) => void
  readonly handshakeTimeoutMs?: number
  /** Keep the document's warmed socket for a persistent terminal lane. */
  readonly useEarlySocket?: boolean
  readonly onAdmissionSent?: (socket: WebSocket) => void
}

export function openBrowserKernelWebSocket(input: OpenBrowserKernelWebSocketInput): Promise<WebSocket> {
  return new Promise<WebSocket>((resolve, reject) => {
    const socket = (input.useEarlySocket === false ? null : claimEarlyRelaySocket(input.relayUrl)) ?? openRelaySocket(input.relayUrl)
    const socketId = `${input.lane}:${input.attempt}`
    socketIdentities.set(socket, socketId)
    const relayFrames = new RelayFrameReceiver(socket)
    const startedAtMs = Date.now()
    const relayUrl = redactedRelayUrl(input.relayUrl)
    let settled = false
    let handshakeTimeout: ReturnType<typeof setTimeout> | null = null
    let cleanupHandshake = () => {}
    const requestClose = (reason: string) => requestBrowserKernelSocketClose(socket, input.lane, reason, input.logTransport)
    // Error often precedes close. Keep the actual code even if recovery has
    // already started, with the same socket identity as a requested close.
    socket.addEventListener("close", (event) => {
      const clientCloseReason = requestedSocketCloses.get(socket) ?? null
      input.logTransport("info", "relay_websocket_close_observed", {
        lane: input.lane, socketId, relayUrl, attempt: input.attempt,
        target: input.targetForLogs, utc: new Date().toISOString(),
        lifetimeMs: Date.now() - startedAtMs,
        closeInitiator: clientCloseReason ? "client" : "peer_or_network",
        clientCloseReason, ...closeDiagnostic(event, socket),
      })
    }, { once: true })

    const closeHandshakeSocket = () => {
      if (socket.readyState === WebSocket.CONNECTING || socket.readyState === WebSocket.OPEN) {
        requestClose("handshake failed")
      }
    }

    const fail = (message: string, diagnostic: SocketCloseDiagnostic = {}) => {
      if (settled) {
        return
      }
      settled = true
      cleanupHandshake()
      closeHandshakeSocket()
      input.onSettled()
      const key = streakKey(input.lane, input.targetForLogs)
      const failures = (connectFailureStreaks.get(key) ?? 0) + 1
      connectFailureStreaks.set(key, failures)
      input.logTransport(failures === 1 ? "warn" : "debug", "relay_websocket_connect_failed", {
        lane: input.lane,
        relayUrl,
        attempt: input.attempt,
        message,
        elapsedMs: Date.now() - startedAtMs,
        target: input.targetForLogs,
        consecutiveFailures: failures,
        ...diagnostic,
      })
      if (isPowerOfTen(failures)) {
        input.logTransport("info", "relay_websocket_connect_still_failing", { lane: input.lane, relayUrl, target: input.targetForLogs, consecutiveFailures: failures, message })
      }
      reject(new Error(message))
    }

    const onOpen = () => {
      try {
        socket.send(JSON.stringify({
          kind: "client_connect",
          auth_token: input.relayToken,
          target: input.target,
        }))
        input.onAdmissionSent?.(socket)
      } catch (error) {
        fail(error instanceof Error ? error.message : String(error))
      }
    }

    const onMessage = (event: MessageEvent) => {
      let text: ReturnType<RelayFrameReceiver["receive"]>
      try { text = relayFrames.receive(event.data, frame => socket.send(frame)) }
      catch { fail("relay handshake returned invalid JSON"); return }
      if (text === null) return
      const frame = parseFrame<RelayConnectedFrame | RelayCloseFrame>(text)
      if (!frame) {
        fail("relay handshake returned invalid JSON")
        return
      }
      if (frame.kind === "client_connected") {
        if (typeof frame.daemon_public_key !== "string" || frame.daemon_public_key.length === 0) {
          fail("relay handshake did not include daemon public key")
          return
        }
        settled = true
        cleanupHandshake()
        input.onConnected(socket, frame.daemon_public_key, frame.ice_servers)
        input.onSettled()
        const key = streakKey(input.lane, input.targetForLogs)
        const failures = connectFailureStreaks.get(key) ?? 0
        connectFailureStreaks.delete(key)
        if (failures > 0) input.logTransport("info", "relay_websocket_connect_recovered", { lane: input.lane, relayUrl, target: input.targetForLogs, failures })
        input.logTransport("debug", "relay_websocket_connected", {
          socketId,
          utc: new Date().toISOString(),
          lane: input.lane,
          relayUrl,
          attempt: input.attempt,
          elapsedMs: Date.now() - startedAtMs,
          target: input.targetForLogs,
        })
        let runtimeCloseDelivered = false
        const deliverRuntimeClose = (
          message: string,
          diagnostic: SocketCloseDiagnostic,
        ) => {
          if (runtimeCloseDelivered) {
            return
          }
          runtimeCloseDelivered = true
          input.onClosed(socket, message, diagnostic)
        }
        socket.addEventListener("message", (messageEvent) => {
          try {
            const receivedAt = performance.timeOrigin + performance.now()
            const text = relayFrames.receive(messageEvent.data, frame => socket.send(frame))
            notePageFrameBytes(messageEvent.data)
            input.onActivity?.()
            if (text === null) return
            input.onMessage(text, receivedAt)
          } catch {
            deliverRuntimeClose("invalid relay transport frame", { readyState: socket.readyState })
            requestClose("invalid relay transport frame")
          }
        })
        socket.addEventListener("close", (closeEvent) => {
          deliverRuntimeClose(
            closeEvent.reason || `kernel websocket closed (${closeEvent.code})`,
            closeDiagnostic(closeEvent, socket),
          )
        }, { once: true })
        socket.addEventListener("error", (event) => {
          deliverRuntimeClose(webSocketErrorMessage(event), { readyState: socket.readyState })
        }, { once: true })
        resolve(socket)
        return
      }
      if (frame.kind === "close") {
        if (typeof frame.reason !== "string") {
          fail("relay handshake close frame was invalid")
          return
        }
        fail(frame.reason)
        return
      }
      fail("unexpected relay handshake frame")
    }

    const onError = (event: Event) => fail(webSocketErrorMessage(event), { readyState: socket.readyState })
    const onCloseBeforeOpen = (event: CloseEvent) => fail(
      event.reason || `kernel websocket closed (${event.code})`,
      closeDiagnostic(event, socket),
    )

    cleanupHandshake = () => {
      if (handshakeTimeout !== null) {
        clearTimeout(handshakeTimeout)
        handshakeTimeout = null
      }
      socket.removeEventListener("open", onOpen)
      socket.removeEventListener("message", onMessage)
      socket.removeEventListener("error", onError)
      socket.removeEventListener("close", onCloseBeforeOpen)
    }

    socket.addEventListener("open", onOpen)
    socket.addEventListener("message", onMessage)
    socket.addEventListener("error", onError, { once: true })
    socket.addEventListener("close", onCloseBeforeOpen, { once: true })
    // An adopted early socket may have opened before this connection was admitted.
    if (socket.readyState === WebSocket.OPEN) onOpen()
    if (!settled) {
      handshakeTimeout = setTimeout(() => {
        const timeoutMs = input.handshakeTimeoutMs ?? relayHandshakeTimeoutMs
        fail(`relay handshake timed out after ${timeoutMs}ms`, { readyState: socket.readyState })
      }, input.handshakeTimeoutMs ?? relayHandshakeTimeoutMs)
    }
  })
}

/** Hands an authenticated socket to its lane; shared by relay and local carriers. */
export function attachConnectedBrowserKernelWebSocket(
  socket: WebSocket,
  daemonPublicKey: string,
  input: Pick<OpenBrowserKernelWebSocketInput, "onConnected" | "onSettled" | "onMessage" | "onClosed">,
): void {
  input.onConnected(socket, daemonPublicKey)
  input.onSettled()
  let runtimeCloseDelivered = false
  const deliverRuntimeClose = (
    message: string,
    diagnostic: SocketCloseDiagnostic,
  ) => {
    if (runtimeCloseDelivered) {
      return
    }
    runtimeCloseDelivered = true
    input.onClosed(socket, message, diagnostic)
  }
  socket.addEventListener("message", (messageEvent) => {
    const receivedAt = performance.timeOrigin + performance.now()
    notePageFrameBytes(messageEvent.data)
    input.onMessage(messageEvent.data, receivedAt)
  })
  socket.addEventListener("close", (closeEvent) => {
    deliverRuntimeClose(
      closeEvent.reason || `kernel websocket closed (${closeEvent.code})`,
      closeDiagnostic(closeEvent, socket),
    )
  }, { once: true })
  socket.addEventListener("error", (event) => {
    deliverRuntimeClose(webSocketErrorMessage(event), { readyState: socket.readyState })
  }, { once: true })
}
