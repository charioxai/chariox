import test from "node:test"
import assert from "node:assert/strict"
import type { VisitorPage, VisitorTurn } from "@chariox/agent-trigger-gateway/types"
import { visitorConversation } from "./agent-trigger-client.js"
import { orderedEntries, reconcileSnapshot, type LiveState } from "./agent-trigger-live.js"

const turn = (position: number, changes: Partial<VisitorTurn> = {}): VisitorTurn => ({ position, prompt_id: `p${position}`, input: { prompt: `Question ${position}` }, sent_at_ms: position * 100, state: "done", finished_at_ms: position * 100 + 50,
  answers: [{ text: `Answer ${position}`, at_ms: position * 100 + 40 }], answered_elsewhere: false, not_confirmed: false, images: [], new_conversation: false, ...changes })
const page = (turns: VisitorTurn[], next_before: number | null = null) => visitorConversation({ ingress_id: "desk", agent_id: "agent", agent_alias: "Desk", enabled: true, online: true, takes_visitors: true, turns, next_before } satisfies VisitorPage)
const empty = (): LiveState => ({ entries: new Map(), turns: new Map() })
const texts = (state: LiveState) => orderedEntries(state).map(entry => entry.text)

test("row 1855: a running answer grows in place, and a late answer stays below the request it answers", () => {
  const state = empty()
  reconcileSnapshot(state, page([turn(9, { state: "working", finished_at_ms: null, answers: [{ text: "One mo", at_ms: 910 }] })]))
  state.turns.get("p9")!.expanded = true
  reconcileSnapshot(state, page([turn(9, { answers: [{ text: "One moment.", at_ms: 910 }] }), turn(10)]))
  assert.deepEqual(texts(state), ["Question 9", "One moment.", "Question 10", "Answer 10"])
  assert.equal(state.turns.get("p9")!.expanded, true, "what the visitor opened stays open")
  reconcileSnapshot(state, page([turn(9, { finished_at_ms: 2_000, answers: [{ text: "One moment.", at_ms: 910 }, { text: "The late answer.", at_ms: 1_990 }] }), turn(10)]))
  assert.deepEqual(texts(state), ["Question 9", "One moment.", "The late answer.", "Question 10", "Answer 10"])
})

test("row 1855: earlier requests stay when the newest ones are read again", () => {
  const state = empty()
  reconcileSnapshot(state, page([turn(30)], 30))
  reconcileSnapshot(state, page([turn(2)]))
  reconcileSnapshot(state, page([turn(30, { answers: [{ text: "Changed", at_ms: 3_040 }] })], 30))
  assert.deepEqual(texts(state), ["Question 2", "Answer 2", "Question 30", "Changed"])
})
