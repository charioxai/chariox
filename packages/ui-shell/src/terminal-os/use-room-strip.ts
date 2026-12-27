// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A Room's strip of agent panes: the layout the person arranged, the size of the view it sits in, and the actions on it.
// The kernel owns the agents; the layout (columns, widths, stacks, order, full screen) is the person's and is kept per Room.
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type RefObject } from "react"
import { flushSync } from "react-dom"

import type { ClientStorage, ClientStorageKey } from "@chariox/terminal-domain"
import { loadRoomLayout, saveRoomLayout } from "@chariox/terminal-os-model"
import {
  columnIndexOf, cycleWidth, emptyStrip, moveColumn, neighbourPane, planStrip, reconcileStrip, reorderColumn, replacePane, revealColumn, revealPane, resizeView, setFullScreen,
  stackNeighbour, stackOrUnstack, stepStrip, stripGeometry, viewFromColumn, type StripGeometry, type StripLayout, type StripSize,
} from "@chariox/terminal-os-model/dist/pane-strip.js"
import { reportUiError } from "./ui-error.js"

export interface RoomStripInput {
  readonly storage: ClientStorage | null
  /** The person the session confirmed; the layout is saved only under them. */
  readonly principal: string | null
  /** Until then, the browser's last person, whose saved layout the page draws from its first frame (as it draws their Desks). */
  readonly rememberedPrincipal?: string | null
  readonly kernelId: string
  readonly roomId: string
  /** The agents whose panes the Room shows, in the Room's order (hidden ones are left out). */
  readonly agents: readonly string[]
  /** Panes that stood in for an agent being created, and the agent each became: the agent takes the pane's place, and the pane is not drawn anew. */
  readonly standIns?: ReadonlyMap<string, string>
  /** Whether the Room has said who is in it; until then panes are only added, never taken away. */
  readonly ready: boolean
  readonly selected: string | null
  readonly select: (agentId: string) => void
}

export interface RoomStrip {
  /** The element whose size is the view; the strip measures it. */
  readonly view: RefObject<HTMLDivElement | null>
  readonly layout: StripLayout
  readonly size: StripSize
  readonly geometry: StripGeometry
  readonly overview: boolean
  /** Whether the panes move smoothly; they do not while the view is being resized or dragged. */
  readonly settled: boolean
  readonly selected: string | null
  /** What a pane is drawn under: an agent keeps the name of the pane that stood in for it. */
  readonly paneKey: (agentId: string) => string
  /** Changes the layout from the current one and the view's size. */
  readonly update: (change: (layout: StripLayout, size: StripSize) => StripLayout) => void
  /** Holds the panes still (no transition) while a drag moves them. */
  readonly hold: (held: boolean) => void
  readonly scroll: (direction: number) => void
  readonly focusPane: (agentId: string) => void
  readonly focusBeside: (direction: number) => void
  readonly focusInStack: (direction: number) => void
  readonly cycleWidth: (direction: number) => void
  readonly moveColumn: (direction: number) => void
  readonly stack: (direction: number) => void
  readonly toggleFullScreen: () => void
  readonly toggleOverview: () => void
  readonly leaveOverview: (agentId?: string) => void
  readonly reorder: (from: number, to: number) => void
  readonly viewFrom: (column: number) => void
  /** The pager's edge moved to a column boundary, measured from the span the view had when the move began; kept with the Room's layout. */
  readonly resizeView: (edge: "left" | "right", boundary: number, start: { readonly first: number; readonly end: number }) => void
}

const noStandIns: ReadonlyMap<string, string> = new Map()
const unmeasured: StripSize = { width: 0, height: 0 }

/** The view's last measured size, kept beside the Room's layout so a reopened Room draws its panes at that size from its first commit. */
const stripSizeKey = (principal: string, kernelId: string, roomId: string): ClientStorageKey<StripSize> => ({
  name: `chariox.os.v1.room-strip-size:${encodeURIComponent(principal)}:${encodeURIComponent(kernelId)}:${encodeURIComponent(roomId)}`,
  parse: stored => {
    try {
      const { width, height } = JSON.parse(stored) as Partial<StripSize>
      return typeof width === "number" && typeof height === "number" && width > 0 && height > 0 && Number.isFinite(width + height) ? { width, height } : undefined
    } catch { return undefined }
  },
  serialize: value => JSON.stringify({ width: value.width, height: value.height }),
})

const standInOf = (standIns: ReadonlyMap<string, string>, agentId: string) => {
  for (const [from, to] of standIns) if (to === agentId) return from
  return undefined
}

/** How long a reopened strip stays still while the page restores and reconciles it. */
const openingStillMs = 1_000

export function useRoomStrip({ storage, principal, rememberedPrincipal = null, kernelId, roomId, agents, standIns = noStandIns, ready, selected, select }: RoomStripInput): RoomStrip {
  const view = useRef<HTMLDivElement | null>(null)
  // The person is confirmed a moment after the page starts: until then the last person's saved layout is drawn, and nothing is saved.
  const reader = principal ?? rememberedPrincipal
  const keyOf = (person: string | null) => storage && person ? `${person}/${kernelId}/${roomId}` : null
  const savedKey = keyOf(principal), readingKey = keyOf(reader)
  const [layout, setLayout] = useState<StripLayout>(() => (storage && reader ? loadRoomLayout(storage, reader, kernelId, roomId) : undefined) ?? emptyStrip)
  const [size, setSize] = useState<StripSize>(() => (storage && reader ? storage.read(stripSizeKey(reader, kernelId, roomId)) : undefined) ?? unmeasured)
  const [readKey, setReadKey] = useState<string | null>(readingKey)
  useLayoutEffect(() => {
    if (readingKey === null || readingKey === readKey) return
    const saved = loadRoomLayout(storage!, reader!, kernelId, roomId)
    if (saved) setLayout(saved)
    const savedSize = storage!.read(stripSizeKey(reader!, kernelId, roomId))
    if (savedSize) setSize(previous => previous.width > 0 ? previous : savedSize)
    setReadKey(readingKey)
  }, [readingKey, readKey])
  const rememberedSize = useRef<{ readonly principal: string; readonly width: number; readonly height: number } | null>(null)
  const [overview, setOverview] = useState(false)
  const [resizing, setResizing] = useState(false)
  const [held, setHeld] = useState(false)
  const [opening, setOpening] = useState(true)
  const openedFromFullScreen = useRef(false)
  // The agent a stand-in became takes its place in the same drawing: never a frame without it, never one with both.
  const placed = agents.reduce((current, id) => { const from = standInOf(standIns, id); return from ? replacePane(current, from, id) : current }, layout)
  if (placed !== layout) setLayout(placed)
  const paneKey = useCallback((agentId: string) => standInOf(standIns, agentId) ?? agentId, [standIns])
  const latest = useRef({ layout, size, selected, select, overview })
  latest.current = { layout, size, selected, select, overview }

  // The view's size, read when the browser says it changed (it says so once for a new element too, a panel opening or closing resizes it).
  // R1: the browser's resize observation comes after its layout and before paint, so reading there lays nothing out again; a reload
  // measured synchronously in this effect laid out the page React had just built (12-13 ms per reload) and then again for the panes. A
  // reopened Room starts from its remembered size; the observation confirms it, or redraws the strip in the same step, before that frame
  // paints. Without ResizeObserver (a test DOM) the size is read here, as before.
  const observed = useRef<{ readonly element: HTMLDivElement; readonly stop: () => void } | null>(null)
  useLayoutEffect(() => {
    const element = view.current
    if (observed.current?.element === element) return
    observed.current?.stop()
    observed.current = null
    if (!element) return
    const read = (): StripSize => ({ width: element.offsetWidth, height: element.clientHeight })
    const apply = (next: StripSize) => setSize(previous => previous.width === next.width && previous.height === next.height ? previous : next)
    const win = element.ownerDocument.defaultView
    if (!win || typeof win.ResizeObserver !== "function") {
      apply(read())
      observed.current = { element, stop: () => {} }
      return
    }
    const observer = new win.ResizeObserver(() => {
      const next = read(), current = latest.current.size
      // Hidden phone windows report 0x0; keep the last visible strip size to skip flushSync churn on hide and reopen (Row 1394).
      if (next.width <= 0 || next.height <= 0) return
      if (next.width === current.width && next.height === current.height) return
      flushSync(() => apply(next))
    })
    observer.observe(element)
    observed.current = { element, stop: () => observer.disconnect() }
  })
  useLayoutEffect(() => () => { observed.current?.stop(); observed.current = null }, [])
  // The measured size is kept under the confirmed person, so their next reload starts from it. The person is confirmed a moment after the
  // page starts: a size measured before that is kept once they are (review c#767), whether or not the view changed size since.
  useEffect(() => {
    if (!storage || !principal || size.width <= 0) return
    const kept = rememberedSize.current
    if (kept?.principal === principal && kept.width === size.width && kept.height === size.height) return
    rememberedSize.current = { principal, width: size.width, height: size.height }
    storage.write(stripSizeKey(principal, kernelId, roomId), size)
  }, [storage, principal, kernelId, roomId, size.width, size.height])

  // Panes follow the Room's agents, and the selected pane stays in view whenever the agents, the selection or the view's size change.
  const agentsKey = agents.join("\n")
  useLayoutEffect(() => {
    setLayout(previous => {
      const reconciled = reconcileStrip(previous, agents, selected, size, ready)
      return size.width > 0 ? revealPane(reconciled, selected, size) : reconciled
    })
  }, [agentsKey, ready, selected, size.width, size.height])

  // A reopened Room puts its panes where its saved place and restored selection say, never slid there: the smooth moves start once
  // the strip has been measured and the page has had `openingStillMs` to restore and reconcile.
  const measuredOnce = size.width > 0
  useEffect(() => {
    if (!measuredOnce) return
    const timer = window.setTimeout(() => setOpening(false), openingStillMs)
    return () => window.clearTimeout(timer)
  }, [measuredOnce])

  // The smooth moves pause while the view's size is changing.
  const firstSize = useRef(true)
  useEffect(() => {
    if (size.width === 0) return
    if (firstSize.current) { firstSize.current = false; return }
    setResizing(true)
    const timer = window.setTimeout(() => setResizing(false), 160)
    return () => window.clearTimeout(timer)
  }, [size.width, size.height])

  useEffect(() => {
    if (!storage || !principal || layout.columns.length === 0 || readKey !== savedKey || layout.columns.some(column => column.panes.some(id => id.startsWith("pending-spawn:")))) return
    const timer = window.setTimeout(() => {
      const result = saveRoomLayout(storage, principal, kernelId, roomId, layout)
      if (!result.saved) reportUiError("room-layout.save", result.reason)
    }, 120)
    return () => window.clearTimeout(timer)
  }, [layout, storage, principal, kernelId, roomId, readKey, savedKey])

  const update = useCallback((change: (layout: StripLayout, size: StripSize) => StripLayout) => setLayout(previous => change(previous, latest.current.size)), [])
  const hold = useCallback((value: boolean) => setHeld(value), [])
  const mode = overview ? "flat" : layout.fullScreen ? "pages" : "view"
  const geometry = useMemo(() => stripGeometry(layout, size, mode, selected), [layout, size, mode, selected])

  const actions = useMemo(() => {
    const now = () => latest.current
    const leaveOverview = (agentId?: string) => {
      const { layout: current, size: measured, selected: focused, select: choose } = now()
      const target = agentId ?? focused
      // Read now: the update below runs later.
      const backToFullScreen = openedFromFullScreen.current
      openedFromFullScreen.current = false
      setOverview(false)
      if (agentId) choose(agentId)
      const column = target ? columnIndexOf(current, target) : -1
      const shown = stripGeometry(current, measured, "view").columns[column]?.visible
      setLayout(previous => {
        const revealed = column >= 0 && shown === false ? viewFromColumn(previous, column) : previous
        return backToFullScreen ? setFullScreen(revealed, true) : revealed
      })
    }
    return {
      scroll: (direction: number) => {
        const { layout: current, size: measured, selected: focused, select: choose } = now()
        if (current.fullScreen) { const next = neighbourPane(current, focused, direction, measured); if (next && next !== focused) choose(next); return }
        const beforePlan = planStrip(current, measured)
        const stepped = stepStrip(current, direction, measured)
        setLayout(stepped)
        const afterPlan = planStrip(stepped, measured)
        const focusedCol = focused ? columnIndexOf(stepped, focused) : -1
        const focusedVisible = focusedCol >= afterPlan.first && focusedCol < afterPlan.first + afterPlan.count
        if (afterPlan.first !== beforePlan.first || !focusedVisible) {
          const primary = stepped.columns[afterPlan.first]?.panes[0] ?? null
          if (primary && primary !== focused) choose(primary)
        }
      },
      // Choosing the selected pane again changes no selection, so the reveal that follows a selection runs here.
      focusPane: (agentId: string) => {
        if (now().overview) { leaveOverview(agentId); return }
        now().select(agentId)
        const { size: measured } = now()
        if (measured.width > 0) setLayout(previous => revealPane(previous, agentId, measured))
      },
      focusBeside: (direction: number) => {
        const { layout: current, size: measured, selected: focused, select: choose } = now()
        const next = neighbourPane(current, focused, direction, measured)
        if (now().overview) leaveOverview(next ?? undefined)
        else if (next) choose(next)
      },
      focusInStack: (direction: number) => { const { layout: current, selected: focused, select: choose } = now(); const next = stackNeighbour(current, focused, direction); if (next) choose(next) },
      cycleWidth: (direction: number) => setLayout(previous => cycleWidth(previous, now().selected, direction, now().size)),
      moveColumn: (direction: number) => setLayout(previous => moveColumn(previous, now().selected, direction, now().size)),
      stack: (direction: number) => setLayout(previous => stackOrUnstack(previous, now().selected, direction, now().size)),
      toggleFullScreen: () => {
        if (now().overview) { openedFromFullScreen.current = false; setOverview(false) }
        setLayout(previous => setFullScreen(previous, !previous.fullScreen))
      },
      toggleOverview: () => {
        const { layout: current, overview: open } = now()
        if (open) { leaveOverview(); return }
        if (current.columns.length === 0) return
        openedFromFullScreen.current = current.fullScreen
        setLayout(previous => revealColumn(setFullScreen(previous, false), columnIndexOf(previous, now().selected ?? ""), now().size))
        setOverview(true)
      },
      leaveOverview,
      reorder: (from: number, to: number) => setLayout(previous => reorderColumn(previous, from, to)),
      viewFrom: (column: number) => setLayout(previous => previous.fullScreen ? previous : viewFromColumn(previous, column)),
      resizeView: (edge: "left" | "right", boundary: number, start: { readonly first: number; readonly end: number }) => setLayout(previous => previous.fullScreen ? previous : resizeView(previous, edge, boundary, start, latest.current.size)),
    }
  }, [])

  const settled = !opening && !resizing && !held
  return useMemo<RoomStrip>(
    () => ({ view, layout, size, geometry, overview, settled, selected, paneKey, update, hold, ...actions }),
    [layout, size, geometry, overview, settled, selected, paneKey, update, hold, actions],
  )
}
