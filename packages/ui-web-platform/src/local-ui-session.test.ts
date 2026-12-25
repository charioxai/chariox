// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from "node:test"
import assert from "node:assert/strict"
import { RelayAccessEndedError } from "@chariox/terminal-domain"
import {
  bootstrapLocalUiSession,
  connectLocalUi,
  createLocalUiSocketOpener,
  extractAndStripLocalUiTicket,
  mintLocalUiWsNonce,
  reportCallScreenDrawn,
  type LocalUiHistoryLike,
} from "./local-ui-session.js"
import { isLocalUiBootCandidate, type LocalUiLocationLike } from "./local-ui-boot.js"
import { roomBrowserHost } from "./room-browser-host.js"
import {
  createRelayKeypair,
  decryptRelayPayload,
  encryptRelayPayloadWithKeypair,
  type EncryptedRelayPayload,
} from "@chariox/kernel-transport/relay-crypto"

function makeLocation(rawUrl: string): LocalUiLocationLike {
  const url = new URL(rawUrl)
  return {
    protocol: url.protocol,
    hostname: url.hostname,
    port: url.port,
    pathname: url.pathname,
    search: url.search,
    hash: url.hash,
    origin: url.origin,
  }
}

test("isLocalUiBootCandidate admits literal 127.0.0.1 local-ui URLs and refuses Cloud or non-local dev URLs", () => {
  assert.equal(isLocalUiBootCandidate(makeLocation("http://127.0.0.1:44123/terminal?local_ui=1#local_ui_ticket=abc")), true)
  assert.equal(isLocalUiBootCandidate(makeLocation("http://127.0.0.1:44123/terminal?local_ui=1")), true)
  assert.equal(isLocalUiBootCandidate(makeLocation("http://127.0.0.1:44123/terminal?local_ui_ticket=abc")), true)
  // Ordinary local dev server without local_ui marker is unaffected.
  assert.equal(isLocalUiBootCandidate(makeLocation("http://127.0.0.1:4173/terminal")), false)
  // Stamped data-chariox-local-ui="1" admits bare /terminal and / on literal 127.0.0.1 (after replaceState strips query).
  const stamped = { dataset: { charioxLocalUi: "1" } }
  assert.equal(isLocalUiBootCandidate(makeLocation("http://127.0.0.1:44123/terminal"), stamped), true)
  assert.equal(isLocalUiBootCandidate(makeLocation("http://127.0.0.1:44123/"), stamped), true)
  // Non-literal host or HTTPS Cloud origin is never local-UI mode, even with the HTML marker.
  assert.equal(isLocalUiBootCandidate(makeLocation("http://localhost:44123/terminal?local_ui=1"), stamped), false)
  assert.equal(isLocalUiBootCandidate(makeLocation("https://app.example.test/terminal?local_ui=1#local_ui_ticket=abc"), stamped), false)
})

test("extractAndStripLocalUiTicket strips ticket from hash and query immediately via history.replaceState", () => {
  const replaced: string[] = []
  const history: LocalUiHistoryLike = {
    replaceState(_data, _unused, url) {
      replaced.push(String(url))
    },
  }
  const ticketFromHash = extractAndStripLocalUiTicket(
    makeLocation("http://127.0.0.1:44123/terminal?kiosk=1&machine=k1#local_ui_ticket=tok-hash&foo=bar"),
    history,
  )
  assert.equal(ticketFromHash, "tok-hash")
  assert.equal(replaced.length, 1)
  assert.ok(!replaced[0]!.includes("tok-hash"))
  assert.ok(replaced[0]!.includes("local_ui=1"))
  assert.ok(replaced[0]!.includes("kiosk=1"))
  assert.ok(replaced[0]!.includes("#foo=bar"))

  const ticketFromQuery = extractAndStripLocalUiTicket(
    makeLocation("http://127.0.0.1:44123/terminal?local_ui_ticket=tok-query&kiosk=1"),
    history,
  )
  assert.equal(ticketFromQuery, "tok-query")
  assert.equal(replaced.length, 2)
  assert.ok(!replaced[1]!.includes("tok-query"))
  assert.ok(replaced[1]!.includes("local_ui=1"))
})

test("bootstrapLocalUiSession redeems ticket via POST /v1/local-ui/session and restores reloads via GET", async () => {
  const calls: Array<{ url: string; method: string; body?: string }> = []
  const fakeFetch: typeof fetch = async (input, init) => {
    const url = String(input)
    const method = init?.method ?? "GET"
    const body = typeof init?.body === "string" ? init.body : undefined
    calls.push({ url, method, ...(body ? { body } : {}) })
    return new Response(JSON.stringify({
      kernel_id: "kernel-phone-1",
      daemon_public_key: "pub-key-1",
      endpoint_epoch: "epoch-1",
      ws_url: "ws://127.0.0.1:44123/v1/browser",
      ...(method === "POST" ? { ws_nonce: "nonce-1" } : {}),
      cloud_origin: null,
    }), { status: 200, headers: { "content-type": "application/json" } })
  }

  const replaced: string[] = []
  const boot = await bootstrapLocalUiSession(
    makeLocation("http://127.0.0.1:44123/terminal?local_ui=1#local_ui_ticket=boot-123"),
    { replaceState: (_d, _u, url) => { replaced.push(String(url)) } },
    fakeFetch,
  )
  assert.equal(boot.kernelId, "kernel-phone-1")
  assert.equal(boot.wsUrl, "ws://127.0.0.1:44123/v1/browser")
  assert.equal(boot.wsNonce, "nonce-1")
  assert.equal(calls.length, 1)
  assert.equal(calls[0]!.method, "POST")
  assert.equal(calls[0]!.url, "http://127.0.0.1:44123/v1/local-ui/session")
  assert.equal(calls[0]!.body, JSON.stringify({ ticket: "boot-123" }))
  assert.equal(replaced.length, 1)
  assert.ok(!replaced[0]!.includes("boot-123"))

  // Reload without ticket uses GET /v1/local-ui/session (cookie-backed, zero Cloud calls).
  const reloaded = await bootstrapLocalUiSession(
    makeLocation("http://127.0.0.1:44123/terminal?local_ui=1"),
    null,
    fakeFetch,
  )
  assert.equal(reloaded.kernelId, "kernel-phone-1")
  assert.equal(reloaded.wsNonce, undefined)
  assert.equal(calls.length, 2)
  assert.equal(calls[1]!.method, "GET")
  assert.equal(calls[1]!.url, "http://127.0.0.1:44123/v1/local-ui/session")
})

const lostOrAnswered = (outcomes: readonly ("lost" | "cut" | number)[]) => {
  const sent: string[] = []
  const fetchImpl: typeof fetch = async (_input, init) => {
    sent.push(`${init?.method} ${typeof init?.body === "string" ? init.body : ""}`.trim())
    const outcome = outcomes[sent.length - 1] ?? "lost"
    if (outcome === "lost") throw new TypeError("Failed to fetch")
    if (outcome === "cut") return new Response("{\"kernel_id\":", { status: 200 })
    return new Response(JSON.stringify({ kernel_id: "k", daemon_public_key: "p", endpoint_epoch: "e", ws_url: "ws://127.0.0.1:44123/v1/browser", ws_nonce: `nonce-${sent.length}`, cloud_origin: null }), { status: outcome })
  }
  return { sent, fetchImpl }
}

test("row 1708: a sign-in answer the network lost is asked for again with the same ticket", async () => {
  const { sent, fetchImpl } = lostOrAnswered(["lost", "cut", 200])
  const replaced: string[] = []
  const boot = await bootstrapLocalUiSession(makeLocation("http://127.0.0.1:44123/terminal?local_ui=1#local_ui_ticket=boot-1"), { replaceState: (_d, _u, url) => { replaced.push(String(url)) } }, fetchImpl, [0, 0, 0])
  assert.equal(boot.wsNonce, "nonce-3")
  assert.deepEqual(sent, Array(3).fill('POST {"ticket":"boot-1"}'))
  assert.ok(replaced.every(url => !url.includes("boot-1")), "the ticket stays out of the address")
})

test("row 1708: when every answer is lost, Reload finds the ticket in the hash again", async () => {
  const { sent, fetchImpl } = lostOrAnswered([])
  // As in a page: the location follows the history.
  let location = makeLocation("http://127.0.0.1:44123/terminal?local_ui=1#local_ui_ticket=boot-2")
  const live = new Proxy({} as LocalUiLocationLike, { get: (_t, key) => location[key as keyof LocalUiLocationLike] })
  const history: LocalUiHistoryLike = { replaceState: (_d, _u, url) => { location = makeLocation(new URL(String(url), location.origin).href) } }
  await assert.rejects(bootstrapLocalUiSession(live, history, fetchImpl, [0]), /Failed to fetch/)
  assert.equal(sent.length, 2)
  assert.equal(location.hash, "#local_ui_ticket=boot-2")
  assert.equal(location.search, "?local_ui=1", "never in the part the server sees")
  assert.equal((await bootstrapLocalUiSession(live, history, lostOrAnswered([200]).fetchImpl, [])).kernelId, "k")
  assert.equal(location.hash, "")
})

test("row 1708: a refusal is an answer: it is not asked for again and the used ticket does not come back", async () => {
  const { sent, fetchImpl } = lostOrAnswered([403])
  const replaced: string[] = []
  await assert.rejects(bootstrapLocalUiSession(makeLocation("http://127.0.0.1:44123/terminal?local_ui=1#local_ui_ticket=boot-3"), { replaceState: (_d, _u, url) => { replaced.push(String(url)) } }, fetchImpl, [0, 0]), /403/)
  assert.equal(sent.length, 1)
  assert.ok(replaced.every(url => !url.includes("boot-3")))
})

test("reportCallScreenDrawn posts the card and its age to the page's own kernel and never fails a call", async t => {
  const calls: { url: string; init: RequestInit | undefined }[] = []
  const warnings: string[] = []
  t.mock.method(console, "warn", (text: string) => { warnings.push(text) })
  const answers = [() => new Response("ok"), () => new Response("no session", { status: 403 }), () => { throw new Error("no kernel") }]
  const fakeFetch: typeof fetch = async (input, init) => {
    calls.push({ url: String(input), init })
    return answers.shift()!()
  }
  for (let report = 0; report < 3; report += 1) await reportCallScreenDrawn("http://127.0.0.1:44123", "call-ring-c1", 3.6, fakeFetch)
  assert.equal(calls[0]!.url, "http://127.0.0.1:44123/v1/local-ui/call-screen")
  assert.equal(calls[0]!.init?.method, "POST")
  assert.equal(calls[0]!.init?.credentials, "same-origin")
  assert.equal(calls[0]!.init?.body, JSON.stringify({ card: "call-ring-c1", ago_ms: 4 }))
  assert.deepEqual(warnings, ["the call screen report was not taken: 403", "the call screen report was not taken: Error: no kernel"])
})

class FakeLocalSocket extends EventTarget {
  static readonly CONNECTING = 0
  static readonly OPEN = 1
  static readonly CLOSING = 2
  static readonly CLOSED = 3
  readyState = FakeLocalSocket.OPEN
  readonly sent: string[] = []
  closed = false

  constructor(readonly url: string) {
    super()
  }

  send(data: string): void {
    this.sent.push(data)
    this.dispatchEvent(new CustomEvent("test:sent", { detail: data }))
  }

  close(): void {
    this.closed = true
    this.readyState = FakeLocalSocket.CLOSED
  }

  emitMessage(data: unknown): void {
    this.dispatchEvent(new MessageEvent("message", { data }))
  }
}

test("createLocalUiSocketOpener completes mutual key-proof handshake over /v1/browser and rejects impostor proofs", async () => {
  const browserKeys = await createRelayKeypair()
  const kernelKeys = await createRelayKeypair()
  const sockets: FakeLocalSocket[] = []
  const nonceRequests: string[] = []

  class StubWebSocket extends FakeLocalSocket {
    constructor(url: string) {
      super(url)
      sockets.push(this)
      queueMicrotask(() => {
        this.emitMessage(JSON.stringify({
          kind: "local_challenge",
          kernel_id: "kernel-phone-1",
          endpoint_epoch: "epoch-1",
          challenge: "chal-1",
        }))
      })
      this.addEventListener("test:sent", (event) => {
        const raw = (event as CustomEvent<string>).detail
        const parsed = JSON.parse(raw) as { kind: string; proof: EncryptedRelayPayload }
        if (parsed.kind !== "local_connect") return
        void (async () => {
          const decrypted = JSON.parse(await decryptRelayPayload(kernelKeys.privateKey, parsed.proof)) as {
            grant: string
            challenge: string
            origin: string
            kernel_id: string
            endpoint_epoch: string
          }
          assert.equal(decrypted.origin, "http://127.0.0.1:44123")
          assert.equal(decrypted.kernel_id, "kernel-phone-1")
          assert.equal(decrypted.endpoint_epoch, "epoch-1")
          const replyProof = await encryptRelayPayloadWithKeypair(
            parsed.proof.sender_public_key,
            kernelKeys,
            JSON.stringify({ grant: decrypted.grant, challenge: decrypted.challenge }),
          )
          this.emitMessage(JSON.stringify({
            kind: "local_connected",
            daemon_public_key: kernelKeys.publicKeyBase64,
            proof: replyProof,
          }))
        })()
      })
    }
  }

  const fakeFetch: typeof fetch = async (input) => {
    nonceRequests.push(String(input))
    return new Response(JSON.stringify({
      kernel_id: "kernel-phone-1",
      daemon_public_key: kernelKeys.publicKeyBase64,
      endpoint_epoch: "epoch-1",
      ws_url: "ws://127.0.0.1:44123/v1/browser",
      ws_nonce: `nonce-fresh-${nonceRequests.length}`,
      cloud_origin: null,
    }), { status: 200, headers: { "content-type": "application/json" } })
  }

  const openSocket = createLocalUiSocketOpener({
    origin: "http://127.0.0.1:44123",
    initialSession: {
      kernelId: "kernel-phone-1" as never,
      daemonPublicKey: kernelKeys.publicKeyBase64,
      endpointEpoch: "epoch-1",
      wsUrl: "ws://127.0.0.1:44123/v1/browser",
      wsNonce: "nonce-initial",
      cloudOrigin: null,
    },
    keypair: async () => browserKeys,
    fetchImpl: fakeFetch,
    WebSocketCtor: StubWebSocket as unknown as typeof WebSocket,
  })

  // First lane consumes initial ws_nonce without an extra HTTP round-trip.
  let connectedPubKey: string | null = null
  const sock1 = await openSocket({
    lane: "control",
    relayUrl: "ws://127.0.0.1:44123/v1/browser",
    relayToken: "local-ui",
    target: { daemon_id: "kernel-phone-1" },
    attempt: 1,
    targetForLogs: { daemon_id: "kernel-phone-1" },
    logTransport: () => {},
    onSettled: () => {},
    onConnected: (_s, pub) => { connectedPubKey = pub },
    onMessage: () => {},
    onClosed: () => {},
  })
  assert.ok(sock1)
  assert.equal(connectedPubKey, kernelKeys.publicKeyBase64)
  assert.equal(nonceRequests.length, 0)

  // Second lane mints a fresh single-use ws_nonce via POST /v1/local-ui/ws-nonce.
  const sock2 = await openSocket({
    lane: "event",
    relayUrl: "ws://127.0.0.1:44123/v1/browser",
    relayToken: "local-ui",
    target: { daemon_id: "kernel-phone-1" },
    attempt: 1,
    targetForLogs: { daemon_id: "kernel-phone-1" },
    logTransport: () => {},
    onSettled: () => {},
    onConnected: () => {},
    onMessage: () => {},
    onClosed: () => {},
  })
  assert.ok(sock2)
  assert.equal(nonceRequests.length, 1)
  assert.equal(nonceRequests[0], "http://127.0.0.1:44123/v1/local-ui/ws-nonce")

  // Impostor kernel sending wrong kernel_id is refused.
  class ImpostorSocket extends FakeLocalSocket {
    constructor(url: string) {
      super(url)
      queueMicrotask(() => {
        this.emitMessage(JSON.stringify({
          kind: "local_challenge",
          kernel_id: "wrong-kernel",
          endpoint_epoch: "epoch-1",
          challenge: "chal-bad",
        }))
      })
    }
  }
  const openImpostor = createLocalUiSocketOpener({
    origin: "http://127.0.0.1:44123",
    initialSession: {
      kernelId: "kernel-phone-1" as never,
      daemonPublicKey: kernelKeys.publicKeyBase64,
      endpointEpoch: "epoch-1",
      wsUrl: "ws://127.0.0.1:44123/v1/browser",
      wsNonce: "nonce-impostor",
      cloudOrigin: null,
    },
    keypair: async () => browserKeys,
    fetchImpl: fakeFetch,
    WebSocketCtor: ImpostorSocket as unknown as typeof WebSocket,
  })
  await assert.rejects(
    openImpostor({
      lane: "control",
      relayUrl: "ws://127.0.0.1:44123/v1/browser",
      relayToken: "local-ui",
      target: { daemon_id: "kernel-phone-1" },
      attempt: 1,
      targetForLogs: { daemon_id: "kernel-phone-1" },
      logTransport: () => {},
      onSettled: () => {},
      onConnected: () => {},
      onMessage: () => {},
      onClosed: () => {},
    }),
    /does not match the bootstrapped kernel/,
  )
})

test("the local connection supplies one direct machine and no hosted identity", async t => {
  const location = new URL("http://127.0.0.1:44123/terminal?local_ui=1")
  const requests: string[] = []
  t.mock.method(globalThis, "fetch", async (input: string) => {
    requests.push(input)
    return Response.json({
      kernel_id: "local-machine",
      daemon_public_key: "test-public-key",
      endpoint_epoch: "first",
      ws_url: "ws://127.0.0.1:44123/v1/browser",
      cloud_origin: null,
    })
  })
  const connection = await connectLocalUi({ defaultView: { location } } as unknown as Document)
  const display = await connection.display.binding(connection.localKernelId)
  assert.equal(display.viewerPublicKey, (await connection.display.runtimeRelayKeypair()).publicKeyBase64)
  assert.equal(connection.identity.userId(), null)
  assert.equal(await connection.identity.principal(), "local-ui:local-machine")
  assert.equal(connection.localKernelId, "local-machine")
  assert.deepEqual(await connection.directory.list(), [
    { kernelId: "local-machine", displayName: "This device", issuer: "local", presence: "online" },
  ])
  assert.equal(connection.linkCarriers.snapshot()[0]?.carrier, "direct")
  assert.deepEqual(requests, [location.origin + "/v1/local-ui/session"])
})

test("the calls and the lock of the page's first answer go to the shell, and an older kernel names neither", async t => {
  const document = { defaultView: { location: new URL("http://127.0.0.1:44123/terminal?local_ui=1") } } as unknown as Document
  const answer = { kernel_id: "local-machine", daemon_public_key: "test-public-key", endpoint_epoch: "first", ws_url: "ws://127.0.0.1:44123/v1/browser", cloud_origin: null }
  const openLink = (() => { throw new Error("no link is needed to know of a call") }) as unknown as NonNullable<Parameters<typeof connectLocalUi>[1]>
  for (const named of [[{ card_id: "call-ring-c1" }], [], undefined]) {
    t.mock.method(globalThis, "fetch", async () => Response.json({ ...answer, ringing_calls: named }))
    assert.deepEqual((await connectLocalUi(document, openLink)).ringingCalls, named)
  }
  for (const lock of [{ locked: true }, undefined]) {
    t.mock.method(globalThis, "fetch", async () => Response.json({ ...answer, screen_lock: lock }))
    assert.deepEqual((await connectLocalUi(document, openLink)).screenLock, lock)
  }
})

test("the page works on over the connection that named its account, and later links get their own", async t => {
  const location = new URL("http://127.0.0.1:44123/terminal?local_ui=1")
  t.mock.method(globalThis, "fetch", async () => Response.json({
    kernel_id: "local-machine", daemon_public_key: "test-public-key", endpoint_epoch: "first", ws_url: "ws://127.0.0.1:44123/v1/browser", cloud_origin: null,
  }))
  const opened: { asked: number; closed: boolean }[] = []
  const openLink = (() => {
    const state = { asked: 0, closed: false }
    opened.push(state)
    return {
      send: async () => { state.asked++; return { CloudRelayStatus: { profile: { user_id: "person-1" } } } },
      status: () => ({ state: "ready" }), onStatus: () => () => {}, onEvent: () => () => {},
      close: async () => { state.closed = true },
    }
  }) as unknown as NonNullable<Parameters<typeof connectLocalUi>[1]>
  const connection = await connectLocalUi({ defaultView: { location } } as unknown as Document, openLink)
  await connection.identity.principal()
  await new Promise(resolve => setTimeout(resolve, 0))
  assert.deepEqual(opened, [{ asked: 1, closed: false }], "one connection asks whose page it is and stays open")
  const working = connection.openKernelLink(connection.localKernelId)
  assert.equal(opened.length, 1, "the page works on over the same connection")
  connection.openKernelLink(connection.localKernelId)
  assert.equal(opened.length, 2, "a further link is a connection of its own")
  await working.close()
  assert.deepEqual(opened.map(link => link.closed), [true, false])
  connection.openKernelLink(connection.localKernelId)
  assert.equal(opened.length, 3, "a closed first connection is not handed out again")
})

for (const [state, kept] of [["connecting", true], ["ready", true], ["reconnecting", true], ["needs-update", true], ["unreachable", false], ["access-expired", false]] as const) {
  test(`a first connection that is ${state} when the shell opens is ${kept ? "handed on" : "closed and replaced by a new one"}`, async t => {
    const location = new URL("http://127.0.0.1:44123/terminal?local_ui=1")
    t.mock.method(globalThis, "fetch", async () => Response.json({
      kernel_id: "local-machine", daemon_public_key: "test-public-key", endpoint_epoch: "first", ws_url: "ws://127.0.0.1:44123/v1/browser", cloud_origin: null,
    }))
    const opened: { state: string; closed: boolean }[] = []
    const openLink = (() => {
      const link = { state: opened.length === 0 ? state : "ready", closed: false }
      opened.push(link)
      return {
        send: async () => { if (!kept && link === opened[0]) throw new Error("connection refused"); return { CloudRelayStatus: { profile: null } } },
        status: () => ({ state: link.state }), onStatus: () => () => {}, onEvent: () => () => {},
        close: async () => { link.closed = true },
      }
    }) as unknown as NonNullable<Parameters<typeof connectLocalUi>[1]>
    const connection = await connectLocalUi({ defaultView: { location } } as unknown as Document, openLink)
    await connection.identity.principal()
    const link = connection.openKernelLink(connection.localKernelId)
    assert.deepEqual(opened, kept ? [{ state, closed: false }] : [{ state, closed: true }, { state: "ready", closed: false }])
    assert.deepEqual(await link.send({ RelayStatus: null }), { CloudRelayStatus: { profile: null } }, "the shell's connection answers")
    connection.openKernelLink(connection.localKernelId)
    assert.equal(opened.length, kept ? 2 : 3, "a further link is a connection of its own")
  })
}

test("row 1374: the local page's Browser connects straight to this device's kernel and asks no other site", async t => {
  const kernelKeys = await createRelayKeypair()
  const location = new URL("http://127.0.0.1:44123/terminal?local_ui=1&kiosk=1")
  const fetched: string[] = []
  const sockets: FakeLocalSocket[] = []
  t.mock.method(globalThis, "fetch", async (input: string) => {
    fetched.push(input)
    return Response.json({
      kernel_id: "kernel-phone-1",
      daemon_public_key: kernelKeys.publicKeyBase64,
      endpoint_epoch: "epoch-1",
      ws_url: "ws://127.0.0.1:44123/v1/browser",
      ws_nonce: `nonce-${fetched.length}`,
      cloud_origin: null,
    })
  })
  class LoopbackSocket extends FakeLocalSocket {
    constructor(url: string) {
      super(url)
      sockets.push(this)
      queueMicrotask(() => this.emitMessage(JSON.stringify({ kind: "local_challenge", kernel_id: "kernel-phone-1", endpoint_epoch: "epoch-1", challenge: `chal-${sockets.length}` })))
    }
  }
  const before = globalThis.WebSocket
  globalThis.WebSocket = LoopbackSocket as unknown as typeof WebSocket
  try {
    const { openKernelLink, display, localKernelId } = await connectLocalUi({ defaultView: { location } } as unknown as Document)
    const link = roomBrowserHost({ open: openKernelLink, display }).open(localKernelId)
    link.client.catch(() => {})
    const proofs = () => sockets.flatMap(socket => socket.sent).filter(frame => JSON.parse(frame).kind === "local_connect")
    for (let wait = 0; wait < 80 && proofs().length === 0; wait++) await new Promise(resolve => setTimeout(resolve, 10))
    assert.ok(proofs().length > 0, "the Browser's link proves its key to the local kernel")
    assert.ok(sockets.every(socket => socket.url === "ws://127.0.0.1:44123/v1/browser"), sockets.map(socket => socket.url).join(", "))
    assert.ok(fetched.every(url => url.startsWith("http://127.0.0.1:44123/v1/local-ui/")), fetched.join(", "))
    await link.close()
  } finally {
    globalThis.WebSocket = before
  }
})

test("row 1782: mintLocalUiWsNonce throws RelayAccessEndedError when restarted Chariox rejects stale cookie with 403", async () => {
  const staleFetch: typeof fetch = async () => new Response("missing or invalid local ui session", { status: 403 })
  await assert.rejects(
    () => mintLocalUiWsNonce("http://127.0.0.1:44123", staleFetch),
    error => error instanceof RelayAccessEndedError && /Chariox was restarted/.test(error.message),
  )

  const originFetch: typeof fetch = async () => new Response("origin is not the local ui origin", { status: 403 })
  await assert.rejects(
    () => mintLocalUiWsNonce("http://127.0.0.1:44123", originFetch),
    error => error instanceof Error && !(error instanceof RelayAccessEndedError),
  )

  const unavailableFetch: typeof fetch = async () => new Response("unavailable", { status: 503 })
  await assert.rejects(
    () => mintLocalUiWsNonce("http://127.0.0.1:44123", unavailableFetch),
    error => error instanceof Error && !(error instanceof RelayAccessEndedError),
  )
})
