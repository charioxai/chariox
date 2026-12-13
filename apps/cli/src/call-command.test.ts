import assert from "node:assert/strict"
import test from "node:test"
import { CommandFailure } from "./agent-command-table.js"
import { callCommandOf, parseCallArguments, runCall } from "./call-command.js"

const command = (...argv: string[]) => callCommandOf(parseCallArguments(argv))

test("call actions are the kernel's Call commands with the person as handler", () => {
  assert.deepEqual(command("status"), { op: "status" })
  assert.deepEqual(command("answer", "call-1"), { op: "answer", call_id: "call-1", handler: { kind: "person" } })
  assert.deepEqual(command("decline", "call-1"), { op: "decline", call_id: "call-1" })
  assert.deepEqual(command("hangup", "call-1"), { op: "hangup", call_id: "call-1" })
  assert.deepEqual(command("route", "call-1", "--muted"), { op: "set_audio_route", call_id: "call-1", muted: true, speaker: false })
  assert.deepEqual(command("route", "call-1"), { op: "set_audio_route", call_id: "call-1", muted: false, speaker: false })
  assert.deepEqual(command("read", "call-1"), { op: "read", call_id: "call-1", after_seq: 0 })
  assert.deepEqual(command("history"), { op: "history", limit: 20 })
  assert.deepEqual(command("history", "--limit", "5", "--before", "1765450000000"), { op: "history", limit: 5, before_ms: 1765450000000 })
  assert.deepEqual(command("place", "+49 170 1234567"), { op: "place", number: "+49 170 1234567", handler: { kind: "person" } })
  assert.deepEqual(command("takeover", "call-1"), { op: "take_over", call_id: "call-1" })
  assert.deepEqual(command("instruct", "call-1", "Say Thursday is fine."), { op: "instruct", call_id: "call-1", text: "Say Thursday is fine." })
})

test("call refuses a missing call id, misplaced flags and unknown actions before sending", () => {
  for (const argv of [["answer"], ["route"], ["place"], ["status", "call-1"], ["status", "--muted"], ["answer", "call-1", "--limit", "3"], ["history", "--limit", "0"], ["dial", "112"], [], ["route", "call-1", "--muted", "--muted"], ["history", "--limit"], ["status", "--bogus"], ["answer", "a", "b"], ["instruct", "call-1"], ["takeover"], ["read", "call-1", "extra"]]) {
    assert.throws(() => command(...argv), CommandFailure, argv.join(" "))
  }
})

test("call sends one Call request and prints its result", async () => {
  const sent: unknown[] = []
  const result = await runCall(parseCallArguments(["decline", "call-1"]), async body => {
    sent.push(body)
    return { Call: { result: { event: "call", call: { call_id: "call-1" }, lines: [], next_seq: 0 } } }
  })
  assert.deepEqual(sent, [{ Call: { command: { op: "decline", call_id: "call-1" } } }])
  assert.deepEqual(result, { event: "call", call: { call_id: "call-1" }, lines: [], next_seq: 0 })
})

test("call agent keeps the policy and changes only the phone's call agent", async () => {
  const sent: Record<string, any>[] = []
  const policy = { inbound_mode: "ask_owner", blocked_numbers: ["+4930999"], max_call_duration_secs: 600 }
  const send = async (body: Record<string, any>) => {
    sent.push(body)
    if (body.Call.command.op === "status") return { Call: { result: { event: "status", status: { policy } } } }
    return { Call: { result: { event: "status", status: { policy: body.Call.command.policy } } } }
  }
  await runCall(parseCallArguments(["agent", "claude", "claude-sonnet-5-5", "work"]), send)
  assert.deepEqual(sent[1], { Call: { command: { op: "set_policy", policy: { ...policy, call_agent: { provider: "claude", model: "claude-sonnet-5-5", account_id: "work" } } } } })
  await runCall(parseCallArguments(["agent", "codex", "gpt-5.5"]), send)
  assert.deepEqual(sent[3]!.Call.command.policy.call_agent, { provider: "codex", model: "gpt-5.5", account_id: null })
  await runCall(parseCallArguments(["agent", "none"]), send)
  assert.deepEqual(sent[5]!.Call.command.policy, policy)
  await assert.rejects(runCall(parseCallArguments(["agent", "claude"]), send), /PROVIDER MODEL/)
})
