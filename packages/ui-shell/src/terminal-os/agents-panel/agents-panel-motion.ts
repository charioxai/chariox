// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Soft FLIP moves between status groups (Row 1073, Row 1717) and thin overlay scroll indicator (Row 1078);
// loaded strictly with the lazy agents-panel and phone-start chunks.
import { useCallback, useEffect, useLayoutEffect, useRef, type RefObject } from "react"

export const STATUS_FLIP_MS = 220
export const STATUS_FLIP_EASING = "cubic-bezier(0.2, 0, 0, 1)"

/** A status group of the list and the agents it holds, shown or not (folded, or past the phone's first rows). */
export type StatusGroup = readonly [section: string, agents: readonly string[]]

interface ItemRect {
  readonly kind: "header" | "row" | "match"
  readonly top: number
  readonly bottom: number
  readonly section: string
  readonly agentKey?: string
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

/**
 * Animates agents-panel rows, search-match lines, and headers when an agent moves between status groups
 * without ever covering another row, match line, or heading. An agent changes group many times an hour, so
 * nothing about that blinks or shakes (Row 2993): a row that changed group (with its match line) stands at its
 * new place, fully drawn, from the first frame, nothing moves sideways, and a group title is there at full
 * strength even when the group was not shown before. The rows and titles that stay give way: they slide up or
 * down into their new slots only as far as there is room, else they stand there at once. Only what is really
 * new (an agent the list did not hold, and the title of a group of such agents) fades in. All over 220 ms with
 * the same easing. Skips all motion under prefers-reduced-motion and resets its baseline on grouping, width,
 * filter, search, or collapse changes.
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

  useLayoutEffect(() => {
    const list = listRef.current
    if (!list) return
    const view = list.ownerDocument.defaultView
    const combinedSelector = [headerSelector, rowSelector, matchSelector].filter(Boolean).join(", ")

    // Cancel any in-flight FLIP timers, listeners, and inline motion styles so final layout measures cleanly.
    if (cleanupsRef.current.size > 0) {
      for (const cleanup of cleanupsRef.current) cleanup()
      cleanupsRef.current.clear()
      for (const el of list.querySelectorAll<HTMLElement>('[data-moving="true"], [data-entering="true"]')) {
        el.style.transition = "none"
        el.style.transform = ""
        el.style.opacity = ""
        delete el.dataset.moving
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

    const { nextPositions, entries } = captureSnapshot()
    prevRef.current = { resetKey, positions: nextPositions, listed }

    const movedAcrossSections = entries.some(entry => {
      if (entry.kind !== "row") return false
      const before = prev.positions.get(entry.key)
      return before !== undefined && before.section !== entry.section
    })
    if (!movedAcrossSections) return

    // Compute per-element vertical starting offset dy[i] and fade-in flag entering[i].
    // Invariant: bottom[i-1] + dy[i-1] <= top[i] + dy[i] for every adjacent pair in DOM order.
    // Because every animated item uses the same 220 ms easing curve, non-overlap at t=0 and t=1
    // guarantees non-overlap between every row and heading at every intermediate frame.
    const dy = new Array<number>(entries.length).fill(0)
    const entering = new Array<boolean>(entries.length).fill(false)
    // A row that changed group or came into view, its match line, and a title not shown before never start away from their place.
    const changed = new Array<boolean>(entries.length).fill(false)
    const sectionHeaderDy = new Map<string, number>()
    const currentHeaderTop = new Map<string, number>()
    const rowMotion = new Map<string, { readonly dy: number; readonly entering: boolean; readonly changed: boolean }>()
    const groupAgents = new Map(groups)

    for (let i = 0; i < entries.length; i += 1) {
      const entry = entries[i]!
      const before = prev.positions.get(entry.key)
      let desired = 0
      if (entry.kind === "header") {
        currentHeaderTop.set(entry.section, entry.top)
        if (before) {
          desired = before.top - entry.top
        } else if (groupAgents.get(entry.section)?.some(agent => prev.listed.has(agent))) {
          changed[i] = true
        } else {
          entering[i] = true
        }
      } else if (entry.kind === "match") {
        // Move or fade each search-match line in lockstep with the agent row directly above it.
        const parent = entry.agentKey ? rowMotion.get(entry.agentKey) : undefined
        if (parent) {
          desired = parent.dy
          entering[i] = parent.entering
          changed[i] = parent.changed
        } else if (before && before.section === entry.section) {
          desired = before.top - entry.top
        } else {
          entering[i] = true
          desired = 0
        }
      } else if (!before && !prev.listed.has(entry.key)) {
        entering[i] = true
      } else if (!before || before.section !== entry.section) {
        // Row changed status groups, or came out of a folded one: it cannot travel there without crossing rows or headings, so it is drawn at its new place at once.
        changed[i] = true
      } else {
        // Row stayed in the same status group: preserve its intra-group slide relative to its section header.
        const beforeHdr = prev.positions.get(headerKey(entry.section))
        const curHdrTop = currentHeaderTop.get(entry.section)
        const hdrDy = sectionHeaderDy.get(entry.section)
        if (beforeHdr !== undefined && curHdrTop !== undefined && hdrDy !== undefined) {
          const oldOffset = before.top - beforeHdr.top
          const newOffset = entry.top - curHdrTop
          desired = hdrDy + (oldOffset - newOffset)
        } else {
          desired = before.top - entry.top
        }
      }

      if (changed[i]) {
        desired = 0
      } else if (i === 0) {
        desired = Math.max(0, desired)
      } else {
        const minTop = entries[i - 1]!.bottom + dy[i - 1]!
        if (entry.top + desired < minTop) {
          desired = minTop - entry.top
        }
      }

      dy[i] = Math.abs(desired) < 1 ? 0 : desired
      if (entry.kind === "header") {
        sectionHeaderDy.set(entry.section, dy[i]!)
      } else if (entry.kind === "row") {
        rowMotion.set(entry.key, { dy: dy[i]!, entering: entering[i]!, changed: changed[i]! })
      }
    }

    // From the bottom up: what stands above a row that may not move lower starts no lower than the room above it.
    for (let i = entries.length - 2; i >= 0; i -= 1) {
      if (changed[i]) continue
      const room = entries[i + 1]!.top + dy[i + 1]! - entries[i]!.bottom
      if (dy[i]! > room) dy[i] = Math.abs(room) < 1 ? 0 : room
    }

    const animated: { readonly element: HTMLElement; readonly hasTransform: boolean; readonly hasOpacity: boolean }[] = []
    for (let i = 0; i < entries.length; i += 1) {
      const hasTransform = Math.abs(dy[i]!) >= 1
      const hasOpacity = entering[i]!
      if (!hasTransform && !hasOpacity) continue
      const element = entries[i]!.element
      element.style.transition = "none"
      if (hasTransform) {
        element.style.transform = `translate3d(0px, ${dy[i]!}px, 0)`
        element.dataset.moving = "true"
      }
      if (hasOpacity) {
        element.style.opacity = "0"
        element.dataset.entering = "true"
      }
      animated.push({ element, hasTransform, hasOpacity })
    }
    if (animated.length === 0) return

    // Single layout flush so inverted start states commit before transitioning to identity.
    void list.offsetHeight
    for (const { element, hasTransform, hasOpacity } of animated) {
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
        if (element.dataset.moving !== "true" && element.dataset.entering !== "true") return
        element.style.transition = ""
        element.style.transform = ""
        element.style.opacity = ""
        delete element.dataset.moving
        delete element.dataset.entering
      }
      const onEnd = (event: TransitionEvent) => {
        if (event.target === element && (event.propertyName === "transform" || event.propertyName === "opacity")) finish()
      }
      element.addEventListener("transitionend", onEnd)
      const timer = setTimeout(finish, STATUS_FLIP_MS + 60)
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
