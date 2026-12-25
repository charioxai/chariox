// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { browserKeyboardModifiersMinimumProtocol } from "@chariox/kernel-transport/multidomain-protocol"
import type { KernelBrowserInput } from "../kernel/kernel-types-kernel-browser.js"
import { bindBrowserCanvasInput } from "./canvas-text-input.js"

type FakeListener = (event: Record<string, unknown>) => void

function createFakeElement(ownerDocument: Record<string, unknown>) {
  const listeners = new Map<string, Set<FakeListener>>()
  const attrs = new Map<string, string>()
  const element = {
    ownerDocument,
    className: "",
    value: "",
    tabIndex: 0,
    spellcheck: true,
    isConnected: true,
    nextSibling: null as unknown,
    setAttribute(name: string, value: string) { attrs.set(name, value) },
    removeAttribute(name: string) { attrs.delete(name) },
    after(sibling: unknown) { element.nextSibling = sibling },
    focus() { ownerDocument.activeElement = element },
    blur() { if (ownerDocument.activeElement === element) ownerDocument.activeElement = null },
    remove() { element.isConnected = false },
    addEventListener(type: string, listener: FakeListener) {
      let set = listeners.get(type)
      if (!set) { set = new Set(); listeners.set(type, set) }
      set.add(listener)
    },
    removeEventListener(type: string, listener: FakeListener) {
      listeners.get(type)?.delete(listener)
    },
    dispatch(type: string, init: Record<string, unknown>) {
      let defaultPrevented = false
      const event = {
        type,
        isTrusted: true,
        altKey: false,
        ctrlKey: false,
        metaKey: false,
        shiftKey: false,
        isComposing: false,
        keyCode: 0,
        getModifierState: () => false,
        preventDefault() { defaultPrevented = true },
        get defaultPrevented() { return defaultPrevented },
        ...init,
      }
      for (const listener of listeners.get(type) ?? []) listener(event)
      return event
    },
  }
  return element
}

function setup(platform: string) {
  const doc: Record<string, unknown> = {
    activeElement: null,
    defaultView: { navigator: { platform } },
    createElement() { return createFakeElement(doc) },
  }
  const canvas = createFakeElement(doc)
  const sent: KernelBrowserInput[] = []
  const unbind = bindBrowserCanvasInput(
    canvas as unknown as HTMLCanvasElement,
    input => sent.push(input),
    browserKeyboardModifiersMinimumProtocol,
    true,
  )
  const sink = canvas.nextSibling as ReturnType<typeof createFakeElement>
  canvas.dispatch("focus", {})
  return { canvas, sink, sent, unbind }
}

test("bindBrowserCanvasInput lets macOS Option printable characters flow to beforeinput while keeping Option editing keys", () => {
  const { sink, sent, unbind } = setup("MacIntel")
  try {
    // Spanish/UK/German macOS Option+2 -> "@": keydown must not preventDefault or send an empty Alt chord.
    const keydown = sink.dispatch("keydown", { key: "@", altKey: true })
    assert.equal(keydown.defaultPrevented, false)
    assert.deepEqual(sent, [])

    const beforeinput = sink.dispatch("beforeinput", { inputType: "insertText", data: "@" })
    assert.equal(beforeinput.defaultPrevented, true)
    assert.deepEqual(sent, [{ kind: "text", text: "@" }])

    // Option+ArrowLeft (word navigation) and Option+Backspace (word delete) must still dispatch as key chords.
    const nav = sink.dispatch("keydown", { key: "ArrowLeft", altKey: true })
    assert.equal(nav.defaultPrevented, true)
    const del = sink.dispatch("keydown", { key: "Backspace", altKey: true })
    assert.equal(del.defaultPrevented, true)
    assert.deepEqual(sent.slice(1), [
      { kind: "key", key: "ArrowLeft", modifiers: 1 },
      { kind: "key", key: "Backspace", modifiers: 1 },
    ])
  } finally {
    unbind()
  }
})

test("bindBrowserCanvasInput lets AltGr printable characters flow to beforeinput on Linux/Windows while preserving Alt shortcuts", () => {
  const { sink, sent, unbind } = setup("Win32")
  try {
    // AltGr+E -> "€" (Windows synthesizes ctrlKey+altKey with AltGraph state).
    const altGr = sink.dispatch("keydown", {
      key: "€",
      altKey: true,
      ctrlKey: true,
      getModifierState: (state: string) => state === "AltGraph",
    })
    assert.equal(altGr.defaultPrevented, false)
    assert.deepEqual(sent, [])

    sink.dispatch("beforeinput", { inputType: "insertText", data: "€" })
    assert.deepEqual(sent, [{ kind: "text", text: "€" }])

    // Non-AltGr Alt+d on Windows/Linux remains a key chord (e.g. Chrome address-bar shortcut).
    const altShortcut = sink.dispatch("keydown", { key: "d", altKey: true })
    assert.equal(altShortcut.defaultPrevented, true)
    assert.deepEqual(sent[1], { kind: "key", key: "d", modifiers: 1 })
  } finally {
    unbind()
  }
})

test("bindBrowserCanvasInput ignores IME Process/keyCode 229 Enter keydowns so candidate confirmation does not submit", () => {
  const { sink, sent, unbind } = setup("Linux x86_64")
  try {
    const imeEnter = sink.dispatch("keydown", { key: "Enter", keyCode: 229, isComposing: false })
    assert.equal(imeEnter.defaultPrevented, false)
    assert.deepEqual(sent, [])

    const processKey = sink.dispatch("keydown", { key: "Process", keyCode: 229, isComposing: false })
    assert.equal(processKey.defaultPrevented, false)
    assert.deepEqual(sent, [])

    // Normal Enter still dispatches.
    const normalEnter = sink.dispatch("keydown", { key: "Enter", keyCode: 13, isComposing: false })
    assert.equal(normalEnter.defaultPrevented, true)
    assert.deepEqual(sent, [{ kind: "key", key: "Enter" }])
  } finally {
    unbind()
  }
})

test("bindBrowserCanvasInput maps macOS Cmd page shortcuts to Linux Ctrl chords and respects defaultPrevented", () => {
  const { sink, sent, unbind } = setup("MacIntel")
  try {
    const bold = sink.dispatch("keydown", { key: "b", code: "KeyB", metaKey: true })
    assert.equal(bold.defaultPrevented, true)
    const italic = sink.dispatch("keydown", { key: "i", code: "KeyI", metaKey: true })
    assert.equal(italic.defaultPrevented, true)
    const underline = sink.dispatch("keydown", { key: "u", code: "KeyU", metaKey: true })
    assert.equal(underline.defaultPrevented, true)
    assert.deepEqual(sent, [
      { kind: "key", key: "b", modifiers: 2 },
      { kind: "key", key: "i", modifiers: 2 },
      { kind: "key", key: "u", modifiers: 2 },
    ])

    // Already-handled Chariox/browser shortcut (defaultPrevented) is not re-sent.
    const prevented = sink.dispatch("keydown", { key: "b", code: "KeyB", metaKey: true, defaultPrevented: true })
    assert.equal(prevented.defaultPrevented, true)
    assert.equal(sent.length, 3)
  } finally {
    unbind()
  }
})

test("row 2099: a letter typed on the video reaches the page as a key press, as on the page copy; composed text stays text", () => {
  const { sink, sent, unbind } = setup("Win32")
  try {
    // Text inserted without a key press never reaches a page that listens for keys: a shortcut, a game, a player.
    for (const init of [{ key: "a" }, { key: "B", shiftKey: true }, { key: "1" }, { key: "?", shiftKey: true }]) {
      const event = sink.dispatch("keydown", init)
      assert.equal(event.defaultPrevented, true, `${init.key} is not sent a second time as text`)
    }
    assert.deepEqual(sent.splice(0), [{ kind: "key", key: "a" }, { kind: "key", key: "B" }, { kind: "key", key: "1" }, { kind: "key", key: "?" }])
    // Another layout or Caps Lock gives a character with other Shift keys than the US one the browser runs with. The
    // kernel adds the Shift its own keys need; with the person's, "/" (Shift+7 on a Spanish keyboard) would arrive as "?".
    for (const init of [{ key: "/", shiftKey: true }, { key: "1", shiftKey: true }, { key: "b", shiftKey: true }, { key: "!" }, { key: "C" }]) sink.dispatch("keydown", init)
    assert.deepEqual(sent.splice(0), [{ kind: "key", key: "/" }, { kind: "key", key: "1" }, { kind: "key", key: "b" }, { kind: "key", key: "!" }, { kind: "key", key: "C" }])
    // A letter with no key of its own, a dead key and an input method send what they compose, once.
    for (const init of [{ key: "é" }, { key: "Dead" }, { key: "Process", keyCode: 229 }]) assert.equal(sink.dispatch("keydown", init).defaultPrevented, false)
    sink.dispatch("beforeinput", { inputType: "insertText", data: "é" })
    assert.deepEqual(sent, [{ kind: "text", text: "é" }])
  } finally {
    unbind()
  }
})
