// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What is drawn again when something in a Room changes, counted the way React's own developer tools count it.
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"

/** The part of React's tree the developer tools read: a drawing that did work carries the flag, and what was left alone keeps its children. */
interface Fiber { readonly type: unknown; readonly flags: number; readonly memoizedProps: unknown; readonly child: Fiber | null; readonly sibling: Fiber | null; readonly alternate: Fiber | null }

let drawn: string[] = []
const performedWork = 1
const nameOf = (type: unknown): string => typeof type === "function" ? type.name : typeof type === "object" && type !== null && "type" in type ? nameOf(type.type) : ""
function count(now: Fiber, before: Fiber | null): void {
  if (before && (now.flags & performedWork)) {
    const name = nameOf(now.type), props = now.memoizedProps as { readonly agent?: { readonly id?: string } } | null
    if (name) drawn.push(props?.agent?.id ? `${name} ${props.agent.id}` : name)
  }
  if (now.child !== before?.child) for (let child = now.child; child; child = child.sibling) count(child, before ? child.alternate : null)
}
// React looks for this when it loads, so it is here before anything that brings React with it.
Object.assign(globalThis, { __REACT_DEVTOOLS_GLOBAL_HOOK__: { supportsFiber: true, inject: () => 1, onCommitFiberUnmount() {}, onCommitFiberRoot: (_: number, root: { readonly current: Fiber }) => { if (root.current.alternate) count(root.current, root.current.alternate) } } })
const { act } = await import("react")
const { mount } = await import("./shell-test-support.js")

/** A Room with three agents at rest, all three panes drawn. */
async function openRoom(t: Parameters<typeof mount>[0]) {
  const shell = await mount(t, { beforeStart: ({ kernel }) => { kernel.moreAgents = ["agent-2", "agent-3"]; kernel.unread = false } })
  for (const [side, size] of [["offsetWidth", 1200], ["clientHeight", 800]] as const) Object.defineProperty(shell.doc.defaultView!.HTMLElement.prototype, side, { configurable: true, get: () => size })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1041 }) })
  await shell.openRoom()
  const panes = () => shell.doc.querySelectorAll("[data-room-pane] .agent-terminal").length
  // The panes out of view are drawn while the page is idle.
  for (let wait = 0; panes() < 3 && wait < 60; wait++) await act(async () => { await new Promise(resolve => setTimeout(resolve, 50)) })
  assert.equal(panes(), 3, "all three agents have their panes")
  drawn = []
  return shell
}

test("what an agent does draws its own pane again: not another agent's, and no text of any conversation", async t => {
  const shell = await openRoom(t)
  // agent-2 begins to work and agent-1's queued prompt is gone; nothing changed for agent-3.
  await act(async () => { shell.kernel.emit({ event: "agent_activity_changed", session_id: "room-1", agent_activity_revision: 1_000_000, agent_activity: { "agent-1": { unread_idle_output: false, waiting: shell.kernel.waiting, working: false }, "agent-2": { working: true } } } as never) })
  assert.ok(drawn.includes("AgentPane agent-2"), `the agent that began to work is drawn: ${drawn}`)
  assert.deepEqual(drawn.filter(name => /^(AgentPane agent-3|ReferenceText|FileReferences|RoomTurn)$/.test(name)), [])
})

test("a tap on an agent draws the pane it leaves and the pane it goes to, and no other", async t => {
  const shell = await openRoom(t)
  await act(async () => { shell.doc.querySelector<HTMLElement>("[data-room-pane='agent-2']")!.dispatchEvent(new shell.doc.defaultView!.Event("pointerdown", { bubbles: true })) })
  assert.ok(drawn.includes("AgentPane agent-2"), `the chosen agent is drawn: ${drawn}`)
  assert.ok(!drawn.includes("AgentPane agent-3"), `the third agent is not: ${drawn}`)
})
