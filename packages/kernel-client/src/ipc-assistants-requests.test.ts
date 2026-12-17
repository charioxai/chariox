import test from "node:test"
import assert from "node:assert/strict"
import { assistantsMinimumProtocolVersion, assistantsRequest } from "./ipc-assistants-requests.js"
import type { AssistantsResult, RoomListSnapshot } from "./kernel-types.js"

test("assistants requests carry their action as the kernel's tag, from protocol 1040", () => {
  assert.equal(assistantsMinimumProtocolVersion, 1040)
  assert.deepEqual(assistantsRequest({ action: "list" }), { Assistants: { action: "list" } })
  assert.deepEqual(
    assistantsRequest({ action: "create", provider: "claude", model: "opus", make_default: true }),
    { Assistants: { action: "create", provider: "claude", model: "opus", make_default: true } },
  )
  assert.deepEqual(
    assistantsRequest({ action: "rename", assistant_id: "assistant-1", name: "Helper" }),
    { Assistants: { action: "rename", assistant_id: "assistant-1", name: "Helper" } },
  )
})

test("an assistant view reads from both its result and the Room list snapshot", () => {
  const assistant = {
    assistant_id: "assistant-1", name: "Assistant", provider: "claude", model: null, account_profile: null, effort: null,
    is_default: true, default_since_ms: 1, thread: { session_id: "room-1", agent_id: "agent-1" }, machine_alias: "studio",
    activity: "idle", created_at_ms: 1,
  } as const
  const result: AssistantsResult = { kind: "ensured", assistant, created: true }
  const snapshot: Pick<RoomListSnapshot, "assistants"> = { assistants: [assistant] }
  assert.equal(result.kind === "ensured" && result.assistant.thread.agent_id, snapshot.assistants?.[0]?.thread.agent_id)
})
