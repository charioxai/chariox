// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useLayoutEffect, type RefObject } from "react"
import { windowPreview } from "./window-preview.js"

const sourceWindowBody = (doc: Document, id: string) =>
  [...doc.querySelectorAll<HTMLElement>(".desktop [data-window-id]")].find(frame => frame.dataset.windowId === id)?.querySelector<HTMLElement>(".window-body")

/**
 * Miniatures copy the presented window; they do not attach a second Room or browser viewer.
 * Runs synchronously by default for desktop overview; when `defer` is set (phone switcher),
 * defers DOM cloning past transition settle and hydrates only the origin card and cards near the viewport.
 * While `still` is true nothing is copied any more: a list that is on its way out would hold up the page that comes in.
 * The rAF sync loop runs only while a preview has live canvas or video and the document is visible.
 */
export function useWindowPreviews(grid: RefObject<HTMLElement | null>, state: unknown, options?: { readonly defer?: boolean; readonly still?: RefObject<boolean> }) {
  const defer = options?.defer ?? false, still = options?.still
  const mountPreviews = () => {
    const root = grid.current, view = root?.ownerDocument.defaultView
    if (!root || !view) return
    const doc = root.ownerDocument
    const surfaces = [...root.querySelectorAll<HTMLElement>("[data-preview-window]")]
    // Prioritize the centered/origin card so the visible card hydrates first.
    surfaces.sort((a, b) => {
      const aOrigin = a.closest("[data-origin]") ? 0 : 1
      const bOrigin = b.closest("[data-origin]") ? 0 : 1
      return aOrigin - bOrigin
    })
    const previews: Array<{ readonly preview: ReturnType<typeof windowPreview>; readonly card: HTMLElement | null }> = []
    const built = new Set<HTMLElement>()
    const queue: HTMLElement[] = []
    let cancelled = false
    let buildFrame = 0
    let buildIdle = 0
    let paintFrame = 0
    let transitionTimer: ReturnType<typeof setTimeout> | null = null
    let transitionCleanup: (() => void) | null = null
    let secondaryTimer: ReturnType<typeof setTimeout> | null = null
    let secondaryScrollCleanup: (() => void) | null = null
    let secondaryStarted = false
    let pendingSecondaryObserver = false
    let observer: IntersectionObserver | null = null

    const stopPaintLoop = () => {
      if (paintFrame) {
        view.cancelAnimationFrame(paintFrame)
        paintFrame = 0
      }
    }

    const startPaintLoop = () => {
      if (cancelled || paintFrame || doc.hidden) return
      if (!previews.some(({ preview }) => preview.needsFrameSync())) return
      const paint = () => {
        if (cancelled || still?.current || doc.hidden) {
          paintFrame = 0
          return
        }
        let keepRunning = false
        for (const { preview } of previews) {
          if (preview.needsFrameSync()) {
            preview.paint()
            keepRunning = true
          }
        }
        paintFrame = keepRunning ? view.requestAnimationFrame(paint) : 0
      }
      paintFrame = view.requestAnimationFrame(paint)
    }

    const onVisibilityChange = () => {
      if (doc.hidden) stopPaintLoop()
      else startPaintLoop()
    }
    doc.addEventListener("visibilitychange", onVisibilityChange)

    const buildOne = (surface: HTMLElement) => {
      if (still?.current || built.has(surface)) return false
      built.add(surface)
      const source = sourceWindowBody(doc, surface.dataset.previewWindow!)
      if (!source) return false
      const preview = windowPreview(source, surface, { onRefresh: startPaintLoop, ...(still ? { still } : {}) })
      const card = surface.closest<HTMLElement>(".phone-card-preview")
      if (card) card.dataset.hasPreview = "true"
      previews.push({ preview, card })
      return true
    }

    if (defer) {
      const scheduleQueue = () => {
        if (cancelled || buildFrame || buildIdle || queue.length === 0) return
        const ric = (view as Window & { requestIdleCallback?: (cb: () => void, opts?: { timeout: number }) => number }).requestIdleCallback
        if (typeof ric === "function") {
          buildIdle = ric(() => { buildIdle = 0; drainOne() }, { timeout: 120 })
        } else {
          buildFrame = view.requestAnimationFrame(drainOne)
        }
      }
      const startSecondary = () => {
        if (cancelled || secondaryStarted) return
        secondaryStarted = true
        pendingSecondaryObserver = false
        if (secondaryTimer !== null) { clearTimeout(secondaryTimer); secondaryTimer = null }
        secondaryScrollCleanup?.()
        secondaryScrollCleanup = null
        const rest = surfaces.slice(1)
        if (rest.length === 0) return
        const IO = (view as Window & { IntersectionObserver?: typeof IntersectionObserver }).IntersectionObserver
        if (typeof IO === "function") {
          const scrollTarget = root.closest<HTMLElement>(".overview-sheet") ?? root
          const cardToSurface = new Map<Element, HTMLElement>()
          observer = new IO(entries => {
            for (const entry of entries) {
              if (!entry.isIntersecting) continue
              const surface = cardToSurface.get(entry.target)
              if (surface) {
                observer?.unobserve(entry.target)
                enqueue(surface)
              }
            }
          }, { root: scrollTarget, rootMargin: "0px" })
          for (const surface of rest) {
            const card = surface.closest("[data-phone-card]") ?? surface
            cardToSurface.set(card, surface)
            observer.observe(card)
          }
        } else {
          for (const surface of rest) enqueue(surface)
        }
      }
      const drainOne = () => {
        if (cancelled) return
        buildFrame = 0
        buildIdle = 0
        let hydrated = false
        while (queue.length > 0) {
          const next = queue.shift()!
          if (buildOne(next)) {
            hydrated = true
            break
          }
        }
        if (pendingSecondaryObserver && !secondaryStarted) {
          pendingSecondaryObserver = false
          if (hydrated) {
            // Let Chromium present the hydrated origin card alone before observing/cloning secondary cards,
            // or wake immediately when the person touches/scrolls the track (Row 1394).
            const scrollTarget = root.closest<HTMLElement>(".overview-sheet") ?? root
            secondaryTimer = setTimeout(startSecondary, 160)
            const wake = () => startSecondary()
            scrollTarget.addEventListener("scroll", wake, { passive: true })
            scrollTarget.addEventListener("touchmove", wake, { passive: true })
            secondaryScrollCleanup = () => {
              scrollTarget.removeEventListener("scroll", wake)
              scrollTarget.removeEventListener("touchmove", wake)
            }
          } else {
            startSecondary()
          }
        }
        if (queue.length > 0) {
          const ric = (view as Window & { requestIdleCallback?: unknown }).requestIdleCallback
          // Yield one animation frame after hydrating a card so Chromium paints it
          // before requestIdleCallback clones the next card (Row 1394).
          if (hydrated && typeof ric === "function") {
            buildFrame = view.requestAnimationFrame(() => {
              buildFrame = 0
              scheduleQueue()
            })
          } else {
            scheduleQueue()
          }
        } else startPaintLoop()
      }
      const enqueue = (surface: HTMLElement) => {
        if (cancelled || built.has(surface) || queue.includes(surface)) return
        queue.push(surface)
        scheduleQueue()
      }
      const beginHydration = () => {
        buildFrame = 0
        if (cancelled) return
        const first = surfaces[0]
        const rest = surfaces.slice(1)
        const hasIO = typeof (view as Window & { IntersectionObserver?: typeof IntersectionObserver }).IntersectionObserver === "function"
        // Enqueue the origin card via idle/next-frame instead of cloning synchronously inside transitionend,
        // so the switcher open animation never drops a frame right at card settle (Row 1394).
        if (first) {
          if (rest.length > 0 && hasIO) pendingSecondaryObserver = true
          enqueue(first)
        }
        if (rest.length > 0 && !hasIO) {
          startSecondary()
        }
      }
      // Wait for the switcher layer's opacity transition without calling getComputedStyle() on frame 1
      // (which would force a synchronous style recalc before first paint).
      buildFrame = view.requestAnimationFrame(() => {
        if (cancelled) return
        buildFrame = 0
        const layer = root.closest<HTMLElement>(".phone-switcher-layer")
        const cards = root.matches(".phone-cards") ? root : layer?.querySelector<HTMLElement>(".phone-cards") ?? null
        const reducedMotion = view.matchMedia?.("(prefers-reduced-motion: reduce)")?.matches ?? false
        if (!reducedMotion && layer) {
          let started = false
          const trigger = () => {
            if (started || cancelled) return
            started = true
            transitionCleanup?.()
            transitionCleanup = null
            // Wait one frame after transitionend so the settled switcher frame presents before DOM cloning runs.
            buildFrame = view.requestAnimationFrame(beginHydration)
          }
          const target = cards ?? layer
          const prop = cards ? "transform" : "opacity"
          const onTransEnd = (event: TransitionEvent) => { if (event.target === target && event.propertyName === prop) trigger() }
          target.addEventListener("transitionend", onTransEnd)
          transitionTimer = setTimeout(trigger, 220)
          transitionCleanup = () => {
            target.removeEventListener("transitionend", onTransEnd)
            if (transitionTimer !== null) { clearTimeout(transitionTimer); transitionTimer = null }
          }
        } else if (!reducedMotion && root.closest("[data-phone-sheet]")) {
          // Phone overview sheets (Rooms/Desks) have no .phone-switcher-layer; wait past initial sheet paint settle before cloning live .window-body DOM (Row 1394).
          transitionTimer = setTimeout(() => {
            transitionTimer = null
            if (cancelled) return
            buildFrame = view.requestAnimationFrame(beginHydration)
          }, 140)
        } else {
          buildFrame = view.requestAnimationFrame(beginHydration)
        }
      })
    } else {
      for (const surface of surfaces) buildOne(surface)
      startPaintLoop()
    }

    return () => {
      cancelled = true
      doc.removeEventListener("visibilitychange", onVisibilityChange)
      observer?.disconnect()
      observer = null
      transitionCleanup?.()
      if (transitionTimer !== null) { clearTimeout(transitionTimer); transitionTimer = null }
      if (secondaryTimer !== null) { clearTimeout(secondaryTimer); secondaryTimer = null }
      secondaryScrollCleanup?.()
      secondaryScrollCleanup = null
      if (buildFrame) view.cancelAnimationFrame(buildFrame)
      if (buildIdle) {
        const cic = (view as Window & { cancelIdleCallback?: (id: number) => void }).cancelIdleCallback
        cic?.(buildIdle)
      }
      stopPaintLoop()
      previews.forEach(({ preview, card }) => {
        preview.close()
        if (card?.isConnected) delete card.dataset.hasPreview
      })
    }
  }
  useLayoutEffect(() => (defer ? undefined : mountPreviews()), [state, defer])
  // Run deferred (phone switcher) previews in useEffect so unmount teardown runs after React detaches the overlay in one shot.
  useEffect(() => (defer ? mountPreviews() : undefined), [state, defer])
}
