// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1617: a kiosk phone keeps its dark cover up until the page has drawn the lock screen or the call screen under it.
// The page says so with invisible marks in its window title, which the phone reads from the compositor (kiosk_screen.py),
// as it reads the in-app keyboard's U+2060. The first mark says that this page reports at all.
import { createElement, useLayoutEffect, useRef, type ComponentProps } from "react"

export const glassReportMark = "\u2061"
/** While the display is off the page draws its lock screen black: `lock` says that nothing of the unlocked screen is left, `lit` that
 * there is something to see. */
export const glassMarks = { lock: "\u2062", call: "\u2063", listens: "\u2064", lit: "\u206b" } as const
export type GlassSurface = keyof typeof glassMarks

/** The page wears a dark look: what the phone draws itself while the page hangs is dark then too. */
export const glassDarkMark = "\u206a"

const anyMark = /[\u2061-\u2064\u206a\u206b]/g
const drawn: GlassSurface[] = []
let kiosk: Document | null = null

const plain = (title: string) => title.replace(anyMark, "")
const write = () => {
  if (!kiosk) return
  const title = plain(kiosk.title) + glassReportMark + [...new Set(drawn)].map(surface => glassMarks[surface]).join("")
  kiosk.title = kiosk.documentElement.dataset.theme === "dark" ? title + glassDarkMark : title
}

/** The page of a kiosk phone reports what it has drawn; every other page keeps its plain title. */
export function reportGlassIn(page: Document): () => void {
  kiosk = page
  write()
  const look = new page.defaultView!.MutationObserver(write)
  look.observe(page.documentElement, { attributes: true, attributeFilter: ["data-theme"] })
  return () => {
    look.disconnect()
    if (kiosk !== page) return
    kiosk = null
    page.title = plain(page.title)
  }
}

type ElementTiming = PerformanceEntry & { readonly identifier: string; readonly element: Element | null }

const nothing = "data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7"

/**
 * One transparent point inside a full-screen surface. Once the browser has shown it, the surface is marked, and the mark goes
 * before the page draws without it. Only the browser knows what is shown: a frame the page has handed over stays with it
 * while the display is off, and the glass keeps the picture of before.
 */
export function OnGlass({ surface }: { readonly surface: GlassSurface }) {
  const point = useRef<HTMLImageElement>(null)
  useLayoutEffect(() => {
    if (typeof window.PerformanceObserver !== "function") return
    let marked = false
    const shown = new window.PerformanceObserver(list => {
      if (!(list.getEntries() as ElementTiming[]).some(entry => entry.element !== null && entry.element === point.current)) return
      shown.disconnect()
      marked = true
      drawn.push(surface)
      write()
    })
    shown.observe({ type: "element", buffered: true })
    return () => {
      shown.disconnect()
      if (!marked) return
      drawn.splice(drawn.indexOf(surface), 1)
      write()
    }
  }, [surface])
  return createElement("img", {
    ref: point, src: nothing, alt: "", width: 1, height: 1, elementtiming: `glass:${surface}`,
    style: { position: "absolute", top: 0, left: 0, pointerEvents: "none" },
  } as ComponentProps<"img">)
}

/** Marks a non-visual surface (such as `listens`) once a frame with it is out, and takes the mark back before the page draws without it. */
export function useOnGlass(surface: GlassSurface): void {
  useLayoutEffect(() => {
    if (typeof requestAnimationFrame !== "function") return
    let marked = false
    let frame = requestAnimationFrame(() => {
      frame = requestAnimationFrame(() => {
        marked = true
        drawn.push(surface)
        write()
      })
    })
    return () => {
      cancelAnimationFrame(frame)
      if (!marked) return
      drawn.splice(drawn.indexOf(surface), 1)
      write()
    }
  }, [surface])
}
