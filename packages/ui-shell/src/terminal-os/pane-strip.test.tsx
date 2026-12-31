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
async function openRoom(t: TestContext, phone = false) {
  const idle: Array<() => void> = [], laidOut: string[] = [], heights: number[] = []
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
    laidOut, heights,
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

test("a cold Room does not paint its pane at width 0 before ResizeObserver reports the strip size", async t => {
  const before = Object.getOwnPropertyDescriptor(window, "ResizeObserver")
  const beforeMedia = Object.getOwnPropertyDescriptor(window, "matchMedia")
  const callbacks: Array<() => void> = []
  let isPhone = false
  Object.defineProperty(window, "matchMedia", {
    configurable: true,
    value: (query: string) => ({ matches: isPhone && query === phoneMediaQuery, addEventListener() {}, removeEventListener() {} }),
  })
  Object.defineProperty(window, "ResizeObserver", {
    configurable: true,
    value: class {
      private cb: () => void
      constructor(cb: () => void) { this.cb = cb }
      observe() { callbacks.push(this.cb) }
      disconnect() {}
    },
  })
  const beforeW = Object.getOwnPropertyDescriptor(window.HTMLElement.prototype, "offsetWidth")
  const beforeH = Object.getOwnPropertyDescriptor(window.HTMLElement.prototype, "clientHeight")
  Object.defineProperty(window.HTMLElement.prototype, "offsetWidth", { configurable: true, get: () => 921 })
  Object.defineProperty(window.HTMLElement.prototype, "clientHeight", { configurable: true, get: () => 780 })
  t.after(() => {
    if (before) Object.defineProperty(window, "ResizeObserver", before); else Reflect.deleteProperty(window, "ResizeObserver")
    if (beforeMedia) Object.defineProperty(window, "matchMedia", beforeMedia); else Reflect.deleteProperty(window, "matchMedia")
    if (beforeW) Object.defineProperty(window.HTMLElement.prototype, "offsetWidth", beforeW); else Reflect.deleteProperty(window.HTMLElement.prototype, "offsetWidth")
    if (beforeH) Object.defineProperty(window.HTMLElement.prototype, "clientHeight", beforeH); else Reflect.deleteProperty(window.HTMLElement.prototype, "clientHeight")
  })

  function SingleRoom() {
    const strip = useRoomStrip({ storage: null, principal: null, kernelId: "k", roomId: "r-cold-1", agents: ["agent-1"], ready: true, selected: "agent-1", select: () => {} })
    return <PaneStrip strip={strip} agents={["agent-1"]} ready label="Agents" overviewAgents={new Map()} renderPane={id => <article>{id}</article>} />
  }
  const host = document.body.appendChild(document.createElement("div")), root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  await act(async () => root.render(<SingleRoom />))

  const pane = host.querySelector<HTMLElement>('[data-strip-pane="agent-1"]')!
  assert.notEqual(pane.style.width, "0px", "single-pane cold Room must not paint at 0px width before ResizeObserver")
  assert.equal(pane.style.width, "calc(100% - 12px)")
  assert.equal(pane.style.height, "calc(100% - 12px)")
  assert.equal(pane.style.transform, "translate(6px, 6px)")

  await act(async () => { callbacks.splice(0).forEach(cb => cb()) })
  assert.equal(pane.style.width, "909px")
  assert.equal(pane.style.height, "768px")
  assert.equal(pane.style.transform, "translate(6px, 6px)")

  function MultiRoom({ roomId }: { readonly roomId: string }) {
    const strip = useRoomStrip({ storage: null, principal: null, kernelId: "k", roomId, agents: ["agent-1", "agent-2"], ready: true, selected: "agent-1", select: () => {} })
    return <PaneStrip strip={strip} agents={["agent-1", "agent-2"]} ready label="Agents" overviewAgents={new Map()} renderPane={id => <article>{id}</article>} />
  }
  const host2 = document.body.appendChild(document.createElement("div")), root2 = createRoot(host2)
  t.after(async () => { await act(async () => root2.unmount()); host2.remove() })
  await act(async () => root2.render(<MultiRoom roomId="r-cold-2" />))

  const multiPane = host2.querySelector<HTMLElement>('[data-strip-pane="agent-1"]')!
  assert.equal(multiPane.style.visibility, "hidden", "desktop multi-pane cold Room must not visibly paint at 0px width before measurement")
  await act(async () => { callbacks.splice(0).forEach(cb => cb()) })
  assert.equal(multiPane.style.visibility, "")
  assert.equal(multiPane.style.width, "909px")

  // On a phone (compact), the selected pane fills the strip even in a multi-agent Room.
  isPhone = true
  const host3 = document.body.appendChild(document.createElement("div")), root3 = createRoot(host3)
  t.after(async () => { await act(async () => root3.unmount()); host3.remove() })
  await act(async () => root3.render(<MultiRoom roomId="r-cold-phone" />))
  const phoneSelected = host3.querySelector<HTMLElement>('[data-strip-pane="agent-1"]')!
  const phoneOther = host3.querySelector<HTMLElement>('[data-strip-pane="agent-2"]')!
  assert.equal(phoneSelected.style.width, "calc(100% - 12px)")
  assert.equal(phoneOther.style.visibility, "hidden")
})

test("wave 3 phone Room footer: hides agent summary and fullscreen at <= 480px and carries no dead context-field rules (row 3290)", () => {
  const narrowLine = paneStripStyles.split("\n").find(line => line.startsWith("@container room-footer (max-width: 480px)"))
  assert.ok(narrowLine, "paneStripStyles defines a <= 480px room-footer container query")
  assert.match(narrowLine, /\.room-agent-summary,\s*\.terminal-os \.room-window-footer:not\(\[data-sub-agents-footer\]\) \.room-footer-fullscreen\s*\{\s*display:\s*none;\s*\}/, "phone room footer hides summary and fullscreen at <= 480px")
  assert.doesNotMatch(paneStripStyles, /\[data-room-project\]|\[data-room-name\]/, "removed Room footer context fields have no dead CSS rules")
})
