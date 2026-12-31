// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Soft FLIP moves between status groups (Row 1073, Row 1717) and thin overlay scroll indicator (Row 1078);
// loaded strictly with the lazy agents-panel and phone-start chunks.
import { useCallback, useEffect, useLayoutEffect, useRef, type RefObject } from "react"

export const STATUS_FLIP_MS = 460
export const STATUS_FLIP_EASING = "cubic-bezier(0.22, 1, 0.36, 1)"

/** A status group of the list and the agents it holds, shown or not (folded, or past the phone's first rows). */
export type StatusGroup = readonly [section: string, agents: readonly string[]]

interface ItemRect {
  readonly kind: "header" | "row" | "match"
  readonly top: number
  readonly bottom: number
  readonly section: string
  readonly agentKey?: string
}

interface ActiveFlight {
  readonly startTop: number
  readonly targetTop: number
  readonly startTime: number
  readonly duration: number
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

function headerKey(section: string): string {
  return `header:${section}`
}

function matchKey(agentKey: string): string {
  return `match:${agentKey}`
}

/** Evaluates cubic-bezier(0.22, 1, 0.36, 1) at normalized time u in [0, 1] for exact mid-flight retargeting. */
export function evalStatusFlipEasing(u: number): number {
  if (u <= 0) return 0
  if (u >= 1) return 1
  const x1 = 0.22, y1 = 1, x2 = 0.36, y2 = 1
  const sampleX = (t: number) => ((1 - 3 * x2 + 3 * x1) * t + (3 * x2 - 6 * x1)) * t * t + 3 * x1 * t
  const sampleY = (t: number) => ((1 - 3 * y2 + 3 * y1) * t + (3 * y2 - 6 * y1)) * t * t + 3 * y1 * t
  let lo = 0, hi = 1, t = u
  for (let i = 0; i < 12; i += 1) {
    t = 0.5 * (lo + hi)
    if (sampleX(t) < u) lo = t
    else hi = t
  }
  return sampleY(t)
}

/**
 * Animates agents-panel rows, search-match lines, and headers when an agent moves between status groups
 * (Row 3287): the moved row glides slowly past neighbours from its live visual position into its new group
 * while staying neighbours and group titles give way on the same clock. A second change arriving mid-flight
 * continues smoothly from where each row stands right now without snapping. Only truly new agents fade in.
 * Skips all motion under prefers-reduced-motion and resets its baseline on grouping, width, filter, search,
 * or collapse changes.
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

  useLayoutEffect(() => {
    const list = listRef.current
    if (!list) return
    const view = list.ownerDocument.defaultView
    const combinedSelector = [headerSelector, rowSelector, matchSelector].filter(Boolean).join(", ")
    const nowMs = performance.now()

    // Capture live visual tops of any items currently in flight before clearing inline transforms,
    // so a second change arriving mid-flight continues smoothly from where each row stands right now.
    const liveVisualTops = new Map<string, number>()
    if (flightsRef.current.size > 0) {
      for (const [key, flight] of flightsRef.current) {
        const elapsed = nowMs - flight.startTime
        if (elapsed < flight.duration) {
          const progress = evalStatusFlipEasing(elapsed / flight.duration)
          liveVisualTops.set(key, flight.targetTop + (1 - progress) * (flight.startTop - flight.targetTop))
        }
      }
      flightsRef.current.clear()
    }

    // Cancel any in-flight FLIP timers, listeners, and inline motion styles so final layout measures cleanly.
    if (cleanupsRef.current.size > 0) {
      for (const cleanup of cleanupsRef.current) cleanup()
      cleanupsRef.current.clear()
      for (const el of list.querySelectorAll<HTMLElement>('[data-moving="true"], [data-crossing="true"], [data-entering="true"]')) {
        el.style.transition = "none"
        el.style.transform = ""
        el.style.opacity = ""
        delete el.dataset.moving
        delete el.dataset.crossing
        delete el.dataset.entering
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
        const kind: "header" | "row" | "match" = isRow ? "row" : isMatch ? "match" : "header"
        nextPositions.set(key, { kind, top, bottom, section, agentKey })
        entries.push({ element, key, kind, top, bottom, section, agentKey })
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
          transitionTimer = setTimeout(finish, STATUS_FLIP_MS)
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

    const dy = new Array<number>(entries.length).fill(0)
    const crossing = new Array<boolean>(entries.length).fill(false)
    const entering = new Array<boolean>(entries.length).fill(false)
    const rowMotion = new Map<string, { readonly dy: number; readonly crossing: boolean; readonly entering: boolean }>()
    const groupAgents = new Map(groups)

    for (let i = 0; i < entries.length; i += 1) {
      const entry = entries[i]!
      const before = prev.positions.get(entry.key)
      const beforeTop = liveVisualTops.get(entry.key) ?? before?.top
      let desired = 0
      if (entry.kind === "header") {
        if (beforeTop !== undefined) {
          desired = beforeTop - entry.top
        } else if (!groupAgents.get(entry.section)?.some(agent => prev.listed.has(agent))) {
          entering[i] = true
        }
      } else if (entry.kind === "match") {
        // Move or fade each search-match line in lockstep with the agent row directly above it.
        const parent = entry.agentKey ? rowMotion.get(entry.agentKey) : undefined
        if (parent) {
          desired = parent.dy
          crossing[i] = parent.crossing
          entering[i] = parent.entering
        } else if (beforeTop !== undefined) {
          desired = beforeTop - entry.top
        } else {
          entering[i] = true
        }
      } else if (!before && !prev.listed.has(entry.key)) {
        entering[i] = true
      } else if (beforeTop !== undefined) {
        desired = beforeTop - entry.top
        if (before && before.section !== entry.section && Math.abs(desired) >= 1) {
          crossing[i] = true
        }
      }

      dy[i] = Math.abs(desired) < 1 ? 0 : desired
      if (entry.kind === "row") {
        rowMotion.set(entry.key, { dy: dy[i]!, crossing: crossing[i]!, entering: entering[i]! })
      }
    }

    const animated: { readonly entry: MeasuredEntry; readonly deltaY: number; readonly hasTransform: boolean; readonly isCrossing: boolean; readonly hasOpacity: boolean }[] = []
    for (let i = 0; i < entries.length; i += 1) {
      const deltaY = dy[i]!
      const hasTransform = Math.abs(deltaY) >= 1
      const isCrossing = hasTransform && crossing[i]!
      const hasOpacity = entering[i]!
      if (!hasTransform && !hasOpacity) continue
      const entry = entries[i]!
      const element = entry.element
      element.style.transition = "none"
      if (hasTransform) {
        element.style.transform = `translate3d(0px, ${deltaY}px, 0)`
        element.dataset.moving = "true"
        if (isCrossing) element.dataset.crossing = "true"
      }
      if (hasOpacity) {
        element.style.opacity = "0"
        element.dataset.entering = "true"
      }
      animated.push({ entry, deltaY, hasTransform, isCrossing, hasOpacity })
    }
    if (animated.length === 0) return

    // Single layout flush so inverted start states commit before transitioning to identity.
    void list.offsetHeight
    if (list.scrollTop !== savedScrollTop) list.scrollTop = savedScrollTop

    const startTime = performance.now()
    for (const { entry, deltaY, hasTransform, hasOpacity } of animated) {
      const { element, key, top } = entry
      if (hasTransform) {
        flightsRef.current.set(key, { startTop: top + deltaY, targetTop: top, startTime, duration: STATUS_FLIP_MS })
      }
      const transitions: string[] = []
      if (hasTransform) transitions.push(`transform ${STATUS_FLIP_MS}ms ${STATUS_FLIP_EASING}`)
      if (hasOpacity) transitions.push(`opacity ${STATUS_FLIP_MS}ms ${STATUS_FLIP_EASING}`)
      element.style.transition = transitions.join(", ")
      if (hasTransform) element.style.transform = ""
      if (hasOpacity) element.style.opacity = ""
      let done = false
      const cleanup = () => {
        if (done) return
        done = true
        clearTimeout(timer)
        element.removeEventListener("transitionend", onEnd)
        cleanupsRef.current.delete(cleanup)
      }
      const finish = () => {
        cleanup()
        if (flightsRef.current.get(key)?.startTime === startTime) flightsRef.current.delete(key)
        if (element.dataset.moving !== "true" && element.dataset.crossing !== "true" && element.dataset.entering !== "true") return
        element.style.transition = ""
        element.style.transform = ""
        element.style.opacity = ""
        delete element.dataset.moving
        delete element.dataset.crossing
        delete element.dataset.entering
      }
      const onEnd = (event: TransitionEvent) => {
        if (event.target === element && (event.propertyName === "transform" || event.propertyName === "opacity")) finish()
      }
      element.addEventListener("transitionend", onEnd)
      const timer = setTimeout(finish, STATUS_FLIP_MS + 80)
      cleanupsRef.current.add(cleanup)
    }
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
