// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { mirrorChordKey, mirrorPageShortcut } from "./page-shortcuts.js"

function key(k: string, mods: Partial<{ code: string; altKey: boolean; ctrlKey: boolean; metaKey: boolean; shiftKey: boolean; defaultPrevented: boolean; isComposing: boolean; keyCode: number }> = {}) {
  return {
    key: k,
    altKey: false,
    ctrlKey: false,
    metaKey: false,
    shiftKey: false,
    ...mods,
  }
}

test("mirrorPageShortcut forwards page formatting and editor chords on Linux/Windows and encodes mirror keys", () => {
  const pc = "Linux x86_64"
  const cases: ReadonlyArray<readonly [ReturnType<typeof key>, { kind: "key"; key: string; modifiers: number }, string]> = [
    [key("b", { ctrlKey: true }), { kind: "key", key: "b", modifiers: 2 }, "Ctrl+B"],
    [key("i", { ctrlKey: true }), { kind: "key", key: "i", modifiers: 2 }, "Ctrl+I"],
    [key("u", { ctrlKey: true }), { kind: "key", key: "u", modifiers: 2 }, "Ctrl+U"],
    [key("e", { ctrlKey: true }), { kind: "key", key: "e", modifiers: 2 }, "Ctrl+E"],
    [key("s", { ctrlKey: true }), { kind: "key", key: "s", modifiers: 2 }, "Ctrl+S"],
    [key("d", { ctrlKey: true }), { kind: "key", key: "d", modifiers: 2 }, "Ctrl+D"],
    [key("k", { ctrlKey: true }), { kind: "key", key: "k", modifiers: 2 }, "Ctrl+K"],
    [key("m", { ctrlKey: true }), { kind: "key", key: "m", modifiers: 2 }, "Ctrl+M"],
    [key("z", { ctrlKey: true }), { kind: "key", key: "z", modifiers: 2 }, "Ctrl+Z"],
    [key("y", { ctrlKey: true }), { kind: "key", key: "z", modifiers: 10 }, "Ctrl+Shift+Z"],
    [key("Z", { ctrlKey: true, shiftKey: true }), { kind: "key", key: "z", modifiers: 10 }, "Ctrl+Shift+Z"],
    [key("X", { ctrlKey: true, shiftKey: true }), { kind: "key", key: "x", modifiers: 10 }, "Ctrl+Shift+X"],
    [key("Enter", { ctrlKey: true }), { kind: "key", key: "Enter", modifiers: 2 }, "Ctrl+Enter"],
    [key("Enter", { ctrlKey: true, shiftKey: true }), { kind: "key", key: "Enter", modifiers: 10 }, "Ctrl+Shift+Enter"],
    [key("/", { ctrlKey: true }), { kind: "key", key: "/", modifiers: 2 }, "Ctrl+/"],
    [key("\\", { ctrlKey: true }), { kind: "key", key: "\\", modifiers: 2 }, "Ctrl+\\"],
    [key("[", { ctrlKey: true }), { kind: "key", key: "[", modifiers: 2 }, "Ctrl+["],
    [key("]", { ctrlKey: true }), { kind: "key", key: "]", modifiers: 2 }, "Ctrl+]"],
    [key("&", { code: "Digit7", ctrlKey: true, shiftKey: true }), { kind: "key", key: "7", modifiers: 10 }, "Ctrl+Shift+7"],
    [key("*", { code: "Digit8", ctrlKey: true, shiftKey: true }), { kind: "key", key: "8", modifiers: 10 }, "Ctrl+Shift+8"],
    [key("(", { code: "Digit9", ctrlKey: true, shiftKey: true }), { kind: "key", key: "9", modifiers: 10 }, "Ctrl+Shift+9"],
    [key(">", { code: "Period", ctrlKey: true, shiftKey: true }), { kind: "key", key: ".", modifiers: 10 }, "Ctrl+Shift+."],
    // Non-Latin layout fallback via physical KeyB code:
    [key("и", { code: "KeyB", ctrlKey: true }), { kind: "key", key: "b", modifiers: 2 }, "Ctrl+B"],
  ]
  for (const [ev, expected, wire] of cases) {
    const chord = mirrorPageShortcut(ev, pc)
    assert.deepEqual(chord, expected, wire)
    assert.equal(mirrorChordKey(chord!), wire)
  }
})

test("mirrorPageShortcut maps Cmd on macOS to Linux Ctrl chords and leaves Ctrl+letter for Cocoa/page", () => {
  const mac = "MacIntel"
  assert.deepEqual(mirrorPageShortcut(key("b", { metaKey: true }), mac), { kind: "key", key: "b", modifiers: 2 })
  assert.deepEqual(mirrorPageShortcut(key("i", { metaKey: true }), mac), { kind: "key", key: "i", modifiers: 2 })
  assert.deepEqual(mirrorPageShortcut(key("u", { metaKey: true }), mac), { kind: "key", key: "u", modifiers: 2 })
  assert.deepEqual(mirrorPageShortcut(key("z", { metaKey: true }), mac), { kind: "key", key: "z", modifiers: 2 })
  assert.deepEqual(mirrorPageShortcut(key("Z", { metaKey: true, shiftKey: true }), mac), { kind: "key", key: "z", modifiers: 10 })
  assert.deepEqual(mirrorPageShortcut(key("X", { metaKey: true, shiftKey: true }), mac), { kind: "key", key: "x", modifiers: 10 })
  assert.deepEqual(mirrorPageShortcut(key("k", { metaKey: true }), mac), { kind: "key", key: "k", modifiers: 2 })
  assert.deepEqual(mirrorPageShortcut(key("Enter", { metaKey: true }), mac), { kind: "key", key: "Enter", modifiers: 2 })
  // Ctrl+B on Mac is Cocoa backward-char, not bold; Meta+B on Linux is Super, not bold.
  assert.equal(mirrorPageShortcut(key("b", { ctrlKey: true }), mac), null)
  assert.equal(mirrorPageShortcut(key("b", { metaKey: true }), "Linux x86_64"), null)
  // Mac-reserved OS/browser/Chariox keys stay untouched:
  for (const ev of [
    key("m", { metaKey: true }), // macOS minimize
    key("h", { metaKey: true }), // macOS hide
    key("q", { metaKey: true }), // macOS quit
    key("y", { metaKey: true }), // Chrome history
    key(",", { metaKey: true }), // browser settings
    key("`", { metaKey: true }), // macOS window switcher
    key("[", { metaKey: true }), // browser back
    key("]", { metaKey: true }), // browser forward
    key("K", { metaKey: true, shiftKey: true }), // Chariox shortcutHelp
    key("Enter", { metaKey: true, shiftKey: true }), // Chariox maximizeWindow
    key(" ", { metaKey: true, shiftKey: true }), // Chariox carryAgent
    key("S", { metaKey: true, shiftKey: true }), // Chariox capture
    key("4", { code: "Digit4", metaKey: true, shiftKey: true }), // macOS screenshot
    key("b", { ctrlKey: true, metaKey: true }), // Chariox Control+Meta shell chord
  ]) {
    assert.equal(mirrorPageShortcut(ev, mac), null, JSON.stringify(ev))
  }
})

test("a Latin layout's own key is never replaced by the US key in the same place", () => {
  const pc = "Linux x86_64"
  for (const [name, ev] of [
    ["German Ctrl+-", key("-", { code: "Slash", ctrlKey: true })],
    ["German Ctrl++", key("+", { code: "BracketRight", ctrlKey: true })],
    ["German Ctrl+ü", key("ü", { code: "BracketLeft", ctrlKey: true })],
    ["German Ctrl+^", key("Dead", { code: "Backquote", ctrlKey: true })],
    ["French Ctrl+²", key("²", { code: "Backquote", ctrlKey: true })],
    ["Swedish Ctrl+§", key("§", { code: "Backquote", ctrlKey: true })],
    ["German Ctrl+Shift+6", key("&", { code: "Digit6", ctrlKey: true, shiftKey: true })],
    ["German Ctrl+Shift++", key("*", { code: "BracketRight", ctrlKey: true, shiftKey: true })],
    ["Dvorak Ctrl+V", key("v", { code: "Period", ctrlKey: true })],
    ["Dvorak Ctrl+W", key("w", { code: "Comma", ctrlKey: true })],
    ["Dvorak Ctrl+Shift+V", key("V", { code: "Period", ctrlKey: true, shiftKey: true })],
    ["Dvorak Ctrl+Shift+W", key("W", { code: "Comma", ctrlKey: true, shiftKey: true })],
  ] as const) assert.equal(mirrorPageShortcut(ev, pc), null, name)
  assert.deepEqual(mirrorPageShortcut(key("z", { code: "KeyY", ctrlKey: true }), pc), { kind: "key", key: "z", modifiers: 2 }, "German Ctrl+Z")
  assert.deepEqual(mirrorPageShortcut(key(".", { code: "KeyE", ctrlKey: true }), pc), { kind: "key", key: ".", modifiers: 2 }, "Dvorak Ctrl+.")
  assert.deepEqual(mirrorPageShortcut(key("/", { code: "Digit7", ctrlKey: true, shiftKey: true }), pc), { kind: "key", key: "7", modifiers: 10 }, "German Ctrl+Shift+7")
  assert.deepEqual(mirrorPageShortcut(key("ิ", { code: "KeyB", ctrlKey: true }), pc), { kind: "key", key: "b", modifiers: 2 }, "Thai key in the place of B")
  assert.deepEqual(mirrorPageShortcut(key("х", { code: "BracketLeft", ctrlKey: true }), pc), { kind: "key", key: "[", modifiers: 2 }, "Russian key in the place of [")
})

test("on macOS the Control chords for undo, redo, link and send still reach the page", () => {
  const mac = "MacIntel"
  for (const [k, shiftKey, expected] of [["z", false, "Ctrl+Z"], ["Z", true, "Ctrl+Shift+Z"], ["y", false, "Ctrl+Shift+Z"], ["k", false, "Ctrl+K"], ["Enter", false, "Ctrl+Enter"]] as const) {
    assert.equal(mirrorChordKey(mirrorPageShortcut(key(k, { ctrlKey: true, shiftKey }), mac)!), expected)
  }
  for (const k of ["b", "e", "a", "d"]) assert.equal(mirrorPageShortcut(key(k, { ctrlKey: true }), mac), null, `Ctrl+${k} moves the caret on a Mac`)
})

test("mirrorPageShortcut leaves Chariox shortcuts, browser-reserved keys, and native clipboard/selection alone", () => {
  const pc = "Linux x86_64"
  for (const ev of [
    // Native viewer editing / clipboard:
    key("a", { ctrlKey: true }),
    key("c", { ctrlKey: true }),
    key("v", { ctrlKey: true }),
    key("x", { ctrlKey: true }),
    key("V", { ctrlKey: true, shiftKey: true }),
    // Chariox capture and shell chords:
    key("S", { ctrlKey: true, shiftKey: true }),
    key("d", { altKey: true, shiftKey: true }),
    key("b", { ctrlKey: true, defaultPrevented: true }),
    // Browser reserved shortcuts:
    key("f", { ctrlKey: true }),
    key("g", { ctrlKey: true }),
    key("h", { ctrlKey: true }),
    key("j", { ctrlKey: true }),
    key("l", { ctrlKey: true }),
    key("n", { ctrlKey: true }),
    key("o", { ctrlKey: true }),
    key("p", { ctrlKey: true }),
    key("q", { ctrlKey: true }),
    key("r", { ctrlKey: true }),
    key("t", { ctrlKey: true }),
    key("w", { ctrlKey: true }),
    key("=", { ctrlKey: true }),
    key("-", { ctrlKey: true }),
    key("0", { ctrlKey: true }),
    key("1", { ctrlKey: true }),
    key("I", { ctrlKey: true, shiftKey: true }),
    key("J", { ctrlKey: true, shiftKey: true }),
    key("C", { ctrlKey: true, shiftKey: true }),
    key("R", { ctrlKey: true, shiftKey: true }),
    key("T", { ctrlKey: true, shiftKey: true }),
    key("N", { ctrlKey: true, shiftKey: true }),
    key("W", { ctrlKey: true, shiftKey: true }),
    // IME composition:
    key("b", { ctrlKey: true, isComposing: true }),
    key("Process", { ctrlKey: true, keyCode: 229 }),
  ]) {
    assert.equal(mirrorPageShortcut(ev, pc), null, JSON.stringify(ev))
  }
})
