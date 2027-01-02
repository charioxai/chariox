// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Unified same-machine local UI client (Mode A over `ws://127.0.0.1:<port>/v1/browser`).
// Loaded dynamically ONLY when the page is served from the kernel's loopback UI origin
// (`http://127.0.0.1:<port>` with `local_ui=1` or `#local_ui_ticket=` / `?local_ui_ticket=`).
// This device needs no Cloud HTTP request, relay connection or Cloud lease; the machines of an account it is linked to open through the relay.
import {
  linkFinished,
  RelayAccessEndedError,
  type Identity,
  type KernelId,
  type RelayAccess,
  type RelayGrant,
} from "@chariox/terminal-domain"
import { cloudRelayStatusRequest } from "@chariox/kernel-client/ipc-relay-control-requests"
import { syncPersonDocRequest } from "@chariox/kernel-client/person-doc"
import type { CloudRelayProfile } from "@chariox/kernel-client/kernel-types"
import { BrowserKernelClient } from "@chariox/kernel-transport/browser-kernel-client"
import {
  attachConnectedBrowserKernelWebSocket,
  type OpenBrowserKernelWebSocketInput,
} from "@chariox/kernel-transport/browser-kernel-socket-connector"
import { parseFrame } from "@chariox/kernel-transport/browser-kernel-transport"
import {
  decryptRelayPayload,
  encryptRelayPayloadWithKeypair,
  type EncryptedRelayPayload,
  type RelayKeypair,
} from "@chariox/kernel-transport/relay-crypto"
import { browserClientStorage } from "./browser-client-storage.js"
import { openBrowserKernelLink } from "./browser-kernel-link.js"
import { browserKernelLinks } from "./browser-kernel-links.js"
import type { LinkCarrier, LinkCarriers } from "./link-carriers.js"
import type { LocalUiLocationLike } from "./local-ui-boot.js"
import { localUiMachines } from "./local-ui-machines.js"
import { localUiPerson } from "./local-ui-person.js"

const LOCAL_UI_SESSION_PATH = "/v1/local-ui/session"
const LOCAL_UI_WS_NONCE_PATH = "/v1/local-ui/ws-nonce"
const LOCAL_UI_CALL_SCREEN_PATH = "/v1/local-ui/call-screen"
const HANDSHAKE_TIMEOUT_MS = 5_000
/** How long the page waits before it asks again when the kernel's answer to its sign-in did not arrive; together well within a ticket's 30 s. */
const SIGN_IN_RETRY_MS: readonly number[] = [250, 1_000, 3_000]

export interface LocalUiBootstrap {
  readonly kernelId: KernelId
  readonly daemonPublicKey: string
  readonly endpointEpoch: string
  readonly wsUrl: string
  readonly wsNonce?: string
  readonly cloudOrigin: string | null
  /** The Inbox cards of the calls that ring now, only in the page's first answer; read where they are shown. */
  readonly ringingCalls?: unknown
  /** The lock of this device's screen when the page started; absent while it is not locked, and also only in the first answer. */
  readonly screenLock?: unknown
}

type LocalHandshakeFrame =
  | { readonly kind: "local_challenge"; readonly kernel_id: string; readonly endpoint_epoch: string; readonly challenge: string }
  | { readonly kind: "local_connected"; readonly daemon_public_key: string; readonly proof: EncryptedRelayPayload }
  | { readonly kind: "close"; readonly reason: string }

export interface LocalUiHistoryLike {
  replaceState(data: unknown, unused: string, url?: string | URL | null): void
}

/**
 * Extracts a single-use `local_ui_ticket` from the URL hash or query and strips it
 * immediately via `history.replaceState` before any external content or scripts inspect the URL.
 */
export function extractAndStripLocalUiTicket(
  location: LocalUiLocationLike,
  history?: LocalUiHistoryLike | null,
): string | null {
  const rawHash = location.hash.startsWith("#") ? location.hash.slice(1) : location.hash
  const hashParams = new URLSearchParams(rawHash)
  const queryParams = new URLSearchParams(location.search)
  const fromHash = hashParams.get("local_ui_ticket")
  const fromQuery = queryParams.get("local_ui_ticket")
  const ticket = (fromHash ?? fromQuery)?.trim() || null
  let changed = false
  if (hashParams.has("local_ui_ticket")) {
    hashParams.delete("local_ui_ticket")
    changed = true
  }
  if (queryParams.has("local_ui_ticket")) {
    queryParams.delete("local_ui_ticket")
    changed = true
  }
  if (changed && history) {
    if (!queryParams.has("local_ui")) {
      queryParams.set("local_ui", "1")
    }
    const nextSearch = queryParams.toString()
    const nextHash = hashParams.toString()
    const nextUrl = `${location.pathname}${nextSearch ? `?${nextSearch}` : ""}${nextHash ? `#${nextHash}` : ""}`
    history.replaceState(null, "", nextUrl)
  }
  return ticket
}

function parseLocalUiBootstrap(raw: unknown): LocalUiBootstrap {
  if (!raw || typeof raw !== "object") {
    throw new Error("local UI bootstrap payload is invalid")
  }
  const record = raw as Record<string, unknown>
  const kernelId = typeof record.kernel_id === "string" && record.kernel_id.length > 0 ? record.kernel_id : null
  const daemonPublicKey = typeof record.daemon_public_key === "string" && record.daemon_public_key.length > 0
    ? record.daemon_public_key
    : null
  const endpointEpoch = typeof record.endpoint_epoch === "string" && record.endpoint_epoch.length > 0
    ? record.endpoint_epoch
    : null
  const wsUrl = typeof record.ws_url === "string" && record.ws_url.startsWith("ws://127.0.0.1:")
    ? record.ws_url
    : null
  if (!kernelId || !daemonPublicKey || !endpointEpoch || !wsUrl) {
    throw new Error("local UI bootstrap payload is missing required fields")
  }
  const wsNonce = typeof record.ws_nonce === "string" && record.ws_nonce.length > 0 ? record.ws_nonce : undefined
  const cloudOrigin = typeof record.cloud_origin === "string" && record.cloud_origin.length > 0 ? record.cloud_origin : null
  return {
    kernelId: kernelId as KernelId,
    daemonPublicKey,
    endpointEpoch,
    wsUrl,
    ...(wsNonce ? { wsNonce } : {}),
    cloudOrigin,
    ...(record.ringing_calls === undefined ? {} : { ringingCalls: record.ringing_calls }),
    ...(record.screen_lock === undefined ? {} : { screenLock: record.screen_lock }),
  }
}

/**
 * Redeems a single-use launch ticket (`POST /v1/local-ui/session`) to establish the
 * `HttpOnly; SameSite=Strict` cookie, or restores an existing cookie session on reload
 * (`GET /v1/local-ui/session`). An answer the network lost is asked for again: the kernel keeps
 * the ticket until its session is used. When every try is lost, the ticket goes back into the
 * hash, so that Reload can still sign in while the ticket lasts.
 */
export async function bootstrapLocalUiSession(
  location: LocalUiLocationLike,
  history?: LocalUiHistoryLike | null,
  fetchImpl: typeof fetch = globalThis.fetch.bind(globalThis),
  retryMs: readonly number[] = SIGN_IN_RETRY_MS,
): Promise<LocalUiBootstrap> {
  const ticket = extractAndStripLocalUiTicket(location, history)
  for (let tries = 0; ; tries += 1) {
    const answer = await askForSession(location.origin, ticket, fetchImpl).catch((error: unknown) => ({ lost: error }))
    if (!("lost" in answer)) {
      if (answer.body === null) throw new Error(`local UI session bootstrap failed (${answer.status})`)
      return parseLocalUiBootstrap(answer.body)
    }
    const wait = retryMs[tries]
    if (wait === undefined) {
      if (ticket) {
        const hash = new URLSearchParams(location.hash.replace(/^#/, ""))
        hash.set("local_ui_ticket", ticket)
        history?.replaceState(null, "", `${location.pathname}${location.search}#${hash}`)
      }
      throw answer.lost
    }
    await new Promise(resolve => setTimeout(resolve, wait))
  }
}

/** One sign-in request, its answer read to the end; it rejects when the network loses either. */
async function askForSession(origin: string, ticket: string | null, fetchImpl: typeof fetch): Promise<{ readonly status: number; readonly body: unknown }> {
  const response = ticket
    ? await fetchImpl(`${origin}${LOCAL_UI_SESSION_PATH}`, {
        method: "POST",
        credentials: "same-origin",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ ticket }),
      })
    : await fetchImpl(`${origin}${LOCAL_UI_SESSION_PATH}`, {
        method: "GET",
        credentials: "same-origin",
      })
  return { status: response.status, body: response.ok ? await response.json() as unknown : null }
}

export async function mintLocalUiWsNonce(
  origin: string,
  fetchImpl: typeof fetch = globalThis.fetch.bind(globalThis),
): Promise<LocalUiBootstrap & { readonly wsNonce: string }> {
  const response = await fetchImpl(`${origin}${LOCAL_UI_WS_NONCE_PATH}`, {
    method: "POST",
    credentials: "same-origin",
  })
  if (!response.ok) {
    if (response.status === 401 || response.status === 403) {
      const detail = await response.text().catch(() => "")
      if (!detail.includes("origin is not the local ui origin")) {
        throw new RelayAccessEndedError("Chariox was restarted. Open it again to go on.")
      }
    }
    throw new Error(`local UI websocket nonce request failed (${response.status})`)
  }
  const parsed = parseLocalUiBootstrap(await response.json())
  if (!parsed.wsNonce) {
    throw new Error("local UI websocket nonce response did not include ws_nonce")
  }
  return parsed as LocalUiBootstrap & { readonly wsNonce: string }
}

/** Tells the kernel that the ringing screen of this card is drawn, for its log. It works on a locked page too, and a call never waits for it. */
export async function reportCallScreenDrawn(
  origin: string,
  card: string,
  agoMs: number,
  fetchImpl: typeof fetch = globalThis.fetch.bind(globalThis),
): Promise<void> {
  const problem = await fetchImpl(`${origin}${LOCAL_UI_CALL_SCREEN_PATH}`, {
    method: "POST",
    credentials: "same-origin",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ card, ago_ms: Math.round(agoMs) }),
  }).then(response => response.ok ? null : String(response.status), (error: unknown) => String(error))
  if (problem) console.warn(`the call screen report was not taken: ${problem}`)
}

/**
 * Opens one Mode A WebSocket (`ws://127.0.0.1:<port>/v1/browser`) and completes the
 * mutual `LocalChallenge` / `LocalConnect` / `LocalConnected` key-proof handshake.
 */
export function createLocalUiSocketOpener(deps: {
  readonly origin: string
  readonly initialSession: LocalUiBootstrap
  readonly keypair: () => Promise<RelayKeypair>
  readonly fetchImpl?: typeof fetch
  readonly WebSocketCtor?: typeof WebSocket
}): (input: OpenBrowserKernelWebSocketInput) => Promise<WebSocket> {
  let pendingInitialNonce: string | null = deps.initialSession.wsNonce ?? null
  let currentSession: LocalUiBootstrap = deps.initialSession
  const fetchImpl = deps.fetchImpl ?? globalThis.fetch.bind(globalThis)
  const WebSocketCtor = deps.WebSocketCtor ?? globalThis.WebSocket

  return async (input: OpenBrowserKernelWebSocketInput): Promise<WebSocket> => {
    let wsNonce: string
    if (pendingInitialNonce) {
      wsNonce = pendingInitialNonce
      pendingInitialNonce = null
    } else {
      const refreshed = await mintLocalUiWsNonce(deps.origin, fetchImpl)
      currentSession = refreshed
      wsNonce = refreshed.wsNonce
    }
    const keypair = await deps.keypair()
    const session = currentSession

    return await new Promise<WebSocket>((resolve, reject) => {
      const socket = new WebSocketCtor(session.wsUrl)
      let settled = false
      let challenge: string | null = null
      let timer: ReturnType<typeof setTimeout> | null = setTimeout(() => {
        fail(new Error("local UI websocket handshake timed out"))
      }, input.handshakeTimeoutMs ?? HANDSHAKE_TIMEOUT_MS)

      const cleanup = () => {
        if (timer !== null) {
          clearTimeout(timer)
          timer = null
        }
        socket.removeEventListener("message", onMessage)
        socket.removeEventListener("error", onError)
        socket.removeEventListener("close", onClose)
      }

      const fail = (error: Error) => {
        if (settled) return
        settled = true
        cleanup()
        if (socket.readyState === WebSocketCtor.CONNECTING || socket.readyState === WebSocketCtor.OPEN) {
          socket.close()
        }
        input.onSettled()
        reject(error)
      }

      const onMessage = (event: MessageEvent) => {
        if (settled) return
        void Promise.resolve().then(async () => {
          const frame = parseFrame<LocalHandshakeFrame>(event.data)
          if (!frame) {
            throw new Error("local UI handshake returned invalid JSON")
          }
          if (frame.kind === "close") {
            throw new Error(`local kernel refused connection: ${frame.reason}`)
          }
          if (frame.kind === "local_challenge" && challenge === null) {
            if (frame.kernel_id !== session.kernelId || frame.endpoint_epoch !== session.endpointEpoch) {
              throw new Error("local endpoint does not match the bootstrapped kernel")
            }
            challenge = frame.challenge
            const proof = await encryptRelayPayloadWithKeypair(
              session.daemonPublicKey,
              keypair,
              JSON.stringify({
                grant: wsNonce,
                challenge: frame.challenge,
                origin: deps.origin,
                kernel_id: session.kernelId,
                endpoint_epoch: session.endpointEpoch,
              }),
            )
            socket.send(JSON.stringify({ kind: "local_connect", proof }))
            input.onAdmissionSent?.(socket)
            return
          }
          if (frame.kind === "local_connected" && challenge !== null) {
            if (
              frame.daemon_public_key !== session.daemonPublicKey
              || frame.proof?.sender_public_key !== session.daemonPublicKey
            ) {
              throw new Error("local endpoint did not prove the pinned kernel key")
            }
            const confirmed = JSON.parse(await decryptRelayPayload(keypair.privateKey, frame.proof)) as {
              readonly grant?: unknown
              readonly challenge?: unknown
            }
            if (confirmed.grant !== wsNonce || confirmed.challenge !== challenge) {
              throw new Error("local endpoint proof does not match this connection")
            }
            settled = true
            cleanup()
            attachConnectedBrowserKernelWebSocket(socket, session.daemonPublicKey, input)
            resolve(socket)
            return
          }
          throw new Error("local kernel sent an unexpected handshake frame")
        }).catch((error: unknown) => {
          fail(error instanceof Error ? error : new Error(String(error)))
        })
      }

      const onError = () => fail(new Error("local kernel websocket is unreachable"))
      const onClose = (event: CloseEvent) => fail(new Error(event.reason || `local kernel websocket closed (${event.code})`))

      socket.addEventListener("message", onMessage)
      socket.addEventListener("error", onError, { once: true })
      socket.addEventListener("close", onClose, { once: true })
    })
  }
}

/** Open the local machine without a hosted account, lease or relay connection. When it is linked to an account, the account's other machines open through it. */
export async function connectLocalUi(document: Document, openLink: typeof openBrowserKernelLink = openBrowserKernelLink) {
  const win = document.defaultView ?? window
  const session = await bootstrapLocalUiSession(win.location, win.history)
  const machines = localUiMachines(session.kernelId, session.cloudOrigin !== null)
  // One page key for this device's direct socket, the Room display and the links to the account's other machines.
  const links = browserKernelLinks(machines.relayAccess, null)
  const display = links.display
  const getKeypair = () => display.runtimeRelayKeypair(session.kernelId)
  const publicKeyThumbprint = async () => (await display.binding(session.kernelId)).publicKeyThumbprint

  const openLocalSocket = createLocalUiSocketOpener({
    origin: win.location.origin,
    initialSession: session,
    keypair: getKeypair,
  })

  const farFutureIso = new Date(Date.now() + 365 * 86_400_000).toISOString()
  const relayAccess: RelayAccess<RelayGrant> = {
    issuer: "local",
    grant: async () => ({
      relayUrl: session.wsUrl,
      relayToken: "local-ui",
      relayTokenExpiresAt: farFutureIso,
      target: { kernelRef: session.kernelId, daemonId: session.kernelId, status: "online" },
    }),
    localLease: async () => ({ relayToken: "local-ui" }),
  }

  /**
   * The page's first link to its own kernel. It names the account while the shell still loads, and the first part of the page that
   * asks for this kernel then works on over it: a second connection would open only after the shell and keep an incoming call from the screen that long.
   */
  let firstLink: ReturnType<typeof openOwnLink> | null = null
  let firstLinkTaken = false
  // On a brand-new browser (no stored look yet), `start.ts` calls `prefetchPersonDoc()` so the standard initial
  // SyncPersonDoc(0, []) runs over `firstLink` in parallel with CloudRelayStatus and shell loading, then hands the reply to person-doc-carrier.
  let earlyPersonDoc: Promise<unknown> | null = null
  const prefetchPersonDoc = (): Promise<unknown> => {
    if (earlyPersonDoc !== null) return earlyPersonDoc
    firstLink ??= openOwnLink()
    const pending = firstLink.send(syncPersonDocRequest(0, []))
    pending.catch(() => {})
    earlyPersonDoc = pending
    return pending
  }
  /** The account this device is signed in to. */
  const signedInAccount = async () => {
    firstLink ??= openOwnLink()
    const answer = await firstLink.send<{ readonly CloudRelayStatus?: { readonly profile?: CloudRelayProfile | null } }>(cloudRelayStatusRequest())
    return answer.CloudRelayStatus?.profile?.user_id ?? null
  }
  let principal: string | null = null
  let person: Promise<string> | null = null
  const identity: Identity = {
    ensureSession: async () => {},
    principal: () => person ??= localUiPerson({
      kernelId: session.kernelId, storage: browserClientStorage(() => win.localStorage, () => win.sessionStorage), account: signedInAccount, reload: () => win.location.reload(),
    }).then(name => principal = name),
    lastPrincipal: () => principal,
    generation: () => 1,
    userId: () => null,
  }

  const ownCarrier: LinkCarrier = { kernelId: session.kernelId, carrier: "direct", mode: "direct", detail: null }
  let carriers: readonly LinkCarrier[] = [ownCarrier]
  let otherCarriers = links.linkCarriers.snapshot()
  const linkCarriers: LinkCarriers = {
    // The same value until something changed, as `browserKernelLinks` answers.
    snapshot: () => {
      const others = links.linkCarriers.snapshot()
      if (others !== otherCarriers) { otherCarriers = others; carriers = [ownCarrier, ...others] }
      return carriers
    },
    subscribe: listener => links.linkCarriers.subscribe(listener),
    setMode: async (kernelId, mode) => { if (kernelId !== session.kernelId) await links.linkCarriers.setMode(kernelId, mode) },
  }

  const openOwnLink = () => openLink(session.kernelId, {
    relayAccess,
    publicKeyThumbprint,
    // Loopback 127.0.0.1 stays reachable even when Wi-Fi/cellular is off (navigator.onLine === false).
    network: { online: () => true, onChange: () => () => {} },
    // Loopback check is local; cap retry pause at 2s so a restarted Chariox is detected promptly.
    reconnectDelayMs: 1_000,
    reconnectCeilingMs: 2_000,
    createClient: (bootstrap) => new BrowserKernelClient(bootstrap, {
      relayKeypair: getKeypair,
      openSocket: openLocalSocket,
      onMachineName: machines.ownMachineName,
    }),
  })

  const openKernelLink = (kernelId: KernelId) => {
    if (kernelId !== session.kernelId) return links.open(kernelId)
    if (firstLinkTaken) return machines.useOwnLink(openOwnLink())
    firstLinkTaken = true
    // A first connection that failed while the shell loaded never comes back by itself.
    if (firstLink && linkFinished(firstLink.status())) {
      void firstLink.close().catch(() => {})
      firstLink = null
      earlyPersonDoc = null
    }
    const own = firstLink ??= openOwnLink()
    if (earlyPersonDoc !== null) {
      const baseSend = own.send.bind(own)
      own.send = (<T,>(request: Parameters<typeof baseSend>[0]): Promise<T> => {
        const syncReq = (request as { readonly SyncPersonDoc?: { readonly after?: unknown; readonly entries?: unknown } } | null)?.SyncPersonDoc
        if (earlyPersonDoc !== null && syncReq && syncReq.after === 0 && Array.isArray(syncReq.entries) && syncReq.entries.length === 0) {
          const pending = earlyPersonDoc
          earlyPersonDoc = null
          return pending as Promise<T>
        }
        return baseSend<T>(request)
      }) as typeof own.send
    }
    return machines.useOwnLink(own)
  }

  const callScreenDrawn = (card: string, agoMs: number) => { void reportCallScreenDrawn(win.location.origin, card, agoMs) }

  return { identity, directory: machines.directory, openKernelLink, prefetchPersonDoc, display, linkCarriers, callScreenDrawn, ringingCalls: session.ringingCalls, screenLock: session.screenLock, accountOrigin: session.cloudOrigin, localKernelId: session.kernelId }
}
