// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Keyboard shortcut bindings: the one table of keys per OS, how a key press names its binding, and rebinding.

import type { KeyFacts } from "./keyboard-routing.js"
import { resetLookKeys } from "./reset-look-keys.js"

/** The operating system whose keys the shortcut list shows and the shell listens for; Windows and Linux share one column. */
export type KeyPlatform = "mac" | "windows" | "linux"

export interface PlatformFacts {
  readonly platform?: string
  readonly userAgent?: string
  /** `navigator.userAgentData.platform` where the browser has it. */
  readonly userAgentDataPlatform?: string
}

/** Reads the OS from the browser's facts. Run it once at start: the answer cannot change while the page lives. */
export function detectKeyPlatform(facts: PlatformFacts): KeyPlatform {
  const text = `${facts.userAgentDataPlatform ?? ""} ${facts.platform ?? ""} ${facts.userAgent ?? ""}`
  if (/mac|iphone|ipad|ipod/i.test(text)) return "mac"
  if (/win/i.test(text)) return "windows"
  return "linux"
}

interface ShortcutRow {
  readonly label: string
  /** Command is Meta. */
  readonly mac: string
  /** Windows and Linux: no Meta (the Windows key belongs to the OS) and no Control+Alt (AltGr types characters). Digits and punctuation are read by key position (`event.code`), so every layout types the same chord. */
  readonly pc: string
}

/**
 * Every shortcut, once: its words, its keys on macOS and its keys on Windows and Linux, in the order the shortcut list
 * shows them. Every action a window, pane or view header offers has a row here.
 *
 * No key here is one that a browser or the OS reserves: `reserved-keys.ts` lists them with their sources and
 * `shortcut-table.test.ts` fails any row on that list. The families, and where each key comes from:
 *  - macOS Control+Command+key: Chrome, Edge, Firefox and Safari put their commands on Command, Shift+Command and
 *    Option+Command. They use Control+Command only for full screen (F), Look Up (D), lock screen (Q), Safari's sidebars (1, 2)
 *    and responsive design mode (R), and macOS keeps Control+Command+Space for emoji. None of those is used here.
 *  - Windows and Linux Alt+Shift+key: Chrome and Edge keep Alt+Shift+A, B, I, N and T, so those letters are never used. Windows and Linux
 *    switch the input language on Alt+Shift pressed and released alone, which a chord with a third key does not trigger.
 *  - Windows and Linux Alt+Shift with a digit, punctuation, arrow, Home, End or Page key: no browser, Windows or common Linux desktop key.
 *  - Control+K (command center): released to the page by Chrome, Edge and Firefox, and used the same way by Slack, Linear and GitHub.
 */
export const shortcutTable = {
  // Shift+Command+Space is not Spotlight (Command+Space), Finder search (Option+Command+Space) or the input source (Control+Space).
  carryAgent: { label: "Open or collapse the carried agent", mac: "Shift+Meta+Space", pc: "Alt+Shift+C" },
  // Command+K and Control+K: see pageKeysUsedOnPurpose.
  commandCenter: { label: "Command center", mac: "Meta+K", pc: "Control+K" },
  // Command+Left/Right and Command+Up/Down are the owner's choice for moving between agents and windows (the browser goes back or scrolls only when the page leaves the key alone).
  previousRoomPane: { label: "Previous agent in Room", mac: "Meta+ArrowLeft", pc: "Alt+Shift+ArrowLeft" },
  nextRoomPane: { label: "Next agent in Room", mac: "Meta+ArrowRight", pc: "Alt+Shift+ArrowRight" },
  previousDeskWindow: { label: "Previous window in Desk", mac: "Meta+ArrowUp", pc: "Control+ArrowUp" },
  nextDeskWindow: { label: "Next window in Desk", mac: "Meta+ArrowDown", pc: "Control+ArrowDown" },
  // Shift+Command+arrows: the owner's existing Desk and tab keys. No browser or macOS command is on them; text fields select with them, and the shell takes them first.
  previousWindowTab: { label: "Previous tab in window", mac: "Shift+Meta+ArrowUp", pc: "Alt+PageUp" },
  nextWindowTab: { label: "Next tab in window", mac: "Shift+Meta+ArrowDown", pc: "Alt+PageDown" },
  previousDesk: { label: "Previous Desk", mac: "Shift+Meta+ArrowLeft", pc: "Alt+Shift+PageUp" },
  nextDesk: { label: "Next Desk", mac: "Shift+Meta+ArrowRight", pc: "Alt+Shift+PageDown" },
  // Control+Command+letter, below: free in every browser and in macOS (G B T E Z C M O W N S J L A P I [ ]).
  deskOverview: { label: "Desks", mac: "Control+Meta+G", pc: "Alt+Shift+D" },
  toggleDock: { label: "Hide dock", mac: "Control+Meta+B", pc: "Alt+Shift+S" },
  toggleTopBar: { label: "Toggle fixed top bar", mac: "Control+Meta+T", pc: "Alt+Shift+H" },
  toggleHeaders: { label: "Show or hide window, pane and view headers", mac: "Control+Meta+E", pc: "Alt+Shift+E" },
  toggleFullscreen: { label: "Full screen", mac: "Control+Meta+Z", pc: "Alt+Shift+F" },
  newRoom: { label: "New Room", mac: "Control+Meta+C", pc: "Alt+Shift+R" },
  minimizeWindow: { label: "Minimize focused window", mac: "Control+Meta+M", pc: "Alt+Shift+M" },
  // Shift+Command+Enter and Alt+Shift+Enter: only the address bar uses them, and the shell takes the key before the Prompt bar sends.
  maximizeWindow: { label: "Maximize or restore focused window", mac: "Shift+Meta+Enter", pc: "Alt+Shift+Enter" },
  popOutWindow: { label: "Open focused window in a browser tab", mac: "Control+Meta+O", pc: "Alt+Shift+O" },
  closeWindow: { label: "Close focused window", mac: "Control+Meta+W", pc: "Alt+Shift+W" },
  addDesk: { label: "New Desk", mac: "Control+Meta+N", pc: "Alt+Shift+`" },
  closeWindowTab: { label: "Close tab in window", mac: "Control+Meta+S", pc: "Alt+Shift+X" },
  arrangeWindowTabs: { label: "Arrange tabs in window", mac: "Control+Meta+J", pc: "Alt+Shift+J" },
  // Option+Shift+Command+arrows and D: no browser or macOS command is known on them.
  moveTabToPreviousWindow: { label: "Move tab to the previous window", mac: "Alt+Shift+Meta+ArrowUp", pc: "Alt+Shift+Y" },
  moveTabToNextWindow: { label: "Move tab to the next window", mac: "Alt+Shift+Meta+ArrowDown", pc: "Alt+Shift+U" },
  detachWindowTab: { label: "Move tab to a window of its own", mac: "Alt+Shift+Meta+D", pc: "Alt+Shift+G" },
  moveWindowEarlier: { label: "Move window earlier in the tiling", mac: "Control+Meta+[", pc: "Alt+Shift+Home" },
  moveWindowLater: { label: "Move window later in the tiling", mac: "Control+Meta+]", pc: "Alt+Shift+End" },
  toggleFloatWindow: { label: "Float or tile focused window", mac: "Control+Meta+L", pc: "Alt+Shift+L" },
  // Control+Command+arrows move a floating window and Control+Shift+Command+arrows resize it. Windows and Linux move it with Control+Shift+arrows (text selection in a text field, which keeps them there) and resize it with Alt+Shift+punctuation.
  floatLeft: { label: "Move floating window left", mac: "Control+Meta+ArrowLeft", pc: "Control+Shift+ArrowLeft" },
  floatRight: { label: "Move floating window right", mac: "Control+Meta+ArrowRight", pc: "Control+Shift+ArrowRight" },
  floatUp: { label: "Move floating window up", mac: "Control+Meta+ArrowUp", pc: "Control+Shift+ArrowUp" },
  floatDown: { label: "Move floating window down", mac: "Control+Meta+ArrowDown", pc: "Control+Shift+ArrowDown" },
  floatNarrower: { label: "Make floating window narrower", mac: "Control+Shift+Meta+ArrowLeft", pc: "Alt+Shift+-" },
  floatWider: { label: "Make floating window wider", mac: "Control+Shift+Meta+ArrowRight", pc: "Alt+Shift+=" },
  floatShorter: { label: "Make floating window shorter", mac: "Control+Shift+Meta+ArrowUp", pc: "Alt+Shift+[" },
  floatTaller: { label: "Make floating window taller", mac: "Control+Shift+Meta+ArrowDown", pc: "Alt+Shift+]" },
  toggleRoomOverview: { label: "Show all agents or return to the canvas", mac: "Alt+Meta+O", pc: "Alt+Shift+2" },
  agentSettings: { label: "Open the agent's settings", mac: "Control+Meta+P", pc: "Alt+Shift+P" },
  toggleRoomPanesFullscreen: { label: "Full screen for the agent panes", mac: "Control+Meta+U", pc: "Alt+Shift+3" },
  focusPaneAbove: { label: "Focus the pane above in a stack", mac: "Control+Meta+I", pc: "Alt+ArrowUp" },
  focusPaneBelow: { label: "Focus the pane below in a stack", mac: "Control+Meta+K", pc: "Alt+ArrowDown" },
  cycleColumnWidth: { label: "Cycle the focused column's width: 1/3, 1/2, 2/3, Full", mac: "Control+Meta+V", pc: "Alt+Shift+1" },
  moveColumnLeft: { label: "Move the focused column left", mac: "Control+Meta+-", pc: "Alt+Shift+;" },
  moveColumnRight: { label: "Move the focused column right", mac: "Control+Meta+=", pc: "Alt+Shift+'" },
  stackIntoLeft: { label: "Stack the focused pane into the column on its left, or pull it out to the left", mac: "Alt+Shift+Meta+ArrowLeft", pc: "Alt+Shift+/" },
  stackIntoRight: { label: "Stack the focused pane into the column on its right, or pull it out to the right", mac: "Alt+Shift+Meta+ArrowRight", pc: "Alt+Shift+ArrowUp" },
  hidePane: { label: "Hide the focused agent's pane", mac: "Control+Meta+H", pc: "Alt+Shift+ArrowDown" },
  newPane: { label: "Create an agent, in a pane right of the focused one", mac: "Control+Meta+X", pc: "Alt+Shift+4" },
  previousView: { label: "Previous view in Room", mac: "Control+Meta+,", pc: "Alt+Shift+," },
  nextView: { label: "Next view in Room", mac: "Control+Meta+.", pc: "Alt+Shift+." },
  // Control+Command+digits 5 to 0: Safari uses only 1 and 2.
  toggleRoomPanel: { label: "Collapse or expand the Room panel", mac: "Control+Meta+5", pc: "Alt+Shift+5" },
  openRoomView: { label: "Open a view in Room", mac: "Control+Meta+6", pc: "Alt+Shift+6" },
  closeView: { label: "Close view", mac: "Control+Meta+8", pc: "Alt+Shift+8" },
  arrangeViews: { label: "Arrange views", mac: "Control+Meta+9", pc: "Alt+Shift+9" },
  toggleViewsFullscreen: { label: "Full screen for the secondary views", mac: "Control+Meta+0", pc: "Alt+Shift+0" },
  returnCarried: { label: "Return the carried agent to its pane", mac: "Control+Meta+7", pc: "Alt+Shift+7" },
  // Shift+Command+K: no browser or macOS command.
  shortcutHelp: { label: "Keyboard shortcuts", mac: "Shift+Meta+K", pc: "Alt+Shift+K" },
  // Control+Command+A (macOS) and Alt+Shift+Q (Windows/Linux): free in every browser and OS.
  focusPrompt: { label: "Focus Prompt", mac: "Control+Meta+A", pc: "Alt+Shift+Q" },
} as const satisfies Record<string, ShortcutRow>

export type ShortcutAction = keyof typeof shortcutTable
export type ShortcutBindings = Record<ShortcutAction, string>

/** The keys each action has on this OS before the person changes any. */
export function defaultShortcutBindings(platform: KeyPlatform): ShortcutBindings {
  const column = platform === "mac" ? "mac" : "pc"
  return Object.fromEntries(Object.entries(shortcutTable).map(([action, row]) => [action, row[column]])) as ShortcutBindings
}

/** What each action does, in the words the shortcut list shows and in the order it lists them. */
export const shortcutLabels = Object.fromEntries(Object.entries(shortcutTable).map(([action, row]) => [action, row.label])) as Record<ShortcutAction, string>

const macSymbols: Record<string, string> = { Meta: "⌘", Shift: "⇧", Alt: "⌥", Control: "⌃", ArrowUp: "↑", ArrowDown: "↓", ArrowLeft: "←", ArrowRight: "→", Enter: "↩" }
const pcWords: Record<string, string> = { Control: "Ctrl", ArrowUp: "↑", ArrowDown: "↓", ArrowLeft: "←", ArrowRight: "→", PageUp: "Page Up", PageDown: "Page Down" }
const modifierOrder = ["Control", "Alt", "Shift", "Meta"]

/** A binding as this OS writes it: macOS symbols in the order Control, Option, Shift, Command; Windows and Linux names joined by plus. `compact` is the tooltip's tighter form. */
export function formatShortcut(binding: string, platform: KeyPlatform, style: "list" | "compact" = "list"): string {
  const parts = binding.split("+")
  const ordered = [...modifierOrder.filter(part => parts.includes(part)), ...parts.filter(part => !modifierOrder.includes(part))]
  if (platform === "mac") return ordered.map(part => macSymbols[part] ?? (part.length === 1 ? part.toUpperCase() : part)).join(style === "compact" ? "" : " ")
  return ordered.map(part => pcWords[part] ?? (part.length === 1 ? part.toUpperCase() : part)).join(style === "compact" ? "+" : " + ")
}

/** The defaults of this OS with the person's own bindings over them. */
export function restoredShortcutBindings(platform: KeyPlatform, saved: Partial<Record<string, string>> = {}): ShortcutBindings {
  return Object.fromEntries(Object.entries(defaultShortcutBindings(platform)).map(([action, binding]) => [action, saved[action] ?? binding])) as ShortcutBindings
}

/** Punctuation is named by its position on the keyboard, so Shift and Option do not change which chord is meant. */
const positionKeys: Record<string, string> = { Minus: "-", Equal: "=", BracketLeft: "[", BracketRight: "]", Comma: ",", Period: ".", Slash: "/", Semicolon: ";", Quote: "'", Backslash: "\\", Backquote: "`" }

const modifierKeys = new Set(["Control", "Alt", "Shift", "Meta"])
const keyLetterRe = /^Key([A-Z])$/
const digitKeyRe = /^Digit(\d)$/

/** The binding text for a key press, such as `Shift+Meta+ArrowLeft`, or null for a bare modifier. */
export function shortcutFromKey(event: KeyFacts): string | null {
  const key = event.key
  if (key === undefined || modifierKeys.has(key)) return null
  const parts: string[] = []
  if (event.ctrlKey) parts.push("Control")
  if (event.altKey) parts.push("Alt")
  if (event.shiftKey) parts.push("Shift")
  if (event.metaKey) parts.push("Meta")
  const letter = event.code?.match(keyLetterRe)?.[1] ?? event.code?.match(digitKeyRe)?.[1] ?? (event.code ? positionKeys[event.code] : undefined)
  parts.push(event.code === "Space" || key === " " ? "Space" : letter ?? (key.length === 1 ? key.toUpperCase() : key))
  return parts.join("+")
}

const actionByBindingCache = new WeakMap<ShortcutBindings, Map<string, ShortcutAction>>()
function actionByBinding(bindings: ShortcutBindings): Map<string, ShortcutAction> {
  let index = actionByBindingCache.get(bindings)
  if (!index) {
    index = new Map()
    for (const action of Object.keys(bindings) as ShortcutAction[]) {
      const binding = bindings[action]
      if (!index.has(binding)) index.set(binding, action)
    }
    actionByBindingCache.set(bindings, index)
  }
  return index
}

export function actionForKey(event: KeyFacts, bindings: ShortcutBindings): ShortcutAction | null {
  const pressed = shortcutFromKey(event)
  if (pressed === null) return null
  return actionByBinding(bindings).get(pressed) ?? null
}

export type Rebinding =
  | { readonly kind: "rebound"; readonly bindings: ShortcutBindings }
  | { readonly kind: "refused"; readonly reason: string }

/** A new binding needs a modifier, so typing never triggers it, and must not take another action's keys. */
export function rebindShortcut(bindings: ShortcutBindings, action: ShortcutAction, binding: string): Rebinding {
  const parts = binding.split("+")
  const modifiers = parts.slice(0, -1)
  if (modifiers.length === 0 || !modifiers.every(part => modifierKeys.has(part)) || modifierKeys.has(parts.at(-1)!)) {
    return { kind: "refused", reason: "A shortcut needs a modifier key (Control, Alt or Meta) and one other key." }
  }
  if (modifiers.every(part => part === "Shift")) return { kind: "refused", reason: "Shift alone is not enough, because it is part of ordinary typing. Add Control, Alt or Meta." }
  if (binding === resetLookKeys.mac || binding === resetLookKeys.pc) return { kind: "refused", reason: `${binding} is Reset look, which always brings back the default theme and cannot be changed.` }
  const taken = (Object.keys(bindings) as ShortcutAction[]).find(other => other !== action && bindings[other] === binding)
  if (taken) return { kind: "refused", reason: `${binding} already runs "${shortcutLabels[taken]}".` }
  return { kind: "rebound", bindings: { ...bindings, [action]: binding } }
}
