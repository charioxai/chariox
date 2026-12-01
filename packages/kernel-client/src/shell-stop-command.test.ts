// MP-08 / MP-10 / MP-11: shared Stop covers active prompts and parked tasks.
import assert from "node:assert/strict"
import test from "node:test"
import { createDefaultShellContext, parseShellCommand } from "./shell-core.js"
import { executeShellCommand } from "./shell-executor.js"

for (const [response, message] of [
  [{ PromptCancelled: { cancellation: { prompt: { id: "active" } } } }, "cancellation requested for prompt active"],
  [{ AgentWorkUpdated: { session_id: "room", work: { work_id: "parked", state: "cancelled" } } }, "cancelled work parked"],
  [{ NothingToStop: { session_id: "room", agent_id: "agent" } }, "nothing to stop"],
] as const) {
  test(`shared stop reports ${message}`, async () => {
    const requests: Record<string, unknown>[] = []
    const context = { ...createDefaultShellContext({ workspace: "/repo", worktree: "/repo" }), sessionId: "room", attachmentId: "terminal", agentId: "agent" }
    const result = await executeShellCommand(parseShellCommand("stop"), context, {
      client: { send: async (request) => { requests.push(request); return response } },
    })
    assert.equal(result.ok, true)
    assert.equal(result.message, message)
    assert.deepEqual(requests, [{ CancelActivePrompt: { session_id: "room", attachment_id: "terminal", target_agent_id: "agent" } }])
    assert.deepEqual(result.data, Object.values(response)[0])
  })
}

for (const [command, request, message] of [
  ["stop work parked 8", { CancelAgentWork: { session_id: "room", attachment_id: "terminal", work_id: "parked", revision: 8 } }, "cancelled work parked"],
  ["cancel work parked 8", { CancelAgentWork: { session_id: "room", attachment_id: "terminal", work_id: "parked", revision: 8 } }, "cancelled work parked"],
  ["stop timer review-timer", { CancelAgentWake: { session_id: "room", attachment_id: "terminal", wake_id: "review-timer" } }, "cancelled timer review-timer"],
] as const) {
  test(`shared shell ${command} cancels exact retained work`, async () => {
    const requests: Record<string, unknown>[] = []
    const task = { work_id: "parked", state: command.includes("timer") ? "waiting" : "cancelled" }
    const response = { AgentWorkUpdated: { session_id: "room", work: task } }
    const context = { ...createDefaultShellContext(), sessionId: "room", attachmentId: "terminal", agentId: "unrelated-active-agent" }
    const result = await executeShellCommand(parseShellCommand(command), context, {
      client: { send: async (sent) => { requests.push(sent); return response } },
    })
    assert.equal(result.ok, true)
    assert.equal(result.message, message)
    assert.deepEqual(requests, [request])
    assert.deepEqual(result.data, response.AgentWorkUpdated)
  })
}

test("shared stop validates exact arguments and revision before sending requests", async () => {
  for (const command of ["stop work", "stop work t", "stop work t -1", "stop work t 1.5", "stop work t NaN", "stop work t 9007199254740992", "stop work t 1 extra", "stop timer", "stop timer t extra", "stop unknown", "stop task parked 8"]) {
    const context = { ...createDefaultShellContext(), sessionId: "room", attachmentId: "terminal" }
    const result = await executeShellCommand(parseShellCommand(command), context, {
      client: { send: async () => { assert.fail(`invalid command sent a request: ${command}`) } },
    })
    assert.equal(result.ok, false, command)
    assert.equal(result.message, "usage: stop [work <work-id> <revision> | timer <wake-id>]", command)
  }
})

// MP-08 / MP-09 / MP-10 / MP-11: idle success cannot satisfy an exact task/timer cancellation.
for (const command of ["stop work missing 1", "stop timer missing"]) {
  test(`${command} still requires the exact cancellation result`, async () => {
    const context = { ...createDefaultShellContext(), sessionId: "room", attachmentId: "terminal" }
    await assert.rejects(executeShellCommand(parseShellCommand(command), context, {
      client: { send: async () => ({ NothingToStop: { session_id: "room", agent_id: "agent" } }) },
    }), /expected AgentWorkUpdated/)
  })
}

// Row 816: the Room's finished work is listed as `session work`; the old `session tasks` word is gone.
test("session work lists the Room's finished work and session tasks is refused", async () => {
  const requests: Record<string, unknown>[] = []
  const context = { ...createDefaultShellContext(), sessionId: "room", attachmentId: "terminal" }
  const page = { work: [{ work_id: "done-1", state: "completed" }], next_before: 7 }
  const client = { send: async (sent: Record<string, unknown>) => { requests.push(sent); return { FinishedRoomWork: page } } }
  const listed = await executeShellCommand(parseShellCommand("session work 9"), context, { client })
  assert.equal(listed.ok, true)
  assert.deepEqual(listed.data, page)
  assert.deepEqual(JSON.parse(listed.message ?? ""), page)
  assert.deepEqual(requests, [{ ListFinishedRoomWork: { session_id: "room", before: 9 } }])
  const usage = await executeShellCommand(parseShellCommand("session work 0"), context, { client })
  assert.equal(usage.message, "usage: session work [before]")
  const old = await executeShellCommand(parseShellCommand("session tasks"), context, { client })
  assert.equal(old.ok, false)
  assert.match(old.message ?? "", /^usage: session list\|status\|work\|/)
  assert.equal(requests.length, 1)
})
