// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { phoneMediaQuery } from "@chariox/terminal-os-model"
import { act, useState } from "react"
import { createRoot } from "react-dom/client"
import { PaneStrip } from "./pane-strip.js"
import { paneStripStyles } from "./pane-strip-styles.js"
import { useRoomStrip } from "./use-room-strip.js"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })
const agents = ["agent-a", "agent-b", "agent-c"]

/** A Room of three agents in a view as wide as a phone, which shows one of them, on a page whose idle moments the test gives. */
async function openRoom(t: TestContext, phone = false, turns = 0) {
  const idle: Array<() => void> = [], laidOut: string[] = [], heights: number[] = [], turnsLaidOut: string[] = []
  const define = (target: object, name: string, descriptor: PropertyDescriptor) => {
    const before = Object.getOwnPropertyDescriptor(target, name)
    Object.defineProperty(target, name, { configurable: true, ...descriptor })
    t.after(() => { if (before) Object.defineProperty(target, name, before); else Reflect.deleteProperty(target, name) })
  }
  define(window, "matchMedia", { value: (query: string) => ({ matches: phone && query === phoneMediaQuery, addEventListener() {}, removeEventListener() {} }) })
  define(window, "requestIdleCallback", { value: (run: () => void) => idle.push(run) })
  define(window, "cancelIdleCallback", { value: (id: number) => { idle[id - 1] = () => {} } })
  define(window.HTMLElement.prototype, "offsetWidth", { get: () => 390 })
  define(window.HTMLElement.prototype, "clientHeight", { get: () => 700 })
  define(window.HTMLElement.prototype, "scrollHeight", { get(this: HTMLElement) { laidOut.push(this.dataset.of!); return heights.shift() ?? 700 } })
  define(window.HTMLElement.prototype, "getBoundingClientRect", { value(this: HTMLElement) { if (this.dataset.turnPart) turnsLaidOut.push(this.dataset.turnPart); return { x: 0, y: 0, top: 0, left: 0, right: 390, bottom: 700, width: 390, height: 700 } } })
  let choose = (_id: string) => {}, read = () => {}
  function Room() {
    const [selected, select] = useState("agent-a"), [ready, setReady] = useState(false)
    choose = select
    read = () => setReady(true)
    const strip = useRoomStrip({ storage: null, principal: null, kernelId: "k", roomId: "r", agents, ready: true, selected, select })
    return <PaneStrip strip={strip} agents={agents} ready={ready} label="Agents" overviewAgents={new Map()}
      renderPane={(id, drawn) => drawn ? <article className="agent-terminal" data-of={id}>{`talk of ${id}`}{Array.from({ length: turns }, (_, turn) => <div key={turn} className="ap-turn"><p data-turn-part={`${id} ${turn + 1}`} /></div>)}</article> : <article />} />
  }
  const host = document.body.appendChild(document.createElement("div")), root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  await act(async () => root.render(<Room />))
  return {
    laidOut, heights, turnsLaidOut,
    pane: (id: string) => host.querySelector<HTMLElement>(`[data-strip-pane="${id}"]`)!,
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
  assert.deepEqual([room.drawn(), room.laidOut], [["agent-a", "agent-b"], ["agent-b", "agent-b"]], "its height stayed the same, so all of it is laid out")
  await room.idle()
  assert.deepEqual(room.drawn(), agents)
  await room.idle()
  await room.idle()
  assert.deepEqual(room.laidOut.slice(2), ["agent-c", "agent-c"])
})

test("a conversation still being drawn is laid out ahead until all of it is", async t => {
  const room = await openRoom(t)
  await room.read()
  await room.idle()
  room.heights.push(300, 900, 1400)
  for (let moment = 0; moment < 3; moment++) await room.idle()
  assert.deepEqual([room.drawn(), room.laidOut.length], [["agent-a", "agent-b"], 3])
  room.heights.push(1400)
  await room.idle()
  assert.equal(room.laidOut.length, 4)
  for (let moment = 0; moment < 3; moment++) await room.idle()
  assert.deepEqual([room.drawn(), room.laidOut.slice(4)], [agents, ["agent-c", "agent-c"]])
})

test("the last five turns of a pane out of view are laid out one at a time, from the end, before the next pane is drawn", async t => {
  const room = await openRoom(t, true, 7)
  await room.read()
  for (let moment = 0; moment < 2; moment++) await room.idle()
  assert.deepEqual(room.turnsLaidOut, [], "first the pane itself")
  for (const turn of [7, 6, 5, 4, 3]) {
    await room.idle()
    assert.equal(room.turnsLaidOut.at(-1), `agent-b ${turn}`)
  }
  assert.deepEqual([room.turnsLaidOut.length, room.drawn()], [5, ["agent-a", "agent-b"]])
  for (let moment = 0; moment < 2; moment++) await room.idle()
  assert.deepEqual([room.turnsLaidOut.length, room.drawn()], [5, agents])
  for (let moment = 0; moment < 8; moment++) await room.idle()
  assert.deepEqual(room.turnsLaidOut.slice(5), [7, 6, 5, 4, 3].map(turn => `agent-c ${turn}`), "then the next pane's")
})

test("an agent chosen before the page is idle is drawn at once, and stays drawn when another one is chosen", async t => {
  const room = await openRoom(t)
  await room.choose("agent-c")
  assert.deepEqual(room.drawn(), ["agent-a", "agent-c"])
  await room.choose("agent-a")
  assert.deepEqual(room.drawn(), ["agent-a", "agent-c"])
})

test("going to another agent moves the panes with a transform, so no step of the slide lays the page out again", async t => {
  const room = await openRoom(t)
  await room.choose("agent-b")
  const { transform, left } = room.pane("agent-b").style
  assert.match(transform, /^translate\(-?\d+px, -?\d+px\)$/)
  assert.equal(left, "")
  assert.match(paneStripStyles, /\.strip-pane \{[^}]*transition: transform /)
})

test("a phone hides a pane out of view without `inert`, which would restyle its whole conversation; a desktop keeps `inert`", async t => {
  const phone = await openRoom(t, true)
  await phone.choose("agent-c")
  assert.deepEqual([phone.pane("agent-a").dataset.outOfView, phone.pane("agent-a").hasAttribute("inert"), phone.pane("agent-c").dataset.outOfView], ["true", false, undefined])
  const desktop = await openRoom(t)
  await desktop.choose("agent-c")
  assert.equal(desktop.pane("agent-a").hasAttribute("inert"), true)
})
