// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { act, useRef } from "react"
import { agentsSearchParams, agentsSearchResource, noAgentsPanelFilters, type AgentSearchHit, type AgentsPanelChoices, type DataStore, type KernelId, type Navigator, type PersonAgentRow, type PersonAgents, type PersonAgentStatus } from "@chariox/terminal-domain"
import { DataProvider } from "../data/data-context.js"
import { AgentsPanel } from "./agents-panel.js"
import { AgentsPanelFirstPaint } from "./agents-panel-first-paint.js"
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

/** The agent's row in every frame of the move that follows a list change: what the flush inverted, played to rest over 220 ms. */
function rowFrames(shown: { readonly capturedAtFlush: readonly CapturedItem[]; readonly itemsAfter: readonly HTMLElement[]; readonly layoutRect: (el: HTMLElement) => { top: number } }, agentId: string) {
  const element = shown.itemsAfter.find(el => el.classList.contains("agents-item") && el.querySelector<HTMLElement>("[data-agent]")?.dataset.agent?.includes(agentId))
  if (!element) return []
  const start = shown.capturedAtFlush.find(item => item.element === element)
  const startOpacity = start && start.opacity !== "" ? Number(start.opacity) : 1
  const rest = shown.layoutRect(element).top
  return Array.from({ length: 15 }, (_, index) => {
    const progress = index / 14
    return { ms: Math.round(progress * 220), opacity: startOpacity + (1 - startOpacity) * progress, top: rest + (1 - progress) * (start?.dy ?? 0), x: (1 - progress) * (start?.dx ?? 0) }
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
    const changedRows = run.capturedAtFlush.filter(item => !item.isHeader && item.moving && item.dx !== 0)
    assert.equal(changedRows[0]?.dy, 0, `${label}: changed-group row (Worker1) stands at its final place from the first frame (row 2993)`)
    // Worker2 has no room above the row that arrived below it: it stands at once instead of pushing that row down.
    assert.equal(movingRows.length, 0, `${label}: a staying row without room must not slide`)
    assert.equal(run.capturedAtFlush.filter(item => !item.isHeader && item.entering).length, 0, `${label}: no row only fades`)
    assert.equal(changedRows.length, 1, `${label}: changed-group row (Worker1) must settle at its new group`)
    assert.ok(!changedRows[0]!.entering && changedRows[0]!.opacity === "", `${label}: Worker1 is fully drawn from the first frame (row 2993)`)
    assert.match(changedRows[0]!.element.style.transition, /transform 220ms cubic-bezier\(0\.2, 0, 0, 1\)/)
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
  assert.ok(upChanged?.moving && upChanged.opacity === "" && upChanged.dx !== 0 && upChanged.dy === 0, "desktop-up: moved row is drawn at its new place without crossing rows")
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
    assert.match(agentsPanelMoreStyles, /\.agents-item\[data-match-below="true"\] \.agents-row\.room-agent-row \{ padding-bottom: calc\(var\(--size-6\) \/ 2 - var\(--size-2\)\); \}/)
    assertZeroOverlapEveryFrame(run.capturedAtFlush, label)

    const w2Row = run.capturedAtFlush.find(i => i.kind === "row" && i.label.includes("a-w2"))!
    const w2Match = run.capturedAtFlush.find(i => i.kind === "match" && i.label.includes("a-w2"))!
    assert.ok(w2Row.moving && w2Row.dy > 0, `${label}: staying row Worker2 must slide up`)
    assert.equal(w2Match.dy, w2Row.dy, `${label}: Worker2 search-match line must slide by the exact same dy as Worker2`)
    assert.equal(w2Match.moving, true, `${label}: Worker2 search-match line must carry data-moving="true"`)

    const w1Row = run.capturedAtFlush.find(i => i.kind === "row" && i.label.includes("a-w1"))!
    const w1Match = run.capturedAtFlush.find(i => i.kind === "match" && i.label.includes("a-w1"))!
    assert.ok(w1Row.moving && w1Row.opacity === "" && w1Row.dx !== 0, `${label}: moved row Worker1 must be drawn and settle`)
    assert.ok(w1Match.moving && w1Match.opacity === "", `${label}: Worker1 search-match line must be drawn with Worker1`)
    assert.equal(w1Match.dx, w1Row.dx, `${label}: Worker1 search-match line must settle with Worker1`)
    assert.equal(w1Match.dy, w1Row.dy, `${label}: Worker1 search-match line must share Worker1's vertical offset`)
    assert.equal(w1Row.dy, 0, `${label}: Worker1 and its line stand at their final place from the first frame (row 2993)`)
  }
})

test("row 2993: an agent's row is drawn in every frame while it goes Waiting, Working and Waiting again (desktop and phone)", async t => {
  // The Working heading comes with the agent and goes with it, as for a single agent at work.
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
  for (const phone of [false, true]) {
    const label = phone ? "phone" : "desktop"
    const run = await runScenario(t, { phone, reducedMotion: false, initial: waiting, next: waiting })
    // The third and fourth change arrive while the one before still moves (no transition has ended).
    for (const [step, agents] of [["to Working", working], ["to Waiting", waiting], ["to Working again", working], ["to Waiting again", waiting]] as const) {
      const shown = await run.show(agents)
      const frames = rowFrames(shown, "a-boss")
      assert.equal(frames.length, 15, `${label} ${step}: the row is in the list`)
      const faint = frames.filter(frame => frame.opacity < 1)
      assert.deepEqual(faint, [], `${label} ${step}: frames in which the row is not fully drawn: ${faint.map(f => `${f.ms}ms opacity ${f.opacity.toFixed(2)}`).join(", ")}`)
      assert.deepEqual(frames.filter(frame => frame.top !== frames.at(-1)!.top), [], `${label} ${step}: the row stands at its final place in every frame`)
      assert.ok(shown.capturedAtFlush.some(item => item.moving), `${label} ${step}: the change still moves softly (row 1073)`)
      assertZeroOverlapEveryFrame(shown.capturedAtFlush, `${label} ${step}`)
    }
  }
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

test("phone AgentsPanel marks only the first 16 rows across all 50 Room groups (200 rows) with data-first-paint-row; desktop marks none", async t => {
  const dom = new JSDOM("<!doctype html><body></body>")
  const rafQueue: FrameRequestCallback[] = []
  let rafId = 0
  Object.assign(dom.window, {
    matchMedia: () => ({ matches: false, media: "", addEventListener() {}, removeEventListener() {} }),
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
  const host = dom.window.document.createElement("div")
  dom.window.document.body.append(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => { root.unmount() }); dom.window.close() })

  const rooms = Array.from({ length: 50 }, (_, r) => ({ kernel_id: kernelId, room_id: `room-${r + 1}`, name: `Room ${String(r + 1).padStart(2, "0")}`, project_id: null }))
  const rows: PersonAgentRow[] = rooms.flatMap((room, r) =>
    Array.from({ length: 4 }, (_, a) => ({
      ...makeRow(`r${r + 1}-a${a + 1}`, `Agent ${r + 1}-${a + 1}`, "idle"),
      room_id: room.room_id,
      room_name: room.name,
    })),
  )
  const agents: PersonAgents = {
    rows,
    totals: { working: 0, waiting: 0, blocked: 0, done: 0, idle: rows.length },
    groups: { machines: [{ id: kernelId, name: "studio" }], projects: [], rooms },
  }
  const choices: AgentsPanelChoices = { group: "room", filters: noAgentsPanelFilters }
  const emptyDeletes: readonly never[] = []
  const emptyStore = { get: () => emptyDeletes, subscribe: () => () => {} }
  const emptyKernels = { order: [] as KernelId[], byId: {} }
  const emptyRooms = {}
  const navigator = {
    prompts: { pendingDeletes: emptyStore },
    kernels: { get: () => emptyKernels, subscribe: () => () => {} },
    rooms: { get: () => emptyRooms, subscribe: () => () => {} },
  } as unknown as Navigator
  const emptyHolders: readonly never[] = []
  const fakeStore = { subscribe: () => () => {}, snapshot: () => undefined, peek: () => undefined, holders: () => emptyHolders } as unknown as DataStore
  const baseProps = {
    navigator,
    agents,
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

  // 1. Phone AgentsPanelFirstPaint marks its first-frame rows across sections (8 rows across 2 rooms).
  await act(async () => {
    root.render(
      <AgentsPanelFirstPaint
        agents={agents}
        choices={choices}
        place={{ width: "compact", pinned: true, phone: {}, setWidth() {}, setPinned() {}, close() {} }}
        selected={null}
        open={{ agent() {}, room() {}, project() {} }}
        failed={false}
        showAll={() => {}}
      />,
    )
  })
  const firstPaintItems = [...host.querySelectorAll<HTMLElement>(".agents-item")]
  assert.equal(firstPaintItems.length, 8, "phone first paint renders 8 rows across sections")
  assert.equal(firstPaintItems.every(el => el.dataset.firstPaintRow === "true"), true, "all phone first-paint rows carry data-first-paint-row='true'")

  // 2. Phone AgentsPanel marks ONLY its Frame 1 rows (<= 16 globally) before full-list expansion,
  // then releases data-first-paint-row once all 200 rows mount so content-visibility: auto skips off-screen rows.
  await act(async () => {
    root.render(
      <DataProvider store={fakeStore}>
        <AgentsPanel {...baseProps} place={{ width: "compact", pinned: true, phone: {}, setWidth() {}, setPinned() {}, close() {} }} />
      </DataProvider>,
    )
  })
  const frame1PhoneItems = [...host.querySelectorAll<HTMLElement>(".agents-item")]
  assert.equal(frame1PhoneItems.length, 8, "phone Frame 1 mounts initial 8 rows across 2 Room sections")
  assert.equal(frame1PhoneItems.every(el => el.dataset.firstPaintRow === "true"), true, "all phone Frame 1 rows carry data-first-paint-row='true'")

  while (rafQueue.length > 0) {
    const batch = rafQueue.splice(0, rafQueue.length)
    await act(async () => { for (const cb of batch) cb(performance.now()) })
  }
  const phoneItems = [...host.querySelectorAll<HTMLElement>(".agents-item")]
  assert.equal(phoneItems.length, 200, "phone full render mounts all 200 rows across 50 Room sections")
  assert.equal(phoneItems.filter(el => el.dataset.firstPaintRow === "true").length, 0, "after full 200-row expansion, all rows return to content-visibility: auto")

  // 3. Desktop AgentsPanel marks 0 rows.
  await act(async () => {
    root.render(
      <DataProvider store={fakeStore}>
        <AgentsPanel {...baseProps} place={{ width: "compact", pinned: true, setWidth() {}, setPinned() {}, close() {} }} />
      </DataProvider>,
    )
  })
  const desktopItems = [...host.querySelectorAll<HTMLElement>(".agents-item")]
  assert.equal(desktopItems.length, 200)
  assert.equal(desktopItems.filter(el => el.dataset.firstPaintRow === "true").length, 0, "desktop panel marks 0 rows with data-first-paint-row")
})
