// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Soft FLIP moves between status groups (Row 1073) and thin overlay scroll indicator (Row 1078);
// loaded strictly with the lazy agents-panel and phone-start chunks.
import { useCallback, useEffect, useLayoutEffect, useRef, type RefObject } from "react"

const FLIP_MS = 220
const FLIP_EASING = "cubic-bezier(0.2, 0, 0, 1)"

interface Snapshot {
  readonly resetKey: string
  readonly positions: Map<string, { readonly top: number; readonly section: string }>
}

/**
 * Animates agent rows smoothly with a compositor-only FLIP transform when an agent moves between status groups.
 * Resets its baseline on grouping, width, filter, search, or collapse changes, and skips motion under prefers-reduced-motion.
 */
export function useStatusRowFlip(
  listRef: RefObject<HTMLElement | null>,
  active: boolean,
  rowSelector: string,
  sectionAttr: string,
  rowKey: (element: HTMLElement) => string | null,
  resetKey: string,
  signature: string,
  deferInitial = false,
): void {
  const prevRef = useRef<Snapshot>({ resetKey: "", positions: new Map() })
  const mountedRef = useRef(false)
  const cleanupsRef = useRef<Set<() => void>>(new Set())

  useLayoutEffect(() => {
    const list = listRef.current
    if (!list) return
    const view = list.ownerDocument.defaultView

    // Cancel any in-flight FLIP timers, listeners, and transforms so we measure final layout positions cleanly.
    if (cleanupsRef.current.size > 0) {
      for (const cleanup of cleanupsRef.current) cleanup()
      cleanupsRef.current.clear()
      for (const row of list.querySelectorAll<HTMLElement>(`${rowSelector}[data-moving="true"]`)) {
        row.style.transition = "none"
        row.style.transform = ""
        delete row.dataset.moving
      }
    }

    if (!active || view?.matchMedia?.("(prefers-reduced-motion: reduce)")?.matches) {
      prevRef.current = { resetKey, positions: new Map() }
      return
    }

    const captureSnapshot = () => {
      const currentRows = [...list.querySelectorAll<HTMLElement>(rowSelector)]
      const listTop = list.getBoundingClientRect().top
      const scrollTop = list.scrollTop
      const nextPositions = new Map<string, { readonly top: number; readonly section: string }>()
      const entries: { readonly element: HTMLElement; readonly key: string; readonly top: number; readonly section: string }[] = []
      for (const element of currentRows) {
        const key = rowKey(element)
        if (!key) continue
        const section = element.closest<HTMLElement>(`[${sectionAttr}]`)?.getAttribute(sectionAttr)
          ?? element.getAttribute(sectionAttr) ?? ""
        const top = element.getBoundingClientRect().top - listTop + scrollTop
        nextPositions.set(key, { top, section })
        entries.push({ element, key, top, section })
      }
      return { nextPositions, entries }
    }

    const prev = prevRef.current
    // On phone Start panel initial mount or filter reset, defer baseline measurement past first paint to avoid forced layout on open.
    if (prev.resetKey !== resetKey || prev.positions.size === 0) {
      if (!deferInitial || !view?.requestAnimationFrame) {
        prevRef.current = { resetKey, positions: captureSnapshot().nextPositions }
        return
      }
      prevRef.current = { resetKey, positions: new Map() }
      let cancelled = false
      let raf2 = 0
      let transitionTimer: ReturnType<typeof setTimeout> | null = null
      let transitionCleanup: (() => void) | null = null
      const commitBaseline = () => {
        if (cancelled || !list.isConnected) return
        prevRef.current = { resetKey, positions: captureSnapshot().nextPositions }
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
          transitionTimer = setTimeout(finish, 220)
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
    prevRef.current = { resetKey, positions: nextPositions }

    const movedAcrossSections = entries.some(entry => {
      const before = prev.positions.get(entry.key)
      return before !== undefined && before.section !== entry.section
    })
    if (!movedAcrossSections) return

    const animated: HTMLElement[] = []
    for (const entry of entries) {
      const before = prev.positions.get(entry.key)
      if (!before) continue
      const deltaY = before.top - entry.top
      if (Math.abs(deltaY) < 1) continue
      entry.element.style.transition = "none"
      entry.element.style.transform = `translate3d(0, ${deltaY}px, 0)`
      entry.element.dataset.moving = "true"
      animated.push(entry.element)
    }
    if (animated.length === 0) return

    // Single layout flush so the inverted start position commits before transitioning to identity.
    void list.offsetHeight
    for (const element of animated) {
      element.style.transition = `transform ${FLIP_MS}ms ${FLIP_EASING}`
      element.style.transform = ""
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
        if (element.dataset.moving !== "true") return
        element.style.transition = ""
        element.style.transform = ""
        delete element.dataset.moving
      }
      const onEnd = (event: TransitionEvent) => { if (event.propertyName === "transform") finish() }
      element.addEventListener("transitionend", onEnd)
      const timer = setTimeout(finish, FLIP_MS + 60)
      cleanupsRef.current.add(cleanup)
    }
  }, [listRef, active, rowSelector, sectionAttr, resetKey, signature])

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
  const observerRef = useRef<MutationObserver | null>(null)
  const stopObserving = useCallback(() => {
    observerRef.current?.disconnect()
    observerRef.current = null
  }, [])
  useEffect(() => () => {
    stopObserving()
    if (timerRef.current) { clearTimeout(timerRef.current); timerRef.current = null }
  }, [stopObserving])
  return useCallback(() => {
    const list = listRef.current, thumb = thumbRef.current
    if (!list || !thumb) return
    const maxScroll = list.scrollHeight - list.clientHeight
    if (maxScroll <= 1 || list.clientHeight <= 0) {
      if (timerRef.current) { clearTimeout(timerRef.current); timerRef.current = null }
      stopObserving()
      delete thumb.dataset.scrolling
      return
    }
    const track = Math.max(0, list.clientHeight - THUMB_INSET_PX * 2)
    const height = Math.max(THUMB_MIN_PX, Math.min(track, Math.round((list.clientHeight / list.scrollHeight) * track)))
    const maxTop = Math.max(0, track - height)
    const top = THUMB_INSET_PX + Math.round((Math.min(Math.max(list.scrollTop, 0), maxScroll) / maxScroll) * maxTop)
    thumb.style.height = `${height}px`
    thumb.style.transform = `translate3d(0, ${top}px, 0)`
    thumb.dataset.scrolling = "true"
    if (!observerRef.current) {
      const Observer = list.ownerDocument.defaultView?.MutationObserver
      if (Observer) {
        const observer = new Observer(() => {
          const currentThumb = thumbRef.current
          if (!currentThumb || !currentThumb.dataset.scrolling) { stopObserving(); return }
          if (list.scrollHeight - list.clientHeight <= 1) {
            if (timerRef.current) { clearTimeout(timerRef.current); timerRef.current = null }
            stopObserving()
            delete currentThumb.dataset.scrolling
          }
        })
        observer.observe(list, { childList: true, subtree: true })
        observerRef.current = observer
      }
    }
    if (timerRef.current) clearTimeout(timerRef.current)
    timerRef.current = setTimeout(() => {
      timerRef.current = null
      stopObserving()
      if (thumbRef.current) delete thumbRef.current.dataset.scrolling
    }, SCROLL_FADE_MS)
  }, [listRef, thumbRef, stopObserving])
}
