// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useLayoutEffect, useState, type RefObject } from "react"
import { reportUiError } from "./ui-error.js"
import { completePane } from "./use-pane-scroll.js"

/** Native Select All would capture the previews before the kernel delivers their text.
 * Keep the whole answers mounted for the lifetime of the resulting range. */
export function usePaneSelection(area: RefObject<HTMLElement | null>, agentId: string) {
  const [request, select] = useState<number>(0)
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
      if (pane.querySelector("[data-answer-pending], [data-transcript-progress]")) return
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
    doc.addEventListener("selectionchange", changed)
    doc.addEventListener("pointerdown", cancel)
    pane.addEventListener("keydown", key)
    choose()
    return () => {
      observer.disconnect()
      doc.removeEventListener("selectionchange", changed)
      doc.removeEventListener("pointerdown", cancel)
      pane.removeEventListener("keydown", key)
    }
  }, [request, area, agentId])
  return {
    active: request !== 0,
    selectAll(hasLongAnswers: boolean) {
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
