// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { excludeCaptureNode } from "../screenshot/capture-exclusions.js"
import { browserKeyboardModifiersMinimumProtocol } from "@chariox/kernel-transport/multidomain-protocol"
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
  const letter = (value: string, shift?: boolean) => letterKeys ? browserLetterKey(value, shift) : null
  const typed = (value: string) => { for (const point of value) { const press = letter(point); if (press) send(press); else text(point) } }
  let committed = "", commitTimer: ReturnType<typeof setTimeout> | undefined
  const commit = () => { clearTimeout(commitTimer); const value = committed; committed = ""; if (value && ownsFocus()) text(value) }
  const focus = () => { sink.value = ""; sink.focus({preventScroll:true}) }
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
      event.preventDefault(); composing = false; text(composition); composition = ""; sink.value = ""; return
    }
    unnamed = event.key === "Unidentified" || event.keyCode === 229
    if (event.isComposing || composing || event.key === "Process" || event.keyCode === 229) return
    const platform = canvas.ownerDocument.defaultView?.navigator.platform ?? globalThis.window?.navigator.platform ?? ""
    if (isAltCharacterInput(event, platform)) return
    const modifiers = (event.altKey?1:0) | (event.ctrlKey?2:0) | (event.metaKey?4:0) | (event.shiftKey?8:0)
    // Route Space through the key path so non-editable pages scroll on Space/Shift+Space while editable fields still insert a space.
    const key = event.key === " " ? "Space" : event.key
    const input = protocolVersion >= browserKeyboardModifiersMinimumProtocol && (chord || (event.shiftKey && key.length>1))
      ? browserKeyInput(key, modifiers)
      : browserKeyInput(key === "Tab" && event.shiftKey ? "Shift+Tab" : key)
    const press = input?.kind === "text" ? letter(key, event.shiftKey) : input
    if (press?.kind === "key") { event.preventDefault(); send(press) }
  }
  const beforeinput = (event: InputEvent) => {
    commit()
    if (!admitted(event) || composing || event.isComposing) return
    if (event.inputType.startsWith("insert") && event.data !== null) {
      event.preventDefault()
      // A phone's own keyboard names no key for a letter it does not compose: the letter comes only here.
      const press = unnamed && event.inputType === "insertText" ? letter(event.data) : null
      if (press) send(press); else text(event.data)
    }
    else if (event.inputType === "deleteContentBackward" || event.inputType === "deleteContentForward") {
      event.preventDefault(); send({kind:"key",key:event.inputType === "deleteContentBackward" ? "Backspace" : "Delete"})
    }
  }
  const input = (event: Event) => {
    if (!admitted(event) || composing) return
    text(sink.value); sink.value = ""
  }
  const start = (event: CompositionEvent) => { commit(); if (admitted(event)) {composing = true;composition = ""} }
  const update = (event: CompositionEvent) => { if (admitted(event) && composing && event.data.length <= 16384) composition = event.data }
  const end = (event: CompositionEvent) => {
    if (!composing) return
    // Chrome does not mark the end of a composition as trusted when the input method commits it (é, 東京), nor when leaving
    // the page breaks it off. Only trusted events come this far, so what was composed last is what the person typed; it goes
    // out unless the focus leaves in the same moment.
    if (!event.isTrusted) {
      if (event.data !== composition) return
      composing = false; composition = ""; sink.value = ""
      committed = event.data; commitTimer = setTimeout(commit, 0)
      return
    }
    const stillFocused = ownsFocus()
    composing = false; composition = ""; sink.value = ""
    if (stillFocused) text(event.data)
  }
  const onSinkBlur = () => {
    if (!ownsFocus()) { committed = ""; clearTimeout(commitTimer) }
    if (!composing || ownsFocus()) return
    composing = false; composition = ""; sink.value = ""
  }
  const paste = (event: ClipboardEvent) => {
    commit()
    if (!admitted(event) || composing) return
    event.preventDefault(); text(event.clipboardData?.getData("text/plain") ?? null)
    sink.value = ""
  }
  const listeners: ReadonlyArray<readonly [string, EventListener]> = [
    ["keydown", keydown as EventListener],
    ["beforeinput", beforeinput as EventListener],
    ["input", input as EventListener],
    ["compositionstart", start as EventListener],
    ["compositionupdate", update as EventListener],
    ["compositionend", end as EventListener],
    ["paste", paste as EventListener],
  ]
  canvas.addEventListener("focus", focus)
  sink.addEventListener("blur", onSinkBlur)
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
    clearTimeout(commitTimer)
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
