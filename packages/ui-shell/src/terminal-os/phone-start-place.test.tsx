// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1939: Start on the phone opens where the person left its list, already in the first picture.
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createStore, noAgentsPanelFilters, type Navigator, type PersonAgentRow, type PersonAgents } from "@chariox/terminal-domain"

import type { PhoneStartState } from "./agents-panel/phone-start-state.js"

// A tall phone with the lowest rows: the list shows more of them than its first picture draws at its top.
const rowPx = 46, listTop = 100, listPx = 586, screenPx = 932
const kernel = "kernel-1" as PersonAgentRow["kernel_id"]
const agents = (count: number, first = 0, status: (id: number) => PersonAgentRow["status"] = () => "idle"): PersonAgents => ({
  rows: Array.from({ length: count }, (_, at) => ({
    kernel_id: kernel, room_id: "room-1", agent_id: `agent-${first + at}`, name: `Agent ${first + at}`, status: status(first + at), provider: "claude", worktree: null,
    machine: "Studio", project: null, room_name: "Release", activity_line: null, last_said: null, last_active_ms: 1, hidden: false, unreachable: false,
  } as unknown as PersonAgentRow)),
  totals: { working: 0, waiting: 0, blocked: 0, done: 0, idle: count },
  groups: { machines: [{ id: kernel, name: "Studio" }], projects: [], rooms: [{ kernel_id: kernel, room_id: "room-1", name: "Release", project_id: null }] },
})

test("row 1939: Start on the phone opens at the agent the person left at the top, before the first picture", async t => {
  const view = window as unknown as Window & typeof globalThis
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true, HTMLElement: view.HTMLElement, Element: view.Element, Node: view.Node, MutationObserver: view.MutationObserver, CSS: { escape: (text: string) => text.replace(/["\\]/g, "\\$&") } })
  // The rest of the rows comes a frame later; a test that never draws that frame sees the first picture.
  const frames: FrameRequestCallback[] = []
  const frame = { requestAnimationFrame: (run: FrameRequestCallback) => frames.push(run), cancelAnimationFrame: () => {} }
  Object.assign(globalThis, frame); Object.assign(view, frame)
  // Rows of one height, moved by how far the list is scrolled.
  const rect = view.HTMLElement.prototype.getBoundingClientRect
  view.HTMLElement.prototype.getBoundingClientRect = function (this: HTMLElement) {
    const list = this.closest<HTMLElement>(".agents-list"), at = list && this.dataset.agent ? [...list.querySelectorAll("[data-agent]")].indexOf(this) : -1
    const top = listTop + (at < 0 ? 0 : at * rowPx - list!.scrollTop), height = at < 0 ? listPx : rowPx
    return { x: 0, y: top, top, left: 0, width: 390, right: 390, height, bottom: top + height, toJSON() {} } as DOMRect
  }
  // As in a browser, a list cannot be moved further than its drawn rows reach.
  const moved = new WeakMap<Element, number>()
  const scroll = Object.getOwnPropertyDescriptor(view.Element.prototype, "scrollTop")!
  Object.defineProperty(view.Element.prototype, "scrollTop", { configurable: true,
    get(this: Element) { return moved.get(this) ?? 0 },
    set(this: Element, to: number) { moved.set(this, Math.max(0, Math.min(to, this.querySelectorAll("[data-agent]").length * rowPx - listPx))) },
  })
  const screen = Object.getOwnPropertyDescriptor(view, "innerHeight")
  Object.defineProperty(view, "innerHeight", { configurable: true, value: screenPx })
  t.after(() => {
    view.HTMLElement.prototype.getBoundingClientRect = rect
    Object.defineProperty(view.Element.prototype, "scrollTop", scroll)
    if (screen) Object.defineProperty(view, "innerHeight", screen)
  })

  const { AgentsPanel } = await import("./agents-panel/agents-panel.js")
  const { DataProvider } = await import("./data/data-context.js")
  const { createDataStore } = await import("@chariox/terminal-domain")
  const navigator = { prompts: { pendingDeletes: createStore([]) } } as unknown as Navigator
  const phone: PhoneStartState = {}
  const open = async (shown: PersonAgents, selected: string | null = null, group: "room" | "status" = "room") => {
    const host = document.body.appendChild(document.createElement("div")), root = createRoot(host)
    await act(async () => root.render(
      <DataProvider store={createDataStore({ principal: "person-1", persistence: null })}>
        <AgentsPanel navigator={navigator} agents={shown} place={{ phone, width: "compact", pinned: false, setWidth: () => {}, setPinned: () => {}, close: () => {} }}
          choices={{ filters: noAgentsPanelFilters, group }} change={() => {}} search="" onSearch={() => {}} selected={selected} takeFocus={false} startButton={() => null}
          onOpen={() => {}} changeRoom={async () => true} onSeeArchive={() => {}} favoriteRooms={[]} toggleFavorite={() => {}} openRoom={() => {}} openProject={() => {}} pinnedProjects={[]} toggleProjectPin={() => {}} />
      </DataProvider>))
    const list = host.querySelector<HTMLElement>(".agents-list")!
    return {
      list,
      atTop: () => { const row = [...list.querySelectorAll<HTMLElement>("[data-agent]")].find(each => each.getBoundingClientRect().bottom > listTop)!; return { agent: row.dataset.agent!.split("/").at(-1), offset: row.getBoundingClientRect().top - listTop } },
      offsetOf: (agent: string) => list.querySelector(`[data-agent$="/${agent}"]`)!.getBoundingClientRect().top - listTop,
      rows: () => list.querySelectorAll("[data-agent]").length,
      drawRest: async () => { for (let i = 0; i < 4; i++) await act(async () => { for (const run of frames.splice(0)) run(0) }) },
      close: async () => { await act(async () => root.unmount()); host.remove(); frames.length = 0 },
    }
  }

  const first = await open(agents(60))
  assert.equal(first.list.scrollTop, 0)
  assert.equal(first.rows(), 8, "a list at its top draws only its first rows at once")
  await first.drawRest()
  assert.equal(first.rows(), 60)
  first.list.scrollTop = 20 * rowPx + 20
  await first.close()

  const again = await open(agents(60), "kernel-1/room-1/agent-0")
  assert.deepEqual(again.atTop(), { agent: "agent-20", offset: -20 }, "in the first picture, not after it")
  assert.ok(again.rows() >= 34 && again.rows() < 60, `the first picture draws the rows down to that place and a screen more, not all: ${again.rows()}`)
  await again.drawRest()
  assert.deepEqual(again.atTop(), { agent: "agent-20", offset: -20 }, "and it stays when the rest is drawn, also with another agent selected")
  await again.close()

  // Two agents that came in above do not push the place away.
  const more = await open(agents(62, -2))
  assert.deepEqual(more.atTop(), { agent: "agent-20", offset: -20 })
  more.list.scrollTop = 0
  await more.close()
  const top = await open(agents(60))
  assert.equal(top.list.scrollTop, 0, "a list left at its top opens at its top")
  await top.close()

  // The agent at the top is gone: the list opens at its top.
  phone.place = [{ id: "kernel-1/room-1/agent-99", offset: -20 }]
  const gone = await open(agents(60))
  assert.equal(gone.list.scrollTop, 0)
  assert.equal(gone.rows(), 8)
  await gone.close()

  // The agent at the top was done, was opened and is idle now: the list stays among the done ones, at the next agent, where that one stood.
  const done = await open(agents(60, 0, id => id < 40 ? "done" : "idle"), null, "status")
  await done.drawRest()
  done.list.scrollTop = 20 * rowPx + 20
  const next = done.offsetOf("agent-21")
  assert.deepEqual(done.atTop(), { agent: "agent-20", offset: -20 })
  await done.close()
  const seen = await open(agents(60, 0, id => id < 40 && id !== 20 ? "done" : "idle"), null, "status")
  assert.equal(seen.offsetOf("agent-21"), next)
  await seen.close()
})
