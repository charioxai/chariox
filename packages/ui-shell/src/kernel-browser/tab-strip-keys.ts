// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KeyboardEvent } from "react"

export type BrowserTabShortcut = "new" | "close" | "next" | "prev"

/** Dispatched by the mirrored page surface when a browser tab shortcut is pressed inside the page iframe. */
export const browserTabShortcutEvent = "kernel-browser-tab-shortcut"

type TabShortcutEvent = Pick<KeyboardEvent, "key" | "ctrlKey" | "metaKey" | "altKey" | "shiftKey"> & {
  isComposing?: boolean
  keyCode?: number
  nativeEvent?: { isComposing?: boolean; keyCode?: number }
}

function isImeComposing(event: { key?: string; isComposing?: boolean; keyCode?: number; nativeEvent?: { isComposing?: boolean; keyCode?: number } }): boolean {
  return Boolean(event.isComposing || event.nativeEvent?.isComposing || event.key === "Process" || event.keyCode === 229 || event.nativeEvent?.keyCode === 229)
}

/** Chrome-style browser tab shortcuts: Ctrl/Cmd+T (new tab), Ctrl/Cmd+W (close tab), Ctrl+Tab / Ctrl+Shift+Tab, Ctrl+PageDown / Ctrl+PageUp, and macOS Cmd+Option+Arrow / Cmd+Shift+]/[ (switch tabs). */
export function browserTabShortcut(event: TabShortcutEvent): BrowserTabShortcut | null {
  if (isImeComposing(event)) return null
  const mac = /Mac|iPhone|iPad/.test(globalThis.window?.navigator.platform ?? "")
  if (mac && event.metaKey && event.altKey && !event.ctrlKey && !event.shiftKey) {
    if (event.key === "ArrowRight") return "next"
    if (event.key === "ArrowLeft") return "prev"
    return null
  }
  if (event.altKey) return null
  if (event.ctrlKey && !event.metaKey) {
    if (event.key === "Tab") return event.shiftKey ? "prev" : "next"
    if (!event.shiftKey && event.key === "PageDown") return "next"
    if (!event.shiftKey && event.key === "PageUp") return "prev"
  }
  if (mac && event.metaKey && event.shiftKey && !event.ctrlKey) {
    if (event.key === "]" || event.key === "}") return "next"
    if (event.key === "[" || event.key === "{") return "prev"
  }
  const primary = mac ? event.metaKey && !event.ctrlKey : event.ctrlKey && !event.metaKey
  if (primary && !event.shiftKey) {
    const key = event.key.toLowerCase()
    if (key === "t") return "new"
    if (key === "w") return "close"
  }
  return null
}

/** WAI-ARIA tabs with a roving tabindex: the arrows, Home and End move focus between the tabs; Delete closes the focused one. */
export function tabStripKey(event: KeyboardEvent<HTMLElement>, close: (tabId: string) => void): void {
  if (isImeComposing(event) || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return
  const tabs = [...event.currentTarget.querySelectorAll<HTMLButtonElement>('[role="tab"]:not(:disabled)')]
  const at = tabs.indexOf(event.target as HTMLButtonElement)
  if (at < 0) return
  if (event.key === "Delete") {
    const tabId = tabs[at]!.dataset.tabId
    if (!tabId) return
    event.preventDefault(); (tabs[at + 1] ?? tabs[at - 1])?.focus(); close(tabId)
    return
  }
  const next = event.key === "ArrowRight" ? at + 1 : event.key === "ArrowLeft" ? at - 1 : event.key === "Home" ? 0 : event.key === "End" ? tabs.length - 1 : null
  if (next === null) return
  event.preventDefault(); tabs[(next + tabs.length) % tabs.length]!.focus()
}
