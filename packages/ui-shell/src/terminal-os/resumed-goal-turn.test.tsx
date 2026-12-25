// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import { mount } from "./shell-test-support.js"

const connected = { state: "ready", protocol: 1041 } as const
const row = (index: number, kind: string, text: string) => ({ entry_index: index, sequence: index, timestamp_ms: 2, entry: { kind, text, agent_id: "agent-1" } })
const stoppedCall = JSON.stringify({ id: "call-1", tool: "bash", status: "cancelled", input: { command: "sleep 60" } })

/** A Room whose goal was paused and resumed. `now` is what the kernel says next: whether the follow-up turn runs, the goal, and the end its history names. */
async function resumedGoal(t: TestContext, entries: readonly unknown[] = []) {
  const now = { running: true, goal: { state: "working", paused: false }, ended: "cancelled" }
  const started = Date.now() - 20_000
  const shell = await mount(t)
  const send = shell.kernel.send.bind(shell.kernel)
  shell.kernel.send = (async request => {
    const reply = structuredClone(await send(request)) as Record<string, any>
    // An attach brings the state and the history in one answer.
    const { SessionState: state, SessionHistoryOutline: outline } = { ...reply, ...reply.SessionViewAttached?.state, ...reply.SessionViewAttached?.history } as Record<string, any>
    if (state) {
      state.agent_activity["agent-1"] = now.running
        ? { status: "working", busy: true, active_prompt_count: 1, active_turn: { prompt_id: "task-resume-prompt-9-4", status: "running", phase: "running" } }
        : { status: "idle", busy: false, active_prompt_count: 0 }
      state.session.agent_work = [{ agent_id: "agent-1", work_id: "prompt-9", revision: 5, state: now.goal.state, goal: { id: "goal:prompt-9", objective: "Write GREEN.", paused: now.goal.paused } }]
    }
    const agent = outline?.agents?.find((item: { agent_id: string }) => item.agent_id === "agent-1")
    if (agent) agent.turns = [{
      turn_id: "turn-9", prompt_id: "prompt-9", started_at_ms: started, completed_at_ms: started + (now.ended === "completed" ? 20_000 : 500), lifecycle: now.ended,
      outcome: { kind: now.ended, retryable: false, reason: "" }, user_prompt: row(1, "user_prompt", "Write GREEN."), entries, blobs: [],
    }]
    return reply
  }) as typeof shell.kernel.send
  await act(async () => { shell.kernel.setStatus(connected) })
  await shell.openRoom()
  const wait = (ms: number) => act(async () => { await new Promise(resolve => setTimeout(resolve, ms)) })
  return {
    turn: () => shell.doc.querySelector(`[data-room-pane='agent-1'] .ap-turn[data-turn-id="turn-9"]`)!,
    wait,
    say: async (next: Partial<typeof now>) => {
      Object.assign(now, next)
      await act(async () => { shell.kernel.setStatus({ state: "reconnecting" } as never) })
      await act(async () => { shell.kernel.setStatus(connected) })
      await wait(50)
    },
  }
}

for (const [name, entries] of [["before its first answer", []], ["after a call that Pause stopped", [row(2, "provider_tool", stoppedCall)]]] as const) {
  test(`Row 1790: a goal resumed ${name} shows its message running again, with a clock, and as cancelled once it is paused again`, async t => {
    const { turn, say } = await resumedGoal(t, entries)
    assert.ok(turn().classList.contains("live"))
    assert.doesNotMatch(turn().textContent ?? "", /cancelled/)
    assert.equal(turn().getAttribute("data-turn-outcome"), null)
    assert.match(turn().querySelector(".ap-clock-time")?.textContent ?? "", /^(19|2\d)s$/)
    if (entries.length) assert.equal(turn().querySelector(".ap-steps .live"), null, "the stopped call does not run again")

    await say({ running: false, goal: { state: "working", paused: true } })
    assert.match(turn().textContent ?? "", /cancelled after/)
    assert.equal(turn().querySelector(".ap-clock"), null)
  })
}

test("Row 1790: when the resumed work ends, the message never shows its earlier end before the history names the new one", async t => {
  const { turn, say } = await resumedGoal(t)
  await say({ running: false, goal: { state: "completed", paused: false } })
  assert.ok(turn().classList.contains("live"), "the history still says cancelled")
  await say({ ended: "completed" })
  assert.match(turn().textContent ?? "", /worked for 20s/)
  assert.equal(turn().querySelector(".ap-clock"), null)
})

test("Row 1790: a message does not run on when the history keeps its earlier end", async t => {
  const { turn, say, wait } = await resumedGoal(t)
  await say({ running: false, goal: { state: "completed", paused: false } })
  assert.ok(turn().classList.contains("live"))
  await wait(2_100)
  assert.match(turn().textContent ?? "", /cancelled after/)
  // Resumed once more: it runs again.
  await say({ running: true, goal: { state: "working", paused: false } })
  assert.ok(turn().classList.contains("live"))
})
