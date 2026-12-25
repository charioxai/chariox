import assert from "node:assert/strict"
import test from "node:test"

import { LocalIpcError, type LocalIpcClient } from "../ipc.js"
import { startOpenCodeProxy } from "./opencode-proxy.js"

// A prompt the kernel refuses reaches the person as the kernel's reason, not as
// a bare "502 Bad Gateway" (OpenCode's toast prints the status line).
test("a refused OpenCode prompt names the reason in the status line", async (t) => {
  const reason = "OpenCode model `x` needs an OpenCode account that is not connected. Add the model's provider in Provider Accounts."
  const client = {
    send: async (request: Record<string, unknown>) => {
      if ("ListAgents" in request) return { AgentsListed: { agents: [{ id: "agent-1", provider: "opencode", account_profile: "test", model: "opencode/x" }] } }
      if ("GetProviderRun" in request) return { ProviderRun: { provider_run: { id: "run-1", model: "opencode/x", variant: null } } }
      if ("SubmitPrompt" in request) throw new Error(reason)
      throw new Error(`unexpected request ${Object.keys(request)}`)
    },
  } as unknown as LocalIpcClient
  const proxy = await startOpenCodeProxy({
    password: "made-up", client,
    sessionId: "home-session", attachmentId: "attachment-1", agentId: "agent-1",
    inlineLocalAttachments: true, debug: () => {},
  })
  proxy.bindProviderRun({
    id: "run-1", session_id: "home-session", agent_instance_id: "agent-1",
    adapter_key: "opencode", provider: "opencode", account_profile: "test",
    model: "opencode/x", variant: null, usage_tokens_total: null,
    state: "Running", provider_session_id: "provider-session",
  })
  t.after(() => new Promise<void>((resolve) => proxy.server.close(() => resolve())))
  const address = proxy.server.address()
  assert(address && typeof address !== "string")
  const response = await fetch(`http://127.0.0.1:${address.port}/api/session/provider-session/prompt`, {
    method: "POST", headers: { "content-type": "application/json", authorization: `Basic ${Buffer.from("opencode:made-up").toString("base64")}` },
    body: JSON.stringify({ id: "msg_1", text: "hello", files: [], delivery: "steer" }),
  })
  await response.arrayBuffer()
  assert.equal(response.status, 502)
  assert.match(response.statusText, /needs an OpenCode account.*Provider Accounts/)
})

test("a LocalIpcError unauthenticated provider refusal strips transport wrappers in the OpenCode status line and logs raw detail", async (t) => {
  const logged: Array<{ label: string; payload: unknown }> = []
  const client = {
    send: async (request: Record<string, unknown>) => {
      if ("ListAgents" in request) return { AgentsListed: { agents: [{ id: "agent-1", provider: "opencode", account_profile: "test", model: "opencode/x" }] } }
      if ("GetProviderRun" in request) return { ProviderRun: { provider_run: { id: "run-1", model: "opencode/x", variant: null } } }
      if ("SubmitPrompt" in request) {
        throw new LocalIpcError(
          "handle kernel response",
          "opencode account `x`: not authenticated; choose Sign in for this account in Provider Accounts, then retry",
          "provider_profile_unauthenticated",
          false,
        )
      }
      throw new Error(`unexpected request ${Object.keys(request)}`)
    },
  } as unknown as LocalIpcClient
  const proxy = await startOpenCodeProxy({
    password: "made-up", client,
    sessionId: "home-session", attachmentId: "attachment-1", agentId: "agent-1",
    inlineLocalAttachments: true, debug: (label, payload) => logged.push({ label, payload }),
  })
  proxy.bindProviderRun({
    id: "run-1", session_id: "home-session", agent_instance_id: "agent-1",
    adapter_key: "opencode", provider: "opencode", account_profile: "test",
    model: "opencode/x", variant: null, usage_tokens_total: null,
    state: "Running", provider_session_id: "provider-session",
  })
  t.after(() => new Promise<void>((resolve) => proxy.server.close(() => resolve())))
  const address = proxy.server.address()
  assert(address && typeof address !== "string")
  const response = await fetch(`http://127.0.0.1:${address.port}/api/session/provider-session/prompt`, {
    method: "POST", headers: { "content-type": "application/json", authorization: `Basic ${Buffer.from("opencode:made-up").toString("base64")}` },
    body: JSON.stringify({ id: "msg_1", text: "hello", files: [], delivery: "steer" }),
  })
  const body = await response.json() as { message: string }
  assert.equal(response.status, 502)
  assert.equal(response.statusText, "OpenCode is signed out. Choose Sign in in Provider Accounts, then try again.")
  assert.equal(body.message, "OpenCode is signed out. Choose Sign in in Provider Accounts, then try again.")
  assert.doesNotMatch(response.statusText, /kernel transport|handle kernel response|account `/i)
  const loggedError = logged.find(entry => entry.label === "proxy_request_failed")?.payload as { error?: string } | undefined
  assert.match(loggedError?.error ?? "", /kernel transport `handle kernel response` failed: opencode account `x`: not authenticated/)
})
