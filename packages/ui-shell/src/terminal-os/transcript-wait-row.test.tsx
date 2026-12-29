// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import type { AgentRef, Navigator, RoomLiveness, RoomSession } from "@chariox/terminal-domain"
import { TranscriptWaitRow } from "./pane-activity.js"
import { runningAgentsForDelete } from "./delete-agent-confirm.js"

const store = <T,>(value: T) => ({ get: () => value, subscribe: () => () => {} })
const navigator = { kernels: store({ byId: {}, order: [] }) } as unknown as Navigator
const session = { stops: store({ waits: [], wakes: [] }) } as unknown as RoomSession
const agent = { kernelId: "k", sessionId: "r", agentId: "a" } as AgentRef

async function waitingRow(t: test.TestContext, liveness: RoomLiveness): Promise<string | null> {
  const dom = new JSDOM('<!doctype html><div id="app"></div>', { pretendToBeVisual: true })
  Object.assign(globalThis, { window: dom.window, document: dom.window.document, IS_REACT_ACT_ENVIRONMENT: true })
  const root = createRoot(dom.window.document.getElementById("app")!)
  t.after(async () => { await act(async () => root.unmount()); dom.window.close() })
  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={agent} events={[]} liveness={liveness} session={session} />))
  return dom.window.document.querySelector("[data-wait-row]")?.textContent ?? null
}
const minutesAgo = (minutes: number) => Date.now() - minutes * 60_000

test("row 1282: the waiting row says a background command runs in the background", async t => {
  const row = await waitingRow(t, { stalled: false, events: [{ kind: "background_command", label: "command cargo test -p chariox-kernel", sinceMs: minutesAgo(12) }] })
  assert.equal(row, "Waiting for cargo test -p chariox-kernel, in background (12 min)")
})

test("row 1283: the waiting row names a tool call that has been silent for long, and only then", async t => {
  const silentFor = (minutes: number): RoomLiveness => ({ stalled: false, events: [], lastActivityAtMs: minutesAgo(minutes), waitingOn: { kind: "tool", detail: "bash", sinceMs: minutesAgo(minutes) } })
  assert.equal(await waitingRow(t, silentFor(2)), "Running bash · 2 min, no output for 2 min")
  assert.equal(await waitingRow(t, silentFor(0)), null, "a call that has just started shows no waiting row")
})

test("row 1256: delete confirmation still treats a detached waitEvent as active work without a wake banner", () => {
  const entries = runningAgentsForDelete({
    target: agent,
    agent: {
      id: "a",
      name: "agent-1",
      status: "idle",
      banners: [],
      waitEvents: [{ id: "w3", kind: "background_command", label: "command pnpm build", sinceMs: 1000, taskId: "t3", waitStartedAtMs: 1000, cancelWakeId: "w3" }],
    },
  })
  assert.deepEqual(entries, [{ id: "a", name: "agent-1", work: "waiting on command pnpm build", depth: 0 }])
})
