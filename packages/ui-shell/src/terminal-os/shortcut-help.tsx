// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The shortcut list: what each key does, and the person's own bindings.
import { useEffect, useState, memo } from "react"
import { reportUiError } from "./ui-error.js"

import { formatShortcut, shortcutFromKey, shortcutLabels, type ShortcutAction } from "@chariox/terminal-os-model"

import { ActionControl } from "./action-control.js"
import { Icon } from "./icon.js"
import { Overlay } from "./overlay.js"
import { overviewStyles } from "./overview-styles.js"
import { installOverviewStyles } from "./shell-sheets.js"
import { useKeyPlatform } from "./key-platform.js"
import type { Rebind, Shortcuts } from "./use-shortcuts.js"
import "./press-styles.js"

installOverviewStyles(overviewStyles)

export const ShortcutHelp = memo(function ShortcutHelp({ shortcuts, initialQuery, onCapture, onClose }: {
  readonly shortcuts: Shortcuts
  readonly initialQuery?: string
  /** While a new binding is being captured the shell's own shortcuts are off. */
  readonly onCapture: (capturing: boolean) => void
  readonly onClose: () => void
}) {
  const platform = useKeyPlatform()
  const bindingLabel = (binding: string) => formatShortcut(binding, platform)
  const [capturing, setCapturing] = useState<ShortcutAction | null>(null)
  const [query, setQuery] = useState(initialQuery ?? "")
  useEffect(() => { if (initialQuery !== undefined) setQuery(initialQuery) }, [initialQuery])
  const stop = (result?: Rebind) => {
    setCapturing(null)
    onCapture(false)
    if (result && !result.rebound) reportUiError("shortcut.rebind", result.reason)
  }
  const trimmed = query.trim().toLowerCase()
  const matches = (Object.entries(shortcutLabels) as [ShortcutAction, string][]).filter(([action, label]) => `${label} ${bindingLabel(shortcuts.bindings[action])}`.toLowerCase().includes(trimmed))
  return (
    <Overlay label="Keyboard shortcuts" className="shortcut-sheet" onClose={onClose}>
      <label className="command-search"><Icon name="search" /><input data-autofocus aria-label="Search commands and windows" placeholder="Search commands and windows…" value={query} onInput={event => setQuery(event.currentTarget.value)} /></label>
      <div className="shortcut-list" aria-label="Shortcuts">
        {matches.length ? matches.map(([action, label]) => (
          <div key={action} className="shortcut-row" data-action-name={action}>
            <span>{label}</span>
            <ActionControl action="shortcuts.rebind">
              <button type="button" className="key-binding" data-action="change-shortcut" aria-label={`Change ${label}`} data-tooltip="Click, then press a new shortcut"
                data-binding={capturing === action ? bindingLabel(shortcuts.bindings[action]) : undefined}
                onClick={() => { setCapturing(action); onCapture(true) }}
                onKeyDown={event => {
                  if (capturing !== action) return
                  event.preventDefault()
                  event.stopPropagation()
                  if (event.key === "Escape") { stop(); return }
                  const binding = shortcutFromKey(event.nativeEvent)
                  if (binding !== null) stop(shortcuts.rebind(action, binding))
                }}
                onBlur={() => { if (capturing === action) stop() }}>
                <span>{capturing === action ? "Press keys…" : bindingLabel(shortcuts.bindings[action])}</span>
              </button>
            </ActionControl>
          </div>
        )) : <p className="overview-empty" data-empty="search">No matching shortcuts.</p>}
      </div>
      <p className="shortcut-help">Select a key binding, then press the replacement. Shortcut preferences belong to the user, not a Room or Desk.</p>
    </Overlay>
  )
})
