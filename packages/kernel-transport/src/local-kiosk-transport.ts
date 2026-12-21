// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// Row 1398: loopback-only encrypted transport for a phone/device kiosk talking
// directly to its own kernel (`http://127.0.0.1:<port>` + `ws://127.0.0.1:<port>/v1/local-kiosk`).
// Never falls back to Cloud or any relay — online or offline.

import { LocalDirectSecurityError } from "./browser-kernel-local-relay-request.js"
import type { OpenLocalSocketInput } from "./browser-kernel-local-direct.js"
import { attachConnectedBrowserKernelWebSocket } from "./browser-kernel-socket-connector.js"
import { parseFrame, type RelayCloseFrame } from "./browser-kernel-transport.js"
import {
  decryptRelayPayload,
  encryptRelayPayloadWithKeypair,
  type EncryptedRelayPayload,
  type RelayKeypair,
} from "./relay-crypto.js"

const kioskSessionPath = "/v1/kiosk/session"
const kioskWsNoncePath = "/v1/kiosk/ws-nonce"
const handshakeTimeoutMs = 5_000

export interface LocalKioskSessionInfo {
  readonly kernelId: string
  readonly daemonPublicKey: string
  readonly endpointEpoch: string
  readonly wsUrl: string
  readonly cloudOrigin: string | null
}

interface RawKioskSessionPayload {
  readonly kernel_id?: unknown
  readonly daemon_public_key?: unknown
  readonly endpoint_epoch?: unknown
  readonly ws_url?: unknown
  readonly ws_nonce?: unknown
  readonly cloud_origin?: unknown
}

type LocalKioskHandshakeFrame =
  | RelayCloseFrame
  | {
    readonly kind: "local_challenge"
    readonly kernel_id: string
    readonly endpoint_epoch: string
    readonly challenge: string
  }
  | {
    readonly kind: "local_connected"
    readonly daemon_public_key: string
    readonly proof: EncryptedRelayPayload | null
  }

export interface LocalKioskSessionController {
  current(): LocalKioskSessionInfo
  consumeWsNonce(): Promise<{ readonly session: LocalKioskSessionInfo; readonly wsNonce: string }>
}

export interface LocalKioskConnector {
  open(input: OpenLocalSocketInput): Promise<WebSocket>
}

export class LocalKioskHttpError extends Error {
  constructor(readonly status: number, message: string) {
    super(message)
    this.name = "LocalKioskHttpError"
  }
}

/** Reads `#kiosk_boot=<ticket>` from the URL fragment without modifying history. */
export function peekKioskBootTicket(win: Pick<Window, "location"> = window): string | null {
  const rawHash = win.location.hash
  if (!rawHash || !rawHash.includes("kiosk_boot=")) return null
  const fragment = rawHash.startsWith("#") ? rawHash.slice(1) : rawHash
  for (const part of fragment.split("&")) {
    if (part.startsWith("kiosk_boot=")) {
      const value = decodeURIComponent(part.slice("kiosk_boot=".length)).trim()
      if (value) return value
    }
  }
  return null
}

/** Removes `#kiosk_boot=...` from the URL fragment via `history.replaceState`. */
export function scrubKioskBootTicket(win: Pick<Window, "location" | "history"> = window): void {
  const rawHash = win.location.hash
  if (!rawHash || !rawHash.includes("kiosk_boot=")) return
  const fragment = rawHash.startsWith("#") ? rawHash.slice(1) : rawHash
  const kept = fragment.split("&").filter(part => part && !part.startsWith("kiosk_boot="))
  const cleanedHash = kept.length > 0 ? `#${kept.join("&")}` : ""
  const cleanedUrl = `${win.location.pathname}${win.location.search}${cleanedHash}`
  try {
    win.history.replaceState(null, "", cleanedUrl)
  } catch {
    // Best-effort scrub if history API is restricted in a test environment.
  }
}

/**
 * Reads `#kiosk_boot=<ticket>` from the URL fragment and immediately removes it
 * via `history.replaceState` so the single-use ticket never stays in history or DOM.
 */
export function extractAndScrubKioskBootTicket(
  win: Pick<Window, "location" | "history"> = window,
): string | null {
  const ticket = peekKioskBootTicket(win)
  if (ticket !== null) scrubKioskBootTicket(win)
  return ticket
}

function assertLoopbackWsUrl(wsUrl: string): string {
  let parsed: URL
  try {
    parsed = new URL(wsUrl)
  } catch {
    throw new LocalDirectSecurityError("local kiosk endpoint URL is invalid")
  }
  if (parsed.protocol !== "ws:" || parsed.hostname !== "127.0.0.1" || parsed.pathname !== "/v1/local-kiosk") {
    throw new LocalDirectSecurityError("local kiosk endpoint must be loopback ws://127.0.0.1:<port>/v1/local-kiosk")
  }
  return parsed.toString()
}

function parseKioskSessionPayload(raw: unknown): { readonly session: LocalKioskSessionInfo; readonly wsNonce: string } {
  const payload = raw as RawKioskSessionPayload | null
  if (
    !payload
    || typeof payload.kernel_id !== "string" || payload.kernel_id.length === 0
    || typeof payload.daemon_public_key !== "string" || payload.daemon_public_key.length === 0
    || typeof payload.endpoint_epoch !== "string" || payload.endpoint_epoch.length === 0
    || typeof payload.ws_url !== "string" || payload.ws_url.length === 0
    || typeof payload.ws_nonce !== "string" || payload.ws_nonce.length === 0
  ) {
    throw new Error("local kiosk session response is incomplete")
  }
  const wsUrl = assertLoopbackWsUrl(payload.ws_url)
  const cloudOrigin = typeof payload.cloud_origin === "string" && payload.cloud_origin.length > 0
    ? payload.cloud_origin
    : null
  return {
    session: {
      kernelId: payload.kernel_id,
      daemonPublicKey: payload.daemon_public_key,
      endpointEpoch: payload.endpoint_epoch,
      wsUrl,
      cloudOrigin,
    },
    wsNonce: payload.ws_nonce,
  }
}

export async function bootstrapLocalKioskSession(deps: {
  readonly ticket: string | null
  readonly fetchImpl?: typeof fetch
  readonly origin?: string
}): Promise<LocalKioskSessionController> {
  const fetchFn = deps.fetchImpl ?? globalThis.fetch.bind(globalThis)
  const baseOrigin = deps.origin ?? globalThis.location.origin
  const initialUrl = `${baseOrigin}${deps.ticket ? kioskSessionPath : kioskWsNoncePath}`
  const response = await fetchFn(initialUrl, {
    method: "POST",
    credentials: "same-origin",
    headers: { "content-type": "application/json" },
    body: deps.ticket ? JSON.stringify({ ticket: deps.ticket }) : "{}",
  })
  if (!response.ok) {
    throw new LocalKioskHttpError(response.status, `local kiosk session rejected (${response.status})`)
  }
  let parsed = parseKioskSessionPayload(await response.json())
  let pendingInitialNonce: string | null = parsed.wsNonce

  return {
    current: () => parsed.session,
    async consumeWsNonce() {
      if (pendingInitialNonce !== null) {
        const wsNonce = pendingInitialNonce
        pendingInitialNonce = null
        return { session: parsed.session, wsNonce }
      }
      const nonceResponse = await fetchFn(`${baseOrigin}${kioskWsNoncePath}`, {
        method: "POST",
        credentials: "same-origin",
      })
      if (!nonceResponse.ok) {
        throw new LocalKioskHttpError(nonceResponse.status, `local kiosk websocket nonce rejected (${nonceResponse.status})`)
      }
      parsed = parseKioskSessionPayload(await nonceResponse.json())
      return { session: parsed.session, wsNonce: parsed.wsNonce }
    },
  }
}

export function createLocalKioskConnector(
  controller: LocalKioskSessionController,
  deps: {
    readonly bindingKeypair: () => Promise<RelayKeypair>
    readonly origin?: () => string
    readonly createWebSocket?: (url: string) => WebSocket
    readonly handshakeTimeoutMs?: number
  },
): LocalKioskConnector {
  const resolveOrigin = deps.origin ?? (() => globalThis.location.origin)
  const openWebSocket = deps.createWebSocket ?? ((url: string) => new WebSocket(url))
  const timeoutMs = deps.handshakeTimeoutMs ?? handshakeTimeoutMs

  return {
    async open(input: OpenLocalSocketInput): Promise<WebSocket> {
      input.signal?.throwIfAborted()
      const [{ session, wsNonce }, keypair] = await Promise.all([
        controller.consumeWsNonce(),
        deps.bindingKeypair(),
      ])
      input.signal?.throwIfAborted()
      const wsUrl = assertLoopbackWsUrl(session.wsUrl)
      const origin = resolveOrigin()
      const socket = openWebSocket(wsUrl)

      return await new Promise<WebSocket>((resolve, reject) => {
        let settled = false
        let challenge: string | null = null
        const fail = (error: Error) => {
          if (settled) return
          settled = true
          cleanup()
          if (socket.readyState === WebSocket.CONNECTING || socket.readyState === WebSocket.OPEN) {
            socket.close()
          }
          input.onSettled()
          reject(error)
        }
        const timer = setTimeout(() => fail(new Error("local kiosk handshake timed out")), timeoutMs)
        const onMessage = (event: MessageEvent) => {
          if (settled) return
          void Promise.resolve().then(async () => {
            if (settled) return null
            input.signal?.throwIfAborted()
            return await handleKioskHandshakeFrame(event.data, keypair, session, wsNonce, origin, challenge)
          }).then((next) => {
            if (settled || !next) return
            if (next.kind === "challenge") {
              challenge = next.challenge
              socket.send(next.reply)
              return
            }
            settled = true
            cleanup()
            attachConnectedBrowserKernelWebSocket(socket, session.daemonPublicKey, input)
            resolve(socket)
          }, (error: unknown) => fail(error instanceof Error ? error : new Error(String(error))))
        }
        const onError = () => fail(new Error("local kiosk socket is unreachable"))
        const onClose = (event: CloseEvent) => fail(new Error(event.reason || `local kiosk socket closed (${event.code})`))
        const onAbort = () => fail(new DOMException("local kiosk attempt cancelled", "AbortError"))
        const cleanup = () => {
          clearTimeout(timer)
          input.signal?.removeEventListener("abort", onAbort)
          socket.removeEventListener("message", onMessage)
          socket.removeEventListener("error", onError)
          socket.removeEventListener("close", onClose)
        }
        input.signal?.addEventListener("abort", onAbort, { once: true })
        if (input.signal?.aborted) {
          onAbort()
          return
        }
        socket.addEventListener("message", onMessage)
        socket.addEventListener("error", onError)
        socket.addEventListener("close", onClose)
      })
    },
  }
}

async function handleKioskHandshakeFrame(
  data: unknown,
  keypair: RelayKeypair,
  session: LocalKioskSessionInfo,
  wsNonce: string,
  origin: string,
  challenge: string | null,
): Promise<{ readonly kind: "challenge"; readonly challenge: string; readonly reply: string } | { readonly kind: "connected" }> {
  const frame = parseFrame<LocalKioskHandshakeFrame>(data)
  if (frame?.kind === "close") {
    throw new Error(`local kiosk refused the connection: ${frame.reason}`)
  }
  if (frame?.kind === "local_challenge" && challenge === null) {
    if (frame.kernel_id !== session.kernelId || frame.endpoint_epoch !== session.endpointEpoch) {
      throw new LocalDirectSecurityError("local kiosk endpoint does not match the authenticated kernel")
    }
    const proof = await encryptRelayPayloadWithKeypair(session.daemonPublicKey, keypair, JSON.stringify({
      grant: wsNonce,
      challenge: frame.challenge,
      origin,
      kernel_id: session.kernelId,
      endpoint_epoch: session.endpointEpoch,
    }))
    return {
      kind: "challenge",
      challenge: frame.challenge,
      reply: JSON.stringify({ kind: "local_connect", proof }),
    }
  }
  if (frame?.kind === "local_connected" && challenge !== null) {
    if (frame.daemon_public_key !== session.daemonPublicKey || frame.proof?.sender_public_key !== session.daemonPublicKey) {
      throw new LocalDirectSecurityError("local kiosk endpoint did not prove the pinned kernel key")
    }
    let confirmed: { readonly grant?: unknown; readonly challenge?: unknown }
    try {
      confirmed = JSON.parse(await decryptRelayPayload(keypair.privateKey, frame.proof))
    } catch {
      throw new LocalDirectSecurityError("local kiosk endpoint did not prove the pinned kernel key")
    }
    if (confirmed.grant !== wsNonce || confirmed.challenge !== challenge) {
      throw new LocalDirectSecurityError("local kiosk proof does not match this connection")
    }
    return { kind: "connected" }
  }
  throw new Error("local kiosk sent an unexpected handshake frame")
}
