// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Lazy desktop hidden-prompt runtime: installs floating CSS, owns pointer tracking, anchor/focus lifecycle,
// outside-click dismissal, Spotlight origin placement, dynamic width measurement, hidden-stop sync, and corner controls.
import { memo, useCallback, useEffect, useLayoutEffect, useRef, useState, type MutableRefObject, type RefObject } from "react"
import { flushSync } from "react-dom"
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { ActionControl } from "./action-control.js"
import { Icon } from "./icon.js"
import {
  computeFloatingPromptWidth,
  FLOATING_PROMPT_EDGE_MARGIN,
  FLOATING_PROMPT_MIN_HEIGHT,
  isPromptOwnedOverlay,
  measureSingleLineTextWidth,
  PROMPT_FLOATING_NOTICE_SELECTOR,
  resolveFloatingPromptCardAvoidance,
  resolveFloatingPromptPlacement,
  type FloatingCardAvoidanceSide,
  type FloatingPoint,
  type FloatingPromptPlacement,
  type FloatingRect,
  type FloatingViewportInsets,
} from "./floating-prompt.js"
import { floatingPromptStyles } from "./floating-prompt-styles.js"
import { installFloatingPromptStyles } from "./shell-sheets.js"
import { unfoldPromptEvent } from "./use-phone-prompt.js"

installFloatingPromptStyles(floatingPromptStyles)

// Keyed by window so hide/show toggles remember the pointer while separate windows/tests stay isolated.
const windowPointers = new WeakMap<Window, { x: number; y: number; inside: boolean }>()
const pointerFor = (view: Window) => {
  let state = windowPointers.get(view)
  if (!state) { state = { x: 0, y: 0, inside: false }; windowPointers.set(view, state) }
  return state
}

export interface DesktopFloatingPromptApi {
  open(): void
  close(restoreFocus?: boolean): void
}

export const DesktopFloatingPromptRuntime = memo(function DesktopFloatingPromptRuntime({
  barRef,
  promptBoxRef,
  inputRef,
  apiRef,
  voiceOrDictationActiveRef,
  floatingOpen,
  onFloatingOpenChange,
  onClearSendRefusal,
  onRestorePrompt,
  onBudgetKeyChange,
  desktopFloating,
  forceOpen,
  showHiddenStop,
  stopLabel,
  stopBusy,
  stopDisabled,
  onStopTurn,
  displayedText,
  hasAttachments,
  desktopQuestionSignal,
  layoutDepsKey,
}: {
  readonly barRef: RefObject<HTMLDivElement | null>
  readonly promptBoxRef: RefObject<HTMLDivElement | null>
  readonly inputRef: RefObject<HTMLTextAreaElement | null>
  readonly apiRef: MutableRefObject<DesktopFloatingPromptApi | null>
  readonly voiceOrDictationActiveRef: RefObject<boolean>
  readonly floatingOpen: boolean
  readonly onFloatingOpenChange: (open: boolean) => void
  readonly onClearSendRefusal: () => void
  readonly onRestorePrompt: () => void
  readonly onBudgetKeyChange: (key: string | null) => void
  readonly desktopFloating: boolean
  readonly forceOpen: boolean
  readonly showHiddenStop: boolean
  readonly stopLabel: string
  readonly stopBusy: boolean
  readonly stopDisabled: boolean
  readonly onStopTurn: () => void
  readonly displayedText: string
  readonly hasAttachments: boolean
  readonly desktopQuestionSignal: string
  readonly layoutDepsKey: string
}) {
  const [floatingAnchor, setFloatingAnchor] = useState<{ readonly pointer: FloatingPoint | null; readonly focusedWindow: FloatingRect | null } | null>(null)
  const layoutTickRef = useRef(0)
  const previousFocusRef = useRef<HTMLElement | null>(null)
  const floatingPlacementRef = useRef<FloatingPromptPlacement | null>(null)
  const floatingInsetsRef = useRef<FloatingViewportInsets>({ top: 44, left: 76, right: FLOATING_PROMPT_EDGE_MARGIN, bottom: 32 })
  const lockedCardSideRef = useRef<FloatingCardAvoidanceSide | null>(null)
  const unliftedBoxHeightRef = useRef(0)
  const lastReportedBudgetRef = useRef<string | null>(null)
  const lastDisplayedLenRef = useRef(displayedText.length)
  if (displayedText.length < lastDisplayedLenRef.current) unliftedBoxHeightRef.current = 0
  lastDisplayedLenRef.current = displayedText.length
  const floatingOpenRef = useRef(floatingOpen)
  floatingOpenRef.current = floatingOpen

  const captureAnchor = useCallback(() => {
    const doc = barRef.current?.ownerDocument ?? document
    const view = doc.defaultView ?? window
    const active = doc.activeElement as HTMLElement | null
    if (active && !promptBoxRef.current?.contains(active)) previousFocusRef.current = active
    const focusedEl = doc.querySelector<HTMLElement>(".window-frame.focused") ?? doc.querySelector<HTMLElement>(".desktop")
    const r = focusedEl?.getBoundingClientRect()
    const focusedWindow = r && r.width > 0 && r.height > 0 ? { left: r.left, top: r.top, width: r.width, height: r.height } : null
    const p = pointerFor(view)
    const pointer = p.inside ? { x: p.x, y: p.y } : null
    return { pointer, focusedWindow }
  }, [barRef, promptBoxRef])

  const open = useCallback(() => {
    if (!floatingOpenRef.current) {
      setFloatingAnchor(captureAnchor())
      floatingOpenRef.current = true
      onFloatingOpenChange(true)
    }
  }, [captureAnchor, onFloatingOpenChange])

  const close = useCallback((restoreFocus = true) => {
    floatingOpenRef.current = false
    onFloatingOpenChange(false)
    setFloatingAnchor(null)
    onClearSendRefusal()
    const prev = previousFocusRef.current
    previousFocusRef.current = null
    const doc = inputRef.current?.ownerDocument ?? promptBoxRef.current?.ownerDocument ?? null
    const active = doc?.activeElement ?? null
    if (active && (active === inputRef.current || promptBoxRef.current?.contains(active))) {
      if (restoreFocus && prev && prev.isConnected && prev !== doc?.body && !promptBoxRef.current?.contains(prev)) prev.focus()
      const nowActive = doc?.activeElement ?? null
      if (nowActive && (nowActive === inputRef.current || promptBoxRef.current?.contains(nowActive)) && "blur" in nowActive && typeof (nowActive as HTMLElement).blur === "function") {
        ;(nowActive as HTMLElement).blur()
      }
    }
  }, [inputRef, promptBoxRef, onFloatingOpenChange, onClearSendRefusal])

  useLayoutEffect(() => {
    apiRef.current = { open, close }
    return () => { apiRef.current = null }
  }, [apiRef, open, close])

  useEffect(() => {
    if (!floatingOpen && forceOpen) open()
  }, [floatingOpen, forceOpen, open])

  useEffect(() => {
    const barEl = barRef.current
    const view = barEl?.ownerDocument.defaultView ?? window
    const p = pointerFor(view)
    const onMove = (event: PointerEvent) => { p.x = event.clientX; p.y = event.clientY; p.inside = true }
    const onLeave = () => { p.inside = false }
    const onUnfold = () => { flushSync(() => open()); inputRef.current?.focus() }
    view.addEventListener("pointermove", onMove, { passive: true })
    view.document.documentElement.addEventListener("pointerleave", onLeave)
    view.addEventListener("blur", onLeave)
    barEl?.addEventListener(unfoldPromptEvent, onUnfold)
    return () => {
      view.removeEventListener("pointermove", onMove)
      view.document.documentElement.removeEventListener("pointerleave", onLeave)
      view.removeEventListener("blur", onLeave)
      barEl?.removeEventListener(unfoldPromptEvent, onUnfold)
    }
  }, [barRef, inputRef, open])

  useEffect(() => {
    if (!floatingOpen) return
    const barEl = barRef.current
    const doc = barEl?.ownerDocument ?? document
    const view = doc.defaultView ?? window
    const onOutsidePointerDown = (event: PointerEvent) => {
      if (voiceOrDictationActiveRef.current) return
      if (isPromptOwnedOverlay(event.target, barEl, promptBoxRef.current)) return
      close(false)
    }
    const onFocusIn = (event: FocusEvent) => {
      if (voiceOrDictationActiveRef.current) return
      if (isPromptOwnedOverlay(event.target, barEl, promptBoxRef.current)) return
      const el = event.target as HTMLElement | null
      if (el && (el.matches("input, textarea, select, iframe") || el.isContentEditable || el.closest('[aria-modal="true"], [role="dialog"], [role="alertdialog"], dialog[open], [data-room-browser], [data-room-browser-pages], .kernel-browser-window, [data-room-bound-page], .xterm, [data-room-terminal], [data-room-terminal-screen], .terminal-screen, [data-notes-overlay], .notes-overlay, [role=textbox], [role=searchbox], [role=combobox], [role=spinbutton]'))) {
        close(false)
      }
    }
    const onWindowBlur = () => {
      if (voiceOrDictationActiveRef.current) return
      const active = doc.activeElement as HTMLElement | null
      if (!active || active.tagName !== "IFRAME") return
      if (isPromptOwnedOverlay(active, barEl, promptBoxRef.current)) return
      close(false)
    }
    doc.addEventListener("pointerdown", onOutsidePointerDown, true)
    doc.addEventListener("focusin", onFocusIn, true)
    view.addEventListener("blur", onWindowBlur)
    return () => {
      doc.removeEventListener("pointerdown", onOutsidePointerDown, true)
      doc.removeEventListener("focusin", onFocusIn, true)
      view.removeEventListener("blur", onWindowBlur)
    }
  }, [barRef, promptBoxRef, voiceOrDictationActiveRef, floatingOpen, close])

  useEffect(() => {
    const shell = barRef.current?.closest<HTMLElement>(".shell")
    if (!shell) return
    if (showHiddenStop) shell.dataset.hiddenHasStop = "true"
    else delete shell.dataset.hiddenHasStop
    return () => { delete shell.dataset.hiddenHasStop }
  }, [showHiddenStop, barRef])

  useLayoutEffect(() => {
    const barEl = barRef.current
    const clear = () => {
      floatingPlacementRef.current = null
      lockedCardSideRef.current = null
      unliftedBoxHeightRef.current = 0
      lastReportedBudgetRef.current = null
      for (const prop of ["--fp-left", "--fp-top", "--fp-bottom", "--fp-max-width", "--fp-max-height", "--fp-top-inset", "--fp-box-top", "--fp-box-bottom", "--fp-width"]) {
        barEl?.style.removeProperty(prop)
      }
      barEl?.removeAttribute("data-desktop-floating-valign")
      barEl?.removeAttribute("data-desktop-floating-attachment-side")
    }
    if (!barEl || !desktopFloating) {
      clear()
      onBudgetKeyChange(null)
      return
    }
    const applyOrigin = () => {
      const view = barEl.ownerDocument.defaultView ?? window
      const shell = barEl.closest<HTMLElement>(".shell")
      const systemBar = shell?.querySelector<HTMLElement>(":scope > .system-bar")
      const dockEl = shell?.querySelector<HTMLElement>(":scope > .dock")
      const dockHidden = shell?.classList.contains("dock-hidden") ?? false
      const topInset = Math.round((systemBar?.getBoundingClientRect().bottom ?? 36) + 8)
      const leftInset = Math.round((!dockHidden ? (dockEl?.getBoundingClientRect().right ?? 64) : 0) + 12)
      const insets = { top: topInset, left: leftInset, right: FLOATING_PROMPT_EDGE_MARGIN, bottom: 32 }
      floatingInsetsRef.current = insets
      lockedCardSideRef.current = null
      const placed = resolveFloatingPromptPlacement({
        pointer: floatingAnchor?.pointer ?? null,
        focusedWindow: floatingAnchor?.focusedWindow ?? null,
        viewport: { width: view.innerWidth, height: view.innerHeight },
        insets,
      })
      floatingPlacementRef.current = placed
      barEl.style.setProperty("--fp-left", `${placed.left}px`)
      barEl.style.setProperty("--fp-max-width", `${placed.maxWidth}px`)
      barEl.style.setProperty("--fp-max-height", `${placed.maxHeight}px`)
      barEl.style.setProperty("--fp-top-inset", `${placed.topInset}px`)
      barEl.setAttribute("data-desktop-floating-valign", placed.verticalAnchor)
      if (placed.verticalAnchor === "top" && placed.top !== null) {
        barEl.style.setProperty("--fp-top", `${placed.top}px`)
        barEl.style.setProperty("--fp-bottom", "auto")
      } else {
        barEl.style.setProperty("--fp-top", "auto")
        barEl.style.setProperty("--fp-bottom", `${placed.bottom ?? insets.bottom}px`)
      }
      layoutTickRef.current += 1
      const baseKey = `base:${layoutTickRef.current}:${placed.maxHeight}:${placed.top ?? placed.bottom ?? 0}`
      lastReportedBudgetRef.current = baseKey
      onBudgetKeyChange(baseKey)
    }
    applyOrigin()
    const view = barEl.ownerDocument.defaultView ?? window
    view.addEventListener("resize", applyOrigin)
    return () => {
      view.removeEventListener("resize", applyOrigin)
      clear()
    }
  }, [desktopFloating, floatingAnchor, barRef, onBudgetKeyChange])

  // Re-evaluate card-avoidance side only when cards appear/disappear (never on typed letters).
  useLayoutEffect(() => {
    lockedCardSideRef.current = null
  }, [desktopQuestionSignal])

  useLayoutEffect(() => {
    const barEl = barRef.current
    const boxEl = promptBoxRef.current
    if (!barEl || !boxEl || !desktopFloating) return
    const syncSizeAndAttachments = () => {
      const view = barEl.ownerDocument.defaultView ?? window
      const placed = floatingPlacementRef.current
      const insets = floatingInsetsRef.current
      const baseAvailableWidth = placed?.maxWidth ?? Math.max(240, view.innerWidth - 90)
      const textWidth = measureSingleLineTextWidth(displayedText, inputRef.current)
      let width = computeFloatingPromptWidth({ textWidth, availableWidth: baseAvailableWidth, horizontalChrome: hasAttachments ? 88 : 44 })
      barEl.style.setProperty("--fp-width", `${width}px`)
      const rect = boxEl.getBoundingClientRect()
      const topInset = placed?.topInset ?? insets.top
      const boxHeight = Math.round(rect.height)
      // Measure any visible direct-child notice (dictation/voice error banner, returned-draft note) so it counts as part of the floating box.
      let noticeReserve = 0
      const noticeEls: HTMLElement[] = []
      for (const child of Array.from(barEl.children)) {
        if (!(child instanceof view.HTMLElement) || child === boxEl) continue
        if (!child.matches(PROMPT_FLOATING_NOTICE_SELECTOR)) continue
        const nr = child.getBoundingClientRect()
        if (nr.height > 0) {
          noticeReserve += Math.ceil(nr.height) + 6
          noticeEls.push(child)
        }
      }
      const baseTopEstimate = placed
        ? (placed.verticalAnchor === "top" && placed.top !== null ? placed.top : view.innerHeight - (placed.bottom ?? insets.bottom) - Math.max(boxHeight, FLOATING_PROMPT_MIN_HEIGHT))
        : topInset
      const baseBottomEstimate = baseTopEstimate + Math.max(boxHeight, FLOATING_PROMPT_MIN_HEIGHT)
      const baseSpaceAbove = baseTopEstimate - topInset
      const baseSpaceBelow = view.innerHeight - insets.bottom - baseBottomEstimate
      const baseAttachmentSide: "above" | "below" = baseSpaceAbove < Math.max(140, noticeReserve + 8) && baseSpaceBelow > baseSpaceAbove ? "below" : "above"
      let forcedAttachmentSide: "above" | "below" | null = null
      // Keep overlapping Room question cards uncovered: above -> below -> beside (left/right) -> most room fallback, side locked while typing.
      if (placed && boxHeight > 0) {
        const checkHeight = Math.max(boxHeight, unliftedBoxHeightRef.current)
        const cards: FloatingRect[] = []
        for (const card of barEl.ownerDocument.querySelectorAll<HTMLElement>("[data-interaction-id]")) {
          const cr = card.getBoundingClientRect()
          if (cr.width > 0 && cr.height > 0) cards.push({ left: cr.left, top: cr.top, width: cr.width, height: cr.height })
        }
        const avoided = resolveFloatingPromptCardAvoidance({
          placed,
          boxWidth: width,
          boxHeight: checkHeight,
          cards,
          viewport: { width: view.innerWidth, height: view.innerHeight },
          insets,
          lockedSide: lockedCardSideRef.current,
          noticeReserve,
          baseAttachmentSide,
        })
        if (avoided) {
          lockedCardSideRef.current = avoided.side
          forcedAttachmentSide = avoided.attachmentSide
          unliftedBoxHeightRef.current = checkHeight
          width = computeFloatingPromptWidth({ textWidth, availableWidth: avoided.maxWidth, horizontalChrome: hasAttachments ? 88 : 44 })
          barEl.style.setProperty("--fp-left", `${avoided.left}px`)
          barEl.style.setProperty("--fp-max-width", `${avoided.maxWidth}px`)
          barEl.style.setProperty("--fp-width", `${width}px`)
          barEl.style.setProperty("--fp-max-height", `${avoided.maxHeight}px`)
          barEl.setAttribute("data-desktop-floating-valign", avoided.verticalAnchor)
          if (avoided.verticalAnchor === "top" && avoided.top !== null) {
            barEl.style.setProperty("--fp-top", `${avoided.top}px`)
            barEl.style.setProperty("--fp-bottom", "auto")
          } else {
            barEl.style.setProperty("--fp-top", "auto")
            barEl.style.setProperty("--fp-bottom", `${avoided.bottom ?? insets.bottom}px`)
          }
          const nextKey = `avoid:${avoided.side}:${avoided.attachmentSide}:${avoided.maxHeight}:${avoided.top ?? avoided.bottom ?? 0}:${avoided.left}`
          if (lastReportedBudgetRef.current !== nextKey) {
            lastReportedBudgetRef.current = nextKey
            onBudgetKeyChange(nextKey)
          }
        } else {
          lockedCardSideRef.current = null
          unliftedBoxHeightRef.current = boxHeight
          const reserveFromMax = noticeReserve > 0
            && ((baseAttachmentSide === "above" && placed.verticalAnchor === "bottom") || (baseAttachmentSide === "below" && placed.verticalAnchor === "top"))
            ? noticeReserve
            : 0
          const effectiveMaxHeight = Math.max(FLOATING_PROMPT_MIN_HEIGHT, placed.maxHeight - reserveFromMax)
          barEl.style.setProperty("--fp-left", `${placed.left}px`)
          barEl.style.setProperty("--fp-max-width", `${placed.maxWidth}px`)
          barEl.style.setProperty("--fp-max-height", `${effectiveMaxHeight}px`)
          barEl.setAttribute("data-desktop-floating-valign", placed.verticalAnchor)
          if (placed.verticalAnchor === "top" && placed.top !== null) {
            barEl.style.setProperty("--fp-top", `${placed.top}px`)
            barEl.style.setProperty("--fp-bottom", "auto")
          } else {
            barEl.style.setProperty("--fp-top", "auto")
            barEl.style.setProperty("--fp-bottom", `${placed.bottom ?? insets.bottom}px`)
          }
          const nextKey = `base:${layoutTickRef.current}:${effectiveMaxHeight}:${placed.top ?? placed.bottom ?? 0}`
          if (lastReportedBudgetRef.current !== nextKey) {
            lastReportedBudgetRef.current = nextKey
            onBudgetKeyChange(nextKey)
          }
        }
      }
      const afterRect = boxEl.getBoundingClientRect()
      const boxTop = afterRect.height > 0 ? Math.round(afterRect.top) : (placed?.top ?? topInset)
      const boxBottom = afterRect.height > 0 ? Math.round(afterRect.bottom) : boxTop + 84
      barEl.style.setProperty("--fp-box-top", `${boxTop}px`)
      barEl.style.setProperty("--fp-box-bottom", `${boxBottom}px`)
      const spaceAbove = boxTop - topInset
      const spaceBelow = view.innerHeight - insets.bottom - boxBottom
      const attachmentSide = forcedAttachmentSide ?? (spaceAbove < Math.max(140, noticeReserve + 8) && spaceBelow > spaceAbove ? "below" : "above")
      barEl.setAttribute("data-desktop-floating-attachment-side", attachmentSide)
      return noticeEls
    }
    const onCardOrWindowChange = () => {
      lockedCardSideRef.current = null
      syncSizeAndAttachments()
    }
    const initialNotices = syncSizeAndAttachments()
    const doc = barEl.ownerDocument
    const view = doc.defaultView ?? window
    const raf = desktopQuestionSignal && typeof view.requestAnimationFrame === "function" ? view.requestAnimationFrame(() => { syncSizeAndAttachments() }) : 0
    const observer = typeof view.ResizeObserver === "function" ? new view.ResizeObserver(() => { syncSizeAndAttachments() }) : null
    observer?.observe(boxEl)
    for (const notice of initialNotices) observer?.observe(notice)
    const onAttachmentLayout = () => {
      const nextNotices = syncSizeAndAttachments()
      for (const notice of nextNotices) observer?.observe(notice)
    }
    doc.addEventListener("chariox:interaction-cards-layout", onCardOrWindowChange)
    doc.addEventListener("chariox:prompt-attachment-layout", onAttachmentLayout)
    view.addEventListener("resize", onCardOrWindowChange)
    return () => {
      if (raf && typeof view.cancelAnimationFrame === "function") view.cancelAnimationFrame(raf)
      observer?.disconnect()
      doc.removeEventListener("chariox:interaction-cards-layout", onCardOrWindowChange)
      doc.removeEventListener("chariox:prompt-attachment-layout", onAttachmentLayout)
      view.removeEventListener("resize", onCardOrWindowChange)
    }
  }, [desktopFloating, floatingAnchor, displayedText, hasAttachments, desktopQuestionSignal, layoutDepsKey, barRef, promptBoxRef, inputRef, onBudgetKeyChange])

  return (
    <div className="prompt-hidden-corner">
      {showHiddenStop ? (
        <ToolbarButton className="send-button prompt-hidden-stop" data-action="stop-turn" data-tooltip={stopLabel} label={stopLabel} aria-busy={stopBusy || undefined} disabled={stopDisabled} onClick={onStopTurn}>
          <Icon name="stop" />
        </ToolbarButton>
      ) : null}
      <ActionControl action="prompt.hide"><ToolbarButton className="prompt-restore-toggle" data-action="show-prompt-bar" data-tooltip="Show prompt area" label="Show prompt area" onClick={() => { close(); onRestorePrompt() }}>
        <Icon name="chevrons-up" />
      </ToolbarButton></ActionControl>
    </div>
  )
})
