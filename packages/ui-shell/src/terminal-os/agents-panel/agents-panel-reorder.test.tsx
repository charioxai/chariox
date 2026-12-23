// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { act } from "react"
import { noAgentsPanelFilters, type AgentsPanelChoices, type DataStore, type KernelId, type Navigator, type PersonAgentRow, type PersonAgents, type PersonAgentStatus } from "@chariox/terminal-domain"
import { DataProvider } from "../data/data-context.js"
import { AgentsPanel } from "./agents-panel.js"

class StubResizeObserver {
  observe() {}
  unobserve() {}
  disconnect() {}
}

const kernelId = "kernel-1" as KernelId

function makeRow(agentId: string, name: string, status: PersonAgentStatus): PersonAgentRow {
  return {
    kernel_id: kernelId,
    room_id: "room-1",
    agent_id: agentId,
    name,
    status,
    provider: "claude",
    worktree: { kind: "directory", label: "/work/ws" },
    machine: "studio",
    project: null,
    room_name: "usage",
    activity_line: null,
    last_said: null,
    last_active_ms: Date.now() - 60_000,
    hidden: false,
    unreachable: false,
  }
}

function makeAgents(rows: readonly PersonAgentRow[]): PersonAgents {
  const count = (status: PersonAgentStatus) => rows.filter(r => r.status === status).length
  return {
    rows,
    totals: {
      working: count("working"),
      waiting: count("waiting"),
      blocked: count("blocked"),
      done: count("done"),
      idle: count("idle"),
    },
    groups: {
      machines: [{ id: kernelId, name: "studio" }],
      projects: [],
      rooms: [{ kernel_id: kernelId, room_id: "room-1", name: "usage", project_id: null }],
    },
  }
}

test("Row 1717: moving an agent across status groups never applies overlapping FLIP transforms to rows", async t => {
  const dom = new JSDOM("<!doctype html><body></body>")
  Object.assign(globalThis, {
    IS_REACT_ACT_ENVIRONMENT: true,
    window: dom.window,
    document: dom.window.document,
    Element: dom.window.Element,
    HTMLElement: dom.window.HTMLElement,
    ResizeObserver: globalThis.ResizeObserver ?? StubResizeObserver,
  })
  const { createRoot } = await import("react-dom/client")
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })

  // Stub deterministic non-zero row tops based on DOM order so any FLIP transform computation sees real deltaY.
  const origRect = window.HTMLElement.prototype.getBoundingClientRect
  window.HTMLElement.prototype.getBoundingClientRect = function () {
    if (this.classList?.contains("agents-item")) {
      const all = [...host.querySelectorAll(".agents-item")]
      const idx = all.indexOf(this)
      const top = 60 + Math.max(0, idx) * 48
      return { top, bottom: top + 44, left: 0, right: 240, width: 240, height: 44, x: 0, y: top, toJSON() { return {} } }
    }
    return origRect.call(this)
  }
  t.after(() => { window.HTMLElement.prototype.getBoundingClientRect = origRect })

  const choices: AgentsPanelChoices = { group: "status", filters: noAgentsPanelFilters }
  const emptyDeletes: readonly never[] = []
  const emptyStore = { get: () => emptyDeletes, subscribe: () => () => {} }
  const commonProps = {
    navigator: { prompts: { pendingDeletes: emptyStore } } as unknown as Navigator,
    place: { width: "compact" as const, pinned: true, setWidth() {}, setPinned() {}, close() {} },
    choices,
    change() {},
    search: "",
    onSearch() {},
    selected: null,
    takeFocus: false,
    startButton: () => null,
    onOpen() {},
    changeRoom: async () => true,
    onSeeArchive() {},
    favoriteRooms: [],
    toggleFavorite() {},
    openRoom() {},
    openProject() {},
    pinnedProjects: [],
    toggleProjectPin() {},
  }

  const initial = makeAgents([
    makeRow("a-idle-1", "agent-1", "idle"),
    makeRow("a-idle-2", "Boss", "idle"),
    makeRow("a-w1", "Worker1", "blocked"),
    makeRow("a-w2", "Worker2", "blocked"),
  ])
  const fakeStore = { subscribe: () => () => {}, snapshot: () => undefined, peek: () => undefined } as unknown as DataStore
  await act(async () => { root.render(<DataProvider store={fakeStore}><AgentsPanel {...commonProps} agents={initial} /></DataProvider>) })

  const moved = makeAgents([
    makeRow("a-w1", "Worker1", "working"),
    makeRow("a-idle-1", "agent-1", "idle"),
    makeRow("a-idle-2", "Boss", "idle"),
    makeRow("a-w2", "Worker2", "blocked"),
  ])
  await act(async () => { root.render(<DataProvider store={fakeStore}><AgentsPanel {...commonProps} agents={moved} /></DataProvider>) })

  const items = [...host.querySelectorAll<HTMLElement>(".agents-item")]
  assert.equal(items.length, 4)
  for (const item of items) {
    assert.notEqual(item.dataset.moving, "true", "re-sorted rows must not run overlapping FLIP motion")
    assert.equal(item.style.transform, "", "re-sorted rows must keep identity transform so rows never cover each other")
  }
})
