// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { LocalIpcClient } from "../ipc.js"
import { openCodeNativePermissionChoice } from "./opencode-permission.js"
import { startOpenCodeProxy } from "./opencode-proxy.js"

// MP-08/MP-10/MP-11: current official permission replies must resolve the
// exact kernel interaction rather than approving only the upstream provider.
for (const [decision, choice] of [["once", "allow_once"], ["always", "allow_session"], ["reject", "deny"]]) {
  test(`MP-11 current OpenCode decision ${decision} preserves ${choice}`, () => {
    assert.equal(openCodeNativePermissionChoice({ decision }), choice)
  })
}

test("MP-11 unknown OpenCode permission choices fail closed", () => {
  assert.equal(openCodeNativePermissionChoice({ decision: "not-a-decision" }), null)
  assert.equal(openCodeNativePermissionChoice({}), null)
})

for (const [route, body, expectedStatus, choice] of [
  ["/api/session/provider-session/permission/per-current/reply", { decision: "once" }, 204, "allow_once"],
  ["/api/session/provider-session/permission/per-current/reply", { decision: "always" }, 204, "allow_session"],
  ["/api/session/provider-session/permission/per-current/reply", { decision: "reject" }, 204, "deny"],
  ["/api/session/provider-session/permission/per-current/reply", { decision: "unknown" }, 400, null],
  ["/api/session/provider-session/permission/per-old/reply", { decision: "once" }, 409, null],
  ["/api/session/another-session/permission/per-current/reply", { decision: "once" }, 409, null],
] as const) {
  test(`MP-08/MP-10/MP-11 ${route} ${JSON.stringify(body)} resolves only its matching interaction`, async (t) => {
    const responses: Record<string, unknown>[] = []
    const client = {
      async send(request: Record<string, unknown>) {
        if ("GetSessionState" in request) return { SessionState: { session: {
          id: "home-session", agents: [], active_provider_run_id: "run-1",
          active_prompt: null, queued_prompts: [],
          active_interactions: [{
            id: "opencode-permission-per-current", agent_id: "agent-1", kind: "permission",
            level: "warning", message: "Allow research tool?", requested_at_ms: 1,
            choices: [{ id: "allow_once", label: "Allow once", reply: "allow_once" }],
          }],
        } } }
        if ("RespondToInteraction" in request) {
          responses.push(request)
          return { InteractionResponded: { session: {} } }
        }
        // A reply passed on to OpenCode would end here as well: native replies go through kernel admission.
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
      model: "opencode/big-pickle", variant: null, usage_tokens_total: null,
      state: "Running", provider_session_id: "provider-session",
    })
    t.after(() => new Promise<void>((resolve) => proxy.server.close(() => resolve())))
    const proxyAddress = proxy.server.address()
    assert(proxyAddress && typeof proxyAddress !== "string")
    const response = await fetch(`http://127.0.0.1:${proxyAddress.port}${route}`, {
      method: "POST", headers: { "content-type": "application/json", authorization: `Basic ${Buffer.from("opencode:made-up").toString("base64")}` }, body: JSON.stringify(body),
    })
    await response.arrayBuffer()
    assert.equal(response.status, expectedStatus)
    assert.deepEqual(responses, choice === null ? [] : [{ RespondToInteraction: {
      session_id: "home-session", interaction_id: "opencode-permission-per-current",
      choice_id: choice, custom_reply: null,
    } }])
  })
}

test("row 2409: OpenCode window POST /form/:formId/reply forwards whole answer by field key via kernel", async (t) => {
  const forwarded: Record<string, unknown>[] = []
  let upstreamStatus = 204
  const client = {
    async send(request: Record<string, unknown>) {
      if ("NativeProviderServer" in request) {
        forwarded.push(request)
        return {
          NativeProviderServer: {
            result: { result: "response", status: upstreamStatus, body: upstreamStatus === 204 ? "" : "{\"message\":\"already settled\"}" },
          },
        }
      }
      throw new Error(`unexpected request ${Object.keys(request)}`)
    },
  } as unknown as LocalIpcClient
  const proxy = await startOpenCodeProxy({
    password: "made-up",
    client,
    sessionId: "home-session",
    attachmentId: "attachment-1",
    agentId: "agent-1",
    inlineLocalAttachments: true,
    debug: () => {},
  })
  proxy.bindProviderRun({
    id: "run-1",
    session_id: "home-session",
    agent_instance_id: "agent-1",
    adapter_key: "opencode",
    provider: "opencode",
    account_profile: "test",
    model: "opencode/big-pickle",
    variant: null,
    usage_tokens_total: null,
    state: "Running",
    provider_session_id: "provider-session",
  })
  t.after(() => new Promise<void>((resolve) => proxy.server.close(() => resolve())))
  const proxyAddress = proxy.server.address()
  assert(proxyAddress && typeof proxyAddress !== "string")
  const auth = `Basic ${Buffer.from("opencode:made-up").toString("base64")}`

  // Wrong conversation returns 409 without reaching the kernel server bridge.
  const wrong = await fetch(`http://127.0.0.1:${proxyAddress.port}/api/session/other-session/form/frm-1/reply`, {
    method: "POST",
    headers: { "content-type": "application/json", authorization: auth },
    body: JSON.stringify({ answer: { q0: "Cobalt" } }),
  })
  assert.equal(wrong.status, 409)
  assert.equal(forwarded.length, 0)

  // Skipped first question, everything skipped, and custom text before option all pass through unchanged.
  for (const payload of [
    { answer: { q1: ["Mango"] } },
    { answer: {} },
    { answer: { q0: ["my text", "Mango"] } },
  ]) {
    const res: Response = await fetch(`http://127.0.0.1:${proxyAddress.port}/api/session/provider-session/form/frm-1/reply`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: auth },
      body: JSON.stringify(payload),
    })
    assert.equal(res.status, 204)
  }
  assert.deepEqual(
    forwarded.map((req) => (req.NativeProviderServer as Record<string, unknown>).operation),
    [
      { operation: "request", method: "POST", path: "/api/session/provider-session/form/frm-1/reply", body: { answer: { q1: ["Mango"] } } },
      { operation: "request", method: "POST", path: "/api/session/provider-session/form/frm-1/reply", body: { answer: {} } },
      { operation: "request", method: "POST", path: "/api/session/provider-session/form/frm-1/reply", body: { answer: { q0: ["my text", "Mango"] } } },
    ],
  )

  // Upstream rejection (e.g. already settled) is returned to OpenCode's window rather than faking 204.
  upstreamStatus = 409
  const settled = await fetch(`http://127.0.0.1:${proxyAddress.port}/api/session/provider-session/form/frm-1/reply`, {
    method: "POST",
    headers: { "content-type": "application/json", authorization: auth },
    body: JSON.stringify({ answer: { q0: "Cobalt" } }),
  })
  assert.equal(settled.status, 409)
})
