// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Only a painted, foreground pane at its latest output may clear kernel unread.
// The tail observer also keeps scrolled-back history from acknowledging new work.
import { useLayoutEffect, useRef, type RefObject } from "react"
import { onPageScreenBlanked, pageScreenIsBlanked } from "./page-screen-blank.js"
import { reportUiError } from "./ui-error.js"
import type { RoomSession } from "@chariox/terminal-domain"

export function useOutputPresentation({ session, agentId, revision, unread, focused, tail }: {
  readonly session: RoomSession
  readonly agentId: string
  readonly revision: string
  readonly unread: boolean
  readonly focused: boolean
  readonly tail: RefObject<HTMLDivElement | null>
}): void {
  const acknowledged = useRef<{ readonly session: RoomSession; readonly agentId: string; readonly revision: string } | null>(null)
  useLayoutEffect(() => {
    const target = tail.current
    const doc = target?.ownerDocument
    const view = doc?.defaultView
    if (!target || !doc || !view || !view.IntersectionObserver || !focused || !revision) return
    if (!unread && acknowledged.current?.session === session && acknowledged.current.agentId === agentId && acknowledged.current.revision === revision) return
    // FORCED LAYOUT: nothing is measured in the commit, which would lay a newly opened pane out inside the click task. The observer's
    // first entry, which the browser delivers after layout, says whether the tail is wholly in view; the check runs in the frame after it.
    let visible = false
    let pending = false
    let stopped = false
    let frame = 0
    const stop = () => {
      if (stopped) return
      stopped = true
      observer.disconnect()
      stopReads()
      stopBlanked()
      view.cancelAnimationFrame(frame)
      doc.removeEventListener("visibilitychange", schedule)
      doc.removeEventListener("pointerup", schedule)
      doc.removeEventListener("keyup", schedule)
    }
    const present = () => {
      frame = 0
      if (stopped || !visible || pending || doc.visibilityState !== "visible" || pageScreenIsBlanked()) return
      const bounds = target.getBoundingClientRect()
      if (bounds.width <= 0 || bounds.height <= 0) return
      const top = doc.elementFromPoint(bounds.left + bounds.width / 2, bounds.top + bounds.height / 2)
      const pane = target.closest("[data-room-pane], [data-carried-agent]")
      if (!top || !pane?.contains(top)) return
      pending = true
      void session.presentOutput(agentId, revision).then(result => {
        if (stopped) return
        if (result.acknowledged) {
          acknowledged.current = { session, agentId, revision }
          stop()
          return
        }
        if (result.reason !== "This output has not been presented yet.") reportUiError("output-presentation", result.reason)
      }).catch(error => { if (!stopped) reportUiError("output-presentation", error) }).finally(() => { pending = false })
    }
    const schedule = () => { if (stopped || pageScreenIsBlanked()) return; view.cancelAnimationFrame(frame); frame = view.requestAnimationFrame(present) }
    const onBlanked = () => {
      if (pageScreenIsBlanked()) {
        view.cancelAnimationFrame(frame)
        frame = 0
        return
      }
      schedule()
    }
    const stopBlanked = onPageScreenBlanked(onBlanked)
    // The Room acknowledges nothing while it reads, so the end of a read is another moment to ask.
    let refreshing = session.state.get().refreshing
    const stopReads = session.state.subscribe(() => { const now = session.state.get().refreshing; if (now !== refreshing) { refreshing = now; schedule() } })
    const observer = new view.IntersectionObserver(entries => { visible = entries.some(entry => entry.target === target && entry.isIntersecting); schedule() }, { threshold: 0 })
    observer.observe(target)
    doc.addEventListener("visibilitychange", schedule)
    doc.addEventListener("pointerup", schedule, { passive: true })
    doc.addEventListener("keyup", schedule)
    return stop
  }, [session, agentId, revision, unread, focused, tail])
}
