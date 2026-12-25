// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Universal phone text-field dictation pill (row 1360): lazy-loaded with PhonePromptLayout so it adds
// 0 B to the initial bundle while giving any focused text field outside the Prompt bar / Messages compose
// a glass-consistent Dictate mic pill with Listening/Stop/Transcribing, plain errors, and no keyboard popup.
import { memo, useEffect, useLayoutEffect, useRef, useState } from "react"
import { createPortal } from "react-dom"
import { useHeadStyle, warmHeadStyle } from "./head-style.js"
import {
  insertDictatedWords,
  type DictationRecorder,
  type KernelId,
  type Navigator,
} from "@chariox/terminal-domain"
import { DictationBanner } from "./dictation-banner.js"
import { DictationInlineControls } from "./dictation-waveform.js"
import { Icon } from "./icon.js"
import { outOfReach } from "./out-of-reach.js"
import { reportUiError } from "./ui-error.js"
import { useDictation } from "./use-dictation.js"

export interface PhoneFieldDictationProps {
  readonly navigator?: Pick<Navigator, "dictation" | "openViewLink"> | undefined
  readonly kernelId?: KernelId | null | undefined
  readonly dictationRecorder?: DictationRecorder | undefined
  readonly openDictationSettings?: ((kernelId: KernelId | null) => void) | undefined
}

type EditableField = HTMLInputElement | HTMLTextAreaElement | HTMLElement

const TEXT_INPUT_TYPES = new Set(["", "text", "search", "email", "url"])

export function isDictatableField(node: EventTarget | null): node is EditableField {
  if (!node || typeof node !== "object" || !("tagName" in node)) return false
  const el = node as HTMLElement
  if (el.closest("[data-prompt-bar], [data-phone-field-dictation], .terminal-screen, [data-room-terminal-screen], .xterm")) return false
  if (el.classList?.contains("xterm-helper-textarea")) return false
  if (el.hasAttribute("data-prompt-input") || el.hasAttribute("data-messages-reply-input") || el.hasAttribute("data-messages-compose-body") || el.hasAttribute("data-dictation-own") || el.hasAttribute("data-voice-key") || el.hasAttribute("data-dictation-key") || el.hasAttribute("data-secret-key-input")) {
    return false
  }
  const tag = el.tagName
  if (tag === "TEXTAREA") {
    const area = el as HTMLTextAreaElement
    return !area.disabled && !area.readOnly
  }
  if (tag === "INPUT") {
    const input = el as HTMLInputElement
    const type = (input.getAttribute("type") ?? "text").toLowerCase()
    return TEXT_INPUT_TYPES.has(type) && !input.disabled && !input.readOnly
  }
  return el.isContentEditable || el.getAttribute("contenteditable") === "true"
}

function readFieldValue(field: EditableField): { readonly text: string; readonly start: number; readonly end: number } {
  if (field.tagName === "INPUT" || field.tagName === "TEXTAREA") {
    const control = field as HTMLInputElement | HTMLTextAreaElement
    const text = control.value ?? ""
    return { text, start: control.selectionStart ?? text.length, end: control.selectionEnd ?? text.length }
  }
  const text = field.textContent ?? ""
  return { text, start: text.length, end: text.length }
}

function writeFieldValue(field: EditableField, nextText: string): void {
  const view = field.ownerDocument.defaultView
  if (field.tagName === "INPUT" || field.tagName === "TEXTAREA") {
    const proto = field.tagName === "TEXTAREA" ? view?.HTMLTextAreaElement.prototype : view?.HTMLInputElement.prototype
    const setter = proto ? Object.getOwnPropertyDescriptor(proto, "value")?.set : undefined
    if (setter) setter.call(field, nextText)
    else (field as HTMLInputElement | HTMLTextAreaElement).value = nextText
    if (view) {
      field.dispatchEvent(new view.Event("input", { bubbles: true }))
      field.dispatchEvent(new view.Event("change", { bubbles: true }))
    }
    return
  }
  field.textContent = nextText
  if (view) field.dispatchEvent(new view.Event("input", { bubbles: true }))
}

const fieldDictationStyles = `
.terminal-os .phone-field-dictation {
  position: fixed;
  left: max(var(--density-gap), env(safe-area-inset-left));
  right: max(var(--density-gap), env(safe-area-inset-right));
  bottom: env(safe-area-inset-bottom);
  z-index: calc(var(--z-toast) * 8 + var(--z-sidebar));
  display: flex;
  flex-direction: column;
  gap: var(--density-pad-block);
  padding: var(--density-pad-block);
  pointer-events: none;
}
.terminal-os .phone-field-dictation > * { pointer-events: auto; }
.terminal-os .phone-field-dictation > .dictation-error { background: var(--panel); box-shadow: var(--window-shadow); }
.terminal-os .phone-field-dictation-pill {
  align-self: flex-end;
  display: inline-flex;
  align-items: center;
  gap: calc(var(--px) * 6);
  min-height: var(--touch-target);
  padding: 0 calc(var(--px) * 14);
  border: var(--rule);
  border-color: color-mix(in srgb, var(--ink) 16%, transparent);
  border-radius: calc(999 * var(--px));
  background: color-mix(in srgb, var(--panel) 94%, transparent);
  color: var(--ink);
  font: inherit;
  font-weight: 500;
  box-shadow: var(--window-shadow);
  cursor: var(--cursor-pointer);
  touch-action: manipulation;
}
.terminal-os .phone-field-dictation-pill .icon { width: calc(var(--px) * 18); height: calc(var(--px) * 18); }
`
warmHeadStyle("phone-field-dictation", fieldDictationStyles)

const FALLBACK_NAVIGATOR = {
  openViewLink: () => () => {},
  dictation: {
    status: () => Promise.reject(new Error("Dictation unavailable")),
    transcribe: () => Promise.reject(new Error("Dictation unavailable")),
    setService: () => Promise.reject(new Error("Dictation unavailable")),
    downloadModel: () => Promise.reject(new Error("Dictation unavailable")),
    setKey: () => Promise.reject(new Error("Dictation unavailable")),
  },
} as unknown as Pick<Navigator, "dictation" | "openViewLink">

export const PhoneFieldDictation = memo(function PhoneFieldDictation({
  navigator,
  kernelId = null,
  dictationRecorder,
  openDictationSettings,
}: PhoneFieldDictationProps) {
  useHeadStyle("phone-field-dictation", fieldDictationStyles)
  const [focusedField, setFocusedField] = useState<EditableField | null>(null)
  const [viewportBottom, setViewportBottom] = useState<number | null>(null)
  const [problem, setProblem] = useState<string | null>(null)
  const [sessionId, setSessionId] = useState(0)
  const recordingFieldRef = useRef<EditableField | null>(null)
  const anchorRef = useRef<{ start: number; end: number } | null>(null)
  const baseTextRef = useRef<string | null>(null)
  const wrotePartialRef = useRef(false)
  const writingProgrammaticallyRef = useRef(false)
  const cancelDictationRef = useRef<() => void>(() => {})
  const phaseRef = useRef<"idle" | "listening" | "transcribing">("idle")
  const problemRef = useRef<string | null>(null)
  problemRef.current = problem

  const writeProgrammatic = (field: EditableField, nextText: string) => {
    writingProgrammaticallyRef.current = true
    try { writeFieldValue(field, nextText) } finally { writingProgrammaticallyRef.current = false }
  }

  const dictation = useDictation(
    {
      recorder: navigator ? dictationRecorder : undefined,
      navigator: navigator ?? FALLBACK_NAVIGATOR,
      kernelId,
    },
    words => {
      const target = recordingFieldRef.current
      recordingFieldRef.current = null
      const savedAnchor = anchorRef.current
      anchorRef.current = null
      const baseText = baseTextRef.current
      baseTextRef.current = null
      wrotePartialRef.current = false
      if (!target || !target.isConnected) return
      const current = readFieldValue(target)
      const base = baseText ?? current.text
      const anchor = savedAnchor
        ? { start: Math.min(savedAnchor.start, base.length), end: Math.min(savedAnchor.end, base.length) }
        : { start: base.length, end: base.length }
      const inserted = insertDictatedWords(base, anchor, words)
      writeProgrammatic(target, inserted.text)
    },
    message => {
      setProblem(message)
      if (message) reportUiError("field-dictation", message)
    },
    `phone-field:${sessionId}`,
    () => {
      setProblem("Set up dictation in Settings → Dictation, then try again.")
      openDictationSettings?.(kernelId)
    },
  )
  phaseRef.current = dictation.phase
  cancelDictationRef.current = dictation.cancel

  // Row 1397: stream live partial text into the active phone field, and restore the pre-dictation
  // base text if recording cancels or fails before final words commit.
  useEffect(() => {
    const target = recordingFieldRef.current
    if (dictation.partialText && target?.isConnected) {
      const base = baseTextRef.current ?? readFieldValue(target).text
      const saved = anchorRef.current
      const anchor = saved
        ? { start: Math.min(saved.start, base.length), end: Math.min(saved.end, base.length) }
        : { start: base.length, end: base.length }
      writeProgrammatic(target, insertDictatedWords(base, anchor, dictation.partialText).text)
      wrotePartialRef.current = true
      return
    }
    if (dictation.phase === "idle" && wrotePartialRef.current) {
      wrotePartialRef.current = false
      const base = baseTextRef.current
      if (!dictation.micMuted) {
        baseTextRef.current = null
        anchorRef.current = null
        recordingFieldRef.current = null
      }
      if (target?.isConnected && base !== null) writeProgrammatic(target, base)
    }
  }, [dictation.partialText, dictation.phase, dictation.micMuted])

  useEffect(() => {
    const doc = typeof document !== "undefined" ? document : null
    if (!doc) return
    const onFocusIn = (event: FocusEvent) => {
      if (isDictatableField(event.target)) {
        setFocusedField(event.target)
        setProblem(null)
        if (phaseRef.current === "idle") {
          recordingFieldRef.current = null
          baseTextRef.current = null
          setSessionId(n => n + 1)
        }
      } else if (!(event.target as Element | null)?.closest?.("[data-phone-field-dictation]")) {
        setFocusedField(null)
      }
    }
    const onFocusOut = (event: FocusEvent) => {
      const next = event.relatedTarget as Element | null
      if (next?.closest?.("[data-phone-field-dictation]")) return
      if (phaseRef.current === "idle" && !problemRef.current) {
        setFocusedField(current => (current === event.target ? null : current))
      }
    }
    const onInput = (event: Event) => {
      if (writingProgrammaticallyRef.current || phaseRef.current === "idle") return
      const target = recordingFieldRef.current
      if (target && (event.target === target || (event.target && typeof target.contains === "function" && target.contains(event.target as Node)))) {
        wrotePartialRef.current = false
        baseTextRef.current = null
        anchorRef.current = null
        recordingFieldRef.current = null
        setProblem(null)
        cancelDictationRef.current()
      }
    }
    doc.addEventListener("focusin", onFocusIn, true)
    doc.addEventListener("focusout", onFocusOut, true)
    doc.addEventListener("input", onInput, true)
    return () => {
      doc.removeEventListener("focusin", onFocusIn, true)
      doc.removeEventListener("focusout", onFocusOut, true)
      doc.removeEventListener("input", onInput, true)
    }
  }, [])

  const visible = Boolean(focusedField || dictation.phase !== "idle" || problem)

  // Anchor from the visual viewport bottom via `top` (matching PhoneSheetControls's coordinate system)
  // so the pill sits directly above Wayland squeekboard / mobile OSKs even when innerHeight === visualViewport.height.
  // Before the first picture, so it never shows at the foot of the screen first.
  useLayoutEffect(() => {
    const view = focusedField?.ownerDocument?.defaultView ?? (typeof window !== "undefined" ? window : null)
    const viewport = view?.visualViewport
    if (!visible || !view || !viewport) { setViewportBottom(null); return }
    let raf = 0
    const update = () => {
      raf = 0
      if (view.document.hidden) return
      // The prompt keeps its Send button and its microphone free: the pill lies above it. Under a sheet the prompt cannot be pressed.
      const bar = view.document.querySelector<HTMLElement>(".prompt-bar"), prompt = bar && !bar.closest(outOfReach) ? bar.getBoundingClientRect() : null
      const visibleBottom = viewport.offsetTop + viewport.height
      const free = prompt && prompt.height > 0 && prompt.top > viewport.offsetTop ? Math.min(visibleBottom, prompt.top) : visibleBottom
      // Nor does it lie on the field that is being written in: then it goes above that field.
      const target = (focusedField ?? recordingFieldRef.current)?.getBoundingClientRect()
      const height = view.document.querySelector<HTMLElement>("[data-phone-field-dictation]")?.offsetHeight ?? 0
      const under = target && target.top < free && target.bottom > free - height && target.top - height > viewport.offsetTop
      const bottom = Math.round(under ? target.top : free)
      // The keyboard may have moved the shell up (use-phone-keyboard.ts); the pill lies inside it and would move along.
      const shell = view.document.querySelector<HTMLElement>(".shell"), place = shell?.parentElement?.getBoundingClientRect()
      const moved = shell && place ? Math.round(place.top + shell.offsetTop - shell.getBoundingClientRect().top) : 0
      setViewportBottom(bottom > 0 ? bottom + Math.max(0, moved) : null)
    }
    const schedule = () => {
      if (view.document.hidden) return
      if (typeof view.requestAnimationFrame !== "function") { update(); return }
      if (!raf) raf = view.requestAnimationFrame(update)
    }
    const onVisibilityChange = () => {
      if (!view.document.hidden) schedule()
    }
    update()
    if (typeof view.requestAnimationFrame === "function") raf = view.requestAnimationFrame(update)
    viewport.addEventListener("resize", schedule)
    viewport.addEventListener("scroll", schedule, { passive: true })
    view.addEventListener("resize", schedule)
    view.document.addEventListener("visibilitychange", onVisibilityChange)
    return () => {
      if (raf && typeof view.cancelAnimationFrame === "function") view.cancelAnimationFrame(raf)
      viewport.removeEventListener("resize", schedule)
      viewport.removeEventListener("scroll", schedule)
      view.removeEventListener("resize", schedule)
      view.document.removeEventListener("visibilitychange", onVisibilityChange)
      setViewportBottom(null)
    }
  }, [visible, focusedField])

  const shell = typeof document !== "undefined" ? document.querySelector(".shell") : null
  if (!visible || !shell) return null

  const startDictating = () => {
    const target = focusedField ?? recordingFieldRef.current
    if (!target) return
    setProblem(null)
    if (dictation.phase === "idle") {
      const snap = readFieldValue(target)
      recordingFieldRef.current = target
      anchorRef.current = { start: snap.start, end: snap.end }
      baseTextRef.current = snap.text
      wrotePartialRef.current = false
      target.blur()
      setFocusedField(null)
    }
    dictation.toggle()
  }

  const cancelDictating = () => {
    const target = recordingFieldRef.current
    const base = baseTextRef.current
    const shouldRestore = wrotePartialRef.current && target?.isConnected && base !== null
    wrotePartialRef.current = false
    baseTextRef.current = null
    anchorRef.current = null
    recordingFieldRef.current = null
    setProblem(null)
    dictation.cancel()
    if (shouldRestore) writeProgrammatic(target, base)
  }

  return createPortal(
    <div
      className="phone-field-dictation"
      data-phone-field-dictation
      style={viewportBottom !== null ? { top: `calc(${viewportBottom}px - var(--phone-status-height, 0px))`, bottom: "auto", transform: "translateY(-100%)" } : undefined}
    >
      {dictation.phase !== "idle" ? (
        <DictationInlineControls
          phase={dictation.phase}
          levels={dictation.levels}
          levelFeed={dictation.levelFeed}
          cancelAction="field-dictation-cancel"
          onCancel={cancelDictating}
          stopAction="field-dictation-stop"
          onStop={dictation.toggle}
        />
      ) : null}
      {problem ? (
        <DictationBanner
          problem={problem}
          actionLabel={dictation.canUnmuteMic ? "Unmute" : undefined}
          actionBusy={dictation.unmuting}
          onAction={dictation.canUnmuteMic ? () => { void dictation.unmuteAndRetry() } : undefined}
          onDismiss={() => {
            setProblem(null)
            const active = typeof document !== "undefined" ? document.activeElement : null
            setFocusedField(current => (current && current === active ? current : null))
          }}
        />
      ) : null}
      {dictation.phase === "idle" && !problem ? (
        <button
          type="button"
          className="phone-field-dictation-pill"
          data-action="field-dictation-mic"
          aria-label="Dictate into field"
          onMouseDown={event => event.preventDefault()}
          onPointerDown={event => event.preventDefault()}
          onClick={startDictating}
        >
          <Icon name="mic" />
          <span>Dictate</span>
        </button>
      ) : null}
    </div>,
    shell,
  )
})
