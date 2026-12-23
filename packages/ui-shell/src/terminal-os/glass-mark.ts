// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1617: a kiosk phone keeps its dark cover up until the page has drawn the lock screen or the call screen under it.
// The page says so with invisible marks in its window title, which the phone reads from the compositor (kiosk_screen.py),
// as it reads the in-app keyboard's U+2060. The first mark says that this page reports at all.
import { useLayoutEffect } from "react"

export const glassReportMark = "\u2061"
export const glassMarks = { lock: "\u2062", call: "\u2063" } as const
export const glassAliveMark = "\u2064"
export const glassHeartbeatMs = 5_000
export type GlassSurface = keyof typeof glassMarks

const anyMark = /[\u2061-\u2064]/g
const drawn: GlassSurface[] = []
let kiosk: Document | null = null
let alive = false

const plain = (title: string) => title.replace(anyMark, "")
const write = () => {
  if (kiosk) {
    kiosk.title = plain(kiosk.title) + glassReportMark
      + [...new Set(drawn)].map(surface => glassMarks[surface]).join("")
      + (alive ? glassAliveMark : "")
  }
}

/** The page of a kiosk phone reports what it has drawn and pulses its liveness; every other page keeps its plain title. */
export function reportGlassIn(page: Document, heartbeatMs = glassHeartbeatMs): () => void {
  kiosk = page
  alive = false
  write()
  const view = page.defaultView ?? globalThis
  let frame: number | null = null
  const pulse = () => {
    if (kiosk !== page || page.hidden) return
    if (typeof requestAnimationFrame !== "function") {
      alive = !alive
      write()
      return
    }
    if (frame !== null) return
    frame = requestAnimationFrame(() => {
      frame = null
      if (kiosk !== page || page.hidden) return
      alive = !alive
      write()
    })
  }
  const timer = view.setInterval(pulse, heartbeatMs)
  const onVisible = () => { if (!page.hidden) pulse() }
  page.addEventListener("visibilitychange", onVisible)
  return () => {
    view.clearInterval(timer)
    if (frame !== null && typeof cancelAnimationFrame === "function") cancelAnimationFrame(frame)
    frame = null
    page.removeEventListener("visibilitychange", onVisible)
    if (kiosk !== page) return
    kiosk = null
    alive = false
    page.title = plain(page.title)
  }
}

/** Marks a full-screen surface once a frame with it is out, and takes the mark back before the page draws without it. */
export function useOnGlass(surface: GlassSurface): void {
  useLayoutEffect(() => {
    if (typeof requestAnimationFrame !== "function") return
    let marked = false
    // The second frame starts only after the first one, which has the surface, was handed over.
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
