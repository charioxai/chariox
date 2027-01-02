// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Growing Prompt box: follows the text up to ~10 lines on desktop (~5 lines above the keyboard on phone),
// then scrolls internally. Supports a per-window manual drag height (reset on send) and updates the
// top-edge resize handle's ARIA value attributes directly without triggering extra React renders.
import { useCallback, useLayoutEffect, useRef, type RefObject } from "react"

import { promptComposerLayout } from "@chariox/terminal-os-model"

import { attachmentRowHeight } from "./prompt-attachment-tiles.js"

export const DESKTOP_AUTO_MAX_ROWS = 10
export const PHONE_AUTO_MAX_ROWS = 5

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
  if (box.closest<HTMLElement>(".prompt-bar")?.dataset.desktopHidden === "true") return
  const shell = box.closest<HTMLElement>(".shell")
  if (!shell) return
  const current = shell.style.getPropertyValue("--prompt-grown")
  // --prompt-grown reaches only what inherits it (prototype-styles.ts). The token defaults to 0px in CSS; skip mutating .shell inline style until extra height is actually needed or cleared back to 0px.
  if (current === next || (current === "" && next === "0px")) return
  shell.style.setProperty("--prompt-grown", next)
}

function syncResizeHandleAria(box: HTMLElement, visibleRows: number, maxRows: number): void {
  const handle = box.querySelector<HTMLElement>("[data-prompt-resize-handle]")
  if (!handle) return
  const clampedMax = Math.max(1, maxRows)
  const clampedNow = Math.max(1, Math.min(visibleRows, clampedMax))
  const valueText = `${clampedNow} ${clampedNow === 1 ? "line" : "lines"}`
  if (handle.getAttribute("aria-valuemin") !== "1") handle.setAttribute("aria-valuemin", "1")
  const maxStr = String(clampedMax)
  if (handle.getAttribute("aria-valuemax") !== maxStr) handle.setAttribute("aria-valuemax", maxStr)
  const nowStr = String(clampedNow)
  if (handle.getAttribute("aria-valuenow") !== nowStr) handle.setAttribute("aria-valuenow", nowStr)
  if (handle.getAttribute("aria-valuetext") !== valueText) handle.setAttribute("aria-valuetext", valueText)
}

export function measureComposerDragBounds(
  element: HTMLTextAreaElement,
  phone: boolean,
  attachments: boolean,
): { readonly lineHeight: number; readonly minHeight: number; readonly maxHeight: number; readonly maxRows: number } {
  const view = element.ownerDocument.defaultView
  const box = element.closest<HTMLElement>(".prompt-box")
  const lineHeight = view ? (Number.parseFloat(view.getComputedStyle(element).lineHeight) || 18) : 18
  const minHeight = lineHeight
  if (!view || !box) {
    const maxRows = phone ? PHONE_AUTO_MAX_ROWS : DESKTOP_AUTO_MAX_ROWS
    return { lineHeight, minHeight, maxHeight: maxRows * lineHeight, maxRows }
  }
  if (phone) {
    const viewportHeight = view.visualViewport?.height ?? view.innerHeight
    const chrome = fallbackBoxChrome(box, attachments)
    const rawMax = Math.max(lineHeight, Math.min(viewportHeight * 0.65, viewportHeight - chrome - 64))
    const maxRows = Math.max(1, Math.floor(rawMax / lineHeight))
    return { lineHeight, minHeight, maxHeight: maxRows * lineHeight, maxRows }
  }
  const systemBar = element.ownerDocument.querySelector(".system-bar")
  const boxRect = box.getBoundingClientRect()
  const elementRect = element.getBoundingClientRect()
  const availableBoxHeight = Math.max(40, systemBar ? boxRect.bottom - systemBar.getBoundingClientRect().bottom - 8 : view.innerHeight - 56)
  const chromeHeight = boxRect.height > 0 && elementRect.height > 0
    ? Math.max(0, boxRect.height - elementRect.height)
    : fallbackBoxChrome(box, attachments)
  const maxRows = Math.max(1, Math.floor((availableBoxHeight - chromeHeight) / lineHeight))
  return { lineHeight, minHeight, maxHeight: maxRows * lineHeight, maxRows }
}

export function useComposerSize(
  composer: RefObject<HTMLTextAreaElement | null>,
  text: string,
  attachments = false,
  phone = false,
  expanded = false,
  hasSkillChips = false,
  hasStorageNote = false,
  manualHeight: number | null = null,
  // The Prompt bar's redraw count. The text is read from a ref, so a redraw React drops can show newer text than the count:
  // React notes that redraw's dependencies without running the effect, and the redraw that stays must still measure.
  drawn = 0,
  floatingBudgetKey: string | null = null,
): () => void {
  const measureRef = useRef<{
    element: HTMLTextAreaElement | null
    phone: boolean
    expanded: boolean
    lineHeight: number
    phoneHeight: number
    phoneTextLen: number
    phoneViewportHeight: number
    observedWidth: number
    manualHeight: number | null
  }>({ element: null, phone: false, expanded: false, lineHeight: 0, phoneHeight: 0, phoneTextLen: 0, phoneViewportHeight: 0, observedWidth: -1, manualHeight: null })

  const syncRef = useRef<(forceMeasure?: boolean) => void>(() => {})
  syncRef.current = (forceMeasure = false) => {
    const element = composer.current
    const view = element?.ownerDocument.defaultView
    const box = element?.closest<HTMLElement>(".prompt-box")
    if (!element || !view || !box) return
    const cache = measureRef.current
    const contextChanged = forceMeasure || cache.element !== element || cache.phone !== phone || cache.expanded !== expanded || cache.manualHeight !== manualHeight
    // lineHeight is invariant across width resizes and phone collapsed/expanded toggles; skip forced getComputedStyle once cached for this element.
    const lineHeight = cache.element !== element || cache.phone !== phone || cache.lineHeight <= 0
      ? Number.parseFloat(view.getComputedStyle(element).lineHeight) || 18
      : cache.lineHeight
    cache.element = element
    cache.phone = phone
    cache.expanded = expanded
    cache.lineHeight = lineHeight
    cache.manualHeight = manualHeight
    const valueLen = element.value.length
    const hasValue = valueLen > 0
    const caretAtEnd = element.selectionEnd === valueLen
    if (phone) {
      let height = Math.max(44, lineHeight)
      let scrollable = false
      let measuredScrollHeight = 0
      let maxDragRows = PHONE_AUTO_MAX_ROWS
      if (expanded) {
        const minHeight = lineHeight
        if (!hasValue && manualHeight === null) {
          // Avoid reading visualViewport.height (forced style/layout flush) for an empty prompt bar.
          height = minHeight
        } else {
          const viewportHeight = cache.phoneViewportHeight > 0 && !forceMeasure
            ? cache.phoneViewportHeight
            : (view.visualViewport?.height ?? view.innerHeight)
          const chrome = fallbackBoxChrome(box, attachments)
          const dragMaximum = Math.max(minHeight, Math.min(viewportHeight * 0.65, viewportHeight - chrome - 64))
          maxDragRows = Math.max(1, Math.floor(dragMaximum / lineHeight))
          const autoMaximum = Math.min(PHONE_AUTO_MAX_ROWS * lineHeight, dragMaximum)
          if (manualHeight !== null) {
            height = Math.max(minHeight, Math.min(manualHeight, dragMaximum))
            const styledHeight = `${height}px`
            if (element.style.height !== styledHeight) element.style.height = styledHeight
            measuredScrollHeight = element.scrollHeight
            scrollable = hasValue && measuredScrollHeight > height + 1
          } else {
            const viewportChanged = viewportHeight !== cache.phoneViewportHeight
            const prevHeight = cache.phoneHeight
            const atMinHeight = prevHeight <= minHeight && element.style.height === `${minHeight}px`
            const canSkipShrink = atMinHeight || (!contextChanged && !viewportChanged && prevHeight >= minHeight && element.style.height === `${prevHeight}px` && (valueLen >= cache.phoneTextLen || prevHeight <= minHeight))
            if (canSkipShrink) {
              // Fast path while typing: read scrollHeight once without 0px height thrash.
              measuredScrollHeight = element.scrollHeight
              height = measuredScrollHeight > prevHeight
                ? Math.min(Math.max(minHeight, measuredScrollHeight), autoMaximum)
                : Math.min(prevHeight, autoMaximum)
            } else {
              // The field is never lower than minHeight, so measuring from there gives the same height as from zero.
              element.style.height = `${minHeight}px`
              measuredScrollHeight = element.scrollHeight
              height = Math.min(Math.max(minHeight, measuredScrollHeight), autoMaximum)
            }
            scrollable = measuredScrollHeight > height + 1
          }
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
      if (expanded) {
        const visibleRows = Math.max(1, Math.round(height / lineHeight))
        const nextVisibleRows = String(visibleRows)
        if (box.dataset.visibleRows !== nextVisibleRows) box.dataset.visibleRows = nextVisibleRows
        syncResizeHandleAria(box, visibleRows, maxDragRows)
      }
      if (scrollable && caretAtEnd && hasValue) element.scrollTop = measuredScrollHeight
      return
    }
    const filesHeight = attachments ? attachmentRowHeight : 0
    if (!hasValue && manualHeight === null) {
      // An empty field is always one line (the browser counts a wrapped placeholder in scrollHeight),
      // so skip forced getBoundingClientRect reflows on mount and after send.
      const nextHeight = `${lineHeight}px`
      if (element.style.height !== nextHeight) element.style.height = nextHeight
      element.classList.toggle("scrollable", false)
      box.classList.toggle("expanded", false)
      if (box.dataset.rows !== "1") box.dataset.rows = "1"
      if (box.dataset.visibleRows !== "1") box.dataset.visibleRows = "1"
      setOverlayExtra(box, `${filesHeight}px`)
      syncResizeHandleAria(box, 1, DESKTOP_AUTO_MAX_ROWS)
      if (element.scrollTop !== 0) element.scrollTop = 0
      return
    }
    const systemBar = element.ownerDocument.querySelector(".system-bar")
    const barEl = box.closest<HTMLElement>(".prompt-bar")
    const isDesktopFloating = barEl?.dataset.desktopFloating === "true"
    const prevScrollTop = element.scrollTop
    // Reset height before reading rects when auto-sizing or floating so max-height clamping never skews measured chrome.
    if (manualHeight === null || isDesktopFloating) element.style.height = `${lineHeight}px`
    const boxRect = box.getBoundingClientRect()
    const elementRect = element.getBoundingClientRect()
    if (cache.observedWidth < 0 && elementRect.width > 0) cache.observedWidth = Math.round(elementRect.width)
    const systemBottom = systemBar ? systemBar.getBoundingClientRect().bottom : 0
    const parsedFloatingMaxHeight = isDesktopFloating
      ? Number.parseFloat(barEl?.style.getPropertyValue("--fp-max-height") ?? "")
      : Number.NaN
    const maximumBoxHeight = isDesktopFloating
      ? Math.max(40, Number.isFinite(parsedFloatingMaxHeight) && parsedFloatingMaxHeight > 0 ? parsedFloatingMaxHeight : view.innerHeight - systemBottom - 44)
      : Math.max(40, systemBar ? boxRect.bottom - systemBottom - 8 : 40)
    const measuredChrome = boxRect.height > 0 && elementRect.height > 0 ? boxRect.height - elementRect.height : 0
    const chromeHeight = measuredChrome > 0
      ? measuredChrome
      : fallbackBoxChrome(box, attachments)
    // promptComposerLayout already budgets (40 - lineHeight) of fixed chrome; subtract any taller inner card chrome.
    const extraChrome = Math.max(0, chromeHeight - (40 - lineHeight))
    const availableBoxBudget = Math.max(40, maximumBoxHeight - extraChrome)
    const maxDragRows = Math.max(1, Math.floor((availableBoxBudget - (40 - lineHeight)) / lineHeight))
    const maxDragHeight = maxDragRows * lineHeight

    if (manualHeight !== null) {
      const clampedHeight = Math.max(lineHeight, Math.min(manualHeight, maxDragHeight))
      const visibleRows = Math.max(1, Math.round(clampedHeight / lineHeight))
      const nextHeight = `${clampedHeight}px`
      if (element.style.height !== nextHeight) element.style.height = nextHeight
      const measuredScrollHeight = element.scrollHeight
      const scrollable = hasValue && measuredScrollHeight > clampedHeight + 1
      const rows = hasValue ? Math.max(visibleRows, Math.ceil((measuredScrollHeight - 0.5) / lineHeight)) : visibleRows
      element.classList.toggle("scrollable", scrollable)
      box.classList.toggle("expanded", visibleRows > 1 || rows > 1)
      const nextRows = String(rows)
      if (box.dataset.rows !== nextRows) box.dataset.rows = nextRows
      const nextVisibleRows = String(visibleRows)
      if (box.dataset.visibleRows !== nextVisibleRows) box.dataset.visibleRows = nextVisibleRows
      setOverlayExtra(box, `${(40 - lineHeight) + clampedHeight + filesHeight - 40}px`)
      syncResizeHandleAria(box, visibleRows, maxDragRows)
      if (!scrollable) {
        if (element.scrollTop !== 0) element.scrollTop = 0
      } else if (caretAtEnd) {
        element.scrollTop = measuredScrollHeight
      } else if (isDesktopFloating && prevScrollTop > 0) {
        element.scrollTop = prevScrollTop
      }
      return
    }

    const autoMaxBoxHeight = Math.min(availableBoxBudget, (40 - lineHeight) + DESKTOP_AUTO_MAX_ROWS * lineHeight)
    const layout = promptComposerLayout({ contentHeight: element.scrollHeight, lineHeight, maximumBoxHeight: autoMaxBoxHeight })
    const nextHeight = `${layout.textHeight}px`
    if (element.style.height !== nextHeight) element.style.height = nextHeight
    element.classList.toggle("scrollable", layout.scrollable)
    box.classList.toggle("expanded", layout.rows > 1)
    const nextRows = String(layout.rows)
    if (box.dataset.rows !== nextRows) box.dataset.rows = nextRows
    const nextVisibleRows = String(layout.visibleRows)
    if (box.dataset.visibleRows !== nextVisibleRows) box.dataset.visibleRows = nextVisibleRows
    setOverlayExtra(box, `${layout.boxHeight + filesHeight - 40}px`)
    syncResizeHandleAria(box, layout.visibleRows, maxDragRows)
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
  }, [composer, text, attachments, phone, expanded, hasSkillChips, hasStorageNote, manualHeight, drawn, floatingBudgetKey])

  // For a caller that puts off its redraw: the field must have its new height before the browser paints the letter.
  return useCallback(() => syncRef.current(), [])
}
