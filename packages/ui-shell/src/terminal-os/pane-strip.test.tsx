// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act, useState } from "react"
import { createRoot } from "react-dom/client"
import { PaneStrip } from "./pane-strip.js"
import { useRoomStrip } from "./use-room-strip.js"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })
const agents = ["agent-a", "agent-b", "agent-c"]

/** A Room of three agents in a view as wide as a phone, which shows one of them, on a page whose idle moments the test gives. */
async function openRoom(t: TestContext) {
  const idle: Array<() => void> = [], laidOut: string[] = []
  const define = (target: object, name: string, descriptor: PropertyDescriptor) => {
    const before = Object.getOwnPropertyDescriptor(target, name)
    Object.defineProperty(target, name, { configurable: true, ...descriptor })
    t.after(() => { if (before) Object.defineProperty(target, name, before); else Reflect.deleteProperty(target, name) })
  }
  define(window, "requestIdleCallback", { value: (run: () => void) => idle.push(run) })
  define(window, "cancelIdleCallback", { value: (id: number) => { idle[id - 1] = () => {} } })
  define(window.HTMLElement.prototype, "offsetWidth", { get: () => 390 })
  define(window.HTMLElement.prototype, "clientHeight", { get: () => 700 })
  define(window.HTMLElement.prototype, "scrollHeight", { get(this: HTMLElement) { laidOut.push(this.dataset.of!); return 700 } })
  let choose = (_id: string) => {}, read = () => {}
  function Room() {
    const [selected, select] = useState("agent-a"), [ready, setReady] = useState(false)
    choose = select
    read = () => setReady(true)
    const strip = useRoomStrip({ storage: null, principal: null, kernelId: "k", roomId: "r", agents, ready: true, selected, select })
    return <PaneStrip strip={strip} agents={agents} ready={ready} label="Agents" overviewAgents={new Map()}
      renderPane={(id, drawn) => drawn ? <article className="agent-terminal" data-of={id}>{`talk of ${id}`}</article> : <article />} />
  }
  const host = document.body.appendChild(document.createElement("div")), root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  await act(async () => root.render(<Room />))
  return {
    laidOut,
    drawn: () => agents.filter(id => host.textContent!.includes(`talk of ${id}`)),
    choose: (id: string) => act(async () => choose(id)),
    read: () => act(async () => read()),
    idle: () => act(async () => { idle.splice(0).forEach(run => run()) }),
  }
}

test("a Room opens with the agent in view and draws the others one at a time while the page is idle", async t => {
  const room = await openRoom(t)
  await room.idle()
  assert.deepEqual(room.drawn(), ["agent-a"], "until the Room is read only the agent in view is drawn")
  await room.read()
  assert.deepEqual(room.drawn(), ["agent-a"], "the others wait for an idle moment")
  await room.idle()
  assert.deepEqual([room.drawn(), room.laidOut], [["agent-a", "agent-b"], []])
  await room.idle()
  assert.deepEqual([room.drawn(), room.laidOut], [["agent-a", "agent-b"], ["agent-b"]], "a pane out of view is laid out ahead of the first look at it, before the next one is drawn")
  await room.idle()
  await room.idle()
  assert.deepEqual([room.drawn(), room.laidOut], [agents, ["agent-b", "agent-c"]])
})

test("an agent chosen before the page is idle is drawn at once, and stays drawn when another one is chosen", async t => {
  const room = await openRoom(t)
  await room.choose("agent-c")
  assert.deepEqual(room.drawn(), ["agent-a", "agent-c"])
  await room.choose("agent-a")
  assert.deepEqual(room.drawn(), ["agent-a", "agent-c"])
})
