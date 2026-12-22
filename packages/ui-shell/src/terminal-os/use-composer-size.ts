// SPDX-License-Identifier: AGPL-3.0-only
// The prototype's growing Prompt box: it follows the text up to the room the Desktop leaves, then scrolls.
import { useLayoutEffect, useRef, type RefObject } from "react"

import { promptComposerLayout } from "@chariox/terminal-os-model"

import { attachmentRowHeight } from "./prompt-attachment-tiles.js"

function fallbackBoxChrome(box: HTMLElement, attachments: boolean): number {
  const controls = box.querySelector<HTMLElement>(".prompt-controls")
  if (!controls) return attachments ? 22 + attachmentRowHeight : 22
  const phoneExpanded = box.closest<HTMLElement>(".prompt-bar")?.dataset.phoneExpanded === "true"
  const gap = phoneExpanded ? 8 : 6
  // Card padding (10px top + 7px bottom) + 2px border + controls row + gap.
  let chrome = 17 + 2 + (phoneExpanded ? 44 : 32) + gap
  if (attachments || box.querySelector(".prompt-files")) chrome += attachmentRowHeight + gap
  if (box.querySelector(".skill-chips")) chrome += 24 + gap
  if (box.querySelector(".prompt-bar-note")) chrome += 18 + gap
  return chrome
}

function setOverlayExtra(box: HTMLElement, next: string): void {
  const shell = box.closest<HTMLElement>(".shell")
  if (!shell) return
  const current = shell.style.getPropertyValue("--prompt-overlay-extra")
  // The token defaults to 0px in CSS; skip mutating .shell inline style until extra height is actually needed or cleared back to 0px.
  if (current === next || (current === "" && next === "0px")) return
  shell.style.setProperty("--prompt-overlay-extra", next)
}

export function useComposerSize(
  composer: RefObject<HTMLTextAreaElement | null>,
  text: string,
  attachments = false,
  phone = false,
  expanded = false,
  hasSkillChips = false,
  hasStorageNote = false,
): void {
  const measureRef = useRef<{
    element: HTMLTextAreaElement | null
    phone: boolean
    expanded: boolean
    lineHeight: number
    phoneHeight: number
    phoneTextLen: number
    phoneViewportHeight: number
    observedWidth: number
  }>({ element: null, phone: false, expanded: false, lineHeight: 0, phoneHeight: 0, phoneTextLen: 0, phoneViewportHeight: 0, observedWidth: -1 })

  const syncRef = useRef<(forceMeasure?: boolean) => void>(() => {})
  syncRef.current = (forceMeasure = false) => {
    const element = composer.current
    const view = element?.ownerDocument.defaultView
    const box = element?.closest<HTMLElement>(".prompt-box")
    if (!element || !view || !box) return
    const cache = measureRef.current
    const contextChanged = forceMeasure || cache.element !== element || cache.phone !== phone || cache.expanded !== expanded
    // lineHeight is invariant across width resizes and phone collapsed/expanded toggles; skip forced getComputedStyle once cached for this element.
    const lineHeight = cache.element !== element || cache.phone !== phone || cache.lineHeight <= 0
      ? Number.parseFloat(view.getComputedStyle(element).lineHeight) || 18
      : cache.lineHeight
    cache.element = element
    cache.phone = phone
    cache.expanded = expanded
    cache.lineHeight = lineHeight
    const valueLen = element.value.length
    const hasValue = valueLen > 0
    const caretAtEnd = element.selectionEnd === valueLen
    if (phone) {
      const minHeight = Math.max(44, lineHeight)
      let height = minHeight
      let scrollable = false
      let measuredScrollHeight = 0
      if (expanded) {
        // Keep the touch target while typing. Empty prompts need no viewport measurement.
        if (hasValue) {
          const viewportHeight = cache.phoneViewportHeight > 0 && !forceMeasure
            ? cache.phoneViewportHeight
            : (view.visualViewport?.height ?? view.innerHeight)
          const maximum = Math.max(minHeight, viewportHeight * .28)
          const viewportChanged = viewportHeight !== cache.phoneViewportHeight
          const prevHeight = cache.phoneHeight
          const atMinHeight = cache.element === element && cache.phone === phone && prevHeight <= minHeight && element.style.height === `${minHeight}px`
          const canSkipShrink = atMinHeight || (!contextChanged && !viewportChanged && prevHeight >= minHeight && element.style.height === `${prevHeight}px` && (valueLen >= cache.phoneTextLen || prevHeight <= minHeight))
          if (canSkipShrink) {
            // Fast path while typing: read scrollHeight once without 0px height thrash.
            measuredScrollHeight = element.scrollHeight
            height = measuredScrollHeight > prevHeight
              ? Math.min(Math.max(minHeight, measuredScrollHeight), maximum)
              : Math.min(prevHeight, maximum)
          } else {
            element.style.height = "0px"
            measuredScrollHeight = element.scrollHeight
            height = Math.min(Math.max(minHeight, measuredScrollHeight), maximum)
          }
          scrollable = measuredScrollHeight > height
          cache.phoneViewportHeight = viewportHeight
        }
      } else {
        const collapsedHeight = `${height}px`
        if (element.style.height !== collapsedHeight) element.style.height = collapsedHeight
        // Collapsed phone prompt is single-line nowrap; skip forced scrollHeight layout unless multi-line text is present.
        if (hasValue && element.value.includes("\n")) {
          measuredScrollHeight = element.scrollHeight
          scrollable = measuredScrollHeight > height
        }
      }
      cache.phoneHeight = height
      cache.phoneTextLen = valueLen
      const nextHeight = `${height}px`
      if (element.style.height !== nextHeight) element.style.height = nextHeight
      if (element.classList.contains("scrollable") !== scrollable) element.classList.toggle("scrollable", scrollable)
      if (box.style.height !== "") box.style.removeProperty("height")
      if (scrollable && caretAtEnd && hasValue) element.scrollTop = measuredScrollHeight
      return
    }
    const filesHeight = attachments ? attachmentRowHeight : 0
    if (!hasValue) {
      // An empty field is always one line (the browser counts a wrapped placeholder in scrollHeight),
      // so skip forced getBoundingClientRect reflows on mount and after send.
      const nextHeight = `${lineHeight}px`
      if (element.style.height !== nextHeight) element.style.height = nextHeight
      element.classList.toggle("scrollable", false)
      box.classList.toggle("expanded", false)
      if (box.dataset.rows !== "1") box.dataset.rows = "1"
      if (box.dataset.visibleRows !== "1") box.dataset.visibleRows = "1"
      setOverlayExtra(box, `${filesHeight}px`)
      if (element.scrollTop !== 0) element.scrollTop = 0
      return
    }
    const systemBar = element.ownerDocument.querySelector(".system-bar")
    element.style.height = `${lineHeight}px`
    const boxRect = box.getBoundingClientRect()
    const elementRect = element.getBoundingClientRect()
    if (cache.observedWidth < 0 && elementRect.width > 0) cache.observedWidth = Math.round(elementRect.width)
    const maximumBoxHeight = Math.max(40, systemBar ? boxRect.bottom - systemBar.getBoundingClientRect().bottom - 8 : 40)
    const chromeHeight = boxRect.height > 0 && elementRect.height > 0
      ? Math.max(0, boxRect.height - elementRect.height)
      : fallbackBoxChrome(box, attachments)
    // promptComposerLayout already budgets (40 - lineHeight) of fixed chrome; subtract any taller inner card chrome.
    const extraChrome = Math.max(0, chromeHeight - (40 - lineHeight))
    const layout = promptComposerLayout({ contentHeight: element.scrollHeight, lineHeight, maximumBoxHeight: maximumBoxHeight - extraChrome })
    const nextHeight = `${layout.textHeight}px`
    if (element.style.height !== nextHeight) element.style.height = nextHeight
    element.classList.toggle("scrollable", layout.scrollable)
    box.classList.toggle("expanded", layout.rows > 1)
    const nextRows = String(layout.rows)
    if (box.dataset.rows !== nextRows) box.dataset.rows = nextRows
    const nextVisibleRows = String(layout.visibleRows)
    if (box.dataset.visibleRows !== nextVisibleRows) box.dataset.visibleRows = nextVisibleRows
    setOverlayExtra(box, `${layout.boxHeight + filesHeight - 40}px`)
    if (!layout.scrollable) {
      if (element.scrollTop !== 0) element.scrollTop = 0
    } else if (caretAtEnd) {
      element.scrollTop = element.scrollHeight
    }
  }

  const observerRef = useRef<{ readonly element: HTMLTextAreaElement; readonly phone: boolean; readonly stop: () => void } | null>(null)
  useLayoutEffect(() => () => {
    observerRef.current?.stop()
    observerRef.current = null
  }, [])

  useLayoutEffect(() => {
    const element = composer.current
    const view = element?.ownerDocument.defaultView
    if (!element || !view) {
      observerRef.current?.stop()
      observerRef.current = null
      return
    }
    syncRef.current()
    if (observerRef.current?.element === element && observerRef.current.phone === phone) return
    observerRef.current?.stop()
    let resizeFrame = 0
    const scheduleResize = () => {
      if (element.ownerDocument.hidden || element.closest("[hidden]")) return
      if (typeof view.requestAnimationFrame !== "function") { syncRef.current(true); return }
      if (!resizeFrame) resizeFrame = view.requestAnimationFrame(() => {
        resizeFrame = 0
        if (element.ownerDocument.hidden || element.closest("[hidden]")) return
        syncRef.current(true)
      })
    }
    // Only a change of width rewraps the text; keep one observer across keystrokes and avoid reading clientWidth synchronously when ResizeObserver can seed it after layout.
    if (typeof view.ResizeObserver !== "function") {
      measureRef.current.observedWidth = element.clientWidth
    } else if (measureRef.current.element !== element || measureRef.current.phone !== phone) {
      measureRef.current.observedWidth = -1
    }
    const resize = typeof view.ResizeObserver === "function"
      ? new view.ResizeObserver(entries => {
          if (element.ownerDocument.hidden || element.closest("[hidden]")) return
          const boxSize = entries?.[entries.length - 1]?.contentBoxSize
          const inline = Array.isArray(boxSize) ? boxSize[0]?.inlineSize : (boxSize as unknown as ResizeObserverSize | undefined)?.inlineSize
          // Hidden composers report inlineSize 0; skip clientWidth/scrollHeight layout reads until visible again (Row 1394).
          if (typeof inline === "number" && inline <= 0) return
          const nextWidth = typeof inline === "number" && inline > 0 ? Math.round(inline) : element.clientWidth
          if (nextWidth <= 0) return
          if (measureRef.current.observedWidth < 0) { measureRef.current.observedWidth = nextWidth; return }
          if (nextWidth !== measureRef.current.observedWidth) {
            measureRef.current.observedWidth = nextWidth
            syncRef.current(true)
          }
        })
      : null
    resize?.observe(element)
    if (phone) view.visualViewport?.addEventListener("resize", scheduleResize)
    view.addEventListener("resize", scheduleResize)
    observerRef.current = {
      element,
      phone,
      stop: () => {
        if (resizeFrame && typeof view.cancelAnimationFrame === "function") view.cancelAnimationFrame(resizeFrame)
        resize?.disconnect()
        if (phone) view.visualViewport?.removeEventListener("resize", scheduleResize)
        view.removeEventListener("resize", scheduleResize)
      },
    }
  }, [composer, text, attachments, phone, expanded, hasSkillChips, hasStorageNote])
}
