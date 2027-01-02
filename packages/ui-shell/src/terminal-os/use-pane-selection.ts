// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useLayoutEffect, useState, type RefObject } from "react"
import { flushSync } from "react-dom"
import type { RoomSession } from "@chariox/terminal-domain"
import { reportUiError } from "./ui-error.js"
import { completePane } from "./use-pane-scroll.js"

/** Native Select All would capture the previews before the kernel delivers their text.
 * Keep the whole answers mounted for the lifetime of the resulting range. */
export function usePaneSelection(area: RefObject<HTMLElement | null>, agentId: string, session: RoomSession, hasLongAnswers: boolean) {
  const [request, select] = useState<number>(0)
  const [printing, print] = useState(false)
  useLayoutEffect(() => {
    const pane = area.current
    const view = pane?.ownerDocument.defaultView
    if (!pane || !view || !hasLongAnswers) return
    const doc = pane.ownerDocument
    const before = () => flushSync(() => { completePane(pane, false); print(true) })
    const after = () => print(false)
    // Select All from the browser menu has no keydown. Leave a drag or a
    // selection extending outside this log under the browser's control.
    const native = () => {
      const selection = doc.getSelection()
      if (request || !selection || selection.isCollapsed || selection.rangeCount !== 1) return
      const range = selection.getRangeAt(0)
      if (range.startContainer !== pane || range.startOffset !== 0 ||
          range.endContainer !== pane || range.endOffset !== pane.childNodes.length) return
      completePane(pane)
      select(1)
    }
    view.addEventListener("beforeprint", before)
    view.addEventListener("afterprint", after)
    doc.addEventListener("selectionchange", native)
    return () => {
      view.removeEventListener("beforeprint", before)
      view.removeEventListener("afterprint", after)
      doc.removeEventListener("selectionchange", native)
    }
  }, [area, agentId, hasLongAnswers, request])
  useLayoutEffect(() => {
    const pane = area.current
    if (!request || !pane) return
    const doc = pane.ownerDocument
    const view = doc.defaultView
    const selection = doc.getSelection()
    if (!view || !selection) return
    let ready = false
    let copy = false
    const cancel = () => select(0)
    const pointer = (event: PointerEvent) => {
      if (event.button === 0 && !event.ctrlKey) cancel()
    }
    const changed = () => {
      if (ready && (selection.isCollapsed || selection.anchorNode !== pane || selection.focusNode !== pane)) cancel()
    }
    const key = (event: KeyboardEvent) => {
      if (event.key === "Escape") cancel()
      if (!ready && (event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "c" && !event.altKey && !event.shiftKey) {
        event.preventDefault()
        copy = true
      }
    }
    const choose = () => {
      if (ready || pane.querySelector("[data-transcript-progress]")) return
      // An offline Room cannot finish a read. Select the available words and
      // their truncation markers so native Copy still has a useful range.
      if (session.state.get().phase === "ready" && pane.querySelector("[data-answer-pending]")) return
      observer.disconnect()
      ready = true
      selection.selectAllChildren(pane)
      if (copy) {
        const clipboard = view.navigator.clipboard
        if (!clipboard) reportUiError("transcript.copy", "Clipboard unavailable. Copy the selected text again.")
        else void clipboard.writeText(selection.toString()).catch(error => reportUiError("transcript.copy", error))
      }
    }
    const observer = new view.MutationObserver(choose)
    observer.observe(pane, { childList: true, subtree: true, attributes: true, attributeFilter: ["data-answer-pending"] })
    const unsubscribe = session.state.subscribe(() => { if (session.state.get().phase === "offline") choose() })
    doc.addEventListener("selectionchange", changed)
    doc.addEventListener("pointerdown", pointer)
    pane.addEventListener("keydown", key)
    choose()
    return () => {
      observer.disconnect()
      unsubscribe()
      doc.removeEventListener("selectionchange", changed)
      doc.removeEventListener("pointerdown", pointer)
      pane.removeEventListener("keydown", key)
    }
  }, [request, area, agentId, session])
  return {
    active: printing || request !== 0,
    selectAll() {
      const pane = area.current
      if (!pane) return
      completePane(pane)
      if (!hasLongAnswers) {
        pane.ownerDocument.getSelection()?.selectAllChildren(pane)
        return
      }
      select(previous => previous + 1)
    },
  }
}
