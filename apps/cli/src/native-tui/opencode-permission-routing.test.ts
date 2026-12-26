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

test("row 2409: OpenCode window POST /form/:formId/reply routes through kernel Question cards", async (t) => {
  const responses: Record<string, unknown>[] = []
  const queue = [
    {
      id: "opencode-question-frm-1-0-0",
      agent_id: "agent-1",
      kind: "choice",
      level: "info",
      message: "Pick a color?",
      requested_at_ms: 1,
      choices: [
        { id: "option-0", label: "Crimson", reply: "Crimson" },
        { id: "option-1", label: "Cobalt", reply: "Cobalt" },
        { id: "cancel", label: "Cancel", reply: "cancel" },
      ],
      custom_choice: { id: "other" },
    },
    {
      id: "opencode-question-frm-1-1-0",
      agent_id: "agent-1",
      kind: "choice",
      level: "info",
      message: "Pick fruits?",
      requested_at_ms: 2,
      choices: [
        { id: "option-0", label: "Mango", reply: "Mango" },
        { id: "option-1", label: "Plum", reply: "Plum" },
        { id: "cancel", label: "Cancel", reply: "cancel" },
      ],
      custom_choice: { id: "other" },
    },
    {
      id: "opencode-question-frm-1-1-1",
      agent_id: "agent-1",
      kind: "choice",
      level: "info",
      message: "Pick fruits?\n\nChosen: Mango",
      requested_at_ms: 3,
      choices: [
        { id: "option-1", label: "Plum", reply: "Plum" },
        { id: "done", label: "Done", reply: "Done" },
        { id: "cancel", label: "Cancel", reply: "cancel" },
      ],
      custom_choice: { id: "other" },
    },
  ]
  let idx = 0
  const client = {
    async send(request: Record<string, unknown>) {
      if ("GetSessionState" in request) {
        return {
          SessionState: {
            session: {
              id: "home-session",
              agents: [],
              active_provider_run_id: "run-1",
              active_prompt: null,
              queued_prompts: [],
              active_interactions: idx < queue.length ? [queue[idx]] : [],
            },
          },
        }
      }
      if ("RespondToInteraction" in request) {
        responses.push(request)
        idx++
        return { InteractionResponded: { session: {} } }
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

  // Wrong conversation returns 409 without touching the card.
  const wrong = await fetch(`http://127.0.0.1:${proxyAddress.port}/api/session/other-session/form/frm-1/reply`, {
    method: "POST",
    headers: { "content-type": "application/json", authorization: auth },
    body: JSON.stringify({ answer: { q0: "Cobalt" } }),
  })
  assert.equal(wrong.status, 409)
  assert.equal(responses.length, 0)

  // Matching conversation resolves multi-question + multi-select through kernel cards and returns 204.
  const ok = await fetch(`http://127.0.0.1:${proxyAddress.port}/api/session/provider-session/form/frm-1/reply`, {
    method: "POST",
    headers: { "content-type": "application/json", authorization: auth },
    body: JSON.stringify({ answer: { q0: "Cobalt", q1: ["Mango"] } }),
  })
  assert.equal(ok.status, 204)
  assert.deepEqual(responses, [
    { RespondToInteraction: { session_id: "home-session", interaction_id: "opencode-question-frm-1-0-0", choice_id: "option-1", custom_reply: null } },
    { RespondToInteraction: { session_id: "home-session", interaction_id: "opencode-question-frm-1-1-0", choice_id: "option-0", custom_reply: null } },
    { RespondToInteraction: { session_id: "home-session", interaction_id: "opencode-question-frm-1-1-1", choice_id: "done", custom_reply: null } },
  ])

  // Late reply after card closed returns 409 cleanly.
  const late = await fetch(`http://127.0.0.1:${proxyAddress.port}/api/session/provider-session/form/frm-1/reply`, {
    method: "POST",
    headers: { "content-type": "application/json", authorization: auth },
    body: JSON.stringify({ answer: { q0: "Cobalt" } }),
  })
  assert.equal(late.status, 409)
})
