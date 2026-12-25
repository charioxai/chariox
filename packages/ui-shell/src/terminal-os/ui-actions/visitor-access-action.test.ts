// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1997: an agent of the owner reaches the switches for visitors' agents through agent.trigger, and hears when nothing was done.
import assert from "node:assert/strict"
import test from "node:test"

import { runShellUiAction, type ShellUiContext } from "./shell-ui-actions.js"

const kernel = { id: "k", name: "Studio", projects: [{ rooms: [{ room: { id: "s1", title: "Desk" } }] }] }
function shell(answer: (request: Record<string, any>) => Record<string, unknown>) {
  const asked: unknown[] = []
  const context = { outline: [kernel], navigator: { requestKernel: async (id: string, request: Record<string, any>) => { asked.push([id, request]); return answer(request) } } } as unknown as ShellUiContext
  return { asked, run: async (input: Record<string, unknown>) => runShellUiAction(context, "agent.trigger", { room: "Desk", trigger_id: "t1", ...input }) }
}
const done = (request: Record<string, any>) => ({ AgentTriggerUpdated: { trigger: { source: { visitor_access: { change_files: false, ...request.UpdateAgentTrigger.visitor_access } } } } })

test("an agent turns one thing on and off, and only that one is sent", async () => {
  const { asked, run } = shell(done)
  assert.deepEqual(await run({ action: "allow_visitors", permission: "change_files" }), { room: "Desk", trigger_id: "t1", action: "allow_visitors", permission: "change_files" })
  await run({ action: "refuse_visitors", permission: "change_files" })
  assert.deepEqual(asked, [true, false].map(on => ["k", { UpdateAgentTrigger: { session_id: "s1", trigger_id: "t1", visitor_access: { change_files: on } } }]))
})

test("a missing or unknown permission is refused with the names, and nothing is sent", async () => {
  const { asked, run } = shell(done)
  for (const input of [{}, { permission: "everything" }]) await assert.rejects(run({ action: "allow_visitors", ...input }), { code: "invalid_input", message: /permission is required when action is allow_visitors: change_files, / })
  assert.deepEqual(asked, [])
})

test("an answer that does not say it was done is a failure, in both directions", async () => {
  for (const [action, trigger] of [["allow_visitors", { source: { visitor_access: { change_files: false } } }], ["allow_visitors", {}], ["refuse_visitors", { source: { visitor_access: { change_files: true } } }]] as const) {
    const { run } = shell(() => ({ AgentTriggerUpdated: { trigger } }))
    await assert.rejects(run({ action, permission: "change_files" }), { code: "trigger_change_failed" })
  }
  await assert.rejects(shell(() => { throw Error("offline") }).run({ action: "allow_visitors", permission: "change_files" }), { code: "trigger_change_failed", message: /offline/ })
})

test("an owner's agent opens and closes a public address through agent.trigger and hears refusals", async () => {
  const { asked, run } = shell(request => ({
    AgentTriggerUpdated: {
      trigger: {
        open_to_everybody: request.UpdateAgentTrigger.open_to_everybody,
        ...(request.UpdateAgentTrigger.open_to_everybody ? { public_url: "https://chariox.example/agent-triggers/d1/" } : {}),
      },
    },
  }))
  assert.deepEqual(await run({ action: "open_to_everybody" }), {
    room: "Desk",
    trigger_id: "t1",
    action: "open_to_everybody",
    public_url: "https://chariox.example/agent-triggers/d1/",
  })
  assert.deepEqual(await run({ action: "close_to_everybody" }), { room: "Desk", trigger_id: "t1", action: "close_to_everybody" })
  assert.deepEqual(asked, [true, false].map(open => ["k", { UpdateAgentTrigger: { session_id: "s1", trigger_id: "t1", open_to_everybody: open } }]))

  const unconfirmed = shell(() => ({ AgentTriggerUpdated: { trigger: { open_to_everybody: false } } }))
  await assert.rejects(unconfirmed.run({ action: "open_to_everybody" }), { code: "trigger_change_failed" })
})
