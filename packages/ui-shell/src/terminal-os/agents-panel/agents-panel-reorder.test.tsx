// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { act, useRef } from "react"
import { agentsSearchParams, agentsSearchResource, noAgentsPanelFilters, type AgentSearchHit, type AgentsPanelChoices, type DataStore, type KernelId, type Navigator, type PersonAgentRow, type PersonAgents, type PersonAgentStatus } from "@chariox/terminal-domain"
import { DataProvider } from "../data/data-context.js"
import { AgentsPanel } from "./agents-panel.js"
import { useScrollIndicator } from "./agents-panel-motion.js"
import { agentsPanelStyles } from "./agents-panel-styles.js"
import { agentsPanelMoreStyles } from "./agents-panel-more-styles.js"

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

function parseTranslate(transform: string): { readonly x: number; readonly y: number } {
  const match = /translate3d\(\s*(-?\d+(?:\.\d+)?)(?:px)?\s*,\s*(-?\d+(?:\.\d+)?)(?:px)?\s*,\s*0(?:px)?\s*\)/.exec(transform)
  return match ? { x: Number(match[1]), y: Number(match[2]) } : { x: 0, y: 0 }
}

interface CapturedItem {
  readonly element: HTMLElement
  readonly kind: "header" | "row" | "match"
  readonly isHeader: boolean
  readonly label: string
  readonly top: number
  readonly bottom: number
  readonly dx: number
  readonly dy: number
  readonly opacity: string
  readonly moving: boolean
  readonly entering: boolean
}

function assertZeroOverlapEveryFrame(items: readonly CapturedItem[], context: string): void {
  const fractions = [0, 0.1, 0.25, 0.5, 0.75, 0.9, 1]
  for (const progress of fractions) {
    const boxes = items.map(item => ({
      label: item.label,
      top: item.top + (1 - progress) * item.dy,
      bottom: item.bottom + (1 - progress) * item.dy,
    }))
    for (let i = 0; i < boxes.length; i += 1) {
      for (let j = i + 1; j < boxes.length; j += 1) {
        const overlap = Math.min(boxes[i]!.bottom, boxes[j]!.bottom) - Math.max(boxes[i]!.top, boxes[j]!.top)
        assert.ok(
          overlap <= 0.5,
          `${context}: overlap ${overlap.toFixed(1)}px at t=${progress} between ${boxes[i]!.label} [${boxes[i]!.top.toFixed(1)}..${boxes[i]!.bottom.toFixed(1)}] and ${boxes[j]!.label} [${boxes[j]!.top.toFixed(1)}..${boxes[j]!.bottom.toFixed(1)}]`,
        )
      }
    }
  }
}

async function runScenario(
  t: test.TestContext,
  opts: {
    readonly phone: boolean
    readonly reducedMotion: boolean
    readonly initial: PersonAgents
    readonly next: PersonAgents
    readonly search?: string
    readonly searchHits?: readonly AgentSearchHit[]
    readonly collapsed?: readonly PersonAgentStatus[]
  },
) {
  const dom = new JSDOM("<!doctype html><body></body>")
  const rafQueue: FrameRequestCallback[] = []
  let rafId = 0
  Object.assign(dom.window, {
    matchMedia: (query: string) => ({
      matches: opts.reducedMotion && query.includes("prefers-reduced-motion"),
      media: query,
      addEventListener() {},
      removeEventListener() {},
    }),
    requestAnimationFrame: (cb: FrameRequestCallback) => { rafQueue.push(cb); return ++rafId },
    cancelAnimationFrame: () => {},
  })
  Object.assign(globalThis, {
    IS_REACT_ACT_ENVIRONMENT: true,
    window: dom.window,
    document: dom.window.document,
    Element: dom.window.Element,
    HTMLElement: dom.window.HTMLElement,
    ResizeObserver: globalThis.ResizeObserver ?? StubResizeObserver,
    requestAnimationFrame: dom.window.requestAnimationFrame,
    cancelAnimationFrame: dom.window.cancelAnimationFrame,
  })
  const { createRoot } = await import("react-dom/client")
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })

  // Vertical layout rects in DOM order for every section header, agent row and search-match line. Headers and rows stack;
  // a search-match line stands where the stylesheet's own margins put it, so a rule that lays it over its row shows here.
  const matchMargins = /\.agents-row-match \{[^}]*?margin: (-?\d+)(?:px)? 0 var\(--size-(\d+)\);/.exec(agentsPanelMoreStyles)
  assert.ok(matchMargins, "the search-match line's margins are read from the stylesheet")
  const matchAbove = Number(matchMargins[1])
  const matchBelow = Number(matchMargins[2])
  const layoutRect = (el: HTMLElement): { top: number; bottom: number; height: number } => {
    const nodes = [...host.querySelectorAll<HTMLElement>(".agents-section-header, .agents-item, .agents-row-match")]
    let cursor = 0
    for (const node of nodes) {
      const match = node.classList.contains("agents-row-match")
      const h = node.classList.contains("agents-section-header") ? 28 : match ? 24 : 44
      if (match) cursor += matchAbove
      if (node === el) return { top: cursor, bottom: cursor + h, height: h }
      cursor += match ? h + matchBelow : h
    }
    return { top: 0, bottom: 0, height: 0 }
  }
  const origRect = window.HTMLElement.prototype.getBoundingClientRect
  window.HTMLElement.prototype.getBoundingClientRect = function () {
    if (this.classList?.contains("agents-list")) {
      return { top: 0, bottom: 600, left: 0, right: 260, width: 260, height: 600, x: 0, y: 0, toJSON() { return {} } }
    }
    if (this.classList?.contains("agents-section-header") || this.classList?.contains("agents-item") || this.classList?.contains("agents-row-match")) {
      const { top, bottom, height } = layoutRect(this)
      return { top, bottom, left: 0, right: 240, width: 240, height, x: 0, y: top, toJSON() { return {} } }
    }
    return origRect.call(this)
  }
  t.after(() => { window.HTMLElement.prototype.getBoundingClientRect = origRect })

  // Capture every item's inverted start transform and opacity at the exact FLIP layout flush (offsetHeight read).
  let capturedAtFlush: CapturedItem[] = []
  const origOffsetHeight = Object.getOwnPropertyDescriptor(window.HTMLElement.prototype, "offsetHeight")
  Object.defineProperty(window.HTMLElement.prototype, "offsetHeight", {
    configurable: true,
    get() {
      if ((this as HTMLElement).classList?.contains("agents-list")) {
        capturedAtFlush = [...host.querySelectorAll<HTMLElement>(".agents-section-header, .agents-item, .agents-row-match")].map(el => {
          const { top, bottom } = layoutRect(el)
          const isHeader = el.classList.contains("agents-section-header")
          const isMatch = el.classList.contains("agents-row-match")
          const section = el.closest<HTMLElement>("[data-section]")?.getAttribute("data-section") ?? ""
          const agent = isMatch ? (el.dataset.agentMatch ?? "") : (el.querySelector<HTMLElement>("[data-agent]")?.dataset.agent ?? "")
          return {
            element: el,
            kind: isHeader ? "header" : isMatch ? "match" : "row",
            isHeader,
            label: isHeader ? `header:${section}` : isMatch ? `match:${agent}@${section}` : `row:${agent}@${section}`,
            top,
            bottom,
            dx: parseTranslate(el.style.transform).x,
            dy: parseTranslate(el.style.transform).y,
            opacity: el.style.opacity,
            moving: el.dataset.moving === "true",
            entering: el.dataset.entering === "true",
          }
        })
      }
      return origOffsetHeight?.get ? origOffsetHeight.get.call(this) : 0
    },
  })
  t.after(() => {
    if (origOffsetHeight) Object.defineProperty(window.HTMLElement.prototype, "offsetHeight", origOffsetHeight)
  })

  const choices: AgentsPanelChoices = { group: "status", filters: noAgentsPanelFilters }
  const emptyDeletes: readonly never[] = []
  const emptyStore = { get: () => emptyDeletes, subscribe: () => () => {} }
  const emptyKernels = { order: [] as KernelId[], byId: {} }
  const emptyRooms = {}
  const searchQuery = opts.search ?? ""
  const searchHolders = searchQuery && opts.searchHits
    ? [{ kernel: kernelId, params: agentsSearchParams.encode({ query: searchQuery }), data: opts.searchHits }]
    : []
  const commonProps = {
    navigator: {
      prompts: { pendingDeletes: emptyStore },
      kernels: { get: () => emptyKernels, subscribe: () => () => {} },
      rooms: { get: () => emptyRooms, subscribe: () => () => {} },
    } as unknown as Navigator,
    place: { width: "compact" as const, pinned: true, phone: opts.phone ? {} : undefined, setWidth() {}, setPinned() {}, close() {} },
    choices,
    change() {},
    collapsedStatuses: opts.collapsed ?? [],
    search: searchQuery,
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
  const fakeStore = {
    subscribe: () => () => {},
    snapshot: () => undefined,
    peek: () => undefined,
    holders: (resource: unknown) => (resource === agentsSearchResource ? searchHolders : []),
  } as unknown as DataStore

  await act(async () => { root.render(<DataProvider store={fakeStore}><AgentsPanel {...commonProps} agents={opts.initial} /></DataProvider>) })
  // Flush deferred RAF baseline on phone Start panel.
  while (rafQueue.length > 0) {
    const batch = rafQueue.splice(0, rafQueue.length)
    await act(async () => { for (const cb of batch) cb(performance.now()) })
  }

  capturedAtFlush = []
  /** Shows the next list and returns what the first frame after it draws (empty when nothing moves). */
  const show = async (agents: PersonAgents) => {
    capturedAtFlush = []
    await act(async () => { root.render(<DataProvider store={fakeStore}><AgentsPanel {...commonProps} agents={agents} /></DataProvider>) })
    const items = () => [...host.querySelectorAll<HTMLElement>(".agents-section-header, .agents-item, .agents-row-match")]
    return { capturedAtFlush, itemsAfter: items(), layoutRect }
  }
  const { itemsAfter } = await show(opts.next)
  return { capturedAtFlush, itemsAfter, show }
}

type Shown = { readonly capturedAtFlush: readonly CapturedItem[]; readonly itemsAfter: readonly HTMLElement[]; readonly layoutRect: (el: HTMLElement) => { top: number } }

/** A row or group title in every frame of the move that follows a list change: what the flush inverted, played to rest over 220 ms. */
function itemFrames(shown: Shown, element: HTMLElement) {
  const start = shown.capturedAtFlush.find(item => item.element === element)
  const startOpacity = start && start.opacity !== "" ? Number(start.opacity) : 1
  const rest = shown.layoutRect(element).top
  return Array.from({ length: 15 }, (_, index) => {
    const progress = index / 14
    return { ms: Math.round(progress * 220), opacity: startOpacity + (1 - startOpacity) * progress, top: rest + (1 - progress) * (start?.dy ?? 0), x: (1 - progress) * (start?.dx ?? 0) }
  })
}

function itemName(element: HTMLElement): string {
  if (element.classList.contains("agents-section-header")) return `title ${element.closest<HTMLElement>("[data-section]")?.dataset.section}`
  const agent = element.classList.contains("agents-row-match") ? element.dataset.agentMatch : element.querySelector<HTMLElement>("[data-agent]")?.dataset.agent
  return `${element.classList.contains("agents-row-match") ? "match line" : "row"} ${agent?.split("/").at(-1)}`
}

/** The rows and group titles that are faint or stand to the side in any frame, each with its first such frame. */
function disturbed(shown: Shown): string[] {
  return shown.itemsAfter.flatMap(element => {
    const bad = itemFrames(shown, element).find(frame => frame.opacity < 1 || frame.x !== 0)
    return bad ? [`${itemName(element)} at ${bad.ms}ms: opacity ${bad.opacity.toFixed(2)}, ${bad.x.toFixed(1)}px aside`] : []
  })
}

test("Row 1717: moving an agent across status groups animates without ever overlapping rows or headings (desktop and phone)", async t => {
  const initialDown = makeAgents([
    makeRow("a-idle-1", "agent-1", "idle"),
    makeRow("a-idle-2", "Boss", "idle"),
    makeRow("a-w1", "Worker1", "idle"),
    makeRow("a-w2", "Worker2", "idle"),
  ])
  const movedDown = makeAgents([
    makeRow("a-idle-1", "agent-1", "idle"),
    makeRow("a-idle-2", "Boss", "idle"),
    makeRow("a-w2", "Worker2", "idle"),
    makeRow("a-w1", "Worker1", "blocked"),
  ])

  const desktopDown = await runScenario(t, { phone: false, reducedMotion: false, initial: initialDown, next: movedDown })
  const phoneDown = await runScenario(t, { phone: true, reducedMotion: false, initial: initialDown, next: movedDown })

  for (const [label, run] of [["desktop-down", desktopDown], ["phone-down", phoneDown]] as const) {
    assert.ok(run.capturedAtFlush.length > 0, `${label}: FLIP layout flush must run so motion is present`)
    assertZeroOverlapEveryFrame(run.capturedAtFlush, label)

    const movingRows = run.capturedAtFlush.filter(item => !item.isHeader && item.moving && !item.entering && item.dx === 0 && Math.abs(item.dy) >= 1)
    const changed = run.capturedAtFlush.find(item => !item.isHeader && item.label.includes("a-w1"))!
    assert.ok(!changed.moving && !changed.entering && changed.dx === 0 && changed.dy === 0 && changed.opacity === "", `${label}: changed-group row (Worker1) stands at its final place, fully drawn, from the first frame (row 2993)`)
    // Worker2 has no room above the row that arrived below it: it stands at once instead of pushing that row down.
    assert.equal(movingRows.length, 0, `${label}: a staying row without room must not slide`)
    assert.equal(run.capturedAtFlush.filter(item => !item.isHeader && item.entering).length, 0, `${label}: no row only fades`)
  }

  // Same animated agent-row count at desktop 1440 and phone 390.
  assert.equal(
    desktopDown.capturedAtFlush.filter(i => !i.isHeader && (i.moving || i.entering)).length,
    phoneDown.capturedAtFlush.filter(i => !i.isHeader && (i.moving || i.entering)).length,
  )

  // Moving UP across groups (Idle -> Working above Idle): headings are never covered and staying rows still slide.
  const movedUp = makeAgents([
    makeRow("a-w1", "Worker1", "working"),
    makeRow("a-idle-1", "agent-1", "idle"),
    makeRow("a-idle-2", "Boss", "idle"),
    makeRow("a-w2", "Worker2", "idle"),
  ])
  const desktopUp = await runScenario(t, { phone: false, reducedMotion: false, initial: initialDown, next: movedUp })
  assert.ok(desktopUp.capturedAtFlush.length > 0, "desktop-up: FLIP layout flush must run")
  assertZeroOverlapEveryFrame(desktopUp.capturedAtFlush, "desktop-up")
  const upChanged = desktopUp.capturedAtFlush.find(i => !i.isHeader && i.label.includes("a-w1"))
  assert.ok(upChanged && !upChanged.moving && upChanged.opacity === "" && upChanged.dx === 0 && upChanged.dy === 0, "desktop-up: moved row is drawn at its new place without crossing rows")
  const upSliding = desktopUp.capturedAtFlush.find(i => !i.isHeader && i.label.includes("a-w2"))
  assert.ok(upSliding?.moving && !upSliding.entering && upSliding.dy > 0, "desktop-up: staying row below vacated slot slides up smoothly")
  assert.match(upSliding.element.style.transition, /transform 220ms cubic-bezier\(0\.2, 0, 0, 1\)/)
})

test("Row 1717: prefers-reduced-motion disables all status-group movement and fades", async t => {
  const initial = makeAgents([
    makeRow("a-idle-1", "agent-1", "idle"),
    makeRow("a-w1", "Worker1", "idle"),
    makeRow("a-w2", "Worker2", "idle"),
  ])
  const moved = makeAgents([
    makeRow("a-idle-1", "agent-1", "idle"),
    makeRow("a-w2", "Worker2", "idle"),
    makeRow("a-w1", "Worker1", "blocked"),
  ])
  const run = await runScenario(t, { phone: false, reducedMotion: true, initial, next: moved })
  assert.equal(run.capturedAtFlush.length, 0, "reduced motion must skip FLIP entirely")
  for (const el of run.itemsAfter) {
    assert.notEqual(el.dataset.moving, "true")
    assert.notEqual(el.dataset.entering, "true")
    assert.equal(el.style.transform, "")
    assert.equal(el.style.opacity, "")
  }
})

test("Row 1717: with conversation search active, each agent moves or fades together with its match line without overlap", async t => {
  const initial = makeAgents([
    makeRow("a-idle-1", "agent-1", "idle"),
    makeRow("a-w1", "Worker1", "idle"),
    makeRow("a-w2", "Worker2", "idle"),
  ])
  const moved = makeAgents([
    makeRow("a-idle-1", "agent-1", "idle"),
    makeRow("a-w2", "Worker2", "idle"),
    makeRow("a-w1", "Worker1", "blocked"),
  ])
  const searchHits: readonly AgentSearchHit[] = [
    { room_id: "room-1", agent_id: "a-idle-1", sequence: 1, line: "quarterly report ready", timestamp_ms: 3000 },
    { room_id: "room-1", agent_id: "a-w1", sequence: 2, line: "quarterly report pending", timestamp_ms: 2000 },
    { room_id: "room-1", agent_id: "a-w2", sequence: 3, line: "quarterly report checked", timestamp_ms: 1000 },
  ]

  const movedUp = makeAgents([
    makeRow("a-w1", "Worker1", "working"),
    makeRow("a-idle-1", "agent-1", "idle"),
    makeRow("a-w2", "Worker2", "idle"),
  ])
  for (const [label, phone, next] of [["desktop-search", false, moved], ["phone-search", true, moved], ["desktop-search-up", false, movedUp], ["phone-search-up", true, movedUp]] as const) {
    const run = await runScenario(t, { phone, reducedMotion: false, initial, next, search: "report", searchHits })
    assert.ok(run.capturedAtFlush.length > 0, `${label}: FLIP flush must run with search active`)
    const matches = run.capturedAtFlush.filter(i => i.kind === "match")
    assert.equal(matches.length, 3, `${label}: all three search-result lines must be rendered and measured`)
    assert.deepEqual(matches.map(match => (match.element.previousElementSibling as HTMLElement).dataset.matchBelow), ["true", "true", "true"], `${label}: each row above a line gives it the 2px`)
    assert.match(agentsPanelMoreStyles, /\.agents-item\[data-match-below="true"\] \.agents-row\.room-agent-row \{ padding-bottom: calc\(var\(--panel-row-gap\) \/ 2 - 2px\); \}/)
    assertZeroOverlapEveryFrame(run.capturedAtFlush, label)

    const w2Row = run.capturedAtFlush.find(i => i.kind === "row" && i.label.includes("a-w2"))!
    const w2Match = run.capturedAtFlush.find(i => i.kind === "match" && i.label.includes("a-w2"))!
    assert.ok(w2Row.moving && w2Row.dy > 0, `${label}: staying row Worker2 must slide up`)
    assert.equal(w2Match.dy, w2Row.dy, `${label}: Worker2 search-match line must slide by the exact same dy as Worker2`)
    assert.equal(w2Match.moving, true, `${label}: Worker2 search-match line must carry data-moving="true"`)

    const w1Row = run.capturedAtFlush.find(i => i.kind === "row" && i.label.includes("a-w1"))!
    const w1Match = run.capturedAtFlush.find(i => i.kind === "match" && i.label.includes("a-w1"))!
    for (const item of [w1Row, w1Match]) assert.ok(!item.moving && item.opacity === "" && item.dx === 0 && item.dy === 0, `${label}: ${item.label} stands at its final place, fully drawn, from the first frame (row 2993)`)
  }
})

test("row 2993: a change of state never fades a row or a group title, nor moves it sideways (desktop and phone)", async t => {
  // The Working title comes with the agent and goes with it, as for a single agent at work.
  const waiting = makeAgents([
    makeRow("a-boss", "Boss", "waiting"),
    makeRow("a-w1", "Worker1", "waiting"),
    makeRow("a-idle", "agent-1", "idle"),
  ])
  const working = makeAgents([
    makeRow("a-boss", "Boss", "working"),
    makeRow("a-w1", "Worker1", "waiting"),
    makeRow("a-idle", "agent-1", "idle"),
  ])
  // One agent to a group: the Waiting title itself comes and goes.
  const alone = (status: PersonAgentStatus) => makeAgents([
    makeRow("a-boss", "Boss", status),
    makeRow("a-done", "Worker1", "done"),
    makeRow("a-idle", "agent-1", "idle"),
  ])
  for (const phone of [false, true]) {
    for (const [name, first, second] of [["shared", waiting, working], ["alone", alone("waiting"), alone("working")]] as const) {
      const label = `${phone ? "phone" : "desktop"} ${name}`
      const run = await runScenario(t, { phone, reducedMotion: false, initial: first, next: first })
      // The third and fourth change arrive while the one before still moves (no transition has ended).
      for (const [step, agents] of [["to Working", second], ["to Waiting", first], ["to Working again", second], ["to Waiting again", first]] as const) {
        const shown = await run.show(agents)
        assert.ok(shown.itemsAfter.some(element => itemName(element) === "row a-boss"), `${label} ${step}: the row is in the list`)
        assert.deepEqual(disturbed(shown), [], `${label} ${step}: faint or sideways`)
        const boss = shown.itemsAfter.find(element => itemName(element) === "row a-boss")!
        const frames = itemFrames(shown, boss)
        assert.deepEqual(frames.filter(frame => frame.top !== frames.at(-1)!.top), [], `${label} ${step}: the row stands at its final place in every frame`)
        assertZeroOverlapEveryFrame(shown.capturedAtFlush, `${label} ${step}`)
      }
    }
  }
})

test("row 2993: an agent that leaves a folded group is not new, and what is really new still fades in", async t => {
  // Two changes at once: one agent comes out of the folded Idle group, another goes to Waiting.
  const before = makeAgents([
    makeRow("a-idle", "agent-1", "idle"),
    makeRow("a-boss", "Boss", "working"),
    makeRow("a-done", "Worker1", "done"),
  ])
  const after = makeAgents([
    makeRow("a-idle", "agent-1", "working"),
    makeRow("a-boss", "Boss", "waiting"),
    makeRow("a-done", "Worker1", "done"),
  ])
  for (const phone of [false, true]) {
    const run = await runScenario(t, { phone, reducedMotion: false, initial: before, next: before, collapsed: ["idle"] })
    assert.deepEqual(disturbed(await run.show(after)), [], `${phone ? "phone" : "desktop"}: faint or sideways`)
  }

  // An agent that was not in the list, in a group of its own: its row and title keep their entrance.
  const joined = makeAgents([...after.rows, makeRow("a-new", "Worker2", "blocked")].map(row => row.agent_id === "a-boss" ? { ...row, status: "working" as const } : row))
  const run = await runScenario(t, { phone: false, reducedMotion: false, initial: after, next: after })
  const shown = await run.show(joined)
  assert.deepEqual(shown.capturedAtFlush.filter(item => item.entering).map(item => itemName(item.element)).sort(), ["row a-new", "title blocked"])
})

test("row 2476: useScrollIndicator coalesces within one animation frame without stepping, skips redundant writes, and promotes thumb + off-screen rows", async t => {
  const prevWindow = globalThis.window
  const prevDocument = globalThis.document
  const dom = new JSDOM("<!doctype html><html><body></body></html>")
  const rafQueue: Array<(ts: number) => void> = []
  let nextRaf = 1
  const win = dom.window as unknown as {
    requestAnimationFrame: (cb: (ts: number) => void) => number
    cancelAnimationFrame: (id: number) => void
  }
  win.requestAnimationFrame = cb => { rafQueue.push(cb); return nextRaf++ }
  win.cancelAnimationFrame = () => {}
  Object.assign(globalThis, { window: dom.window, document: dom.window.document, IS_REACT_ACT_ENVIRONMENT: true })
  t.after(() => {
    Object.assign(globalThis, { window: prevWindow, document: prevDocument })
    dom.window.close()
  })
  const host = dom.window.document.createElement("div")
  dom.window.document.body.append(host)
  const { createRoot } = await import("react-dom/client")
  const root = createRoot(host)
  t.after(async () => { await act(async () => { root.unmount() }) })

  let onScroll!: () => void
  function Harness() {
    const listRef = useRef<HTMLDivElement>(null)
    const thumbRef = useRef<HTMLDivElement>(null)
    onScroll = useScrollIndicator(listRef, thumbRef)
    return (
      <div>
        <div ref={listRef} className="test-list" />
        <div ref={thumbRef} className="test-thumb" />
      </div>
    )
  }
  await act(async () => { root.render(<Harness />) })
  const listEl = host.querySelector<HTMLElement>(".test-list")!
  const thumbEl = host.querySelector<HTMLElement>(".test-thumb")!
  assert.ok(listEl && thumbEl)

  let scrollTop = 0
  let scrollHeight = 400
  Object.defineProperties(listEl, {
    clientHeight: { get: () => 400 },
    scrollHeight: { get: () => scrollHeight },
    scrollTop: { get: () => scrollTop, set: v => { scrollTop = v } },
  })
  let heightWrites = 0
  let transformWrites = 0
  let curHeight = ""
  let curTransform = ""
  Object.defineProperties(thumbEl.style, {
    height: { get: () => curHeight, set: v => { heightWrites += 1; curHeight = v } },
    transform: { get: () => curTransform, set: v => { transformWrites += 1; curTransform = v } },
  })

  // Unscrollable list must not show thumb or write styles.
  onScroll()
  assert.equal(heightWrites, 0)
  assert.equal(transformWrites, 0)
  assert.equal(thumbEl.dataset.scrolling, undefined)

  // Leading scroll shows thumb immediately; further events in the same frame coalesce to the next rAF at full frame rate.
  scrollHeight = 2000
  scrollTop = 100
  onScroll()
  assert.equal(heightWrites, 1, "leading scroll writes thumb height once")
  assert.equal(transformWrites, 1, "leading scroll writes thumb transform immediately")
  assert.equal(thumbEl.dataset.scrolling, "true")

  scrollTop = 300
  onScroll()
  scrollTop = 600
  onScroll()
  assert.equal(rafQueue.length, 1, "multiple scroll events in one frame schedule a single rAF")
  assert.equal(transformWrites, 1, "in-frame burst waits for rAF")
  rafQueue.shift()!(16)
  assert.equal(heightWrites, 1, "unchanged thumb height is not rewritten")
  assert.equal(transformWrites, 2, "rAF flushes latest scroll position at full frame rate without waiting for a timer")
  assert.match(curTransform, /translate3d\(0, \d+px, 0\)/)

  // Scrolling to the same rounded pixel position skips redundant transform writes.
  onScroll()
  rafQueue.shift()!(32)
  assert.equal(transformWrites, 2, "unchanged thumb top skips redundant transform write")

  assert.match(agentsPanelStyles, /\.agents-scroll-thumb\[data-scrolling="true"\]\s*\{[^}]*will-change:\s*transform,\s*opacity/)
  assert.match(agentsPanelMoreStyles, /\.agents-scroll-thumb\[data-scrolling="true"\]\s*\{[^}]*will-change:\s*transform,\s*opacity/)
})
