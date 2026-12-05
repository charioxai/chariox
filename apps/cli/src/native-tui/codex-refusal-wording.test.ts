import assert from "node:assert/strict"
import { once } from "node:events"
import test from "node:test"
import WebSocket, { WebSocketServer } from "ws"

import type { RuntimeProviderRun } from "../cli-types.js"
import { LocalIpcError, type LocalIpcClient } from "../ipc.js"
import { bindCodexDisplayTurn, handleCodexNativeTurnSteer } from "./codex-conversation-controls.js"
import { startCodexProxy } from "./codex-proxy.js"
import {
  handleCodexNativeTurnInterrupt,
  handleCodexNativeTurnStart,
  type CodexNativeBindingState,
} from "./codex-turn-submission.js"

const BOUND_RUN = {
  id: "run-1",
  session_id: "session-1",
  agent_instance_id: "agent-1",
  provider: "codex",
  state: "Running",
  structured_endpoint: "ws://127.0.0.1:1",
  provider_session_id: "managed-thread",
} as RuntimeProviderRun

const PLAIN_CODEX_REFUSAL = "Codex is signed out. Choose Sign in in Provider Accounts, then try again."

function unauthenticatedCodexError() {
  return new LocalIpcError(
    "handle kernel response",
    "codex account `work:prod`: not authenticated; choose Sign in for this account in Provider Accounts, then retry",
    "provider_profile_unauthenticated",
    false,
  )
}

test("handleCodexNativeTurnStart returns plain refusal wording and logs raw error", async () => {
  const logged: Array<{ label: string; payload: unknown }> = []
  const responses: Array<{ id?: unknown; error?: { code: number; message: string } }> = []
  const bindState: CodexNativeBindingState = { run: BOUND_RUN, promise: Promise.resolve(BOUND_RUN) }
  const client = {
    send: async () => { throw unauthenticatedCodexError() },
  } as unknown as LocalIpcClient

  await handleCodexNativeTurnStart(
    { id: 1, method: "turn/start", params: { threadId: "display-thread", input: [{ type: "text", text: "hello" }] } },
    {
      client,
      sessionId: "session-1",
      attachmentId: "attachment-1",
      agentId: "agent-1",
      bindState,
      inlineLocalAttachments: false,
      debug: (label, payload) => logged.push({ label, payload }),
    },
    (message) => responses.push(message as typeof responses[number]),
  )

  assert.deepEqual(responses, [{ id: 1, error: { code: -32000, message: PLAIN_CODEX_REFUSAL } }])
  const failureLog = logged.find(entry => entry.label === "native_prompt_submit_failed")?.payload as { error?: string } | undefined
  assert.match(failureLog?.error ?? "", /kernel transport `handle kernel response` failed: codex account `work:prod`: not authenticated/)
})

test("handleCodexNativeTurnSteer returns plain refusal wording and logs raw error", async () => {
  const logged: Array<{ label: string; payload: unknown }> = []
  const responses: Array<{ id?: unknown; error?: { code: number; message: string } }> = []
  const bindState: CodexNativeBindingState = { run: BOUND_RUN, promise: Promise.resolve(BOUND_RUN) }
  bindCodexDisplayTurn(bindState, "display-thread", "display-turn", "home-prompt")
  const client = {
    send: async () => { throw unauthenticatedCodexError() },
  } as unknown as LocalIpcClient

  await handleCodexNativeTurnSteer(
    {
      id: 2,
      method: "turn/steer",
      params: { threadId: "display-thread", expectedTurnId: "display-turn", input: [{ type: "text", text: "follow up" }] },
    },
    {
      client,
      sessionId: "session-1",
      attachmentId: "attachment-1",
      agentId: "agent-1",
      bindState,
      inlineLocalAttachments: false,
      debug: (label, payload) => logged.push({ label, payload }),
    },
    (message) => responses.push(message as typeof responses[number]),
  )

  assert.deepEqual(responses, [{ id: 2, error: { code: -32000, message: PLAIN_CODEX_REFUSAL } }])
  const failureLog = logged.find(entry => entry.label === "native_prompt_steer_failed")?.payload as { error?: string } | undefined
  assert.match(failureLog?.error ?? "", /kernel transport `handle kernel response` failed: codex account `work:prod`: not authenticated/)
})

test("handleCodexNativeTurnInterrupt returns plain refusal wording", async () => {
  const responses: Array<{ id?: unknown; error?: { code: number; message: string } }> = []
  const bindState: CodexNativeBindingState = { run: BOUND_RUN, promise: Promise.resolve(BOUND_RUN) }
  bindCodexDisplayTurn(bindState, "display-thread", "display-turn", "home-prompt")
  const client = {
    send: async () => { throw unauthenticatedCodexError() },
  } as unknown as LocalIpcClient

  await handleCodexNativeTurnInterrupt(
    { id: 3, method: "turn/interrupt", params: { threadId: "display-thread", turnId: "display-turn" } },
    { client, sessionId: "session-1", attachmentId: "attachment-1", agentId: "agent-1", bindState },
    (message) => responses.push(message as typeof responses[number]),
  )

  assert.deepEqual(responses, [{ id: 3, error: { code: -32000, message: PLAIN_CODEX_REFUSAL } }])
})

test("startCodexProxy returns plain refusal wording and logs raw error across turn/start, turn/steer, and compaction", async () => {
  const upstream = new WebSocketServer({ host: "127.0.0.1", port: 0 })
  await once(upstream, "listening")
  upstream.on("connection", (socket) => {
    socket.on("message", (raw) => {
      const msg = JSON.parse(raw.toString()) as { id?: unknown; method?: string }
      if (msg.method === "initialize") socket.send(JSON.stringify({ id: msg.id, result: { userAgent: "fixture" } }))
      else if (msg.method === "thread/start") socket.send(JSON.stringify({ id: msg.id, result: { thread: { id: "display-thread" } } }))
    })
  })
  const upstreamAddr = upstream.address()
  assert(upstreamAddr && typeof upstreamAddr !== "string")

  const logged: Array<{ label: string; payload: unknown }> = []
  const bindState: CodexNativeBindingState = {
    run: { ...BOUND_RUN, structured_endpoint: `ws://127.0.0.1:${upstreamAddr.port}` },
    promise: Promise.resolve({ ...BOUND_RUN, structured_endpoint: `ws://127.0.0.1:${upstreamAddr.port}` }),
    structuredEndpoint: `ws://127.0.0.1:${upstreamAddr.port}`,
  }
  bindCodexDisplayTurn(bindState, "display-thread", "display-turn", "home-prompt")

  const client = {
    send: async () => { throw unauthenticatedCodexError() },
  } as unknown as LocalIpcClient

  const proxy = await startCodexProxy({
    upstreamEndpoint: `ws://127.0.0.1:${upstreamAddr.port}`,
    client,
    sessionId: "session-1",
    attachmentId: "attachment-1",
    agentId: "agent-1",
    model: "gpt-5.4",
    effort: "medium",
    bindState,
    inlineLocalAttachments: false,
    debug: (label, payload) => logged.push({ label, payload }),
  })

  const proxyAddr = proxy.address()
  assert(proxyAddr && typeof proxyAddr !== "string")
  const ws = new WebSocket(`ws://127.0.0.1:${proxyAddr.port}`)
  await once(ws, "open")

  try {
    const rpc = async (id: number, method: string, params: Record<string, unknown>) => {
      const reply = new Promise<{ id?: unknown; result?: unknown; error?: { code: number; message: string } }>((resolve) => {
        const onMessage = (raw: WebSocket.RawData) => {
          const parsed = JSON.parse(raw.toString()) as { id?: unknown; result?: unknown; error?: { code: number; message: string } }
          if (parsed.id === id) {
            ws.off("message", onMessage)
            resolve(parsed)
          }
        }
        ws.on("message", onMessage)
      })
      ws.send(JSON.stringify({ id, method, params }))
      return reply
    }

    await rpc(1, "initialize", {})
    await rpc(2, "thread/start", {})

    const startReply = await rpc(3, "turn/start", { threadId: "display-thread", input: [{ type: "text", text: "hi" }] })
    assert.equal(startReply.error?.message, PLAIN_CODEX_REFUSAL)

    const steerReply = await rpc(4, "turn/steer", {
      threadId: "display-thread",
      expectedTurnId: "display-turn",
      input: [{ type: "text", text: "steer" }],
    })
    assert.equal(steerReply.error?.message, PLAIN_CODEX_REFUSAL)

    const compactReply = await rpc(5, "thread/compact/start", { threadId: "display-thread" })
    assert.equal(compactReply.error?.message, PLAIN_CODEX_REFUSAL)

    for (const label of ["native_prompt_submit_failed", "native_prompt_steer_failed", "managed_compaction_failed"]) {
      const entry = logged.find(item => item.label === label)?.payload as { error?: string } | undefined
      assert.match(entry?.error ?? "", /kernel transport `handle kernel response` failed: codex account `work:prod`: not authenticated/, label)
    }
  } finally {
    ws.terminate()
    for (const socket of upstream.clients) socket.terminate()
    await new Promise<void>(resolve => proxy.close(() => resolve()))
    await new Promise<void>(resolve => upstream.close(() => resolve()))
  }
})
