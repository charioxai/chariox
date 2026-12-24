// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { excludeCaptureNode } from "../screenshot/capture-exclusions.js"
import { browserKeyboardModifiersMinimumProtocol } from "@chariox/kernel-transport/multidomain-protocol"
import { heldInputMinimumProtocolVersion } from "./held-press.js"
import { isModifierKey, strokeKeys } from "./held-keys.js"
import { browserKeyInput, browserLetterKey } from "./input.js"
import { isPaneKey, leavePageByPaneKey, pageKeyExit } from "./page-key-exit.js"
import { isPhoneKeyboardActive, notifyBrowserKeyboardTap, registerBrowserKeyboardTarget, subscribePhoneKeyboardActive, type BrowserKeyboardTarget } from "./phone-keyboard-sink.js"
import type { KernelBrowserInput } from "../kernel/kernel-types-kernel-browser.js"

const MAC_PLATFORM = /Mac|iPhone|iPad/

// AltGr (Windows/Linux) and macOS Option + printable key compose characters through beforeinput/input;
// preventing keydown would suppress text entry and dispatch a modifier chord that inserts no text.
function isAltCharacterInput(event: KeyboardEvent, platform: string): boolean {
  if (event.key === " " || !/^[^\p{C}]$/u.test(event.key)) return false
  if (event.getModifierState?.("AltGraph") && !event.metaKey) return true
  return MAC_PLATFORM.test(platform) && event.altKey && !event.ctrlKey && !event.metaKey
}

// handover observes only this owned sink's focus/IME state.
const canvasInputs = new WeakMap<HTMLCanvasElement, () => {focused:boolean;composing:boolean}>()
export function browserCanvasInputState(canvas:HTMLCanvasElement):{focused:boolean;composing:boolean} {return canvasInputs.get(canvas)?.()??{focused:canvas.ownerDocument?.activeElement===canvas,composing:false}}

/** Canvas is a replaced element: contentEditable does not give it native text
 * events. Its owned editing sink supplies IME, dictation and clipboard ingress. `letterKeys`: a
 * letter goes to the page as a key press, as from the page copy; Chrome's own bar and a Room's desktop type text. */
export function bindBrowserCanvasInput(canvas: HTMLCanvasElement, send: (input: KernelBrowserInput) => void, protocolVersion = 0, letterKeys = false): () => void {
  const retainedFocus = canvas.ownerDocument.activeElement === canvas
  const sink = canvas.ownerDocument.createElement("textarea")
  sink.className = "sr-only"
  // this private, fully clipped editing sink has no visible paint.
  excludeCaptureNode(sink)
  sink.setAttribute("aria-label", "Browser text input")
  sink.setAttribute("autocomplete", "off")
  sink.setAttribute("autocapitalize", "off")
  sink.spellcheck = false
  sink.tabIndex = -1
  canvas.after(sink)
  let composing = false, composition = "", unnamed = false
  const ownsFocus = () => {
    const active = canvas.ownerDocument.activeElement
    return active === canvas || active === sink
  }
  canvasInputs.set(canvas, () => ({ focused: ownsFocus(), composing }))
  const admitted = (event: Event) => event.isTrusted && ownsFocus()
  const text = (value: string | null) => { if (value && value.length <= 16384) send({kind:"text",text:value}) }
  const letter = (value: string) => letterKeys ? browserLetterKey(value) : null
  // Protocol 1093: the page gets a key's way down, its repeats and its way up, on whatever layout, and Shift alone too.
  const strokes = letterKeys && protocolVersion >= heldInputMinimumProtocolVersion ? strokeKeys(send) : null
  const typed = (value: string) => { for (const point of value) { const press = letter(point); if (press) send(press); else text(point) } }
  // macOS offers a held key's other letters (é for e) and replaces the letter before the caret with the chosen one: the sink
  // keeps the last letter it sent for that, and nothing else.
  const mac = MAC_PLATFORM.test(canvas.ownerDocument.defaultView?.navigator.platform ?? "")
  let last = ""
  const keep = (value = "") => { last = value; sink.value = value }
  const replaceLast = () => { if (last) send({ kind: "key", key: "Backspace" }) }
  let committed = "", commitTimer: ReturnType<typeof setTimeout> | undefined
  let committedReplaces = false
  const commit = () => {
    clearTimeout(commitTimer)
    const value = committed, replaces = committedReplaces; committed = ""; committedReplaces = false
    if (value && ownsFocus()) { if (replaces) replaceLast(); text(value) }
    if (value) keep()
  }
  const focus = () => { keep(); sink.focus({preventScroll:true}) }
  /** What is composed took the place of the letter kept in the sink. */
  const replacing = () => !!last && !sink.value.startsWith(last)
  const leavesPage = pageKeyExit()
  const keydown = (event: KeyboardEvent) => {
    if (!admitted(event)) return
    commit()
    if (isPaneKey(event)) { event.preventDefault(); leavePageByPaneKey(canvas); return }
    if (leavesPage(event)) return
    const chord = event.ctrlKey || event.metaKey || event.altKey
    if (chord && protocolVersion < browserKeyboardModifiersMinimumProtocol) return
    // local paste enters through the trusted paste event exactly once.
    if ((event.ctrlKey || event.metaKey) && !event.altKey && (event.key === "v" || event.key === "V")) return
    if (composing && event.key === "Enter") {
      // Enter commits the native IME candidate, without also submitting the page.
      event.preventDefault(); composing = false; if (replacing()) replaceLast(); text(composition); composition = ""; keep(); return
    }
    unnamed = event.key === "Unidentified" || event.keyCode === 229
    if (event.isComposing || composing || event.key === "Process" || event.keyCode === 229) return
    if (strokes && isModifierKey(event.key)) { strokes.down(event, event.key); return }
    const platform = canvas.ownerDocument.defaultView?.navigator.platform ?? globalThis.window?.navigator.platform ?? ""
    if (isAltCharacterInput(event, platform)) return
    const modifiers = (event.altKey?1:0) | (event.ctrlKey?2:0) | (event.metaKey?4:0) | (event.shiftKey?8:0)
    // Route Space through the key path so non-editable pages scroll on Space/Shift+Space while editable fields still insert a space.
    const key = event.key === " " ? "Space" : event.key
    const input = protocolVersion >= browserKeyboardModifiersMinimumProtocol && (chord || (event.shiftKey && key.length>1))
      ? browserKeyInput(key, modifiers)
      : browserKeyInput(key === "Tab" && event.shiftKey ? "Shift+Tab" : key)
    // Without the person's own Shift: another layout gives "/" with it, and the browser's US keys would make "?" of that. The
    // kernel adds the Shift its own keys need.
    const press = input?.kind === "text" ? letter(key) : input
    // While macOS shows those letters it types no repeats: only a repeat that it does type goes out (beforeinput).
    if (mac && event.repeat && input?.kind === "text" && (press || strokes)) { unnamed = true; return }
    const pressed = !!input && !!strokes?.down(event, key)
    if (pressed || press?.kind === "key") event.preventDefault()
    if (!pressed && press?.kind === "key") send(press)
    if (event.key.length === 1 || press) keep(mac && input?.kind === "text" && (press || pressed) ? key : "")
  }
  const beforeinput = (event: InputEvent) => {
    commit()
    if (!admitted(event) || composing || event.isComposing) return
    if (event.inputType.startsWith("insert") && event.data !== null) {
      event.preventDefault()
      if (last && sink.selectionStart === 0 && sink.selectionEnd === last.length) replaceLast()
      else if (mac && unnamed && event.inputType === "insertText" && strokes?.again(event.data)) { keep(event.data); return }
      // A phone's own keyboard names no key for a letter it does not compose: the letter comes only here.
      const press = unnamed && event.inputType === "insertText" ? letter(event.data) : null
      if (press) send(press); else text(event.data)
      keep(mac && press ? event.data : "")
    }
    else if (event.inputType === "deleteContentBackward" || event.inputType === "deleteContentForward") {
      event.preventDefault(); keep(); send({kind:"key",key:event.inputType === "deleteContentBackward" ? "Backspace" : "Delete"})
    }
  }
  const keyup = (event: KeyboardEvent) => { if (event.isTrusted) strokes?.up(event) }
  const letGo = () => strokes?.cancel()
  const input = (event: Event) => {
    if (!admitted(event) || composing) return
    text(sink.value.startsWith(last) ? sink.value.slice(last.length) : sink.value); keep()
  }
  const start = (event: CompositionEvent) => { commit(); if (admitted(event)) {composing = true;composition = ""} }
  const update = (event: CompositionEvent) => { if (admitted(event) && composing && event.data.length <= 16384) composition = event.data }
  const end = (event: CompositionEvent) => {
    if (!composing) return
    // Chrome does not mark the end of a composition as trusted when the input method commits it (é, 東京), nor when leaving
    // the page breaks it off. Only trusted events come this far, so what was composed last is what the person typed; it goes
    // out unless the focus leaves in the same moment.
    const own = event.isTrusted || event.data === composition, replaced = own && replacing()
    composing = false; composition = ""
    if (!event.isTrusted) {
      if (own) { committed = event.data; committedReplaces = replaced; commitTimer = setTimeout(commit, 0) }
      if (!replaced) keep()
      return
    }
    if (ownsFocus()) { if (replaced) replaceLast(); text(event.data) }
    keep()
  }
  const onSinkBlur = () => {
    if (!ownsFocus()) { committed = ""; clearTimeout(commitTimer) }
    if (ownsFocus()) return
    letGo()
    composing = false; composition = ""; keep()
  }
  const paste = (event: ClipboardEvent) => {
    commit()
    if (!admitted(event) || composing) return
    event.preventDefault(); text(event.clipboardData?.getData("text/plain") ?? null)
    keep()
  }
  const listeners: ReadonlyArray<readonly [string, EventListener]> = [
    ["keydown", keydown as EventListener],
    ["keyup", keyup as EventListener],
    ["beforeinput", beforeinput as EventListener],
    ["input", input as EventListener],
    ["compositionstart", start as EventListener],
    ["compositionupdate", update as EventListener],
    ["compositionend", end as EventListener],
    ["paste", paste as EventListener],
  ]
  canvas.addEventListener("focus", focus)
  sink.addEventListener("blur", onSinkBlur)
  // Another window takes the keyboard: the field keeps its focus, and no way up comes any more.
  const ownerWindow = canvas.ownerDocument.defaultView
  ownerWindow?.addEventListener?.("blur", letGo)
  for (let i = 0; i < listeners.length; i += 1) {
    const [name, handler] = listeners[i]!
    canvas.addEventListener(name, handler)
    sink.addEventListener(name, handler)
  }
  const unsubscribePhoneKeyboard = subscribePhoneKeyboardActive(active => {
    if (active) sink.setAttribute("inputmode", "none")
    else sink.removeAttribute("inputmode")
  })
  const phoneTarget: BrowserKeyboardTarget = {
    element: sink,
    sendText: value => letterKeys ? typed(value) : text(value),
    sendKey: key => send({ kind: "key", key }),
    isConnected: () => sink.isConnected,
    dismiss: () => { sink.blur(); canvas.blur() },
  }
  const onCanvasPointerDown = () => {
    if (!isPhoneKeyboardActive()) return
    const alreadyFocused = canvas.ownerDocument.activeElement === sink || canvas.ownerDocument.activeElement === canvas
    notifyBrowserKeyboardTap(alreadyFocused ? phoneTarget : null)
  }
  canvas.addEventListener("pointerdown", onCanvasPointerDown, { passive: true })
  const unregisterPhoneTarget = registerBrowserKeyboardTarget(sink, phoneTarget)
  const unregisterCanvasTarget = registerBrowserKeyboardTarget(canvas, phoneTarget)
  if (retainedFocus) focus()
  return () => {
    clearTimeout(commitTimer); letGo()
    ownerWindow?.removeEventListener?.("blur", letGo)
    canvas.removeEventListener("pointerdown", onCanvasPointerDown)
    unregisterCanvasTarget()
    unregisterPhoneTarget()
    unsubscribePhoneKeyboard()
    canvasInputs.delete(canvas)
    const ownedFocus = canvas.ownerDocument.activeElement === sink
    canvas.removeEventListener("focus", focus)
    sink.removeEventListener("blur", onSinkBlur)
    for (let i = 0; i < listeners.length; i += 1) {
      const [name, handler] = listeners[i]!
      canvas.removeEventListener(name, handler)
      sink.removeEventListener(name, handler)
    }
    sink.remove()
    // a stream/client rebind keeps the same canvas.
    // Carry focus through that synchronous cleanup/setup, never from outside.
    if (ownedFocus && canvas.isConnected) canvas.focus({preventScroll:true})
  }
}
