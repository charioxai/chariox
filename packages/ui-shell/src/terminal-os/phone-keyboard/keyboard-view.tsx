// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Lazy-loaded in-app keyboard host for Chariox fields on phone kiosk.
// Renders as a fixed GPU-composited bottom overlay, updates --phone-keyboard-inset directly on .shell
// (zero Wayland/phoc compositor resize), and commits key -> glyph synchronously in the same frame.

import { memo, startTransition, useCallback, useEffect, useLayoutEffect, useRef, useState, type PointerEvent as ReactPointerEvent } from "react"
import { createPortal } from "react-dom"
import { ensureHeadStyle, warmHeadStyle } from "../head-style.js"
import { Icon } from "../icon.js"
import {
  getBrowserKeyboardTarget,
  getCurrentMirrorKeyboardTarget,
  requestPhoneFieldDictation,
  setPhoneKeyboardActive,
  setPhoneKeyboardVisible,
  subscribeBrowserHardwareKey,
  subscribeBrowserKeyboardFocus,
  subscribeBrowserKeyboardTap,
  type BrowserDictationKey,
  type BrowserKeyboardContext,
  type BrowserKeyboardTarget,
} from "../../kernel-browser/phone-keyboard-sink.js"
import {
  applyAutocorrectUndo,
  extractWordBeforeCaret,
  resolveAutocorrect,
  suggestWords,
  type AutocorrectUndoState,
  type TapEvidence,
} from "./autocorrect.js"
import {
  closestModalDialog,
  deleteBeforeCaret,
  dictationKeyForField,
  enterLabelForField,
  getCaretRange,
  insertTextAtCaret,
  isEligibleCharioxField,
  moveCaretBy,
  preferredModeForField,
  restoreSystemKeyboard,
  setFieldValueSync,
  shouldDisableSmartText,
  suppressSystemKeyboard,
  triggerEnterKey,
  type EditableField,
} from "./field-bridge.js"
import { resolveKeyHit, type HitResolution, type KeyboardGridRect } from "./hit-resolver.js"
import { phoneKeyboardStyles } from "./keyboard-styles.js"
import { afterLeaving } from "../phone-leave.js"
import { getLayoutRows, type KeyboardLang, type KeyboardMode, type KeySpec, type ShiftState } from "./layouts.js"
import { isPhoneSwipeTelemetryEnabled, PHONE_SWIPE_NO_END_MS, reportPhoneSwipe } from "../phone-swipe-telemetry.js"

warmHeadStyle("phone-inapp-keyboard", phoneKeyboardStyles)

const LANG_STORAGE_KEY = "chariox.phone.keyboard.lang"
const KIOSK_SESSION_KEY = "chariox.kiosk"
const START_TALK_EVENT = "chariox:start-talk"
/** Dispatched on document when a deliberate upward swipe from the bottom of the keyboard requests Home (row 2249). */
export const PHONE_HOME_EVENT = "chariox:phone-home"
const SWIPE_UP_CANCEL_PX = 24
const HOME_SWIPE_COMMIT_PX = 48
const HOME_SWIPE_RATIO = 1.5
const BOTTOM_HOME_EDGE_PX = 56
// Invisible U+2060 WORD JOINER marker observed by OnePlus 6 kiosk-osk-gate via Wayland toplevel title
// so squeekboard stops only on Chariox pages where the in-app keyboard owns input (never on external sign-in hosts).
export const INAPP_KEYBOARD_TITLE_SENTINEL = "\u2060"
const LONG_PRESS_MS = 360
const BACKSPACE_REPEAT_DELAY_MS = 360
const BACKSPACE_REPEAT_INTERVAL_MS = 65
const DOUBLE_TAP_SHIFT_MS = 340
const SPACE_DRAG_STEP_PX = 14
const keyIconLabels = { shift: "Shift", "caps-lock": "Caps Lock", backspace: "Backspace" }

const WORD_BOUNDARY_RE = /^[\s.,?!:;]$/
// Characters extractWordBeforeCaret treats as part of a word.
const WORD_CHAR_RE = /^[A-Za-zÀ-ÖØ-öø-ÿñÑ0-9_'\-/]$/

interface AccentPopupState {
  readonly baseKey: KeySpec
  readonly options: readonly string[]
  readonly selectedIndex: number
  readonly anchorX: number
  readonly anchorY: number
}

function readInitialLang(view: Window | null): KeyboardLang {
  try {
    const saved = view?.localStorage.getItem(LANG_STORAGE_KEY)
    if (saved === "es" || saved === "en") return saved
  } catch { /* storage unavailable */ }
  const nav = view?.navigator.language?.toLowerCase() ?? ""
  return nav.startsWith("es") ? "es" : "en"
}

function shouldAutoCapitalizeContext(ctx: BrowserKeyboardContext): boolean {
  if (ctx.smartTextDisabled || ctx.autocapitalizeOff) return false
  const before = ctx.value.slice(0, ctx.caret)
  if (!before.trim()) return true
  return /[.!?]\s+$/.test(before)
}

type ActiveTarget =
  | { readonly kind: "field"; readonly field: EditableField }
  | { readonly kind: "browser"; readonly target: BrowserKeyboardTarget }

function isTargetConnected(target: ActiveTarget | null): boolean {
  if (!target) return false
  if (target.kind === "field") return target.field.isConnected
  return target.target.isConnected ? target.target.isConnected() : target.target.element.isConnected
}

function browserDictationKey(target: BrowserKeyboardTarget, ctx?: BrowserKeyboardContext | null): BrowserDictationKey {
  if (ctx?.dictationKey) return ctx.dictationKey
  if (target.dictationKey) return target.dictationKey
  if (target.element.closest("[data-room-terminal-screen], .terminal-screen, .xterm")) return "at"
  return "dictate"
}

function readTargetContext(target: ActiveTarget | null): BrowserKeyboardContext | null {
  if (!target) return null
  if (target.kind === "field") {
    const field = target.field
    const { start, end } = getCaretRange(field)
    const smartTextDisabled = shouldDisableSmartText(field)
    const autoCap = (field.getAttribute("autocapitalize") ?? "").toLowerCase()
    return {
      value: field.value,
      caret: start,
      selectionEnd: end,
      smartTextDisabled,
      mode: preferredModeForField(field),
      enterLabel: enterLabelForField(field),
      autocapitalizeOff: smartTextDisabled || autoCap === "off" || autoCap === "none",
      dictationKey: dictationKeyForField(field),
    }
  }
  const ctx = target.target.readContext?.()
  if (ctx) {
    return { ...ctx, dictationKey: browserDictationKey(target.target, ctx) }
  }
  return {
    value: "",
    caret: 0,
    selectionEnd: 0,
    smartTextDisabled: true,
    mode: "alpha",
    enterLabel: "↵",
    autocapitalizeOff: true,
    dictationKey: browserDictationKey(target.target),
  }
}

function sendBrowserReplace(target: BrowserKeyboardTarget, deleteCount: number, text: string): void {
  for (let i = 0; i < deleteCount; i++) target.sendKey("Backspace")
  for (const ch of text) target.sendText(ch)
}

/** True when the in-app keyboard should be active for Chariox fields on this window. */
export function isInAppKeyboardEnabled(view: Window | null): boolean {
  if (!view) return false
  try {
    const params = new URL(view.location.href).searchParams
    const param = params.get("inapp_kbd")
    if (param === "0") return false
    if (param === "1") return true
    if (params.get("kiosk") === "1") return true
  } catch { /* ignore */ }
  try {
    return view.sessionStorage.getItem(KIOSK_SESSION_KEY) === "1"
  } catch {
    return false
  }
}

const KeyboardKeyRows = memo(function KeyboardKeyRows({
  mode,
  lang,
  shift,
  enterLabel,
  dictateKeyKind,
}: {
  readonly mode: KeyboardMode
  readonly lang: KeyboardLang
  readonly shift: ShiftState
  readonly enterLabel: string
  readonly dictateKeyKind: BrowserDictationKey
}) {
  const rows = getLayoutRows(mode, lang)
  const upperAlpha = mode === "alpha" && shift !== "off"
  return (
    <>
      {rows.map((row, rowIdx) => (
        <div key={rowIdx} className="phone-inapp-kbd-row" data-kbd-row={rowIdx}>
          {row.map(key => {
            const leftPct = (key.col / key.rowUnits) * 100
            const widthPct = (key.span / key.rowUnits) * 100
            const isFn = key.action !== "char" && key.action !== "space" && key.action !== "enter"
            const isEnter = key.action === "enter"
            const isActive = key.action === "shift" && shift !== "off"
            // The Shift and Backspace glyphs can each load a fallback font on the first tap.
            const icon = key.action === "shift" ? (shift === "caps" ? "caps-lock" : "shift")
              : key.action === "backspace" ? "backspace" : null
            const showAt = key.action === "dictate" && dictateKeyKind === "at"
            const showMic = key.action === "dictate" && !showAt
            const label = isEnter ? enterLabel : upperAlpha && key.letter ? key.label.toUpperCase() : key.label
            // Keep multi-character enter labels (e.g. "Done") inside the narrow 1.1-col alpha Enter key without clipping.
            const enterCompactIcon = isEnter && label.length > 1 && key.span < 1.3 ? (label === "Done" ? "check" : null) : null
            const enterDisplayLabel = isEnter && label.length > 1 && key.span < 1.3 ? "↵" : label
            return (
              <div
                key={key.id}
                className="phone-inapp-kbd-key"
                role={icon || enterCompactIcon || showMic ? "img" : undefined}
                aria-label={icon ? keyIconLabels[icon] : showMic ? "Dictate" : isEnter && label.length > 1 ? label : undefined}
                data-key-id={key.id}
                data-key-action={key.action}
                data-key-value={showAt ? "@" : key.value}
                data-dictate-key={key.action === "dictate" ? dictateKeyKind : undefined}
                data-kind={isEnter ? "enter" : isFn ? "fn" : "char"}
                data-active={isActive ? "true" : undefined}
                style={{
                  left: `calc(${leftPct}% + 2px)`,
                  width: `calc(${widthPct}% - 4px)`,
                }}
              >
                {icon ? <Icon name={icon} /> : enterCompactIcon ? <Icon name={enterCompactIcon} /> : key.action === "dictate" ? (
                  showAt ? "@" : <Icon name="mic" />
                ) : key.action === "space" || key.action === "lang" || key.action === "mode-symbols" || key.action === "mode-symbols2" || key.action === "mode-alpha" || (isEnter && enterDisplayLabel.length > 1) ? (
                  <small>{enterDisplayLabel}</small>
                ) : (
                  enterDisplayLabel
                )}
              </div>
            )
          })}
        </div>
      ))}
    </>
  )
})

export interface PhoneKeyboardHostProps {
  /** Force enable/disable (primarily for tests); defaults to kioskPhone / ?inapp_kbd=1 detection. */
  readonly enabled?: boolean
  /** Optional initial language override (tests). */
  readonly initialLang?: KeyboardLang
  /** Standalone mount (e.g. /auth/login sign-in page outside .shell). */
  readonly standalone?: boolean
}

const PhoneKeyboardHost = memo(function PhoneKeyboardHost({ enabled, initialLang, standalone = false }: PhoneKeyboardHostProps = {}) {
  const rootRef = useRef<HTMLDivElement>(null)
  const gridRef = useRef<HTMLDivElement>(null)
  const cachedGridRectRef = useRef<KeyboardGridRect | null>(null)
  const keyElsRef = useRef<Map<string, HTMLElement>>(new Map())
  const insetTargetRef = useRef<HTMLElement | null>(null)
  const activeTargetRef = useRef<ActiveTarget | null>(null)
  const suppressedFieldsRef = useRef<Set<EditableField>>(new Set())
  const rejectedWordsRef = useRef<Set<string>>(new Set())
  // Where each character of the word being typed was tapped, so autocorrect keeps exact taps.
  const wordTapsRef = useRef<TapEvidence[]>([])
  // Alternatives of the tap whose key is being executed right now (null: not a grid tap).
  const pendingTapAlternativesRef = useRef<readonly string[] | null>(null)
  const pressedKeyElRef = useRef<HTMLElement | null>(null)
  const activePointerRef = useRef<{
    readonly pointerId: number
    readonly key: KeySpec
    readonly alternatives: readonly string[]
    readonly startX: number
    readonly startY: number
    spaceDragOriginX: number | null
    didSpaceDrag: boolean
    didRepeatBackspace: boolean
    didSwipeUp: boolean
    startedAtBottom: boolean
    committedOnDown: boolean
    accentShown: boolean
    longPressTimer: number | null
    repeatTimer: number | null
    repeatCount: number
  } | null>(null)
  const rootSwipeRef = useRef<{ readonly pointerId: number; readonly startX: number; readonly startY: number } | null>(null)
  const kbdSwipeTelemetryRef = useRef<{
    readonly pointerId: number
    readonly source: "root" | "grid"
    readonly startX: number
    readonly startY: number
    readonly startMs: number
    readonly startedAtBottom: boolean
    noEndTimer: number | null
  } | null>(null)
  const settledPointerIdsRef = useRef<Set<number>>(new Set())
  const dismissedOnDownRef = useRef<boolean>(false)
  const pastedOnDownRef = useRef<boolean>(false)
  const lastShiftTapRef = useRef<number>(0)
  const hardwareHiddenRef = useRef<boolean>(false)
  const visibleRef = useRef<boolean>(false)
  const accentPopupRef = useRef<AccentPopupState | null>(null)
  const langRef = useRef<KeyboardLang>(initialLang ?? readInitialLang(typeof window !== "undefined" ? window : null))

  const [activeTarget, setActiveTarget] = useState<ActiveTarget | null>(null)
  const [visible, setVisible] = useState(false)
  const [lang, setLang] = useState<KeyboardLang>(() => langRef.current)
  const [mode, setMode] = useState<KeyboardMode>("alpha")
  const [shift, setShift] = useState<ShiftState>("once")
  const [suggestions, setSuggestions] = useState<readonly string[]>([])
  const [undoState, setUndoState] = useState<AutocorrectUndoState | null>(null)
  const [accentPopup, setAccentPopup] = useState<AccentPopupState | null>(null)
  const [enterLabel, setEnterLabel] = useState("↵")
  const [modalHost, setModalHost] = useState<HTMLDialogElement | null>(null)

  visibleRef.current = visible
  accentPopupRef.current = accentPopup
  langRef.current = lang

  const applyShellInset = useCallback((container: HTMLElement | null, scope: "prompt" | "window" | "browser" | "terminal" | null) => {
    const prev = insetTargetRef.current
    if (prev && prev !== container) {
      delete prev.dataset.inappKeyboard
      delete prev.dataset.inappKeyboardScope
      insetTargetRef.current = null
    }
    if (!container) return
    if (scope) {
      container.dataset.inappKeyboard = "true"
      if (scope !== "prompt") container.dataset.inappKeyboardScope = scope
      else delete container.dataset.inappKeyboardScope
      insetTargetRef.current = container
    } else {
      delete container.dataset.inappKeyboard
      delete container.dataset.inappKeyboardScope
      if (insetTargetRef.current === container) insetTargetRef.current = null
    }
  }, [])

  const insetContainer = useCallback((): HTMLElement | null => {
    const root = rootRef.current
    if (!root) return null
    return root.closest<HTMLElement>(".shell")
      ?? root.ownerDocument.querySelector<HTMLElement>(".shell")
      ?? (standalone ? root.ownerDocument.body : null)
  }, [standalone])

  const refreshSuggestions = useCallback((target: ActiveTarget | null, activeLang: KeyboardLang) => {
    const ctx = readTargetContext(target)
    if (!ctx || ctx.smartTextDisabled || ctx.caret !== ctx.selectionEnd) {
      startTransition(() => setSuggestions(prev => (prev.length === 0 ? prev : [])))
      return
    }
    const { word } = extractWordBeforeCaret(ctx.value, ctx.caret)
    startTransition(() => setSuggestions(suggestWords(word, activeLang, 3)))
  }, [])

  const openForTarget = useCallback((target: ActiveTarget) => {
    if (target.kind === "field") {
      suppressSystemKeyboard(target.field)
      suppressedFieldsRef.current.add(target.field)
    }
    activeTargetRef.current = target
    hardwareHiddenRef.current = false
    setActiveTarget(target)
    setModalHost(closestModalDialog(target.kind === "field" ? target.field : target.target.element))
    const ctx = readTargetContext(target)
    setMode(ctx?.mode ?? "alpha")
    setShift(ctx && shouldAutoCapitalizeContext(ctx) ? "once" : "off")
    setEnterLabel(ctx?.enterLabel ?? "↵")
    setUndoState(null)
    wordTapsRef.current = []
    setAccentPopup(null)
    setVisible(true)
    refreshSuggestions(target, langRef.current)
    if (target.kind === "field" && !target.field.closest(".prompt-bar")) {
      const view = target.field.ownerDocument.defaultView
      view?.requestAnimationFrame?.(() => {
        if (target.field.isConnected) {
          try { target.field.scrollIntoView?.({ block: "nearest", behavior: "instant" as ScrollBehavior }) } catch { /* jsdom */ }
        }
      })
    }
  }, [refreshSuggestions])

  const closeKeyboard = useCallback((blurTarget = false) => {
    const target = activeTargetRef.current
    rootSwipeRef.current = null
    setVisible(false)
    setAccentPopup(null)
    setUndoState(null)
    wordTapsRef.current = []
    setSuggestions([])
    applyShellInset(insetContainer(), null)
    if (blurTarget && target && isTargetConnected(target)) {
      if (target.kind === "field") target.field.blur()
      else target.target.dismiss?.()
    }
  }, [applyShellInset, insetContainer])

  // Promote keyboard into the Top Layer above an open modal <dialog> while portaled inside it so it stays non-inert.
  useLayoutEffect(() => {
    const el = rootRef.current as (HTMLDivElement & { showPopover?: () => void; hidePopover?: () => void }) | null
    if (!el || !modalHost) return
    if (visible && activeTarget) {
      try { el.showPopover?.() } catch { /* already open or unsupported */ }
      modalHost.dataset.phoneKbdOpen = "true"
      // A dialog on its way out keeps the mark: it was put back as a whole, so its keyboard moves by the animation of that mark.
      return () => { if (modalHost.dataset.leaving === undefined) delete modalHost.dataset.phoneKbdOpen }
    }
    // It goes down where it stands, above the dialog; outside of it, it would be another element that never was in view.
    return afterLeaving(el.ownerDocument, () => {
      try { el.hidePopover?.() } catch { /* already closed or unsupported */ }
      delete modalHost.dataset.phoneKbdOpen
      setModalHost(null)
    })
  }, [visible, activeTarget, modalHost])

  useEffect(() => {
    if (!modalHost) return
    const onModalClose = () => {
      activeTargetRef.current = null
      setActiveTarget(null)
      closeKeyboard(false)
    }
    modalHost.addEventListener("close", onModalClose)
    return () => modalHost.removeEventListener("close", onModalClose)
  }, [modalHost, closeKeyboard])

  // Install stylesheet once in document.head.
  useLayoutEffect(() => {
    ensureHeadStyle(rootRef.current?.ownerDocument, "phone-inapp-keyboard", phoneKeyboardStyles)
  }, [])

  // Keep prompt bar (for prompt focus) or .shell (for window/browser/terminal inputs) synchronized without mutating .shell on prompt typing.
  useLayoutEffect(() => {
    const shown = Boolean(visible && activeTarget)
    setPhoneKeyboardVisible(shown)
    if (shown && activeTarget) {
      const promptBar = activeTarget.kind === "field" ? activeTarget.field.closest<HTMLElement>(".prompt-bar") : null
      if (promptBar) {
        applyShellInset(promptBar, "prompt")
        return () => {
          setPhoneKeyboardVisible(false)
          applyShellInset(promptBar, null)
        }
      }
      const container = insetContainer()
      if (!container) return () => setPhoneKeyboardVisible(false)
      const scope = activeTarget.kind === "browser"
        ? activeTarget.target.element.closest("[data-room-terminal-screen]") ? "terminal" : "browser"
        : "window"
      applyShellInset(container, scope)
      return () => {
        setPhoneKeyboardVisible(false)
        applyShellInset(container, null)
      }
    }
    applyShellInset(insetTargetRef.current, null)
    return () => setPhoneKeyboardVisible(false)
  }, [visible, activeTarget, applyShellInset, insetContainer])

  // Cache key elements per layout mode/lang so pointerdown avoids querySelector on every tap.
  useLayoutEffect(() => {
    const map = new Map<string, HTMLElement>()
    const grid = gridRef.current
    if (grid) {
      for (const el of grid.querySelectorAll<HTMLElement>("[data-key-id]")) {
        const id = el.dataset.keyId
        if (id) map.set(id, el)
      }
    }
    keyElsRef.current = map
  }, [mode, lang, modalHost])

  // Invalidate cached grid geometry on viewport/grid resize or keyboard open.
  useLayoutEffect(() => {
    cachedGridRectRef.current = null
    const grid = gridRef.current
    const view = grid?.ownerDocument.defaultView
    if (!grid || !view || !visible) return
    const invalidate = () => { cachedGridRectRef.current = null }
    const ro = typeof view.ResizeObserver === "function" ? new view.ResizeObserver(invalidate) : null
    ro?.observe(grid)
    view.addEventListener("resize", invalidate)
    view.visualViewport?.addEventListener("resize", invalidate)
    return () => {
      ro?.disconnect()
      view.removeEventListener("resize", invalidate)
      view.visualViewport?.removeEventListener("resize", invalidate)
    }
  }, [visible, modalHost])

  // If the focused target is removed from the DOM without firing focusout, close cleanly.
  useEffect(() => {
    if (!visible || !activeTarget) return
    const targetEl = activeTarget.kind === "field" ? activeTarget.field : activeTarget.target.element
    const doc = targetEl.ownerDocument
    const Observer = doc.defaultView?.MutationObserver
    if (!Observer || !doc.body) return
    // Observe direct childList along the focused target's ancestor chain instead of subtree: true on .window-frame/doc.body
    // so streaming Room/terminal updates inside the window never wake the disconnect observer.
    const observer = new Observer(() => {
      if (!isTargetConnected(activeTarget)) {
        activeTargetRef.current = null
        setActiveTarget(null)
        closeKeyboard(false)
      }
    })
    for (let parent = targetEl.parentElement; parent; parent = parent.parentElement) {
      observer.observe(parent, { childList: true })
    }
    return () => observer.disconnect()
  }, [visible, activeTarget, closeKeyboard])

  // Global Chariox + Kernel Browser focus & pointerdown capture:
  // - Applies inputmode="none" on pointerdown BEFORE Chromium focuses the element so squeekboard
  //   never fires zwp_text_input_v3.show_input_panel.
  // - Bridges Kernel Browser canvas sinks (Step A) and Mirror2 DOM iframe inputs (Step A + safe Step B).
  // - Hides automatically when a physical hardware keyboard types.
  useEffect(() => {
    const root = rootRef.current
    const doc = root?.ownerDocument
    const view = doc?.defaultView ?? null
    const active = enabled ?? isInAppKeyboardEnabled(view)
    if (!root || !doc || !view || !active) return

    setPhoneKeyboardActive(true)

    const ensureTitleSentinel = () => {
      if (!doc.title.includes(INAPP_KEYBOARD_TITLE_SENTINEL)) {
        doc.title = `${doc.title}${INAPP_KEYBOARD_TITLE_SENTINEL}`
      }
    }
    ensureTitleSentinel()
    const TitleObserver = view.MutationObserver
    let titleObserver: MutationObserver | null = null
    if (TitleObserver && doc.head) {
      let observedTitle = doc.querySelector("title")
      const observeTitle = () => {
        if (!titleObserver || !doc.head) return
        titleObserver.disconnect()
        titleObserver.observe(doc.head, { childList: true })
        observedTitle = doc.querySelector("title")
        if (observedTitle) titleObserver.observe(observedTitle, { childList: true, characterData: true, subtree: true })
      }
      titleObserver = new TitleObserver(() => {
        const currentTitle = doc.querySelector("title")
        if (currentTitle !== observedTitle) observeTitle()
        ensureTitleSentinel()
      })
      observeTitle()
    }

    const ownsMirrorFrame = (node: Node | null): boolean => {
      const mirrorTarget = getCurrentMirrorKeyboardTarget()
      if (!mirrorTarget || !node) return false
      let frame: Element | null | undefined = mirrorTarget.element.ownerDocument.defaultView?.frameElement
      for (let depth = 0; frame && depth < 512; depth++) {
        if (frame === node) return true
        frame = frame.ownerDocument.defaultView?.frameElement
      }
      return false
    }

    const onPointerDownCapture = (event: PointerEvent) => {
      if (rootRef.current?.contains(event.target as Node | null)) return
      const browserTarget = getBrowserKeyboardTarget(event.target)
      if (browserTarget) {
        hardwareHiddenRef.current = false
        if (!visibleRef.current && (doc.activeElement === browserTarget.element || doc.activeElement === event.target)) {
          openForTarget({ kind: "browser", target: browserTarget })
        }
        return
      }
      if (isEligibleCharioxField(event.target)) {
        hardwareHiddenRef.current = false
        suppressSystemKeyboard(event.target)
        suppressedFieldsRef.current.add(event.target)
        if (!visibleRef.current && doc.activeElement === event.target) {
          openForTarget({ kind: "field", field: event.target })
        }
      }
    }

    const onFocusIn = (event: FocusEvent) => {
      if (rootRef.current?.contains(event.target as Node | null)) return
      const browserTarget = getBrowserKeyboardTarget(event.target)
      if (browserTarget) {
        const next: ActiveTarget = { kind: "browser", target: browserTarget }
        if (!hardwareHiddenRef.current) openForTarget(next)
        else {
          activeTargetRef.current = next
          setActiveTarget(next)
        }
        return
      }
      if (isEligibleCharioxField(event.target)) {
        const next: ActiveTarget = { kind: "field", field: event.target }
        if (!hardwareHiddenRef.current) openForTarget(next)
        else {
          suppressSystemKeyboard(event.target)
          suppressedFieldsRef.current.add(event.target)
          activeTargetRef.current = next
          setActiveTarget(next)
        }
        return
      }
      if (ownsMirrorFrame(event.target as Node | null)) return
      activeTargetRef.current = null
      setActiveTarget(null)
      closeKeyboard(false)
    }

    const onFocusOut = (event: FocusEvent) => {
      const next = event.relatedTarget as Node | null
      if (next && rootRef.current?.contains(next)) return
      if (next && (isEligibleCharioxField(next) || getBrowserKeyboardTarget(next) || ownsMirrorFrame(next))) return
      // Defer 1 microtask so focus transfers stay seamless without flicker.
      view.queueMicrotask(() => {
        const cur = doc.activeElement
        if (cur && (rootRef.current?.contains(cur) || isEligibleCharioxField(cur) || getBrowserKeyboardTarget(cur) || ownsMirrorFrame(cur))) return
        if (getCurrentMirrorKeyboardTarget()) return
        activeTargetRef.current = null
        setActiveTarget(null)
        closeKeyboard(false)
      })
    }

    const onWindowBlur = (event: FocusEvent) => {
      if (event.target !== view) return
      activeTargetRef.current = null
      setActiveTarget(null)
      closeKeyboard(false)
    }

    const handleHardwareKey = (key: string) => {
      if (key === "Escape" && visibleRef.current) {
        closeKeyboard(false)
        return
      }
      if (key.length === 1 || key === "Backspace") {
        hardwareHiddenRef.current = true
        if (visibleRef.current) closeKeyboard(false)
      }
    }

    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape" && visibleRef.current) {
        closeKeyboard(false)
        return
      }
      if (!event.isTrusted) return
      if (event.ctrlKey || event.metaKey || event.altKey) return
      handleHardwareKey(event.key)
    }

    const unsubscribeMirrorFocus = subscribeBrowserKeyboardFocus(mirrorTarget => {
      if (mirrorTarget) {
        const next: ActiveTarget = { kind: "browser", target: mirrorTarget }
        if (!hardwareHiddenRef.current) openForTarget(next)
        else {
          activeTargetRef.current = next
          setActiveTarget(next)
        }
      } else if (activeTargetRef.current?.kind === "browser") {
        const cur = doc.activeElement
        if (cur && (isEligibleCharioxField(cur) || getBrowserKeyboardTarget(cur))) return
        activeTargetRef.current = null
        setActiveTarget(null)
        closeKeyboard(false)
      }
    })
    const unsubscribeMirrorTap = subscribeBrowserKeyboardTap(tapTarget => {
      hardwareHiddenRef.current = false
      if (tapTarget && !visibleRef.current) {
        openForTarget({ kind: "browser", target: tapTarget })
      }
    })
    const unsubscribeMirrorHardwareKey = subscribeBrowserHardwareKey(handleHardwareKey)

    const initialBrowser = getBrowserKeyboardTarget(doc.activeElement) ?? getCurrentMirrorKeyboardTarget()
    if (initialBrowser && !hardwareHiddenRef.current) {
      openForTarget({ kind: "browser", target: initialBrowser })
    } else if (isEligibleCharioxField(doc.activeElement) && !hardwareHiddenRef.current) {
      openForTarget({ kind: "field", field: doc.activeElement })
    }

    doc.addEventListener("pointerdown", onPointerDownCapture, { capture: true, passive: true })
    doc.addEventListener("focusin", onFocusIn, true)
    doc.addEventListener("focusout", onFocusOut, true)
    doc.addEventListener("keydown", onKeyDown, true)
    view.addEventListener("blur", onWindowBlur)
    return () => {
      titleObserver?.disconnect()
      if (doc.title.includes(INAPP_KEYBOARD_TITLE_SENTINEL)) {
        doc.title = doc.title.split(INAPP_KEYBOARD_TITLE_SENTINEL).join("")
      }
      unsubscribeMirrorFocus()
      unsubscribeMirrorTap()
      unsubscribeMirrorHardwareKey()
      setPhoneKeyboardActive(false)
      doc.removeEventListener("pointerdown", onPointerDownCapture, true)
      doc.removeEventListener("focusin", onFocusIn, true)
      doc.removeEventListener("focusout", onFocusOut, true)
      doc.removeEventListener("keydown", onKeyDown, true)
      view.removeEventListener("blur", onWindowBlur)
      for (const field of suppressedFieldsRef.current) restoreSystemKeyboard(field)
      suppressedFieldsRef.current.clear()
    }
  }, [enabled, openForTarget, closeKeyboard])

  const clearPressedVisual = useCallback(() => {
    if (pressedKeyElRef.current) {
      delete pressedKeyElRef.current.dataset.pressed
      pressedKeyElRef.current = null
    }
  }, [])

  const setPressedVisual = useCallback((keyId: string | null) => {
    clearPressedVisual()
    if (!keyId || !gridRef.current) return
    const el = keyElsRef.current.get(keyId) ?? gridRef.current.querySelector<HTMLElement>(`[data-key-id="${keyId}"]`)
    if (el) {
      el.dataset.pressed = "true"
      pressedKeyElRef.current = el
    }
  }, [clearPressedVisual])

  const commitCharacter = useCallback((rawChar: string, fromDirectAccent = false) => {
    const target = activeTargetRef.current
    if (!target || !isTargetConnected(target)) return
    const ctx = readTargetContext(target)
    const smartDisabled = !ctx || ctx.smartTextDisabled
    const isUpper = !fromDirectAccent && mode === "alpha" && shift !== "off" && /^[a-zñáéíóúü]$/.test(rawChar)
    const ch = isUpper ? rawChar.toUpperCase() : rawChar
    const wordTaps = wordTapsRef.current
    if (WORD_CHAR_RE.test(ch)) {
      // Accent-popup picks are deliberate; other taps carry their hit-resolver alternatives.
      wordTapsRef.current = [...wordTaps, { char: ch, alternatives: fromDirectAccent ? [] : pendingTapAlternativesRef.current }]
    } else {
      wordTapsRef.current = []
    }

    // Easy-undo last-word autocorrect on word boundary (Space or punctuation).
    if (!smartDisabled && ctx && WORD_BOUNDARY_RE.test(ch) && ctx.caret === ctx.selectionEnd) {
      const { word, start, end } = extractWordBeforeCaret(ctx.value, ctx.caret)
      const replacement = resolveAutocorrect(word, lang, rejectedWordsRef.current, wordTaps)
      if (replacement && replacement !== word) {
        const nextCaret = start + replacement.length + ch.length
        if (target.kind === "field") {
          const nextValue = target.field.value.slice(0, start) + replacement + ch + target.field.value.slice(end)
          setFieldValueSync(target.field, nextValue, nextCaret, "insertReplacementText", replacement + ch)
        } else {
          sendBrowserReplace(target.target, word.length, replacement + ch)
        }
        setUndoState({
          original: word,
          replacement,
          start,
          endAfterDelimiter: nextCaret,
          delimiter: ch,
        })
        setSuggestions([])
        if (shift === "once") setShift("off")
        const afterCtx = readTargetContext(target)
        if (afterCtx && shouldAutoCapitalizeContext(afterCtx)) setShift("once")
        return
      }
    }

    if (target.kind === "field") {
      const { value, caret } = insertTextAtCaret(target.field, ch)
      setUndoState(null)
      if (shift === "once" && mode === "alpha") setShift("off")
      if (ch === " " || ch === "." || ch === "?" || ch === "!") {
        const afterCtx = readTargetContext(target)
        if (afterCtx && shouldAutoCapitalizeContext(afterCtx)) setShift("once")
        startTransition(() => setSuggestions(prev => (prev.length === 0 ? prev : [])))
      } else if (!smartDisabled) {
        const { word } = extractWordBeforeCaret(value, caret)
        startTransition(() => setSuggestions(suggestWords(word, lang, 3)))
      }
      return
    }

    target.target.sendText(ch)
    setUndoState(null)
    if (shift === "once" && mode === "alpha") setShift("off")
    if (ch === " " || ch === "." || ch === "?" || ch === "!") {
      const afterCtx = readTargetContext(target)
      if (afterCtx && shouldAutoCapitalizeContext(afterCtx)) setShift("once")
      startTransition(() => setSuggestions(prev => (prev.length === 0 ? prev : [])))
    } else if (!smartDisabled) {
      const afterCtx = readTargetContext(target)
      if (afterCtx && !afterCtx.smartTextDisabled) {
        const { word } = extractWordBeforeCaret(afterCtx.value, afterCtx.caret)
        startTransition(() => setSuggestions(suggestWords(word, lang, 3)))
      }
    }
  }, [lang, mode, shift])

  const performBackspace = useCallback((byWord = false) => {
    const target = activeTargetRef.current
    if (!target || !isTargetConnected(target)) return

    // One-tap easy undo: pressing Backspace right after an autocorrect restores the original word!
    if (!byWord && undoState) {
      const ctx = readTargetContext(target)
      if (ctx && !ctx.smartTextDisabled && ctx.caret === ctx.selectionEnd) {
        const reverted = applyAutocorrectUndo(ctx.value, ctx.caret, undoState, false)
        if (reverted) {
          rejectedWordsRef.current.add(undoState.original.toLowerCase())
          if (target.kind === "field") {
            setFieldValueSync(target.field, reverted.nextText, reverted.nextCaret, "historyUndo", undoState.original)
          } else {
            sendBrowserReplace(target.target, undoState.replacement.length + undoState.delimiter.length, undoState.original)
          }
          setUndoState(null)
          wordTapsRef.current = []
          refreshSuggestions(target, lang)
          return
        }
      }
    }

    setUndoState(null)
    wordTapsRef.current = byWord ? [] : wordTapsRef.current.slice(0, -1)
    if (target.kind === "field") {
      deleteBeforeCaret(target.field, byWord)
    } else {
      target.target.sendKey("Backspace")
    }
    const afterCtx = readTargetContext(target)
    if (afterCtx && shouldAutoCapitalizeContext(afterCtx) && mode === "alpha" && shift === "off") setShift("once")
    refreshSuggestions(target, lang)
  }, [undoState, lang, mode, shift, refreshSuggestions])

  const applyUndoChip = useCallback(() => {
    const target = activeTargetRef.current
    if (!target || !isTargetConnected(target) || !undoState) return
    const ctx = readTargetContext(target)
    if (!ctx || ctx.smartTextDisabled || ctx.caret !== ctx.selectionEnd) return
    const reverted = applyAutocorrectUndo(ctx.value, ctx.caret, undoState, true)
    if (!reverted) {
      setUndoState(null)
      return
    }
    rejectedWordsRef.current.add(undoState.original.toLowerCase())
    if (target.kind === "field") {
      setFieldValueSync(target.field, reverted.nextText, reverted.nextCaret, "historyUndo", undoState.original)
    } else {
      sendBrowserReplace(target.target, undoState.replacement.length + undoState.delimiter.length, undoState.original + undoState.delimiter)
    }
    setUndoState(null)
    wordTapsRef.current = []
    refreshSuggestions(target, lang)
  }, [undoState, lang, refreshSuggestions])

  const applySuggestionChip = useCallback((word: string) => {
    const target = activeTargetRef.current
    if (!target || !isTargetConnected(target)) return
    const ctx = readTargetContext(target)
    if (!ctx || ctx.smartTextDisabled) return
    const { word: currentWord, start, end } = extractWordBeforeCaret(ctx.value, ctx.caret)
    if (target.kind === "field") {
      const nextValue = target.field.value.slice(0, start) + word + " " + target.field.value.slice(end)
      const nextCaret = start + word.length + 1
      setFieldValueSync(target.field, nextValue, nextCaret, "insertReplacementText", word + " ")
    } else {
      sendBrowserReplace(target.target, currentWord.length, word + " ")
    }
    setUndoState(null)
    wordTapsRef.current = []
    setSuggestions([])
    if (shift === "once") setShift("off")
  }, [shift])

  const pasteFromClipboard = useCallback(async () => {
    const target = activeTargetRef.current
    if (!target || !isTargetConnected(target)) return
    const clipboard = rootRef.current?.ownerDocument?.defaultView?.navigator?.clipboard ?? globalThis.navigator?.clipboard
    if (!clipboard?.readText) return
    let raw: string
    try {
      raw = await clipboard.readText()
    } catch {
      return
    }
    if (!raw) return
    const current = activeTargetRef.current
    if (!current || !isTargetConnected(current)) return
    setUndoState(null)
    wordTapsRef.current = []
    if (current.kind === "field") {
      const field = current.field
      const isSingleLine = field.tagName.toLowerCase() === "input"
      const text = isSingleLine ? raw.replace(/[\r\n]+/g, "") : raw
      if (!text) return
      const { start, end } = getCaretRange(field)
      const cur = field.value
      const maxLen = field.maxLength
      const available = maxLen > 0 ? Math.max(0, maxLen - (cur.length - (end - start))) : text.length
      const inserted = text.slice(0, available)
      if (!inserted) return
      const nextValue = cur.slice(0, start) + inserted + cur.slice(end)
      setFieldValueSync(field, nextValue, start + inserted.length, "insertFromPaste", inserted)
      refreshSuggestions(current, lang)
    } else {
      current.target.sendText(raw)
    }
  }, [lang, refreshSuggestions])

  const executeKeyAction = useCallback((key: KeySpec) => {
    const target = activeTargetRef.current
    switch (key.action) {
      case "char":
        if (key.value) commitCharacter(key.value)
        break
      case "space":
        commitCharacter(" ")
        break
      case "backspace":
        performBackspace(false)
        break
      case "shift": {
        const now = Date.now()
        if (shift === "once" && now - lastShiftTapRef.current <= DOUBLE_TAP_SHIFT_MS) {
          setShift("caps")
        } else if (shift === "off") {
          setShift("once")
        } else {
          setShift("off")
        }
        lastShiftTapRef.current = now
        break
      }
      case "mode-symbols":
        setMode("symbols")
        break
      case "mode-symbols2":
        setMode("symbols2")
        break
      case "mode-alpha":
        setMode("alpha")
        break
      case "lang": {
        const nextLang: KeyboardLang = lang === "en" ? "es" : "en"
        setLang(nextLang)
        try {
          rootRef.current?.ownerDocument.defaultView?.localStorage.setItem(LANG_STORAGE_KEY, nextLang)
        } catch { /* ignore */ }
        refreshSuggestions(target, nextLang)
        break
      }
      case "enter": {
        if (!target || !isTargetConnected(target)) break
        const ctx = readTargetContext(target)
        const submitsOnEnter = target.kind === "browser"
          ? enterLabel !== "↵" || target.target.element.tagName.toLowerCase() !== "textarea"
          : target.field.tagName.toLowerCase() !== "textarea" || enterLabel !== "↵"
        // Run last-word autocorrect before Enter submit; keep multiline newline insertion non-destructive.
        if (submitsOnEnter && ctx && !ctx.smartTextDisabled && ctx.caret === ctx.selectionEnd) {
          const { word, start, end } = extractWordBeforeCaret(ctx.value, ctx.caret)
          const fix = resolveAutocorrect(word, lang, rejectedWordsRef.current, wordTapsRef.current)
          if (fix && fix !== word) {
            if (target.kind === "field") {
              setFieldValueSync(target.field, target.field.value.slice(0, start) + fix + target.field.value.slice(end), start + fix.length, "insertReplacementText", fix)
            } else {
              sendBrowserReplace(target.target, word.length, fix)
            }
          }
        }
        setUndoState(null)
        wordTapsRef.current = []
        setSuggestions([])
        if (target.kind === "field") triggerEnterKey(target.field)
        else target.target.sendKey("Enter")
        break
      }
      case "dictate": {
        const keyKind = standalone ? "at" : (readTargetContext(target)?.dictationKey ?? "dictate")
        if (keyKind === "at") {
          commitCharacter("@", true)
          break
        }
        if (target?.kind === "browser") {
          if (requestPhoneFieldDictation({ kind: "browser", target: target.target })) {
            closeKeyboard(false)
          }
          break
        }
        const doc = rootRef.current?.ownerDocument
        const field = target?.kind === "field" ? target.field : null
        const micSelector = '[data-action="toggle-microphone"], [data-action="dictate"], [data-action="messages-compose-mic"], [data-action="messages-reply-mic"], [aria-label*="microphone"], [aria-label*="Dictate"]'
        const ownBtn = field?.closest(".prompt-bar, [data-messages-compose], .messages-composer, .mail-compose")?.querySelector<HTMLButtonElement>(micSelector)
        if (ownBtn) {
          ownBtn.click()
          break
        }
        if (field && !field.closest(".prompt-bar")) {
          if (requestPhoneFieldDictation({ kind: "field", field })) {
            closeKeyboard(false)
          }
          break
        }
        const promptBtn = doc?.querySelector<HTMLButtonElement>(`.prompt-bar ${micSelector}`)
        if (promptBtn) {
          promptBtn.click()
        } else {
          const promptBar = doc?.querySelector<HTMLElement>(".prompt-bar")
          if (promptBar && doc) {
            promptBar.dispatchEvent(new (doc.defaultView?.CustomEvent ?? CustomEvent)(START_TALK_EVENT))
          }
        }
        break
      }
      case "dismiss":
        closeKeyboard(true)
        break
    }
  }, [commitCharacter, performBackspace, shift, lang, enterLabel, refreshSuggestions, closeKeyboard, standalone])

  const cancelPointerTimers = useCallback(() => {
    const p = activePointerRef.current
    if (!p) return
    const view = rootRef.current?.ownerDocument.defaultView
    if (p.longPressTimer !== null) view?.clearTimeout(p.longPressTimer)
    if (p.repeatTimer !== null) view?.clearInterval(p.repeatTimer)
    p.longPressTimer = null
    p.repeatTimer = null
  }, [])

  const readGridRect = useCallback((): KeyboardGridRect | null => {
    const cached = cachedGridRectRef.current
    if (cached && cached.width > 0 && cached.height > 0) return cached
    const grid = gridRef.current
    if (!grid) return null
    const rect = grid.getBoundingClientRect()
    const next = { left: rect.left, top: rect.top, width: rect.width, height: rect.height }
    if (next.width > 0 && next.height > 0) cachedGridRectRef.current = next
    return next
  }, [])

  const resolveCurrentTap = useCallback((clientX: number, clientY: number, gridRect: KeyboardGridRect | null): HitResolution | null => {
    if (!gridRect) return null
    const ctx = readTargetContext(activeTargetRef.current)
    const prefix = ctx && !ctx.smartTextDisabled ? extractWordBeforeCaret(ctx.value, ctx.caret).word : ""
    const hit = resolveKeyHit(clientX, clientY, gridRect, {
      mode,
      lang,
      prefix,
      disableLanguageModel: !ctx || ctx.smartTextDisabled,
    })
    return hit
  }, [mode, lang])

  /** Runs a grid tap's key with its tap evidence available to commitCharacter. */
  const executeTappedKey = useCallback((key: KeySpec, alternatives: readonly string[]) => {
    pendingTapAlternativesRef.current = alternatives
    try {
      executeKeyAction(key)
    } finally {
      pendingTapAlternativesRef.current = null
    }
  }, [executeKeyAction])

  const dispatchPhoneHome = useCallback(() => {
    const doc = rootRef.current?.ownerDocument
    const EventCtor = doc?.defaultView?.Event ?? Event
    closeKeyboard(true)
    if (doc) doc.dispatchEvent(new EventCtor(PHONE_HOME_EVENT))
  }, [closeKeyboard])

  const kbdSwipeNow = () => (typeof performance !== "undefined" && typeof performance.now === "function" ? performance.now() : Date.now())

  const clearKbdTelemetry = useCallback(() => {
    const pending = kbdSwipeTelemetryRef.current
    kbdSwipeTelemetryRef.current = null
    if (pending?.noEndTimer !== null && pending?.noEndTimer !== undefined) {
      const view = rootRef.current?.ownerDocument.defaultView ?? window
      view.clearTimeout(pending.noEndTimer)
    }
    return pending
  }, [])

  useEffect(() => () => { clearKbdTelemetry() }, [clearKbdTelemetry])

  const beginKbdTelemetry = (pointerId: number, source: "root" | "grid", startX: number, startY: number, startedAtBottom: boolean) => {
    if (!isPhoneSwipeTelemetryEnabled()) return
    const prev = clearKbdTelemetry()
    if (prev?.startedAtBottom) {
      reportPhoneSwipe({
        surface: "keyboard_home",
        outcome: "no_end",
        upwardPx: 0,
        sidewaysPx: 0,
        durationMs: kbdSwipeNow() - prev.startMs,
      })
    }
    const startMs = kbdSwipeNow()
    const entry: {
      readonly pointerId: number
      readonly source: "root" | "grid"
      readonly startX: number
      readonly startY: number
      readonly startMs: number
      readonly startedAtBottom: boolean
      noEndTimer: number | null
    } = { pointerId, source, startX, startY, startMs, startedAtBottom, noEndTimer: null }
    if (startedAtBottom) {
      const view = rootRef.current?.ownerDocument.defaultView ?? window
      entry.noEndTimer = view.setTimeout(() => {
        if (kbdSwipeTelemetryRef.current !== entry) return
        kbdSwipeTelemetryRef.current = null
        reportPhoneSwipe({
          surface: "keyboard_home",
          outcome: "no_end",
          upwardPx: 0,
          sidewaysPx: 0,
          durationMs: kbdSwipeNow() - entry.startMs,
        })
      }, PHONE_SWIPE_NO_END_MS)
    }
    kbdSwipeTelemetryRef.current = entry
  }

  const noteSettledPointer = (pointerId: number) => {
    if (!isPhoneSwipeTelemetryEnabled()) return
    const set = settledPointerIdsRef.current
    if (set.size >= 8) set.clear()
    set.add(pointerId)
  }

  const onRootPointerDown = (event: ReactPointerEvent<HTMLDivElement>) => {
    event.preventDefault()
    if (gridRef.current?.contains(event.target as Node | null)) return
    settledPointerIdsRef.current.delete(event.pointerId)
    const kbdRect = rootRef.current?.getBoundingClientRect()
    const startedAtBottom = Boolean(kbdRect && kbdRect.bottom > 0 && kbdRect.bottom - event.clientY <= BOTTOM_HOME_EDGE_PX)
    beginKbdTelemetry(event.pointerId, "root", event.clientX, event.clientY, startedAtBottom)
    if (startedAtBottom) {
      try { event.currentTarget.setPointerCapture(event.pointerId) } catch { /* jsdom */ }
      rootSwipeRef.current = { pointerId: event.pointerId, startX: event.clientX, startY: event.clientY }
    } else {
      rootSwipeRef.current = null
    }
  }

  const onRootPointerMove = (event: ReactPointerEvent<HTMLDivElement>) => {
    const s = rootSwipeRef.current
    if (!s || s.pointerId !== event.pointerId) return
    const upward = s.startY - event.clientY
    const dx = Math.abs(event.clientX - s.startX)
    if (dx > 12 && dx > upward) {
      rootSwipeRef.current = null
      const pending = clearKbdTelemetry()
      noteSettledPointer(event.pointerId)
      reportPhoneSwipe({
        surface: "keyboard_home",
        outcome: "dx_exceeded",
        upwardPx: upward,
        sidewaysPx: dx,
        durationMs: pending ? kbdSwipeNow() - pending.startMs : 0,
      })
      return
    }
    if (upward >= HOME_SWIPE_COMMIT_PX && upward > dx * HOME_SWIPE_RATIO) {
      rootSwipeRef.current = null
      const pending = clearKbdTelemetry()
      noteSettledPointer(event.pointerId)
      reportPhoneSwipe({
        surface: "keyboard_home",
        outcome: "home_sent",
        upwardPx: upward,
        sidewaysPx: dx,
        durationMs: pending ? kbdSwipeNow() - pending.startMs : 0,
      })
      dispatchPhoneHome()
    }
  }

  const onRootPointerUp = (event: ReactPointerEvent<HTMLDivElement>) => {
    const s = rootSwipeRef.current
    const fromGrid = Boolean(gridRef.current?.contains(event.target as Node | null))
    const rootTelemetryActive = kbdSwipeTelemetryRef.current?.source === "root" && kbdSwipeTelemetryRef.current.pointerId === event.pointerId
    if (fromGrid && !s && !rootTelemetryActive) return
    if (s && s.pointerId !== event.pointerId) {
      if (settledPointerIdsRef.current.delete(event.pointerId)) return
      reportPhoneSwipe({ surface: "keyboard_home", outcome: "pointer_id_mismatch", upwardPx: 0, sidewaysPx: 0, durationMs: 0 })
      return
    }
    if (!s) {
      if (settledPointerIdsRef.current.delete(event.pointerId)) return
      const pending = clearKbdTelemetry()
      const durationMs = pending ? kbdSwipeNow() - pending.startMs : 0
      if (pending && !pending.startedAtBottom) {
        const upward = pending.startY - event.clientY
        const dx = Math.abs(event.clientX - pending.startX)
        if (upward >= SWIPE_UP_CANCEL_PX) {
          reportPhoneSwipe({ surface: "keyboard_home", outcome: "not_at_bottom", upwardPx: upward, sidewaysPx: dx, durationMs })
        }
      } else if (!pending) {
        reportPhoneSwipe({ surface: "keyboard_home", outcome: "no_start", upwardPx: 0, sidewaysPx: 0, durationMs: 0 })
      }
      return
    }
    rootSwipeRef.current = null
    const pending = clearKbdTelemetry()
    const durationMs = pending ? kbdSwipeNow() - pending.startMs : 0
    const upward = s.startY - event.clientY
    const dx = Math.abs(event.clientX - s.startX)
    if (upward >= HOME_SWIPE_COMMIT_PX && upward > dx * HOME_SWIPE_RATIO) {
      reportPhoneSwipe({ surface: "keyboard_home", outcome: "home_sent", upwardPx: upward, sidewaysPx: dx, durationMs })
      dispatchPhoneHome()
      return
    }
    const outcome = upward >= HOME_SWIPE_COMMIT_PX ? "sideways" : "short"
    reportPhoneSwipe({ surface: "keyboard_home", outcome, upwardPx: upward, sidewaysPx: dx, durationMs })
  }

  const onRootPointerCancel = (event: ReactPointerEvent<HTMLDivElement>) => {
    const s = rootSwipeRef.current
    const fromGrid = Boolean(gridRef.current?.contains(event.target as Node | null))
    const rootTelemetryActive = kbdSwipeTelemetryRef.current?.source === "root" && kbdSwipeTelemetryRef.current.pointerId === event.pointerId
    if (fromGrid && !s && !rootTelemetryActive) return
    settledPointerIdsRef.current.delete(event.pointerId)
    rootSwipeRef.current = null
    const pending = clearKbdTelemetry()
    if (pending?.startedAtBottom) {
      reportPhoneSwipe({
        surface: "keyboard_home",
        outcome: "cancelled",
        upwardPx: 0,
        sidewaysPx: 0,
        durationMs: kbdSwipeNow() - pending.startMs,
      })
    }
  }

  const onGridPointerDown = (event: ReactPointerEvent<HTMLDivElement>) => {
    event.preventDefault()
    settledPointerIdsRef.current.delete(event.pointerId)
    // Two-thumb key rollover: if another finger is still down on a normal key, commit it immediately instead of dropping the new tap.
    if (activePointerRef.current) {
      const prev = activePointerRef.current
      cancelPointerTimers()
      activePointerRef.current = null
      clearKbdTelemetry()
      noteSettledPointer(prev.pointerId)
      clearPressedVisual()
      if (!prev.accentShown && !prev.didSpaceDrag && !prev.didRepeatBackspace && !prev.didSwipeUp && !prev.committedOnDown) {
        executeTappedKey(prev.key, prev.alternatives)
      } else {
        setAccentPopup(null)
      }
    }
    const gridRect = readGridRect()
    const hit = resolveCurrentTap(event.clientX, event.clientY, gridRect)
    if (!hit) {
      reportPhoneSwipe({ surface: "keyboard_home", outcome: "no_hit", upwardPx: 0, sidewaysPx: 0, durationMs: 0 })
      return
    }
    const key = hit.key

    const view = event.currentTarget.ownerDocument.defaultView
    const kbdBottom = rootRef.current?.getBoundingClientRect().bottom || (gridRect ? gridRect.top + gridRect.height : 0)
    try { event.currentTarget.setPointerCapture(event.pointerId) } catch { /* jsdom */ }
    setPressedVisual(key.id)
    const startedAtBottom = kbdBottom > 0 && kbdBottom - event.clientY <= BOTTOM_HOME_EDGE_PX
    beginKbdTelemetry(event.pointerId, "grid", event.clientX, event.clientY, startedAtBottom)
    const state = {
      pointerId: event.pointerId,
      key,
      alternatives: hit.alternatives,
      startX: event.clientX,
      startY: event.clientY,
      spaceDragOriginX: key.action === "space" ? event.clientX : null,
      didSpaceDrag: false,
      didRepeatBackspace: false,
      didSwipeUp: false,
      startedAtBottom,
      committedOnDown: false,
      accentShown: false,
      longPressTimer: null as number | null,
      repeatTimer: null as number | null,
      repeatCount: 0,
    }
    activePointerRef.current = state

    if (
      key.action === "backspace"
      || key.action === "shift"
      || key.action === "mode-symbols"
      || key.action === "mode-symbols2"
      || key.action === "mode-alpha"
    ) {
      state.committedOnDown = true
      executeKeyAction(key)
    }

    if (key.action === "backspace" && view) {
      state.longPressTimer = view.setTimeout(() => {
        if (activePointerRef.current !== state) return
        state.didRepeatBackspace = true
        performBackspace(false)
        state.repeatTimer = view.setInterval(() => {
          if (activePointerRef.current !== state) return
          state.repeatCount += 1
          performBackspace(state.repeatCount >= 10)
        }, BACKSPACE_REPEAT_INTERVAL_MS)
      }, BACKSPACE_REPEAT_DELAY_MS)
    } else if (key.accents && key.accents.length > 0 && view) {
      state.longPressTimer = view.setTimeout(() => {
        if (activePointerRef.current !== state || !gridRect) return
        state.accentShown = true
        const upper = mode === "alpha" && shift !== "off"
        const opts = [key.value!, ...key.accents!].map(ch => (upper && ch.length === 1 ? ch.toUpperCase() : ch))
        setAccentPopup({
          baseKey: key,
          options: opts,
          selectedIndex: 1,
          anchorX: Math.max(80, Math.min(gridRect.width - 80, state.startX - gridRect.left)),
          anchorY: Math.max(8, state.startY - gridRect.top - 12),
        })
      }, LONG_PRESS_MS)
    }
  }

  const onGridPointerMove = (event: ReactPointerEvent<HTMLDivElement>) => {
    const p = activePointerRef.current
    if (!p || p.pointerId !== event.pointerId) return
    event.preventDefault()

    // Steep upward swipe over the keyboard cancels typing; from the bottom edge it closes the keyboard and returns home (row 2249).
    if (!p.didSpaceDrag && !p.accentShown && !p.didRepeatBackspace) {
      const upward = p.startY - event.clientY
      const dx = Math.abs(event.clientX - p.startX)
      if (upward >= SWIPE_UP_CANCEL_PX && upward > dx * HOME_SWIPE_RATIO) {
        p.didSwipeUp = true
        cancelPointerTimers()
        clearPressedVisual()
        if (p.startedAtBottom && upward >= HOME_SWIPE_COMMIT_PX) {
          activePointerRef.current = null
          const pending = clearKbdTelemetry()
          noteSettledPointer(event.pointerId)
          reportPhoneSwipe({
            surface: "keyboard_home",
            outcome: "home_sent",
            upwardPx: upward,
            sidewaysPx: dx,
            durationMs: pending ? kbdSwipeNow() - pending.startMs : 0,
          })
          dispatchPhoneHome()
        }
        return
      }
    }

    // Horizontal Spacebar drag moves caret smoothly.
    if (p.key.action === "space" && p.spaceDragOriginX !== null && activeTargetRef.current) {
      const dx = event.clientX - p.spaceDragOriginX
      if (Math.abs(dx) >= SPACE_DRAG_STEP_PX) {
        const steps = Math.trunc(dx / SPACE_DRAG_STEP_PX)
        const target = activeTargetRef.current
        if (target.kind === "field") {
          moveCaretBy(target.field, steps)
        } else {
          const arrow = steps < 0 ? "ArrowLeft" : "ArrowRight"
          for (let i = 0; i < Math.abs(steps); i++) target.target.sendKey(arrow)
        }
        p.spaceDragOriginX += steps * SPACE_DRAG_STEP_PX
        p.didSpaceDrag = true
        wordTapsRef.current = []
      }
      return
    }

    // Accent popup drag selection.
    if (p.accentShown) {
      setAccentPopup(prev => {
        if (!prev) return prev
        const delta = Math.round((event.clientX - p.startX) / 38)
        const nextIdx = Math.max(0, Math.min(prev.options.length - 1, 1 + delta))
        return nextIdx === prev.selectedIndex ? prev : { ...prev, selectedIndex: nextIdx }
      })
    }
  }

  const onGridPointerUp = (event: ReactPointerEvent<HTMLDivElement>) => {
    const p = activePointerRef.current
    const isRootSwipe = rootSwipeRef.current?.pointerId === event.pointerId
      || (kbdSwipeTelemetryRef.current?.source === "root" && kbdSwipeTelemetryRef.current.pointerId === event.pointerId)
    if (!p) {
      if (isRootSwipe) return
      if (settledPointerIdsRef.current.delete(event.pointerId)) return
      reportPhoneSwipe({ surface: "keyboard_home", outcome: "no_start", upwardPx: 0, sidewaysPx: 0, durationMs: 0 })
      return
    }
    if (p.pointerId !== event.pointerId) {
      if (isRootSwipe) return
      if (settledPointerIdsRef.current.delete(event.pointerId)) return
      reportPhoneSwipe({ surface: "keyboard_home", outcome: "pointer_id_mismatch", upwardPx: 0, sidewaysPx: 0, durationMs: 0 })
      return
    }
    event.preventDefault()
    cancelPointerTimers()
    activePointerRef.current = null
    const pending = clearKbdTelemetry()
    const durationMs = pending ? kbdSwipeNow() - pending.startMs : 0
    const upward = p.startY - event.clientY
    const dx = Math.abs(event.clientX - p.startX)
    // Read release geometry before removing the pressed style to avoid a synchronous style update.
    const releasedHit = p.accentShown || p.didSpaceDrag || p.didRepeatBackspace || p.committedOnDown
      ? null
      : resolveCurrentTap(event.clientX, event.clientY, readGridRect())
    clearPressedVisual()

    if (p.accentShown) {
      if (p.startedAtBottom || upward >= SWIPE_UP_CANCEL_PX) {
        reportPhoneSwipe({ surface: "keyboard_home", outcome: "key_gesture_taken", upwardPx: upward, sidewaysPx: dx, durationMs })
      }
      const popup = accentPopupRef.current
      const chosen = popup?.options[popup.selectedIndex] ?? p.key.value
      setAccentPopup(null)
      if (chosen) commitCharacter(chosen, true)
      return
    }

    if (p.didSpaceDrag || p.didRepeatBackspace || p.committedOnDown) {
      if (p.startedAtBottom || upward >= SWIPE_UP_CANCEL_PX) {
        reportPhoneSwipe({ surface: "keyboard_home", outcome: "key_gesture_taken", upwardPx: upward, sidewaysPx: dx, durationMs })
      }
      return
    }

    if (p.didSwipeUp || (upward >= SWIPE_UP_CANCEL_PX && upward > dx * HOME_SWIPE_RATIO)) {
      if (p.startedAtBottom && upward >= HOME_SWIPE_COMMIT_PX && upward > dx * HOME_SWIPE_RATIO) {
        reportPhoneSwipe({ surface: "keyboard_home", outcome: "home_sent", upwardPx: upward, sidewaysPx: dx, durationMs })
        dispatchPhoneHome()
      } else if (!p.startedAtBottom) {
        reportPhoneSwipe({ surface: "keyboard_home", outcome: "not_at_bottom", upwardPx: upward, sidewaysPx: dx, durationMs })
      } else {
        const outcome = upward >= HOME_SWIPE_COMMIT_PX ? "sideways" : "short"
        reportPhoneSwipe({ surface: "keyboard_home", outcome, upwardPx: upward, sidewaysPx: dx, durationMs })
      }
      return
    }

    if (p.startedAtBottom) {
      const outcome = upward >= SWIPE_UP_CANCEL_PX ? "sideways" : "typed_key"
      reportPhoneSwipe({ surface: "keyboard_home", outcome, upwardPx: upward, sidewaysPx: dx, durationMs })
    }

    // Resolve at release coordinates (matches where the thumb settled, with offset + probability hit zones).
    if (releasedHit) executeTappedKey(releasedHit.key, releasedHit.alternatives)
    else executeTappedKey(p.key, p.alternatives)
  }

  const onGridPointerCancel = (event: ReactPointerEvent<HTMLDivElement>) => {
    settledPointerIdsRef.current.delete(event.pointerId)
    const p = activePointerRef.current
    if (!p || p.pointerId !== event.pointerId) return
    cancelPointerTimers()
    activePointerRef.current = null
    const pending = clearKbdTelemetry()
    if (p.startedAtBottom) {
      reportPhoneSwipe({
        surface: "keyboard_home",
        outcome: "cancelled",
        upwardPx: 0,
        sidewaysPx: 0,
        durationMs: pending ? kbdSwipeNow() - pending.startMs : 0,
      })
    }
    clearPressedVisual()
    setAccentPopup(null)
  }

  const keyboardEl = (
    <div
      ref={rootRef}
      className="phone-inapp-kbd"
      data-phone-keyboard
      data-kbd-lang={lang}
      data-kbd-mode={mode}
      data-kbd-shift={shift}
      data-kbd-target={activeTarget?.kind ?? "none"}
      popover={modalHost ? "manual" : undefined}
      hidden={!visible || !activeTarget}
      role="group"
      aria-label="On-screen keyboard"
      onPointerDown={onRootPointerDown}
      onPointerMove={onRootPointerMove}
      onPointerUp={onRootPointerUp}
      onPointerCancel={onRootPointerCancel}
    >
      <div className="phone-inapp-kbd-strip">
        <div className="phone-inapp-kbd-suggestions" role="list" aria-label="Suggestions">
          {undoState ? (
            <button
              type="button"
              className="phone-inapp-kbd-chip"
              data-action="kbd-undo-autocorrect"
              data-undo="true"
              onPointerDown={event => event.preventDefault()}
              onClick={applyUndoChip}
            >
              {`↩ "${undoState.original}"`}
            </button>
          ) : null}
          {suggestions.map(word => (
            <button
              key={word}
              type="button"
              className="phone-inapp-kbd-chip"
              data-kbd-suggestion={word}
              onPointerDown={event => event.preventDefault()}
              onClick={() => applySuggestionChip(word)}
            >
              {word}
            </button>
          ))}
        </div>
        <button
          type="button"
          className="phone-inapp-kbd-paste"
          data-action="kbd-paste"
          aria-label="Paste from clipboard"
          tabIndex={visible ? undefined : -1}
          onPointerDown={event => {
            event.preventDefault()
            if (event.pointerType === "touch") {
              pastedOnDownRef.current = true
              void pasteFromClipboard()
            } else {
              pastedOnDownRef.current = false
            }
          }}
          onClick={() => {
            if (pastedOnDownRef.current) {
              pastedOnDownRef.current = false
              return
            }
            void pasteFromClipboard()
          }}
        >
          <Icon name="paste" />
          <span>Paste</span>
        </button>
        <button
          type="button"
          className="phone-inapp-kbd-dismiss"
          data-action="kbd-dismiss"
          aria-label="Hide keyboard"
          tabIndex={visible ? undefined : -1}
          onPointerDown={event => {
            event.preventDefault()
            if (event.pointerType === "touch") {
              dismissedOnDownRef.current = true
              closeKeyboard(true)
            } else {
              dismissedOnDownRef.current = false
            }
          }}
          onClick={() => {
            if (dismissedOnDownRef.current) {
              dismissedOnDownRef.current = false
              return
            }
            closeKeyboard(true)
          }}
        >
          <Icon name="down" />
        </button>
      </div>

      <div
        ref={gridRef}
        className="phone-inapp-kbd-grid"
        data-kbd-grid
        onPointerDown={onGridPointerDown}
        onPointerMove={onGridPointerMove}
        onPointerUp={onGridPointerUp}
        onPointerCancel={onGridPointerCancel}
      >
        {accentPopup ? (
          <div
            className="phone-inapp-kbd-accents"
            data-kbd-accents
            style={{ left: `${accentPopup.anchorX}px`, top: `${accentPopup.anchorY}px` }}
          >
            {accentPopup.options.map((opt, idx) => (
              <span
                key={opt}
                className="phone-inapp-kbd-accent"
                data-selected={idx === accentPopup.selectedIndex ? "true" : undefined}
              >
                {opt}
              </span>
            ))}
          </div>
        ) : null}

        <KeyboardKeyRows
          mode={mode}
          lang={lang}
          shift={shift}
          enterLabel={enterLabel}
          dictateKeyKind={standalone ? "at" : (readTargetContext(activeTarget)?.dictationKey ?? "dictate")}
        />
      </div>
    </div>
  )
  return modalHost && modalHost.isConnected ? createPortal(keyboardEl, modalHost) : keyboardEl
})

export default PhoneKeyboardHost
