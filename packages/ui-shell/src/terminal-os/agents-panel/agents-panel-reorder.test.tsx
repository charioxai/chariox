// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { act, useRef } from "react"
import { agentsSearchParams, agentsSearchResource, noAgentsPanelFilters, type AgentSearchHit, type AgentsPanelChoices, type DataStore, type KernelId, type Navigator, type PersonAgentRow, type PersonAgents, type PersonAgentStatus } from "@chariox/terminal-domain"
import { DataProvider } from "../data/data-context.js"
import { AgentsPanel } from "./agents-panel.js"
import { CROSSING_SURFACE_FADE_MS, MAX_CROSSING_MS, MIN_CROSSING_MS, STEP_MS_PER_NEIGHBOR, useScrollIndicator } from "./agents-panel-motion.js"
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

interface FrameItem {
  readonly element: HTMLElement
  readonly kind: "header" | "row" | "match"
  readonly isHeader: boolean
  readonly label: string
  readonly restTop: number
  readonly visualTop: number
  readonly visualBottom: number
  readonly height: number
  readonly dx: number
  readonly dy: number
  readonly opacity: number
  readonly crossingSurface: number
  readonly moving: boolean
  readonly crossing: boolean
  readonly entering: boolean
  readonly covered: boolean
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
  let fakeNow = 10_000
  const origPerfNow = performance.now.bind(performance)
  performance.now = () => fakeNow
  t.after(() => { performance.now = origPerfNow })

  const dom = new JSDOM("<!doctype html><body></body>")
  const rafCallbacks = new Map<number, FrameRequestCallback>()
  let rafId = 0
  Object.assign(dom.window, {
    matchMedia: (query: string) => ({
      matches: opts.reducedMotion && query.includes("prefers-reduced-motion"),
      media: query,
      addEventListener() {},
      removeEventListener() {},
    }),
    requestAnimationFrame: (cb: FrameRequestCallback) => {
      const id = ++rafId
      rafCallbacks.set(id, cb)
      return id
    },
    cancelAnimationFrame: (id: number) => {
      rafCallbacks.delete(id)
    },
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

  // Vertical layout rects in DOM order for every section header, agent row and search-match line.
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

  const sampleFrame = (): FrameItem[] =>
    [...host.querySelectorAll<HTMLElement>(".agents-section-header, .agents-item, .agents-row-match")].map(el => {
      const { top, height } = layoutRect(el)
      const isHeader = el.classList.contains("agents-section-header")
      const isMatch = el.classList.contains("agents-row-match")
      const section = el.closest<HTMLElement>("[data-section]")?.getAttribute("data-section") ?? ""
      const agent = isMatch ? (el.dataset.agentMatch ?? "") : (el.querySelector<HTMLElement>("[data-agent]")?.dataset.agent ?? "")
      const { x: dx, y: dy } = parseTranslate(el.style.transform)
      const rawOpacity = el.style.opacity
      const opacity = rawOpacity === "" ? 1 : Number(rawOpacity)
      const rawSurface = el.style.getPropertyValue("--crossing-surface")
      const crossingSurface = rawSurface === "" ? 0 : Number(rawSurface)
      return {
        element: el,
        kind: isHeader ? "header" : isMatch ? "match" : "row",
        isHeader,
        label: isHeader ? `header:${section}` : isMatch ? `match:${agent}@${section}` : `row:${agent}@${section}`,
        restTop: top,
        visualTop: top + dy,
        visualBottom: top + dy + height,
        height,
        dx,
        dy,
        opacity,
        crossingSurface,
        moving: el.dataset.moving === "true",
        crossing: el.dataset.crossing === "true",
        entering: el.dataset.entering === "true",
        covered: el.dataset.covered === "true",
      }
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

  const stepRaf = async (dtMs: number) => {
    fakeNow += dtMs
    const batch = [...rafCallbacks.entries()]
    rafCallbacks.clear()
    await act(async () => {
      for (const [, cb] of batch) cb(fakeNow)
    })
  }

  await act(async () => { root.render(<DataProvider store={fakeStore}><AgentsPanel {...commonProps} agents={opts.initial} /></DataProvider>) })
  // Flush deferred RAF baseline on phone Start panel.
  while (rafCallbacks.size > 0) {
    await stepRaf(16)
  }

  const show = async (agents: PersonAgents) => {
    await act(async () => { root.render(<DataProvider store={fakeStore}><AgentsPanel {...commonProps} agents={agents} /></DataProvider>) })
    return { frame0: sampleFrame(), itemsAfter: [...host.querySelectorAll<HTMLElement>(".agents-section-header, .agents-item, .agents-row-match")] }
  }

  const stepThroughAnimation = async (stepMs = 16, maxMs = MAX_CROSSING_MS + 300) => {
    const frames: { readonly elapsedMs: number; readonly items: readonly FrameItem[] }[] = [
      { elapsedMs: 0, items: sampleFrame() },
    ]
    let elapsed = 0
    while (rafCallbacks.size > 0 && elapsed < maxMs) {
      await stepRaf(stepMs)
      elapsed += stepMs
      frames.push({ elapsedMs: elapsed, items: sampleFrame() })
    }
    return frames
  }

  const first = await show(opts.next)
  return {
    frame0: first.frame0,
    itemsAfter: first.itemsAfter,
    show,
    sampleFrame,
    stepRaf,
    stepThroughAnimation,
    hasPendingRaf: () => rafCallbacks.size > 0,
  }
}

/** Asserts that NO existing row or heading ever drops below full visibility (opacity 1), and no crossing traveller steps more than half a row per 60fps frame. */
function assertAlwaysVisibleAndSmooth(
  frames: readonly { readonly elapsedMs: number; readonly items: readonly FrameItem[] }[],
  label: string,
  travellerIds: readonly string[],
): void {
  for (const frame of frames) {
    for (const item of frame.items) {
      if (item.entering) continue
      assert.equal(
        item.opacity,
        1,
        `${label} at ${frame.elapsedMs}ms: ${item.label} must stay at full visibility (opacity 1), got ${item.opacity}`,
      )
      assert.equal(item.covered, false, `${label} at ${frame.elapsedMs}ms: ${item.label} must never be hidden/covered`)
    }
  }
  for (const id of travellerIds) {
    for (let f = 1; f < frames.length; f += 1) {
      const prev = frames[f - 1]!.items.find(i => !i.isHeader && i.kind === "row" && i.label.includes(id))
      const cur = frames[f]!.items.find(i => !i.isHeader && i.kind === "row" && i.label.includes(id))
      if (!prev || !cur) continue
      const step = Math.abs(cur.visualTop - prev.visualTop)
      assert.ok(
        step <= cur.height * 0.5,
        `${label} at ${frames[f]!.elapsedMs}ms: ${id} stepped ${step.toFixed(2)}px (> half row ${(cur.height * 0.5).toFixed(1)}px)`,
      )
    }
  }
}

function itemName(element: HTMLElement): string {
  if (element.classList.contains("agents-section-header")) return `title ${element.closest<HTMLElement>("[data-section]")?.dataset.section}`
  const agent = element.classList.contains("agents-row-match") ? element.dataset.agentMatch : element.querySelector<HTMLElement>("[data-agent]")?.dataset.agent
  return `${element.classList.contains("agents-row-match") ? "match line" : "row"} ${agent?.split("/").at(-1)}`
}

test("Row 3287: no row or heading ever drops below opacity 1 while travelling, and every 60fps step is at most half a row", async t => {
  const initial = makeAgents([
    makeRow("a-1", "One", "working"),
    makeRow("a-2", "Two", "waiting"),
    makeRow("a-3", "Three", "waiting"),
    makeRow("a-4", "Four", "blocked"),
    makeRow("a-5", "Five", "done"),
    makeRow("a-6", "Six", "idle"),
  ])
  const movedDown = makeAgents([
    makeRow("a-2", "Two", "waiting"),
    makeRow("a-3", "Three", "waiting"),
    makeRow("a-4", "Four", "blocked"),
    makeRow("a-5", "Five", "done"),
    makeRow("a-6", "Six", "idle"),
    makeRow("a-1", "One", "idle"),
  ])
  const movedUp = makeAgents([
    makeRow("a-1", "One", "working"),
    makeRow("a-6", "Six", "working"),
    makeRow("a-2", "Two", "waiting"),
    makeRow("a-3", "Three", "waiting"),
    makeRow("a-4", "Four", "blocked"),
    makeRow("a-5", "Five", "done"),
  ])

  for (const [label, phone, next] of [
    ["desktop-down", false, movedDown],
    ["phone-down", true, movedDown],
    ["desktop-up", false, movedUp],
    ["phone-up", true, movedUp],
  ] as const) {
    const run = await runScenario(t, { phone, reducedMotion: false, initial, next })
    const movedId = label.endsWith("down") ? "a-1" : "a-6"
    const startItem = run.frame0.find(i => !i.isHeader && i.label.includes(movedId))!
    assert.ok(startItem.moving && startItem.crossing && !startItem.entering, `${label}: moved row starts crossing`)
    assert.equal(startItem.dx, 0, `${label}: zero sideways motion`)
    assert.equal(startItem.opacity, 1, `${label}: travelling row stays fully visible`)

    const frames = await run.stepThroughAnimation(16)
    assert.ok(frames.length > 10, `${label}: motion runs across animation frames (${frames.length})`)
    assertAlwaysVisibleAndSmooth(frames, label, [movedId])

    // Final frame leaves every item fully visible and cleanly reset.
    const last = frames.at(-1)!.items
    assert.ok(last.every(i => i.opacity === 1 && !i.moving && !i.crossing && i.dy === 0), `${label}: all items restored at rest`)
  }
})

test("Row 3287: two simultaneous opposite moves stay at full visibility with smooth 60fps steps", async t => {
  const initial = makeAgents([
    makeRow("a-1", "One", "working"),
    makeRow("a-2", "Two", "waiting"),
    makeRow("a-3", "Three", "waiting"),
    makeRow("a-4", "Four", "blocked"),
    makeRow("a-5", "Five", "done"),
    makeRow("a-6", "Six", "idle"),
  ])
  const twoMoves = makeAgents([
    makeRow("a-6", "Six", "working"),
    makeRow("a-2", "Two", "waiting"),
    makeRow("a-3", "Three", "waiting"),
    makeRow("a-4", "Four", "blocked"),
    makeRow("a-5", "Five", "done"),
    makeRow("a-1", "One", "idle"),
  ])
  const run = await runScenario(t, { phone: false, reducedMotion: false, initial, next: twoMoves })
  for (const id of ["a-1", "a-6"]) {
    const startItem = run.frame0.find(i => !i.isHeader && i.label.includes(id))!
    assert.ok(startItem.moving && startItem.crossing, `${id} crosses simultaneously`)
  }
  const frames = await run.stepThroughAnimation(16)
  assertAlwaysVisibleAndSmooth(frames, "two-simultaneous-moves", ["a-1", "a-6"])
  assert.ok(frames.at(-1)!.items.every(i => i.opacity === 1 && !i.moving && !i.crossing && i.dy === 0))
})

test("Row 3287: neighbours give way strictly one after the other as the travelling row reaches them, and duration grows with count up to cap", async t => {
  // Move a-1 down across 5 neighbours (a-2..a-6) + section headers.
  const initial = makeAgents([
    makeRow("a-1", "One", "working"),
    makeRow("a-2", "Two", "waiting"),
    makeRow("a-3", "Three", "waiting"),
    makeRow("a-4", "Four", "waiting"),
    makeRow("a-5", "Five", "waiting"),
    makeRow("a-6", "Six", "idle"),
  ])
  const shortMove = makeAgents([
    makeRow("a-2", "Two", "waiting"),
    makeRow("a-1", "One", "waiting"),
    makeRow("a-3", "Three", "waiting"),
    makeRow("a-4", "Four", "waiting"),
    makeRow("a-5", "Five", "waiting"),
    makeRow("a-6", "Six", "idle"),
  ])
  const longMove = makeAgents([
    makeRow("a-2", "Two", "waiting"),
    makeRow("a-3", "Three", "waiting"),
    makeRow("a-4", "Four", "waiting"),
    makeRow("a-5", "Five", "waiting"),
    makeRow("a-6", "Six", "idle"),
    makeRow("a-1", "One", "idle"),
  ])

  const shortRun = await runScenario(t, { phone: false, reducedMotion: false, initial, next: shortMove })
  const shortFrames = await shortRun.stepThroughAnimation(16)
  const shortEndMs = shortFrames.at(-1)!.elapsedMs

  const longRun = await runScenario(t, { phone: false, reducedMotion: false, initial, next: longMove })
  const longFrames = await longRun.stepThroughAnimation(16)
  const longEndMs = longFrames.at(-1)!.elapsedMs
  assertAlwaysVisibleAndSmooth(longFrames, "long-move", ["a-1"])

  // Duration grows with the number of neighbours passed, up to MAX_CROSSING_MS.
  assert.ok(shortEndMs >= MIN_CROSSING_MS, `short move duration (${shortEndMs}ms) >= ${MIN_CROSSING_MS}ms`)
  assert.ok(longEndMs > shortEndMs + STEP_MS_PER_NEIGHBOR, `long move (${longEndMs}ms) must take noticeably longer than short move (${shortEndMs}ms)`)
  assert.ok(longEndMs <= MAX_CROSSING_MS + 32, `long move (${longEndMs}ms) stays within calm cap (${MAX_CROSSING_MS}ms)`)

  // Each passed neighbour begins moving strictly AFTER the neighbour before it along a-1's path.
  const firstMoveMs = (id: string) => {
    const startTop = longFrames[0]!.items.find(i => !i.isHeader && i.label.includes(id))!.visualTop
    const movedFrame = longFrames.find(f => {
      const cur = f.items.find(i => !i.isHeader && i.label.includes(id))!
      return Math.abs(cur.visualTop - startTop) > 1
    })
    assert.ok(movedFrame, `${id} must move into its new slot`)
    return movedFrame.elapsedMs
  }
  const t2 = firstMoveMs("a-2")
  const t3 = firstMoveMs("a-3")
  const t4 = firstMoveMs("a-4")
  const t5 = firstMoveMs("a-5")
  const t6 = firstMoveMs("a-6")
  assert.ok(t2 < t3 && t3 < t4 && t4 < t5 && t5 < t6, `neighbours must give way strictly in order: a-2=${t2}ms < a-3=${t3}ms < a-4=${t4}ms < a-5=${t5}ms < a-6=${t6}ms`)
})

test("Row 3287: a second change mid-flight continues smoothly without snapping and preserves crossing layer across another agent's update", async t => {
  const initial = makeAgents([
    makeRow("a-1", "One", "working"),
    makeRow("a-2", "Two", "waiting"),
    makeRow("a-3", "Three", "blocked"),
    makeRow("a-4", "Four", "done"),
    makeRow("a-5", "Five", "idle"),
  ])
  const step1 = makeAgents([
    makeRow("a-1", "One", "working"),
    makeRow("a-5", "Five", "working"),
    makeRow("a-2", "Two", "waiting"),
    makeRow("a-3", "Three", "blocked"),
    makeRow("a-4", "Four", "done"),
  ])
  const step2 = makeAgents([
    makeRow("a-1", "One", "working"),
    makeRow("a-2", "Two", "waiting"),
    makeRow("a-3", "Three", "blocked"),
    makeRow("a-4", "Four", "done"),
    makeRow("a-5", "Five", "done"),
  ])
  const step3 = makeAgents([
    makeRow("a-1", "One", "working"),
    makeRow("a-3", "Three", "blocked"),
    makeRow("a-2", "Two", "blocked"),
    makeRow("a-4", "Four", "done"),
    makeRow("a-5", "Five", "done"),
  ])

  const run = await runScenario(t, { phone: false, reducedMotion: false, initial, next: step1 })
  const first = run.frame0.find(i => !i.isHeader && i.label.includes("a-5"))!
  assert.ok(first.moving && first.crossing && first.dy > 0, "move 1 starts a-5 travelling upward from Idle")
  const startTop1 = first.visualTop
  const targetTop1 = first.restTop

  // Advance 240 ms into move 1, then redirect a-5 to done.
  for (let i = 0; i < 15; i += 1) await run.stepRaf(16)
  const shown2 = await run.show(step2)
  const second = shown2.frame0.find(i => !i.isHeader && i.label.includes("a-5"))!
  assert.ok(second.moving && second.crossing, "move 2 keeps a-5 travelling smoothly")
  assert.ok(
    second.visualTop > targetTop1 + 5 && second.visualTop < startTop1 - 5,
    `move 2 must start from mid-flight position between target1 (${targetTop1}px) and start1 (${startTop1}px), got ${second.visualTop.toFixed(1)}px`,
  )

  // Advance 128 ms into move 2, then update a DIFFERENT agent (a-2) while a-5 is still crossing to done.
  for (let i = 0; i < 8; i += 1) await run.stepRaf(16)
  const shown3 = await run.show(step3)
  const interruptedA5 = shown3.frame0.find(i => !i.isHeader && i.label.includes("a-5"))!
  assert.ok(interruptedA5.moving && interruptedA5.crossing, "interruption by another agent preserves a-5's crossing layer until its flight ends")
  assert.equal(interruptedA5.crossingSurface, 1, "interruption by another agent keeps a-5's crossing surface solid without blinking")
  const movedA2 = shown3.frame0.find(i => !i.isHeader && i.label.includes("a-2"))!
  assert.ok(movedA2.moving && movedA2.crossing, "newly moved agent a-2 also gets crossing layer")

  const finishFrames = await run.stepThroughAnimation(16)
  assertAlwaysVisibleAndSmooth(finishFrames, "mid-flight-interruption", ["a-5", "a-2"])
})

test("Row 3287: 30 agents with 10 simultaneous changes settle calmly within the upper limit with zero readable text overlap", async t => {
  const statuses: PersonAgentStatus[] = [
    ...Array<PersonAgentStatus>(4).fill("working"),
    ...Array<PersonAgentStatus>(5).fill("waiting"),
    ...Array<PersonAgentStatus>(3).fill("blocked"),
    ...Array<PersonAgentStatus>(4).fill("done"),
    ...Array<PersonAgentStatus>(14).fill("idle"),
  ]
  const nextStatuses = [...statuses]
  const changedIdx = [1, 3, 5, 7, 10, 13, 16, 18, 20, 22]
  nextStatuses[1] = "done"
  nextStatuses[3] = "blocked"
  nextStatuses[5] = "working"
  nextStatuses[7] = "idle"
  nextStatuses[10] = "working"
  nextStatuses[13] = "working"
  nextStatuses[16] = "working"
  nextStatuses[18] = "waiting"
  nextStatuses[20] = "blocked"
  nextStatuses[22] = "done"

  const initial = makeAgents(statuses.map((s, i) => makeRow(`a-${i}`, `Agent ${i}`, s)))
  const next = makeAgents(nextStatuses.map((s, i) => makeRow(`a-${i}`, `Agent ${i}`, s)))
  const run = await runScenario(t, { phone: false, reducedMotion: false, initial, next })
  for (const idx of changedIdx) {
    const item = run.frame0.find(i => !i.isHeader && i.label.includes(`a-${idx}@`))!
    assert.ok(item?.moving && item.crossing && Math.abs(item.dy) >= 1, `changed agent a-${idx} crosses groups`)
    assert.equal(item.dx, 0)
  }
  const frames = await run.stepThroughAnimation(16)
  const endMs = frames.at(-1)!.elapsedMs
  assert.ok(endMs <= MAX_CROSSING_MS + 32, `10 simultaneous changes settle calmly within cap (${endMs}ms <= ${MAX_CROSSING_MS + 32}ms)`)
  assertAlwaysVisibleAndSmooth(frames, "30-agents-10-changes", changedIdx.map(idx => `a-${idx}@`))
  assert.ok(frames.at(-1)!.items.every(i => i.opacity === 1 && i.dy === 0), "all 30 rows settle cleanly at rest")
})

test("Row 1717 / 3287: prefers-reduced-motion disables all status-group movement and fades", async t => {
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
  assert.equal(run.hasPendingRaf(), false, "reduced motion must skip FLIP entirely")
  for (const el of run.itemsAfter) {
    assert.notEqual(el.dataset.moving, "true")
    assert.notEqual(el.dataset.crossing, "true")
    assert.notEqual(el.dataset.entering, "true")
    assert.notEqual(el.dataset.covered, "true")
    assert.equal(el.style.transform, "")
    assert.equal(el.style.opacity, "")
  }
})

test("Row 1717 / 3287: with conversation search active, each agent travels together with its match line", async t => {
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
    const matches = run.frame0.filter(i => i.kind === "match")
    assert.equal(matches.length, 3, `${label}: all three search-result lines must be rendered and measured`)
    assert.deepEqual(matches.map(match => (match.element.previousElementSibling as HTMLElement).dataset.matchBelow), ["true", "true", "true"], `${label}: each row above a line gives it the 2px`)
    assert.match(agentsPanelMoreStyles, /\.agents-item\[data-match-below="true"\] \.agents-row\.room-agent-row \{ padding-bottom: calc\(var\(--size-6\) \/ 2 - var\(--size-2\)\); \}/)

    const w2Row = run.frame0.find(i => i.kind === "row" && i.label.includes("a-w2"))!
    const w2Match = run.frame0.find(i => i.kind === "match" && i.label.includes("a-w2"))!
    assert.equal(w2Match.dy, w2Row.dy, `${label}: Worker2 search-match line slides by the exact same dy as Worker2`)

    const w1Row = run.frame0.find(i => i.kind === "row" && i.label.includes("a-w1"))!
    const w1Match = run.frame0.find(i => i.kind === "match" && i.label.includes("a-w1"))!
    assert.ok(w1Row.moving && w1Row.crossing && Math.abs(w1Row.dy) >= 1, `${label}: moved row travels across groups`)
    assert.equal(w1Match.dy, w1Row.dy, `${label}: moved row's search-match line travels in lockstep`)
    assert.equal(w1Match.crossing, true, `${label}: moved row's search-match line shares crossing layer`)

    const frames = await run.stepThroughAnimation(16)
    assertAlwaysVisibleAndSmooth(frames, label, ["a-w1"])
  }
})

test("row 2993 / 3287: a change of state never fades in an existing row or group title, nor moves it sideways (desktop and phone)", async t => {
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
  const alone = (status: PersonAgentStatus) => makeAgents([
    makeRow("a-boss", "Boss", status),
    makeRow("a-done", "Worker1", "done"),
    makeRow("a-idle", "agent-1", "idle"),
  ])
  for (const phone of [false, true]) {
    for (const [name, first, second] of [["shared", waiting, working], ["alone", alone("waiting"), alone("working")]] as const) {
      const label = `${phone ? "phone" : "desktop"} ${name}`
      const run = await runScenario(t, { phone, reducedMotion: false, initial: first, next: first })
      for (const [step, agents] of [["to Working", second], ["to Waiting", first], ["to Working again", second], ["to Waiting again", first]] as const) {
        const shown = await run.show(agents)
        assert.ok(shown.itemsAfter.some(element => itemName(element) === "row a-boss"), `${label} ${step}: the row is in the list`)
        const frames = await run.stepThroughAnimation(16)
        assertAlwaysVisibleAndSmooth(frames, `${label} ${step}`, ["a-boss"])
        for (const frame of frames) {
          assert.deepEqual(frame.items.filter(i => i.entering || i.dx !== 0), [], `${label} ${step} at ${frame.elapsedMs}ms: no fade-in or sideways shift`)
        }
      }
    }
  }
})

test("row 2993: an agent that leaves a folded group is not new, and what is really new still fades in", async t => {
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
    await run.show(after)
    const frames = await run.stepThroughAnimation(16)
    assertAlwaysVisibleAndSmooth(frames, `folded-${phone ? "phone" : "desktop"}`, ["a-idle", "a-boss"])
    for (const frame of frames) {
      assert.deepEqual(frame.items.filter(i => i.entering || i.dx !== 0), [], `${phone ? "phone" : "desktop"}: no fade-in or sideways shift`)
    }
  }

  // An agent that was not in the list, in a group of its own: its row and title keep their entrance.
  const joined = makeAgents([...after.rows, makeRow("a-new", "Worker2", "blocked")].map(row => row.agent_id === "a-boss" ? { ...row, status: "working" as const } : row))
  const run = await runScenario(t, { phone: false, reducedMotion: false, initial: after, next: after })
  const shown = await run.show(joined)
  assert.deepEqual(shown.frame0.filter(item => item.entering).map(item => itemName(item.element)).sort(), ["row a-new", "title blocked"])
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

  onScroll()
  assert.equal(heightWrites, 0)
  assert.equal(transformWrites, 0)
  assert.equal(thumbEl.dataset.scrolling, undefined)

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

  onScroll()
  rafQueue.shift()!(32)
  assert.equal(transformWrites, 2, "unchanged thumb top skips redundant transform write")

  assert.match(agentsPanelStyles, /\.agents-scroll-thumb\[data-scrolling="true"\]\s*\{[^}]*will-change:\s*transform,\s*opacity/)
  assert.match(agentsPanelMoreStyles, /\.agents-scroll-thumb\[data-scrolling="true"\]\s*\{[^}]*will-change:\s*transform,\s*opacity/)
})

test("Row 3287: a hitched frame never teleports a travelling row by more than half a row", async t => {
  const initial = makeAgents([
    makeRow("a-1", "One", "working"),
    makeRow("a-2", "Two", "waiting"),
    makeRow("a-3", "Three", "waiting"),
    makeRow("a-4", "Four", "blocked"),
    makeRow("a-5", "Five", "done"),
    makeRow("a-6", "Six", "idle"),
  ])
  const movedUp = makeAgents([
    makeRow("a-1", "One", "working"),
    makeRow("a-6", "Six", "working"),
    makeRow("a-2", "Two", "waiting"),
    makeRow("a-3", "Three", "waiting"),
    makeRow("a-4", "Four", "blocked"),
    makeRow("a-5", "Five", "done"),
  ])
  const run = await runScenario(t, { phone: false, reducedMotion: false, initial, next: movedUp })
  const frames: { readonly elapsedMs: number; readonly items: readonly FrameItem[] }[] = [
    { elapsedMs: 0, items: run.frame0 },
  ]
  let elapsed = 0
  let stepIdx = 0
  while (run.hasPendingRaf() && stepIdx < 200) {
    // Inject 200 ms stalls on frame 1 and mid-flight frame 10.
    const dt = stepIdx === 0 || stepIdx === 10 ? 200 : 16
    await run.stepRaf(dt)
    elapsed += dt
    stepIdx += 1
    frames.push({ elapsedMs: elapsed, items: run.sampleFrame() })
  }
  assertAlwaysVisibleAndSmooth(frames, "hitched-frame", ["a-6"])
  assert.ok(frames.at(-1)!.items.every(i => i.opacity === 1 && !i.moving && !i.crossing && i.dy === 0), "hitched move settles cleanly at rest")
})

test("Row 3287: crossing surface and thin border fade in and out softly within the movement (~100 ms each) with no flash", async t => {
  assert.match(
    agentsPanelMoreStyles,
    /\.terminal-os \.agents-item\[data-crossing="true"\],\s*\.terminal-os \.agents-row-match\[data-crossing="true"\]\s*\{\s*z-index:\s*2;\s*isolation:\s*isolate;\s*\}/,
    "crossing layer isolates its backing pseudo-element at z-index 2",
  )
  assert.match(
    agentsPanelMoreStyles,
    /\.terminal-os \.agents-item\[data-crossing="true"\]::before,\s*\.terminal-os \.agents-row-match\[data-crossing="true"\]::before\s*\{[^}]*background:\s*var\(--tint,\s*var\(--panel\)\);\s*border:\s*var\(--px\)\s+solid\s+var\(--panel-edge,\s*var\(--edge,\s*var\(--line\)\)\);\s*opacity:\s*var\(--crossing-surface,\s*0\);\s*\}/,
    "crossing backing uses the panel's solid surface and thin edge line driven by --crossing-surface",
  )
  assert.match(
    agentsPanelMoreStyles,
    /:root\[data-theme="light"\]\s+\.terminal-os \.agents-item\[data-crossing="true"\]::before,\s*:root\[data-theme="light"\]\s+\.terminal-os \.agents-row-match\[data-crossing="true"\]::before\s*\{\s*background:\s*var\(--surface-selected\);\s*\}/,
    "light theme paints the travelling row solidly in the panel's selected-row tone instead of bright --tint",
  )

  const initial = makeAgents([
    makeRow("a-1", "One", "working"),
    makeRow("a-2", "Two", "waiting"),
    makeRow("a-3", "Three", "waiting"),
    makeRow("a-4", "Four", "blocked"),
    makeRow("a-5", "Five", "done"),
    makeRow("a-6", "Six", "idle"),
  ])
  const movedUp = makeAgents([
    makeRow("a-1", "One", "working"),
    makeRow("a-6", "Six", "working"),
    makeRow("a-2", "Two", "waiting"),
    makeRow("a-3", "Three", "waiting"),
    makeRow("a-4", "Four", "blocked"),
    makeRow("a-5", "Five", "done"),
  ])
  const run = await runScenario(t, { phone: false, reducedMotion: false, initial, next: movedUp })
  const frames = await run.stepThroughAnimation(16)
  const samples = frames.map(f => ({
    t: f.elapsedMs,
    row: f.items.find(i => !i.isHeader && i.label.includes("a-6"))!,
  }))
  const totalMs = frames.at(-1)!.elapsedMs
  assert.equal(samples[0]!.row.crossingSurface, 0, "surface starts at 0 on frame 0 (no abrupt flash)")
  const rampIn = samples.find(s => s.t > 30 && s.t < CROSSING_SURFACE_FADE_MS - 15)!
  assert.ok(rampIn.row.crossingSurface > 0.1 && rampIn.row.crossingSurface < 0.9, `surface fades in gradually at ${rampIn.t}ms, got ${rampIn.row.crossingSurface}`)
  const middle = samples.find(s => s.t >= CROSSING_SURFACE_FADE_MS + 32 && s.t <= totalMs - CROSSING_SURFACE_FADE_MS - 32)!
  assert.equal(middle.row.crossingSurface, 1, `surface is fully solid in mid-travel at ${middle.t}ms`)
  const rampOut = samples.find(s => s.t > totalMs - CROSSING_SURFACE_FADE_MS + 15 && s.t < totalMs - 20)!
  assert.ok(rampOut.row.crossingSurface > 0.1 && rampOut.row.crossingSurface < 0.9, `surface fades out gradually before landing at ${rampOut.t}ms, got ${rampOut.row.crossingSurface}`)
  assert.equal(samples.at(-1)!.row.crossingSurface, 0, "surface cleanly cleared at rest without extra wait")
  assert.equal(samples.at(-1)!.row.element.style.getPropertyValue("--crossing-surface"), "", "inline custom property cleaned up")
})
