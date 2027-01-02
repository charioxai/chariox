// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Sequential neighbour-by-neighbour FLIP moves between status groups (Row 1073, Row 1717, Row 3287)
// and thin overlay scroll indicator (Row 1078); loaded strictly with the lazy agents-panel and phone-start chunks.
import { useCallback, useEffect, useLayoutEffect, useRef, type RefObject } from "react"

export const STEP_MS_PER_NEIGHBOR = 150
export const MIN_CROSSING_MS = 240
export const MAX_CROSSING_MS = 1200
export const NEIGHBOR_SWAP_MS = 180
export const ENTER_FADE_MS = 240
export const CROSSING_SURFACE_FADE_MS = 100
export const MAX_FRAME_STEP_MS = 20

const PHONE_PANEL_OPEN_FALLBACK_MS = 460

/** A status group of the list and the agents it holds, shown or not (folded, or past the phone's first rows). */
export type StatusGroup = readonly [section: string, agents: readonly string[]]

interface ItemRect {
  readonly kind: "header" | "row" | "match"
  readonly top: number
  readonly bottom: number
  readonly height: number
  readonly section: string
  readonly agentKey?: string
}

interface ActiveFlight {
  readonly runId: number
  readonly startTop: number
  readonly targetTop: number
  readonly delay: number
  readonly duration: number
  readonly crossing: boolean
  elapsed: number
}

interface Snapshot {
  readonly resetKey: string
  readonly positions: Map<string, ItemRect>
  /** Every agent the list held, shown or not: only an agent outside it is new. */
  readonly listed: ReadonlySet<string>
}

interface MeasuredEntry extends ItemRect {
  readonly element: HTMLElement
  readonly key: string
}

interface PlannedItem {
  readonly entry: MeasuredEntry
  readonly startTop: number
  readonly targetTop: number
  readonly delay: number
  readonly duration: number
  readonly crossing: boolean
  readonly continuingCrossing: boolean
  readonly entering: boolean
  lastTransform: string
  lastOpacity: string
  lastSurface: string
}

function headerKey(section: string): string {
  return `header:${section}`
}

function matchKey(agentKey: string): string {
  return `match:${agentKey}`
}

const EASE_RAMP = 0.2
const EASE_CRUISE = 1 / (1 - EASE_RAMP)
const EASE_EDGE_PROGRESS = 0.5 * EASE_CRUISE * EASE_RAMP

/** Smooth C1 ease-in / steady-cruise / ease-out in [0, 1]: gentle start and landing with calm, steady mid-travel pace. */
export function evalGentleEase(u: number): number {
  if (u <= 0) return 0
  if (u >= 1) return 1
  if (u < EASE_RAMP) return (0.5 * EASE_CRUISE * u * u) / EASE_RAMP
  if (u <= 1 - EASE_RAMP) return EASE_EDGE_PROGRESS + EASE_CRUISE * (u - EASE_RAMP)
  const rem = 1 - u
  return 1 - (0.5 * EASE_CRUISE * rem * rem) / EASE_RAMP
}

/** Exact inverse of evalGentleEase: returns normalized time u where evalGentleEase(u) === progress. */
export function invertGentleEase(progress: number): number {
  if (progress <= 0) return 0
  if (progress >= 1) return 1
  if (progress < EASE_EDGE_PROGRESS) return Math.sqrt((2 * EASE_RAMP * progress) / EASE_CRUISE)
  if (progress <= 1 - EASE_EDGE_PROGRESS) return EASE_RAMP + (progress - EASE_EDGE_PROGRESS) / EASE_CRUISE
  return 1 - Math.sqrt((2 * EASE_RAMP * (1 - progress)) / EASE_CRUISE)
}

function evalFlightTop(flight: ActiveFlight): number {
  if (flight.elapsed <= flight.delay) return flight.startTop
  if (flight.elapsed >= flight.delay + flight.duration || flight.duration <= 0) return flight.targetTop
  const progress = evalGentleEase((flight.elapsed - flight.delay) / flight.duration)
  return flight.startTop + (flight.targetTop - flight.startTop) * progress
}

function resetMotionStyles(element: HTMLElement): void {
  element.style.transition = ""
  element.style.transform = ""
  element.style.opacity = ""
  element.style.removeProperty("--crossing-surface")
  delete element.dataset.moving
  delete element.dataset.crossing
  delete element.dataset.entering
}

/**
 * Animates agents-panel rows, search-match lines, and headers when an agent moves between status groups
 * (Row 3287): a moved row travels on the panel's solid surface above neighbours at a calm neighbour-by-neighbour
 * pace (150 ms per neighbour, up to MAX_CROSSING_MS), while every passed neighbour and heading stays at full
 * visibility (opacity 1) and slides once by one row height right as the traveller passes its middle. A second
 * change mid-flight continues smoothly from each row's live position. Only truly new agents fade in. Skips all
 * motion under prefers-reduced-motion.
 */
export function useStatusRowFlip(
  listRef: RefObject<HTMLElement | null>,
  active: boolean,
  rowSelector: string,
  sectionAttr: string,
  rowKey: (element: HTMLElement) => string | null,
  resetKey: string,
  groups: readonly StatusGroup[],
  deferInitial = false,
  headerSelector = ".agents-section-header",
  matchSelector = ".agents-row-match",
): void {
  const signature = groups.map(([section, agents]) => `${section}:${agents.join(",")}`).join("|")
  const prevRef = useRef<Snapshot>({ resetKey: "", positions: new Map(), listed: new Set() })
  const mountedRef = useRef(false)
  const cleanupsRef = useRef<Set<() => void>>(new Set())
  const flightsRef = useRef<Map<string, ActiveFlight>>(new Map())
  const runIdRef = useRef(0)

  useLayoutEffect(() => {
    const list = listRef.current
    if (!list) return
    const view = list.ownerDocument.defaultView
    const combinedSelector = [headerSelector, rowSelector, matchSelector].filter(Boolean).join(", ")

    // Capture live visual tops and crossing flags of any items currently in flight before clearing inline transforms,
    // so a second change arriving mid-flight continues smoothly from where each row stands right now.
    const liveVisualTops = new Map<string, number>()
    const liveCrossingKeys = new Set<string>()
    if (flightsRef.current.size > 0) {
      for (const [key, flight] of flightsRef.current) {
        if (flight.elapsed < flight.delay + flight.duration) {
          liveVisualTops.set(key, evalFlightTop(flight))
          if (flight.crossing) liveCrossingKeys.add(key)
        }
      }
      flightsRef.current.clear()
    }

    // Cancel any in-flight animation frames and inline motion styles so final layout measures cleanly.
    if (cleanupsRef.current.size > 0) {
      for (const cleanup of cleanupsRef.current) cleanup()
      cleanupsRef.current.clear()
      for (const el of list.querySelectorAll<HTMLElement>('[data-moving="true"], [data-crossing="true"], [data-entering="true"]')) {
        resetMotionStyles(el)
      }
    }

    if (!active || view?.matchMedia?.("(prefers-reduced-motion: reduce)")?.matches) {
      prevRef.current = { resetKey, positions: new Map(), listed: new Set() }
      return
    }

    const listed = new Set(groups.flatMap(([, agents]) => agents))
    const captureSnapshot = () => {
      const elements = [...list.querySelectorAll<HTMLElement>(combinedSelector)]
      const listTop = list.getBoundingClientRect().top
      const scrollTop = list.scrollTop
      const nextPositions = new Map<string, ItemRect>()
      const entries: MeasuredEntry[] = []
      for (const element of elements) {
        const isRow = element.matches(rowSelector)
        const isMatch = !isRow && Boolean(matchSelector) && element.matches(matchSelector)
        const section = element.closest<HTMLElement>(`[${sectionAttr}]`)?.getAttribute(sectionAttr)
          ?? element.getAttribute(sectionAttr) ?? ""
        const agentKey = isMatch ? (element.dataset.agentMatch ?? "") : undefined
        const key = isRow ? rowKey(element) : isMatch ? (agentKey ? matchKey(agentKey) : null) : (section ? headerKey(section) : null)
        if (!key) continue
        const rect = element.getBoundingClientRect()
        if (rect.height <= 0) continue
        const top = rect.top - listTop + scrollTop
        const bottom = rect.bottom - listTop + scrollTop
        const height = rect.height
        const kind: "header" | "row" | "match" = isRow ? "row" : isMatch ? "match" : "header"
        nextPositions.set(key, { kind, top, bottom, height, section, agentKey })
        entries.push({ element, key, kind, top, bottom, height, section, agentKey })
      }
      return { nextPositions, entries }
    }

    const prev = prevRef.current
    // On phone Start panel initial mount or filter reset, defer baseline measurement past first paint to avoid forced layout on open.
    if (prev.resetKey !== resetKey || prev.positions.size === 0) {
      if (!deferInitial || !view?.requestAnimationFrame) {
        prevRef.current = { resetKey, positions: captureSnapshot().nextPositions, listed }
        return
      }
      prevRef.current = { resetKey, positions: new Map(), listed }
      let cancelled = false
      let raf2 = 0
      let transitionTimer: ReturnType<typeof setTimeout> | null = null
      let transitionCleanup: (() => void) | null = null
      const commitBaseline = () => {
        if (cancelled || !list.isConnected) return
        prevRef.current = { resetKey, positions: captureSnapshot().nextPositions, listed }
      }
      const isInitialMount = !mountedRef.current
      mountedRef.current = true
      const raf1 = view.requestAnimationFrame(() => {
        if (cancelled) return
        const panel = isInitialMount ? list.closest<HTMLElement>("[data-phone-start-panel]") : null
        if (panel) {
          // Under no-preference motion, [data-phone-start-panel] always slides in via CSS transition; attach end listeners directly without forcing getComputedStyle() on raf1.
          let captured = false
          const finish = () => {
            if (captured || cancelled) return
            captured = true
            transitionCleanup?.()
            transitionCleanup = null
            commitBaseline()
          }
          const onAnimEnd = (event: AnimationEvent) => { if (event.target === panel) finish() }
          const onTransEnd = (event: TransitionEvent) => { if (event.target === panel && (event.propertyName === "transform" || event.propertyName === "translate")) finish() }
          panel.addEventListener("animationend", onAnimEnd)
          panel.addEventListener("transitionend", onTransEnd)
          transitionTimer = setTimeout(finish, PHONE_PANEL_OPEN_FALLBACK_MS)
          transitionCleanup = () => {
            panel.removeEventListener("animationend", onAnimEnd)
            panel.removeEventListener("transitionend", onTransEnd)
            if (transitionTimer !== null) { clearTimeout(transitionTimer); transitionTimer = null }
          }
          return
        }
        raf2 = view.requestAnimationFrame(commitBaseline)
      })
      return () => {
        cancelled = true
        transitionCleanup?.()
        if (transitionTimer !== null) { clearTimeout(transitionTimer); transitionTimer = null }
        view.cancelAnimationFrame(raf1)
        if (raf2) view.cancelAnimationFrame(raf2)
      }
    }

    const savedScrollTop = list.scrollTop
    const { nextPositions, entries } = captureSnapshot()
    prevRef.current = { resetKey, positions: nextPositions, listed }

    const movedAcrossSections = entries.some(entry => {
      if (entry.kind !== "row") return false
      const before = prev.positions.get(entry.key)
      return before !== undefined && before.section !== entry.section
    })
    const continuingMidFlight = liveVisualTops.size > 0 && entries.some(entry => {
      const liveTop = liveVisualTops.get(entry.key)
      return liveTop !== undefined && Math.abs(liveTop - entry.top) >= 1
    })
    if (!movedAcrossSections && !continuingMidFlight) return

    const groupAgents = new Map(groups)
    const startTops = new Array<number>(entries.length)
    const dy = new Array<number>(entries.length).fill(0)
    const crossing = new Array<boolean>(entries.length).fill(false)
    const entering = new Array<boolean>(entries.length).fill(false)
    const rowIndices = new Map<string, number>()

    // Pass 1: classify each row and header (start position, crossing vs staying neighbour vs entering).
    for (let i = 0; i < entries.length; i += 1) {
      const entry = entries[i]!
      if (entry.kind === "match") {
        startTops[i] = entry.top
        continue
      }
      const before = prev.positions.get(entry.key)
      const beforeTop = liveVisualTops.get(entry.key) ?? before?.top
      let desired = 0
      if (entry.kind === "header") {
        if (beforeTop !== undefined) {
          desired = beforeTop - entry.top
        } else if (!groupAgents.get(entry.section)?.some(agent => prev.listed.has(agent))) {
          entering[i] = true
        }
      } else if (!before && !prev.listed.has(entry.key)) {
        entering[i] = true
      } else if (beforeTop !== undefined) {
        desired = beforeTop - entry.top
        if (Math.abs(desired) >= 1 && ((before && before.section !== entry.section) || liveCrossingKeys.has(entry.key))) {
          crossing[i] = true
        }
      }
      dy[i] = Math.abs(desired) < 1 ? 0 : desired
      startTops[i] = entry.top + dy[i]!
      if (entry.kind === "row") rowIndices.set(entry.key, i)
    }

    const delays = new Array<number>(entries.length).fill(0)
    const durations = new Array<number>(entries.length).fill(0)

    // Pass 2: compute each crossing row's duration from the count of neighbours it passes,
    // and schedule each passed neighbour to give way in order right as the crossing row reaches it.
    const neighborReachMs = new Array<number>(entries.length).fill(Number.POSITIVE_INFINITY)
    let maxCrossingDuration = 0

    for (let c = 0; c < entries.length; c += 1) {
      if (!crossing[c] || entries[c]!.kind !== "row") continue
      const cEntry = entries[c]!
      const cStartMid = startTops[c]! + cEntry.height / 2
      const cTargetMid = cEntry.top + cEntry.height / 2
      const movingDown = cTargetMid > cStartMid

      const passed: { readonly idx: number; readonly startMid: number }[] = []
      for (let j = 0; j < entries.length; j += 1) {
        if (j === c) continue
        const jEntry = entries[j]!
        if (jEntry.kind === "match" || entering[j]) continue
        const jStartMid = startTops[j]! + jEntry.height / 2
        const jTargetMid = jEntry.top + jEntry.height / 2
        const swapped = movingDown
          ? (cStartMid < jStartMid && cTargetMid > jTargetMid)
          : (cStartMid > jStartMid && cTargetMid < jTargetMid)
        if (swapped) passed.push({ idx: j, startMid: jStartMid })
      }

      passed.sort((a, b) => (movingDown ? a.startMid - b.startMid : b.startMid - a.startMid))
      const passedCount = Math.max(1, passed.length)
      const cDuration = Math.min(MAX_CROSSING_MS, Math.max(MIN_CROSSING_MS, passedCount * STEP_MS_PER_NEIGHBOR))
      durations[c] = cDuration
      if (cDuration > maxCrossingDuration) maxCrossingDuration = cDuration

      const span = cTargetMid - cStartMid
      for (let k = 0; k < passed.length; k += 1) {
        const passedItem = passed[k]!
        const j = passedItem.idx
        if (crossing[j]) continue
        const fraction = Math.abs(span) > 0.5
          ? Math.max(0, Math.min(1, (passedItem.startMid - cStartMid) / span))
          : (k + 0.5) / passed.length
        const tReach = cDuration * invertGentleEase(fraction)
        if (tReach < neighborReachMs[j]!) neighborReachMs[j] = tReach
      }
    }

    const fallbackDuration = maxCrossingDuration > 0 ? Math.min(MIN_CROSSING_MS, maxCrossingDuration) : MIN_CROSSING_MS

    for (let j = 0; j < entries.length; j += 1) {
      if (entries[j]!.kind === "match" || crossing[j] || dy[j] === 0) continue
      const reach = neighborReachMs[j]!
      if (Number.isFinite(reach)) {
        const swapDur = Math.min(NEIGHBOR_SWAP_MS, maxCrossingDuration)
        const maxDelay = Math.max(0, maxCrossingDuration - swapDur)
        delays[j] = Math.max(0, Math.min(maxDelay, reach - swapDur / 2))
        durations[j] = swapDur
      } else {
        delays[j] = 0
        durations[j] = fallbackDuration
      }
    }

    // Pass 3: move or fade each search-match line in exact lockstep with the agent row directly above it.
    for (let i = 0; i < entries.length; i += 1) {
      const entry = entries[i]!
      if (entry.kind !== "match") continue
      const parentIdx = entry.agentKey ? rowIndices.get(entry.agentKey) : undefined
      if (parentIdx !== undefined) {
        dy[i] = dy[parentIdx]!
        startTops[i] = entry.top + dy[i]!
        crossing[i] = crossing[parentIdx]!
        entering[i] = entering[parentIdx]!
        delays[i] = delays[parentIdx]!
        durations[i] = durations[parentIdx]!
      } else {
        const before = prev.positions.get(entry.key)
        const beforeTop = liveVisualTops.get(entry.key) ?? before?.top
        if (beforeTop !== undefined) {
          const desired = beforeTop - entry.top
          dy[i] = Math.abs(desired) < 1 ? 0 : desired
          startTops[i] = entry.top + dy[i]!
          if (dy[i] !== 0) {
            crossing[i] = liveCrossingKeys.has(entry.key)
            durations[i] = fallbackDuration
          }
        } else {
          entering[i] = true
        }
      }
    }

    let totalDuration = 0
    let anyAnimated = false
    const plan: PlannedItem[] = []

    for (let i = 0; i < entries.length; i += 1) {
      const entry = entries[i]!
      const hasTransform = Math.abs(dy[i]!) >= 1
      const isCrossing = hasTransform && crossing[i]!
      const isEntering = entering[i]!
      const duration = hasTransform ? durations[i]! : 0
      const delay = hasTransform ? delays[i]! : 0
      if (hasTransform) {
        anyAnimated = true
        if (delay + duration > totalDuration) totalDuration = delay + duration
      }
      if (isEntering) {
        anyAnimated = true
        if (ENTER_FADE_MS > totalDuration) totalDuration = ENTER_FADE_MS
      }
      plan.push({
        entry,
        startTop: startTops[i]!,
        targetTop: entry.top,
        delay,
        duration,
        crossing: isCrossing,
        continuingCrossing: isCrossing && liveCrossingKeys.has(entry.key),
        entering: isEntering,
        lastTransform: "",
        lastOpacity: "",
        lastSurface: "",
      })
    }
    if (!anyAnimated || totalDuration <= 0) return

    const runId = ++runIdRef.current
    const startTime = performance.now()
    const runFlights: ActiveFlight[] = []

    for (const item of plan) {
      const { element, key } = item.entry
      element.style.transition = "none"
      if (item.duration > 0) {
        element.dataset.moving = "true"
        if (item.crossing) element.dataset.crossing = "true"
        const flight: ActiveFlight = {
          runId,
          startTop: item.startTop,
          targetTop: item.targetTop,
          delay: item.delay,
          duration: item.duration,
          crossing: item.crossing,
          elapsed: 0,
        }
        flightsRef.current.set(key, flight)
        runFlights.push(flight)
      }
      if (item.entering) {
        element.dataset.entering = "true"
      }
    }

    const applyFrame = (elapsed: number) => {
      for (let i = 0; i < runFlights.length; i += 1) {
        runFlights[i]!.elapsed = elapsed
      }
      for (let i = 0; i < plan.length; i += 1) {
        const item = plan[i]!
        if (item.duration > 0) {
          let curDy: number
          if (elapsed <= item.delay) {
            curDy = item.startTop - item.targetTop
          } else if (elapsed >= item.delay + item.duration) {
            curDy = 0
          } else {
            const p = evalGentleEase((elapsed - item.delay) / item.duration)
            curDy = (item.startTop - item.targetTop) * (1 - p)
          }
          const transform = Math.abs(curDy) < 0.05 ? "" : `translate3d(0px, ${curDy.toFixed(2)}px, 0)`
          if (transform !== item.lastTransform) {
            item.entry.element.style.transform = transform
            item.lastTransform = transform
          }
          if (item.crossing) {
            const localElapsed = elapsed - item.delay
            const remaining = item.duration - localElapsed
            const fadeMs = Math.min(CROSSING_SURFACE_FADE_MS, item.duration / 2)
            let surfaceOpacity: number
            if (remaining <= 0 || fadeMs <= 0) {
              surfaceOpacity = 0
            } else if (!item.continuingCrossing && localElapsed <= 0) {
              surfaceOpacity = 0
            } else if (!item.continuingCrossing && localElapsed < fadeMs) {
              surfaceOpacity = evalGentleEase(localElapsed / fadeMs)
            } else if (remaining < fadeMs) {
              surfaceOpacity = evalGentleEase(remaining / fadeMs)
            } else {
              surfaceOpacity = 1
            }
            const nextSurface = surfaceOpacity <= 0.005 ? "0" : surfaceOpacity >= 0.995 ? "1" : surfaceOpacity.toFixed(3)
            if (nextSurface !== item.lastSurface) {
              item.entry.element.style.setProperty("--crossing-surface", nextSurface)
              item.lastSurface = nextSurface
            }
          }
        }
        if (item.entering) {
          const op = evalGentleEase(Math.min(1, elapsed / ENTER_FADE_MS))
          const nextOpacity = op >= 0.995 ? "" : op.toFixed(3)
          if (nextOpacity !== item.lastOpacity) {
            item.entry.element.style.opacity = nextOpacity
            item.lastOpacity = nextOpacity
          }
        }
      }
    }

    // Apply frame 0 synchronously before first paint so moved rows start cleanly at their prior visual positions.
    applyFrame(0)
    if (list.scrollTop !== savedScrollTop) list.scrollTop = savedScrollTop

    let rafId = 0
    let done = false
    const cleanup = () => {
      if (done) return
      done = true
      if (rafId && view?.cancelAnimationFrame) view.cancelAnimationFrame(rafId)
      rafId = 0
      cleanupsRef.current.delete(cleanup)
    }
    const finish = () => {
      cleanup()
      for (const item of plan) {
        if (flightsRef.current.get(item.entry.key)?.runId === runId) {
          flightsRef.current.delete(item.entry.key)
        }
        resetMotionStyles(item.entry.element)
      }
    }

    if (!view?.requestAnimationFrame) {
      finish()
      return
    }

    let elapsed = 0
    let lastFrameTime: number | null = null
    const tick = (frameNow: number) => {
      if (done) return
      const now = Number.isFinite(frameNow) ? frameNow : performance.now()
      const rawDt = lastFrameTime === null ? now - startTime : now - lastFrameTime
      lastFrameTime = now
      // Clamp per-frame advancement so a busy/hitched frame never teleports a travelling row across neighbours.
      if (rawDt > 0) elapsed += Math.min(rawDt, MAX_FRAME_STEP_MS)
      if (elapsed >= totalDuration) {
        finish()
        return
      }
      applyFrame(elapsed)
      rafId = view.requestAnimationFrame(tick)
    }
    rafId = view.requestAnimationFrame(tick)
    cleanupsRef.current.add(cleanup)
  }, [listRef, active, rowSelector, headerSelector, matchSelector, sectionAttr, resetKey, signature])

  useLayoutEffect(() => () => {
    for (const cleanup of cleanupsRef.current) cleanup()
    cleanupsRef.current.clear()
  }, [])
}

const SCROLL_FADE_MS = 1000
const THUMB_INSET_PX = 4
const THUMB_MIN_PX = 28

/** Drives a thin overlay scrollbar thumb while a list scrolls, fading it out after ~1 s of idle. */
export function useScrollIndicator(
  listRef: RefObject<HTMLElement | null>,
  thumbRef: RefObject<HTMLElement | null>,
): () => void {
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const rafRef = useRef<number | null>(null)
  const lastThumbRef = useRef<HTMLElement | null>(null)
  const lastHeightRef = useRef(-1)
  const lastTopRef = useRef(-1)
  const observerRef = useRef<MutationObserver | null>(null)
  const stopObserving = useCallback(() => {
    observerRef.current?.disconnect()
    observerRef.current = null
  }, [])
  const cancelRaf = useCallback(() => {
    if (rafRef.current !== null) {
      listRef.current?.ownerDocument.defaultView?.cancelAnimationFrame?.(rafRef.current)
      rafRef.current = null
    }
  }, [listRef])
  useEffect(() => () => {
    cancelRaf()
    stopObserving()
    if (timerRef.current) { clearTimeout(timerRef.current); timerRef.current = null }
  }, [cancelRaf, stopObserving])
  return useCallback(() => {
    const list = listRef.current, thumb = thumbRef.current
    if (!list || !thumb) return
    const armFade = () => {
      if (timerRef.current) clearTimeout(timerRef.current)
      timerRef.current = setTimeout(() => {
        timerRef.current = null
        cancelRaf()
        stopObserving()
        if (thumbRef.current) delete thumbRef.current.dataset.scrolling
      }, SCROLL_FADE_MS)
    }
    const draw = (): boolean => {
      const currentList = listRef.current, currentThumb = thumbRef.current
      if (!currentList || !currentThumb) return false
      const maxScroll = currentList.scrollHeight - currentList.clientHeight
      if (maxScroll <= 1 || currentList.clientHeight <= 0) {
        if (timerRef.current) { clearTimeout(timerRef.current); timerRef.current = null }
        cancelRaf()
        stopObserving()
        delete currentThumb.dataset.scrolling
        return false
      }
      if (lastThumbRef.current !== currentThumb) {
        lastThumbRef.current = currentThumb
        lastHeightRef.current = -1
        lastTopRef.current = -1
      }
      const track = Math.max(0, currentList.clientHeight - THUMB_INSET_PX * 2)
      const height = Math.max(THUMB_MIN_PX, Math.min(track, Math.round((currentList.clientHeight / currentList.scrollHeight) * track)))
      const maxTop = Math.max(0, track - height)
      const top = THUMB_INSET_PX + Math.round((Math.min(Math.max(currentList.scrollTop, 0), maxScroll) / maxScroll) * maxTop)
      if (height !== lastHeightRef.current) {
        currentThumb.style.height = `${height}px`
        lastHeightRef.current = height
      }
      if (top !== lastTopRef.current) {
        currentThumb.style.transform = `translate3d(0, ${top}px, 0)`
        lastTopRef.current = top
      }
      if (currentThumb.dataset.scrolling !== "true") {
        currentThumb.dataset.scrolling = "true"
        if (typeof MutationObserver !== "undefined" && !observerRef.current) {
          const observer = new MutationObserver(() => {
            if (currentList.scrollHeight <= currentList.clientHeight + 1) {
              if (timerRef.current) { clearTimeout(timerRef.current); timerRef.current = null }
              cancelRaf()
              stopObserving()
              if (thumbRef.current) delete thumbRef.current.dataset.scrolling
            }
          })
          observer.observe(currentList, { childList: true, subtree: true })
          observerRef.current = observer
        }
      }
      return true
    }
    if (thumb.dataset.scrolling !== "true") {
      if (draw()) armFade()
      return
    }
    armFade()
    const win = list.ownerDocument.defaultView
    if (typeof win?.requestAnimationFrame === "function") {
      if (rafRef.current === null) {
        rafRef.current = win.requestAnimationFrame(() => {
          rafRef.current = null
          draw()
        })
      }
    } else {
      draw()
    }
  }, [cancelRaf, listRef, thumbRef, stopObserving])
}
