// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A name cut to a letter or two says less than its icon: the setting line drops it, and the row gets its width back.
import { useLayoutEffect, type RefObject } from "react"

/** The names and words a setting line may shorten, in the order it gives them up. */
const shortened = [
  ".prompt-setting-worktree > span",
  ".prompt-setting-workspace > span",
  ".prompt-setting-account > span",
  ".prompt-setting-access > span",
  ".prompt-speed-word",
  ".prompt-setting-kernel .machine-name-base",
  ".prompt-setting-kernel > span:not(.kernel-status-dot, .machine-name-split)",
  ".prompt-setting-model > span:not(.provider-icon)",
  ".prompt-compact-model",
]
/** About four letters and their ellipsis, in the name's own text size. */
const legibleEms = 3.2

/** A line in a retained hidden pane is not measured; it is when it shows again. */
export function dropStumps(line: HTMLElement) {
  const view = line.ownerDocument.defaultView
  if (!view || line.ownerDocument.hidden || line.closest("[hidden], [aria-hidden='true'], [data-phone-off-desk='true'], [data-phone-retained-hidden='true']")) return
  const names = shortened.flatMap(selector => [...line.querySelectorAll<HTMLElement>(selector)])
  for (const name of names) name.removeAttribute("data-stump")
  // In turn: a name dropped here widens the ones after it before they are measured.
  for (const name of names) {
    if (name.scrollWidth > name.clientWidth && name.clientWidth < legibleEms * (parseFloat(view.getComputedStyle(name).fontSize) || 16)) name.setAttribute("data-stump", "")
  }
}

/** Measures after every render; a line whose width is already watched calls `dropStumps` there instead of passing `watch`. */
export function useIconForStumps(line: RefObject<HTMLElement | null>, watch?: { readonly absent: boolean }) {
  useLayoutEffect(() => { if (line.current) dropStumps(line.current) })
  const observe = watch !== undefined && !watch.absent
  useLayoutEffect(() => {
    const element = line.current, view = element?.ownerDocument.defaultView
    if (!observe || !element || !view || typeof view.ResizeObserver !== "function") return
    const resize = new view.ResizeObserver(() => dropStumps(element))
    resize.observe(element)
    return () => resize.disconnect()
  }, [line, observe])
}
