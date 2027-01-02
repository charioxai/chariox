// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Universal phone text-field dictation pill (row 1360): lazy-loaded with PhonePromptLayout so it adds
// 0 B to the initial bundle while giving any focused text field outside the Prompt bar / Messages compose
// a glass-consistent Dictate mic pill with Listening/Stop/Transcribing, plain errors, and no keyboard popup.
import { memo, useEffect, useLayoutEffect, useRef, useState } from "react"
import { createPortal } from "react-dom"
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { useHeadStyle, warmHeadStyle } from "./head-style.js"
import {
  insertDictatedWords,
  type DictationRecorder,
  type KernelId,
  type Navigator,
} from "@chariox/terminal-domain"
import {
  getBrowserKeyboardTarget,
  isPhoneKeyboardVisible,
  setPhoneFieldDictating,
  subscribePhoneFieldDictation,
  subscribePhoneKeyboardVisible,
  type BrowserKeyboardTarget,
  type PhoneFieldDictationRequest,
} from "../kernel-browser/phone-keyboard-sink.js"
import { DictationBanner } from "./dictation-banner.js"
import { DictationInlineControls } from "./dictation-waveform.js"
import { Icon } from "./icon.js"
import { outOfReach } from "./out-of-reach.js"
import { reportUiError } from "./ui-error.js"
import { isDictationLive, type DictationPhase, useDictation, useDictationKernel } from "./use-dictation.js"

export interface PhoneFieldDictationProps {
  readonly navigator?: Pick<Navigator, "dictation" | "openViewLink"> | undefined
  readonly kernelId?: KernelId | null | undefined
  readonly dictationRecorder?: DictationRecorder | undefined
  readonly openDictationSettings?: ((kernelId: KernelId | null) => void) | undefined
}

type EditableField = HTMLInputElement | HTMLTextAreaElement | HTMLElement
type RecordingTarget =
  | { readonly kind: "field"; readonly field: EditableField }
  | { readonly kind: "browser"; readonly target: BrowserKeyboardTarget }

const TEXT_INPUT_TYPES = new Set(["", "text", "search", "email", "url"])

export function isDictatableField(node: EventTarget | null): node is EditableField {
  if (!node || typeof node !== "object" || !("tagName" in node)) return false
  const el = node as HTMLElement
  if (el.closest("[data-prompt-bar], [data-phone-field-dictation], .terminal-screen, [data-room-terminal-screen], .xterm")) return false
  if (el.classList?.contains("xterm-helper-textarea")) return false
  if (el.getAttribute("aria-label") === "Browser text input" || getBrowserKeyboardTarget(el)) return false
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
    try {
      return { text, start: control.selectionStart ?? text.length, end: control.selectionEnd ?? text.length }
    } catch {
      return { text, start: text.length, end: text.length }
    }
  }
  const text = field.textContent ?? ""
  return { text, start: text.length, end: text.length }
}

function writeFieldValue(field: EditableField, nextText: string, cursor?: number): void {
  const view = field.ownerDocument.defaultView
  if (field.tagName === "INPUT" || field.tagName === "TEXTAREA") {
    const control = field as HTMLInputElement | HTMLTextAreaElement
    const proto = field.tagName === "TEXTAREA" ? view?.HTMLTextAreaElement.prototype : view?.HTMLInputElement.prototype
    const setter = proto ? Object.getOwnPropertyDescriptor(proto, "value")?.set : undefined
    if (setter) setter.call(field, nextText)
    else control.value = nextText
    if (cursor !== undefined) {
      const clamped = Math.max(0, Math.min(nextText.length, cursor))
      try { control.setSelectionRange(clamped, clamped) } catch { /* selection unsupported on this input type */ }
    }
    if (view) {
      field.dispatchEvent(new view.Event("input", { bubbles: true }))
      field.dispatchEvent(new view.Event("change", { bubbles: true }))
    }
    return
  }
  field.textContent = nextText
  if (view) field.dispatchEvent(new view.Event("input", { bubbles: true }))
}

function browserDictationText(target: BrowserKeyboardTarget, words: string): string {
  const ctx = target.readContext?.()
  if (!ctx) return words
  const textCtx = ctx.dictationText !== undefined
    ? ctx.dictationText
    : (ctx.smartTextDisabled ? null : ctx)
  if (!textCtx) return words
  const start = Math.min(textCtx.caret, textCtx.value.length)
  const end = Math.min(Math.max(start, textCtx.selectionEnd), textCtx.value.length)
  const before = textCtx.value.slice(0, start)
  const after = textCtx.value.slice(end)
  const prefix = before && !/\s$/.test(before) && !/^[.,!?;:)\]}]/.test(words) ? " " : ""
  const suffix = after && !/^[\s.,!?;:)\]}]/.test(after) ? " " : ""
  return `${prefix}${words}${suffix}`
}

function isRecordingTargetAvailable(recording: RecordingTarget | null): boolean {
  if (!recording) return false
  if (recording.kind === "browser") {
    const connected = recording.target.isConnected ? recording.target.isConnected() : recording.target.element.isConnected
    if (!connected) return false
    return recording.target.isFocused ? recording.target.isFocused() : true
  }
  const field = recording.field
  if (!field.isConnected) return false
  if ("disabled" in field && (field as HTMLInputElement).disabled) return false
  if ("readOnly" in field && (field as HTMLInputElement).readOnly) return false
  return true
}

function rectInWindow(node: HTMLElement | null, view: Window): { readonly top: number; readonly bottom: number } | null {
  if (!node || !node.isConnected) return null
  const rect = node.getBoundingClientRect()
  let offsetY = 0
  let doc = node.ownerDocument
  for (let depth = 0; doc && doc !== view.document && depth < 16; depth += 1) {
    let frame: Element | null = null
    try { frame = doc.defaultView?.frameElement ?? null } catch { break }
    if (!frame) break
    const frameRect = frame.getBoundingClientRect()
    offsetY += frameRect.top + (frame as HTMLElement).clientTop
    doc = frame.ownerDocument
  }
  return { top: rect.top + offsetY, bottom: rect.bottom + offsetY }
}

export const fieldDictationStyles = `
.terminal-os .phone-field-dictation {
  position: fixed;
  left: max(var(--density-gap), env(safe-area-inset-left));
  right: max(var(--density-gap), env(safe-area-inset-right));
  bottom: env(safe-area-inset-bottom);
  z-index: var(--z-approval);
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
  touch-action: pan-x pan-y;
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
  const [keyboardVisible, setKeyboardVisible] = useState<boolean>(() => isPhoneKeyboardVisible())
  const [viewportBottom, setViewportBottom] = useState<number | null>(null)
  const [problem, setProblem] = useState<string | null>(null)
  const [lostWords, setLostWords] = useState<string | null>(null)
  const [copiedLostWords, setCopiedLostWords] = useState(false)
  const [sessionId, setSessionId] = useState(0)
  const recordingTargetRef = useRef<RecordingTarget | null>(null)
  const anchorRef = useRef<{ start: number; end: number } | null>(null)
  const baseTextRef = useRef<string | null>(null)
  const wrotePartialRef = useRef(false)
  const writingProgrammaticallyRef = useRef(false)
  const cancelDictationRef = useRef<() => void>(() => {})
  const toggleDictationRef = useRef<() => void>(() => {})
  const phaseRef = useRef<DictationPhase>("idle")
  const problemRef = useRef<string | null>(null)
  problemRef.current = problem

  const writeProgrammatic = (field: EditableField, nextText: string, cursor?: number) => {
    writingProgrammaticallyRef.current = true
    try { writeFieldValue(field, nextText, cursor) } finally { writingProgrammaticallyRef.current = false }
  }

  const dictationKernelId = useDictationKernel(kernelId)
  const dictation = useDictation(
    {
      recorder: navigator ? dictationRecorder : undefined,
      navigator: navigator ?? FALLBACK_NAVIGATOR,
      kernelId: dictationKernelId,
    },
    words => {
      setPhoneFieldDictating(false)
      const target = recordingTargetRef.current
      recordingTargetRef.current = null
      const savedAnchor = anchorRef.current
      anchorRef.current = null
      const baseText = baseTextRef.current
      baseTextRef.current = null
      const hadPartial = wrotePartialRef.current
      wrotePartialRef.current = false
      if (!isRecordingTargetAvailable(target)) {
        if (target?.kind === "field" && hadPartial && target.field.isConnected && baseText !== null) {
          writeProgrammatic(target.field, baseText)
        }
        const trimmed = words.trim()
        if (trimmed) {
          setLostWords(trimmed)
          setCopiedLostWords(false)
          setProblem(`The field is gone. Dictated: “${trimmed}”`)
        }
        return
      }
      if (target!.kind === "browser") {
        target!.target.sendText(browserDictationText(target!.target, words))
        return
      }
      const field = target!.field
      const current = readFieldValue(field)
      const base = baseText ?? current.text
      const anchor = savedAnchor
        ? { start: Math.min(savedAnchor.start, base.length), end: Math.min(savedAnchor.end, base.length) }
        : { start: base.length, end: base.length }
      const inserted = insertDictatedWords(base, anchor, words)
      writeProgrammatic(field, inserted.text, inserted.cursor)
    },
    message => {
      if (message) setPhoneFieldDictating(false)
      setLostWords(null)
      setCopiedLostWords(false)
      setProblem(message)
      if (message) reportUiError("field-dictation", message)
    },
    `phone-field:${sessionId}`,
    () => {
      setPhoneFieldDictating(false)
      setLostWords(null)
      setCopiedLostWords(false)
      setProblem("Set up dictation in Settings → Dictation, then try again.")
      openDictationSettings?.(dictationKernelId)
    },
  )
  phaseRef.current = dictation.phase
  cancelDictationRef.current = dictation.cancel
  toggleDictationRef.current = dictation.toggle
  const wasDictatingRef = useRef(false)

  useEffect(() => {
    if (dictation.phase !== "idle") {
      wasDictatingRef.current = true
      setPhoneFieldDictating(true)
    } else if (wasDictatingRef.current || !recordingTargetRef.current) {
      wasDictatingRef.current = false
      setPhoneFieldDictating(false)
      if (!wrotePartialRef.current && !dictation.micMuted) {
        recordingTargetRef.current = null
        anchorRef.current = null
        baseTextRef.current = null
      }
    }
  }, [dictation.phase, dictation.micMuted])

  useEffect(() => () => {
    setPhoneFieldDictating(false)
  }, [])

  // Row 1397: stream live partial text into Chariox fields, and restore the pre-dictation
  // base text if recording cancels or fails before final words commit. Browser page fields
  // receive only final committed words so cancelling never mutates live page scripts.
  useEffect(() => {
    const target = recordingTargetRef.current
    if (!target || target.kind !== "field") return
    const field = target.field
    if (dictation.partialText) {
      if (!isRecordingTargetAvailable(target)) {
        if (wrotePartialRef.current) {
          wrotePartialRef.current = false
          const base = baseTextRef.current
          if (field.isConnected && base !== null) writeProgrammatic(field, base)
        }
        return
      }
      const base = baseTextRef.current ?? readFieldValue(field).text
      const saved = anchorRef.current
      const anchor = saved
        ? { start: Math.min(saved.start, base.length), end: Math.min(saved.end, base.length) }
        : { start: base.length, end: base.length }
      const inserted = insertDictatedWords(base, anchor, dictation.partialText)
      writeProgrammatic(field, inserted.text, inserted.cursor)
      wrotePartialRef.current = true
      return
    }
    if (dictation.phase === "idle" && wrotePartialRef.current) {
      wrotePartialRef.current = false
      const base = baseTextRef.current
      if (!dictation.micMuted) {
        baseTextRef.current = null
        anchorRef.current = null
        recordingTargetRef.current = null
      }
      if (field.isConnected && base !== null) writeProgrammatic(field, base)
    }
  }, [dictation.partialText, dictation.phase, dictation.micMuted])

  useEffect(() => subscribePhoneKeyboardVisible(setKeyboardVisible), [])

  useEffect(() => subscribePhoneFieldDictation((request: PhoneFieldDictationRequest) => {
    if (request.kind === "browser") {
      const connected = request.target.isConnected ? request.target.isConnected() : request.target.element.isConnected
      if (!connected) return false
      const ctx = request.target.readContext?.()
      const keyKind = ctx?.dictationKey ?? request.target.dictationKey ?? "dictate"
      if (keyKind === "at") return false
    } else if (!isDictatableField(request.field)) {
      return false
    }
    setProblem(null)
    setLostWords(null)
    setCopiedLostWords(false)
    if (phaseRef.current === "idle") {
      if (request.kind === "field") {
        const snap = readFieldValue(request.field)
        recordingTargetRef.current = { kind: "field", field: request.field }
        anchorRef.current = { start: snap.start, end: snap.end }
        baseTextRef.current = snap.text
        wrotePartialRef.current = false
        setFocusedField(null)
      } else {
        recordingTargetRef.current = { kind: "browser", target: request.target }
        anchorRef.current = null
        baseTextRef.current = null
        wrotePartialRef.current = false
        setFocusedField(null)
      }
      setPhoneFieldDictating(true)
    }
    toggleDictationRef.current()
    return true
  }), [])

  useEffect(() => {
    const doc = typeof document !== "undefined" ? document : null
    if (!doc) return
    const onFocusIn = (event: FocusEvent) => {
      if (isDictatableField(event.target)) {
        setFocusedField(event.target)
        setProblem(null)
        setLostWords(null)
        setCopiedLostWords(false)
        if (phaseRef.current === "idle") {
          recordingTargetRef.current = null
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
      const target = recordingTargetRef.current
      if (target?.kind === "field" && (event.target === target.field || (event.target && typeof target.field.contains === "function" && target.field.contains(event.target as Node)))) {
        wrotePartialRef.current = false
        baseTextRef.current = null
        anchorRef.current = null
        recordingTargetRef.current = null
        setProblem(null)
        setLostWords(null)
        setCopiedLostWords(false)
        setPhoneFieldDictating(false)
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

  const livePhase = isDictationLive(dictation.phase) ? dictation.phase : null
  const showStartingPill = dictation.phase === "starting" && !keyboardVisible && !problem
  const showIdlePill = Boolean(focusedField) && !keyboardVisible && dictation.phase === "idle" && !problem
  const showPill = showIdlePill || showStartingPill
  const visible = showPill || livePhase !== null || Boolean(problem)

  // Anchor from the visual viewport bottom via `top` (matching PhoneSheetControls's coordinate system)
  // so the pill sits directly above Wayland squeekboard / mobile OSKs even when innerHeight === visualViewport.height.
  // Before the first picture, so it never shows at the foot of the screen first.
  useLayoutEffect(() => {
    const recordingForView = recordingTargetRef.current
    const portalShell = typeof document !== "undefined" ? document.querySelector(".shell") : null
    // The portal mounts inside the host .shell, so viewport/keyboard geometry must always come
    // from the host document rather than a mirrored child iframe's smaller contentWindow.
    const targetDoc = portalShell?.ownerDocument
      ?? focusedField?.ownerDocument
      ?? (recordingForView?.kind === "field" ? recordingForView.field.ownerDocument : null)
      ?? (typeof document !== "undefined" ? document : null)
    const view = targetDoc?.defaultView ?? (typeof window !== "undefined" ? window : null)
    const viewport = view?.visualViewport
    if (!visible || !view || !viewport) { setViewportBottom(null); return }
    let raf = 0
    const update = () => {
      raf = 0
      if (view.document.hidden) return
      // The prompt keeps its Send button and its microphone free, and the in-app keyboard never covers the listening/banner row.
      const bar = view.document.querySelector<HTMLElement>(".prompt-bar"), prompt = bar && !bar.closest(outOfReach) ? bar.getBoundingClientRect() : null
      const kb = view.document.querySelector<HTMLElement>("[data-phone-keyboard]:not([hidden])"), kbRect = kb ? kb.getBoundingClientRect() : null
      const visibleBottom = viewport.offsetTop + viewport.height
      let free = prompt && prompt.height > 0 && prompt.top > viewport.offsetTop ? Math.min(visibleBottom, prompt.top) : visibleBottom
      if (kbRect && kbRect.height > 0 && kbRect.top > viewport.offsetTop) free = Math.min(free, kbRect.top)
      if (kb && kb.offsetHeight > 0 && visibleBottom - kb.offsetHeight > viewport.offsetTop) free = Math.min(free, visibleBottom - kb.offsetHeight)
      // Nor does it lie on the field that is being written in: then it goes above that field.
      const recording = recordingTargetRef.current
      const targetEl = focusedField ?? (recording?.kind === "field" ? recording.field : recording?.target.element ?? null)
      const target = rectInWindow(targetEl, view)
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
  }, [visible, focusedField, dictation.phase, keyboardVisible])

  const shell = typeof document !== "undefined" ? document.querySelector(".shell") : null
  if (!visible || !shell) return null

  const startDictating = () => {
    const target = focusedField ?? (recordingTargetRef.current?.kind === "field" ? recordingTargetRef.current.field : null)
    if (!target) return
    setProblem(null)
    setLostWords(null)
    setCopiedLostWords(false)
    if (dictation.phase === "idle") {
      const snap = readFieldValue(target)
      recordingTargetRef.current = { kind: "field", field: target }
      anchorRef.current = { start: snap.start, end: snap.end }
      baseTextRef.current = snap.text
      wrotePartialRef.current = false
      target.blur()
      setFocusedField(null)
    }
    dictation.toggle()
  }

  const cancelDictating = () => {
    const target = recordingTargetRef.current
    const base = baseTextRef.current
    const shouldRestore = target?.kind === "field" && wrotePartialRef.current && target.field.isConnected && base !== null
    wrotePartialRef.current = false
    baseTextRef.current = null
    anchorRef.current = null
    recordingTargetRef.current = null
    setProblem(null)
    setLostWords(null)
    setCopiedLostWords(false)
    setPhoneFieldDictating(false)
    dictation.cancel()
    if (shouldRestore) writeProgrammatic(target.field, base)
  }

  return createPortal(
    <div
      className="phone-field-dictation"
      data-phone-field-dictation
      style={viewportBottom !== null ? { top: `calc(${viewportBottom}px - var(--phone-status-height, 0px))`, bottom: "auto", transform: "translateY(-100%)" } : undefined}
    >
      {livePhase ? (
        <DictationInlineControls
          phase={livePhase}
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
          actionLabel={dictation.canUnmuteMic ? "Unmute" : lostWords ? (copiedLostWords ? "Copied" : "Copy") : undefined}
          actionName={dictation.canUnmuteMic ? "unmute-microphone" : "copy-dictated-words"}
          actionBusy={dictation.unmuting}
          onAction={dictation.canUnmuteMic
            ? () => { void dictation.unmuteAndRetry() }
            : lostWords
              ? () => {
                const clip = typeof window !== "undefined" ? window.navigator?.clipboard : undefined
                if (clip?.writeText) {
                  void clip.writeText(lostWords).then(() => setCopiedLostWords(true), () => {})
                }
              }
              : undefined}
          onDismiss={() => {
            setProblem(null)
            setLostWords(null)
            setCopiedLostWords(false)
            const active = typeof document !== "undefined" ? document.activeElement : null
            setFocusedField(current => (current && current === active ? current : null))
          }}
        />
      ) : null}
      {showPill ? (
        <ToolbarButton
          className="phone-field-dictation-pill"
          data-action="field-dictation-mic"
          data-dictation-phase={dictation.phase}
          label={showStartingPill ? "Cancel starting microphone" : "Dictate into field"}
          aria-busy={showStartingPill || undefined}
          onMouseDown={event => event.preventDefault()}
          onPointerDown={event => event.preventDefault()}
          onClick={showStartingPill ? cancelDictating : startDictating}
        >
          <Icon name="mic" />
          <span>{showStartingPill ? "Starting microphone…" : "Dictate"}</span>
        </ToolbarButton>
      ) : null}
    </div>,
    shell,
  )
})
