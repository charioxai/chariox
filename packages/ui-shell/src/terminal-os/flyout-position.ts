// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What the Room flyouts share to place and key a menu; a module of its own so the Sidebar's project flyout does not load the Room flyout.
import type { KeyboardEvent as ReactKeyboardEvent } from "react"

export function position(panel: HTMLElement, left: number, top: number, view: Window) {
  const safeLeft = Number.isFinite(left) ? left : 8
  const safeTop = Number.isFinite(top) ? top : 8
  // Batch both dimension reads before writing inline styles so flyout placement never triggers read-write-read layout thrash.
  const panelWidth = panel.offsetWidth
  const panelHeight = panel.offsetHeight
  const nextLeft = `${Math.max(8, Math.min(Math.max(8, view.innerWidth - panelWidth - 8), safeLeft))}px`
  const nextTop = `${Math.max(8, Math.min(Math.max(8, view.innerHeight - panelHeight - 8), safeTop))}px`
  if (panel.style.left !== nextLeft) panel.style.left = nextLeft
  if (panel.style.top !== nextTop) panel.style.top = nextTop
}

export function moveMenuFocus(event: ReactKeyboardEvent<HTMLElement>) {
  const typeahead = event.key.length === 1 && event.key !== " " && !event.metaKey && !event.ctrlKey && !event.altKey
  if (!["ArrowUp", "ArrowDown", "Home", "End"].includes(event.key) && !typeahead) return
  const choices = [...event.currentTarget.querySelectorAll<HTMLButtonElement>("button:not(:disabled)")]
  const target = event.target as { closest?: (selector: string) => Element | null } | null
  const button = (typeof target?.closest === "function" ? target.closest("button") : target) as HTMLButtonElement | null
  const index = button ? choices.indexOf(button) : -1
  if (index < 0 || choices.length === 0) return
  event.preventDefault(); event.stopPropagation()
  if (event.key === "Home") choices[0]?.focus()
  else if (event.key === "End") choices.at(-1)?.focus()
  else if (typeahead) [...choices.slice(index + 1), ...choices.slice(0, index + 1)].find(choice => choice.textContent?.trim().toLowerCase().startsWith(event.key.toLowerCase()))?.focus()
  else choices[(index + (event.key === "ArrowDown" ? 1 : choices.length - 1)) % choices.length]?.focus()
}
