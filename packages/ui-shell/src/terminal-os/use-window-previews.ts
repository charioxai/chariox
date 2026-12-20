// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useLayoutEffect, type RefObject } from "react"
import { windowPreview } from "./window-preview.js"

const sourceWindowBody = (doc: Document, id: string) =>
  [...doc.querySelectorAll<HTMLElement>(".desktop [data-window-id]")].find(frame => frame.dataset.windowId === id)?.querySelector<HTMLElement>(".window-body")

function cssDurationMs(value: string | undefined): number {
  if (!value) return 0
  let max = 0
  for (const part of value.split(",")) {
    const token = part.trim()
    const n = parseFloat(token)
    if (!Number.isFinite(n) || n <= 0) continue
    max = Math.max(max, token.endsWith("ms") ? n : n * 1000)
  }
  return max
}

/**
 * Miniatures copy the presented window; they do not attach a second Room or browser viewer.
 * Runs synchronously by default for desktop overview; when `defer` is set (phone switcher),
 * defers DOM cloning past first paint and hydrates only the origin card and cards near the viewport.
 * The rAF sync loop runs only while a preview has live canvas or video and the document is visible.
 */
export function useWindowPreviews(grid: RefObject<HTMLElement | null>, state: unknown, options?: { readonly defer?: boolean }) {
  const defer = options?.defer ?? false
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
        if (cancelled || doc.hidden) {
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
      if (built.has(surface)) return false
      built.add(surface)
      const source = sourceWindowBody(doc, surface.dataset.previewWindow!)
      if (!source) return false
      const preview = windowPreview(source, surface, { onRefresh: startPaintLoop })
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
      const drainOne = () => {
        if (cancelled) return
        buildFrame = 0
        buildIdle = 0
        while (queue.length > 0) {
          const next = queue.shift()!
          if (buildOne(next)) break
        }
        if (queue.length > 0) scheduleQueue()
        else startPaintLoop()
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
        if (first) buildOne(first)
        startPaintLoop()
        const rest = surfaces.slice(1)
        if (rest.length === 0) return
        const IO = (view as Window & { IntersectionObserver?: typeof IntersectionObserver }).IntersectionObserver
        if (typeof IO === "function") {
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
          }, { root, rootMargin: "0px 35% 0px 35%" })
          for (const surface of rest) {
            const card = surface.closest("[data-phone-card]") ?? surface
            cardToSurface.set(card, surface)
            observer.observe(card)
          }
        } else {
          for (const surface of rest) enqueue(surface)
        }
      }
      // Defer transition detection to the first rAF so mount never forces a synchronous style recalc
      // or flushes @starting-style before first paint, and so the fallback timer measures from frame 1.
      buildFrame = view.requestAnimationFrame(() => {
        if (cancelled) return
        buildFrame = 0
        const layer = root.closest<HTMLElement>(".phone-switcher-layer")
        const reducedMotion = view.matchMedia?.("(prefers-reduced-motion: reduce)")?.matches ?? false
        const layerStyle = !reducedMotion && layer ? view.getComputedStyle(layer) : null
        const animMs = layerStyle && layerStyle.animationName && layerStyle.animationName !== "none" ? cssDurationMs(layerStyle.animationDuration) : 0
        const hasAnim = animMs > 0
        const transProp = layerStyle?.transitionProperty ?? ""
        const transMs = layerStyle && (transProp === "all" || transProp.split(",").some(p => p.trim() === "opacity")) ? cssDurationMs(layerStyle.transitionDuration) : 0
        const hasTrans = transMs > 0
        if ((hasAnim || hasTrans) && layer) {
          let started = false
          const trigger = () => {
            if (started || cancelled) return
            started = true
            transitionCleanup?.()
            transitionCleanup = null
            beginHydration()
          }
          const onAnimEnd = (event: AnimationEvent) => { if (event.target === layer) trigger() }
          const onTransEnd = (event: TransitionEvent) => { if (event.target === layer && event.propertyName === "opacity") trigger() }
          if (hasAnim) layer.addEventListener("animationend", onAnimEnd)
          if (hasTrans) layer.addEventListener("transitionend", onTransEnd)
          const fallbackMs = Math.min(260, Math.ceil(Math.max(animMs, transMs)) + 50)
          transitionTimer = setTimeout(trigger, fallbackMs)
          transitionCleanup = () => {
            if (hasAnim) layer.removeEventListener("animationend", onAnimEnd)
            if (hasTrans) layer.removeEventListener("transitionend", onTransEnd)
            if (transitionTimer !== null) { clearTimeout(transitionTimer); transitionTimer = null }
          }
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
