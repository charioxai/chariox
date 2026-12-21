// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The keys a browser, the operating system or an input method takes before or instead of the page, kept as data next to the shortcut table.
// The table test refuses any shortcut that is on this list. Keys are written as `shortcutFromKey` names them: Control, Alt, Shift, Meta, then the key.
//
// release "never": the page cannot cancel the key (or never sees it), so a shortcut on it can only close or open something in the browser.
// release "page": the browser or OS owns the command, but a page that cancels the key keeps it. A table shortcut may use one only if `pageKeysUsedOnPurpose` says why.
//
// Sources (read 2026-11-10): Chrome https://support.google.com/chrome/answer/157179, Edge
// https://support.microsoft.com/en-us/microsoft-edge/keyboard-shortcuts-in-microsoft-edge-50d3edab-30d9-c7e4-21ce-37fe2713cfad, Safari
// https://support.apple.com/guide/safari/keyboard-and-other-shortcuts-cpsh003/mac, Firefox https://support.mozilla.org/kb/keyboard-shortcuts-perform-firefox-tasks-quickly
// (the page refused automated reading; its Windows/Mac/Linux columns were taken from a mirror, https://tutorialtactic.com/blog/firefox-shortcuts/, and Firefox's Keyboard Shortcuts help),
// Apple "Mac keyboard shortcuts" (support.apple.com/102650), Microsoft "Windows keyboard shortcuts" (support.microsoft.com/windows/dcc61a57), GNOME and KDE default keybindings.
import { resetLookKeys } from "./reset-look-keys.js"

export type KeyRelease = "never" | "page"

export interface ReservedKey {
  readonly keys: string
  readonly release: KeyRelease
  readonly source: string
}

/** A chord written in any order, as the canonical text `shortcutFromKey` produces. */
export function canonicalChord(chord: string): string {
  // A trailing "+" is the plus key itself.
  const trailingPlus = chord.endsWith("++")
  const rawParts = (trailingPlus ? chord.slice(0, -2) : chord).split("+")
  let mods = 0
  const keys: string[] = []
  for (const part of rawParts) {
    if (part === "Control") mods |= 1
    else if (part === "Alt") mods |= 2
    else if (part === "Shift") mods |= 4
    else if (part === "Meta") mods |= 8
    else keys.push(part.length === 1 ? part.toUpperCase() : part)
  }
  if (trailingPlus) keys.push("+")
  const ordered: string[] = []
  if (mods & 1) ordered.push("Control")
  if (mods & 2) ordered.push("Alt")
  if (mods & 4) ordered.push("Shift")
  if (mods & 8) ordered.push("Meta")
  for (const key of keys) ordered.push(key)
  return ordered.join("+")
}

function keys(release: KeyRelease, source: string, ...chords: readonly string[]): ReservedKey[] {
  return chords.map(chord => ({ keys: canonicalChord(chord), release, source }))
}

const resetLookSource = "Chariox: Reset look, taken by the boot script before the shell; not rebindable"

const letters = [..."ABCDEFGHIJKLMNOPQRSTUVWXYZ"]
const digits = [..."0123456789"]

const mac: ReservedKey[] = [
  ...keys("never", "Chrome, Edge, Firefox, Safari: new window, new tab, close tab, close window, quit", "Meta+N", "Meta+T", "Meta+W", "Shift+Meta+W", "Meta+Q"),
  ...keys("never", "Chrome, Edge: new Incognito/InPrivate window; Firefox: undo close window; Safari: new private window", "Shift+Meta+N"),
  ...keys("never", "Chrome, Edge, Firefox, Safari: reopen closed tab", "Shift+Meta+T"),
  ...keys("never", "Firefox: new private window", "Shift+Meta+P"),
  ...keys("never", "Chrome, Firefox, Safari: previous/next tab", "Alt+Meta+ArrowLeft", "Alt+Meta+ArrowRight", "Control+Tab", "Control+Shift+Tab", "Shift+Meta+[", "Shift+Meta+]", "Control+Shift+PageUp", "Control+Shift+PageDown"),
  ...keys("never", "Chrome, Edge, Firefox, Safari: go to tab 1-9", ...digits.slice(1).map(digit => `Meta+${digit}`)),
  ...keys("never", "macOS: hide, hide others, minimize, minimize all, quit and log out, lock screen", "Meta+H", "Alt+Meta+H", "Meta+M", "Alt+Meta+M", "Shift+Meta+Q", "Control+Meta+Q"),
  ...keys("never", "macOS: Spotlight, Finder search, input source (also IME), emoji viewer", "Meta+Space", "Alt+Meta+Space", "Control+Space", "Control+Alt+Space", "Control+Meta+Space"),
  ...keys("never", "macOS: app switcher, window switcher, screenshots, force quit", "Meta+Tab", "Shift+Meta+Tab", "Meta+`", "Shift+Meta+`", "Shift+Meta+3", "Shift+Meta+4", "Shift+Meta+5", "Shift+Meta+6", "Alt+Meta+Escape"),
  ...keys("never", "macOS: Mission Control, App Exposé and Spaces", "Control+ArrowUp", "Control+ArrowDown", "Control+ArrowLeft", "Control+ArrowRight"),
  ...keys("never", "macOS and browsers: full screen toggle, Look Up, show or hide the Dock", "Control+Meta+F", "Control+Meta+D", "Alt+Meta+D"),
  ...keys("page", "Chrome, Safari: back and forward in history", "Meta+[", "Meta+]", "Meta+ArrowLeft", "Meta+ArrowRight"),
  ...keys("page", "Chrome, Edge, Firefox, Safari: Command+letter menu commands (find, print, save, reload, bookmark, address bar, zoom, history, view source)", ...letters.filter(letter => letter !== "W" && letter !== "N" && letter !== "T" && letter !== "Q" && letter !== "H" && letter !== "M").map(letter => `Meta+${letter}`)),
  ...keys("page", "Chrome, Edge, Firefox, Safari: settings, zoom", "Meta+,", "Meta+=", "Meta+-", "Meta+0"),
  ...keys("page", "Chrome, Edge, Firefox, Safari: bookmarks bar and manager, bookmark all tabs, reading list, Firefox bookmarks library", "Shift+Meta+B", "Alt+Meta+B", "Shift+Meta+D", "Shift+Meta+O", "Control+Meta+1", "Control+Meta+2", "Control+Meta+R"),
  ...keys("page", "Chrome, Edge, Safari, Firefox: history, home page, downloads", "Shift+Meta+H", "Shift+Meta+J", "Shift+Meta+Y", "Alt+Meta+L", "Alt+Meta+J"),
  ...keys("page", "Chrome, Edge, Firefox, Safari: developer tools, console, inspect, view source, page setup, caches", "Alt+Meta+I", "Alt+Meta+U", "Alt+Meta+C", "Shift+Meta+C", "Alt+Meta+K", "Alt+Meta+P", "Alt+Meta+E", "Alt+Meta+Z", "Alt+Meta+G", "Alt+Meta+S", "Alt+Meta+T", "Alt+Meta+W", "Alt+Meta+R", "Alt+Meta+F"),
  ...keys("page", "Chrome: split view, focus dialogs, tab search, presentation mode (Shift+Command+F), Command+Option+arrows; Edge: sidebar search, read aloud, profile; Safari: sidebar, reader, reload from origin (Option+Command+R)", "Alt+Meta+N", "Alt+Meta+ArrowUp", "Alt+Meta+ArrowDown", "Alt+Shift+Meta+A", "Alt+Shift+Meta+I", "Shift+Meta+A", "Shift+Meta+E", "Shift+Meta+U", "Shift+Meta+L", "Shift+Meta+R", "Shift+Meta+G", "Shift+Meta+V", "Shift+Meta+M", "Shift+Meta+Z", "Shift+Meta+I", "Shift+Meta+F", "Shift+Meta+Delete"),
  ...keys("page", "Safari, Chrome: scroll to the top and bottom; macOS Cocoa text fields: caret to the document start and end, selection by line and document", "Meta+ArrowUp", "Meta+ArrowDown", "Shift+Meta+ArrowUp", "Shift+Meta+ArrowDown", "Shift+Meta+ArrowLeft", "Shift+Meta+ArrowRight"),
  ...keys("page", "macOS Cocoa text editing: caret and selection by word", "Alt+ArrowLeft", "Alt+ArrowRight", "Alt+Shift+ArrowLeft", "Alt+Shift+ArrowRight"),
  ...keys("never", resetLookSource, resetLookKeys.mac),
]

const pc: ReservedKey[] = [
  ...keys("never", "Chrome, Edge, Firefox: new window, new tab, close tab, close window, tab switching", "Control+N", "Control+T", "Control+W", "Control+F4", "Control+Shift+N", "Control+Shift+T", "Control+Shift+W", "Control+Tab", "Control+Shift+Tab", "Control+PageUp", "Control+PageDown", "Control+Shift+PageUp", "Control+Shift+PageDown"),
  ...keys("never", "Chrome, Edge, Firefox: go to tab 1-9", ...digits.slice(1).map(digit => `Control+${digit}`)),
  ...keys("never", "Windows and Linux desktops: close window, window menu, window switchers, task manager", "Alt+F4", "Alt+Space", "Alt+Tab", "Alt+Shift+Tab", "Alt+Escape", "Alt+Shift+Escape", "Control+Escape", "Control+Shift+Escape", "Control+Alt+Delete"),
  ...keys("never", "Windows and Linux desktops: input method and layout switch", "Control+Space", "Control+Shift+Space"),
  ...keys("never", "Linux desktops (GNOME, KDE): run, menu, window and workspace keys", "Alt+F1", "Alt+F2", "Alt+F3", "Alt+F5", "Alt+F6", "Alt+F7", "Alt+F8", "Alt+F9", "Alt+F10", "Alt+F11", "Alt+F12", "Alt+`"),
  ...keys("page", "Chrome, Edge, Firefox: back, forward, home", "Alt+ArrowLeft", "Alt+ArrowRight", "Alt+Home"),
  ...keys("page", "Chrome, Edge, Firefox: Ctrl+letter menu commands (find, print, save, reload, bookmark, history, downloads, address bar, view source, zoom)", ...letters.filter(letter => !"NTW".includes(letter)).map(letter => `Control+${letter}`)),
  ...keys("page", "Chrome, Edge, Firefox: Ctrl+Shift+letter (bookmarks bar and manager, developer tools, console, profile, tab search, incognito/private, reload, find, downloads, Firefox library and add-ons)", ...[..."ABCDEGHIJKLMOPQRSUVYZ"].map(letter => `Control+Shift+${letter}`), "Control+Shift+Delete"),
  ...keys("page", "Chrome, Edge, Firefox: Alt menus, address bar, focus toolbar and bookmarks bar, feedback, focus dialogs, split view", "Alt+F", "Alt+E", "Alt+D", "Alt+Shift+T", "Alt+Shift+B", "Alt+Shift+I", "Alt+Shift+A", "Alt+Shift+N"),
  ...keys("page", "Firefox on Windows and Linux: Alt+1 to Alt+8 switch tabs", ...digits.slice(1, 9).map(digit => `Alt+${digit}`)),
  ...keys("page", "Chrome, Edge, Firefox: zoom, F-keys (help, find, address bar, reload, caret browsing, full screen, developer tools)", "Control+=", "Control+-", "Control+0", "F1", "F3", "F5", "F6", "F7", "F10", "F11", "F12"),
  ...keys("page", "Windows and Linux text editing: caret and selection by word and paragraph", "Control+ArrowLeft", "Control+ArrowRight", "Control+Home", "Control+End", "Control+Shift+ArrowLeft", "Control+Shift+ArrowRight", "Control+Shift+ArrowUp", "Control+Shift+ArrowDown", "Control+Backspace", "Control+Delete", "Alt+Backspace"),
  ...keys("never", resetLookSource, resetLookKeys.pc),
]

/** The reserved keys of each OS; Windows and Linux share one column of the shortcut table. */
export const reservedKeys = { mac, pc } as const satisfies Record<"mac" | "pc", readonly ReservedKey[]>

/** Whole families of chords that are reserved however the key is spelled. */
export const reservedModifierSets = {
  mac: [
    { modifiers: ["Alt"], source: "Option on its own types characters (Option+letter composes accents and symbols); a Mac chord needs Command or Control." },
    { modifiers: ["Alt", "Shift"], source: "Option+Shift types characters in text fields." },
    { modifiers: ["Shift"], source: "Shift on its own is ordinary typing." },
  ],
  pc: [
    { modifiers: ["Meta"], source: "The Windows or Super key belongs to the OS shell and cannot be read by a page." },
    { modifiers: ["Control", "Alt"], source: "Control+Alt is AltGr, which types characters on many layouts (German, Polish, Czech, Spanish, French...); Linux desktops also use it for workspaces." },
    { modifiers: ["Shift"], source: "Shift on its own is ordinary typing." },
  ],
} as const

/** A reserved key a shortcut may still use, because a person asked for it or the page owns the key in that place. Each entry needs a reason. */
export const pageKeysUsedOnPurpose: Record<"mac" | "pc", Readonly<Record<string, string>>> = {
  mac: {
    "Meta+K": "The command center on Command+K is what Slack, Linear and GitHub use; Firefox's search bar on it is released to the page.",
    "Meta+ArrowLeft": "Previous agent in Room: the Room pane round and the owner chose Command+Left and Right; the browser goes back only when the page does not cancel the key.",
    "Meta+ArrowRight": "Next agent in Room: same as Command+Left.",
    "Meta+ArrowUp": "Previous window in the Desk: the owner chose Command+Up and Down (12:30Z); the browser scrolls to the top only when the page does not cancel the key.",
    "Meta+ArrowDown": "Next window in the Desk: same as Command+Up.",
    "Shift+Meta+ArrowUp": "Previous tab in the window: selecting to the document start in a text field stays a text field's job only when the shell lets it; the shell owns it everywhere (existing, kept).",
    "Shift+Meta+ArrowDown": "Next tab in the window: same as Shift+Command+Up.",
    "Shift+Meta+ArrowLeft": "Previous Desk: existing key, the shell owns it.",
    "Shift+Meta+ArrowRight": "Next Desk: existing key, the shell owns it.",
  },
  pc: {
    "Control+K": "The command center on Ctrl+K is what Slack, Linear and GitHub use; Chrome and Firefox release it to the page.",
    "Control+Shift+ArrowLeft": "Move the floating window: the shell lets text fields keep the chord, so it moves the window outside a text field.",
    "Control+Shift+ArrowRight": "Move the floating window: same as Ctrl+Shift+Left.",
    "Control+Shift+ArrowUp": "Move the floating window: same as Ctrl+Shift+Left.",
    "Control+Shift+ArrowDown": "Move the floating window: same as Ctrl+Shift+Left.",
  },
}
