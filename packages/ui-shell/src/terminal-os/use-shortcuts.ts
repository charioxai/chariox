// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The person's shortcut bindings, and the one key listener that runs them.
// Every binding carries a modifier, so typing in the Prompt bar never fires one.
import { useCallback, useEffect, useRef, useState } from "react"

import type { ClientStorage } from "@chariox/terminal-domain"
import {
  activeDesk, actionForKey, type KeyPlatform, loadShortcutBindings, rebindShortcut, runDeskShortcut, saveShortcutBindings,
  type ShellPrincipal, type ShellShortcutAction, type ShellState, type ShortcutAction, type ShortcutBindings,
} from "@chariox/terminal-os-model"

/** Every shortcut the shell itself runs, so a new one cannot be bound without something to do. */
export type ShellShortcutHandlers = Record<ShellShortcutAction, () => void>

export type Rebind = { readonly rebound: true } | { readonly rebound: false; readonly reason: string }

export type Shortcuts = {
  readonly bindings: ShortcutBindings
  readonly rebind: (action: ShortcutAction, binding: string) => Rebind
}

export function useShortcuts(args: {
  readonly storage: ClientStorage
  readonly platform: KeyPlatform
  readonly principal: ShellPrincipal
  readonly state: ShellState
  readonly change: (update: (state: ShellState) => ShellState) => void
  readonly handlers: ShellShortcutHandlers
  readonly onCloseWindow: (windowId: string) => void
  readonly onWindowFocus?: () => void
  /** An overlay that takes the keyboard (a rebinding capture) turns the shortcuts off. */
  readonly suspended: boolean
}): Shortcuts {
  const { storage, platform, principal, state, change, handlers, suspended, onWindowFocus, onCloseWindow } = args
  const [bindings, setBindings] = useState(() => loadShortcutBindings(storage, principal, platform))
  const latest = useRef({ bindings, handlers, suspended, state, onWindowFocus, onCloseWindow })
  latest.current = { bindings, handlers, suspended, state, onWindowFocus, onCloseWindow }
  // A shortcut that selects another window or tab leaves the browser's focus behind on the old one, so the next key would act there.
  const pendingFocus = useRef<{ readonly windowId: string; readonly tabChanged: boolean } | null>(null)
  useEffect(() => {
    const pending = pendingFocus.current
    if (pending === null) return
    pendingFocus.current = null
    const frame = [...document.querySelectorAll<HTMLElement>("[data-window-id]")].find(candidate => candidate.dataset.windowId === pending.windowId)
    if (!frame || (!pending.tabChanged && frame.contains(document.activeElement))) return
    ;(frame.querySelector<HTMLElement>('[data-action="select-tab"][aria-current="true"]') ?? frame).focus()
  }, [state])

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      const { bindings: current, handlers: shell, suspended: off, state: shown } = latest.current
      if (off || event.defaultPrevented || event.isComposing) return
      const action = actionForKey(event, current)
      if (action === null) return
      const target = event.target as HTMLElement | null
      // A terminal screen owns the keyboard: its programs use the same chords (Ctrl-W in vim, Alt-arrows in a shell).
      if (target?.closest?.("[data-room-terminal-screen]")) return
      const editing = target?.closest?.('input, textarea, select, [contenteditable]:not([contenteditable="false"]), [role="textbox"], [role="combobox"]')
      // Control with an arrow, Home or End moves or selects by word in a text field and those chords stay with the field; Control+Up and Control+Down only jump a paragraph, so the window shortcut keeps them.
      // With Command held (Control+Command moves a floating window, Control+Shift+Command resizes it) the chord is the shell's, not the field's.
      if (editing && event.ctrlKey && !event.altKey && !event.metaKey && /^(Arrow|Home$|End$)/.test(event.key) && !(/^Arrow(Up|Down)$/.test(event.key) && !event.shiftKey)) return
      // Option or Alt with an arrow alone moves by paragraph or word in a text field, so ⌥↑ and ⌥↓ (focus in a stack) stay with the field there.
      if ((editing || target?.closest?.('[role="dialog"]')) && event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey && /^Arrow/.test(event.key)) return
      // Focus Prompt never steals focus from a text field or an open dialog.
      if (action === "focusPrompt" && (editing || target?.closest?.('[role="dialog"], [aria-modal="true"], dialog[open]') || document.querySelector("[aria-modal='true'], dialog[open]") !== null)) return
      // Every binding carries a modifier beyond Shift, so a bound chord is the shell's and never reaches the Prompt bar's Enter-to-send or any other handler of the page.
      if (action in shell) {
        event.preventDefault()
        event.stopPropagation()
        shell[action as ShellShortcutAction]()
        return
      }
      if (action === "closeWindow") {
        event.preventDefault()
        event.stopPropagation()
        const focused = activeDesk(shown).focusedWindowId
        if (focused) latest.current.onCloseWindow(focused)
        return
      }
      // A shortcut the model does not run is left to the browser.
      const next = runDeskShortcut(shown, action)
      if (next === null) return
      event.preventDefault()
      event.stopPropagation()
      const after = activeDesk(next), before = activeDesk(shown)
      const focused = after.focusedWindowId
      const selectedTab = (desk: typeof after) => desk.windows.find(frame => frame.id === focused)?.activeTabId
      if (focused !== null && (focused !== before.focusedWindowId || selectedTab(after) !== selectedTab(before))) {
        if (["previousDeskWindow", "nextDeskWindow", "previousWindowTab", "nextWindowTab"].includes(action)) latest.current.onWindowFocus?.()
        pendingFocus.current = { windowId: focused, tabChanged: focused === before.focusedWindowId }
      }
      change(state => runDeskShortcut(state, action) ?? state)
    }
    // Capture phase: the shell sees a chord before the focused field does.
    document.addEventListener("keydown", onKeyDown, true)
    return () => document.removeEventListener("keydown", onKeyDown, true)
  }, [change])

  const keep = useCallback((next: ShortcutBindings): Rebind => {
    const saved = saveShortcutBindings(storage, principal, next, platform)
    setBindings(next)
    return saved.saved ? { rebound: true } : { rebound: false, reason: `This browser did not keep the shortcut: ${saved.reason}. It works until you reload.` }
  }, [storage, principal, platform])
  const rebind = useCallback((action: ShortcutAction, binding: string): Rebind => {
    const result = rebindShortcut(latest.current.bindings, action, binding)
    return result.kind === "rebound" ? keep(result.bindings) : { rebound: false, reason: result.reason }
  }, [keep])
  return { bindings, rebind }
}
