// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Whether the screen is narrow enough that the Desktop shows one window at a time.
import { useLayoutEffect, useState } from "react"
import { phoneMediaQuery } from "@chariox/terminal-os-model"

export const compactScreen = phoneMediaQuery
const OVERLAY_PANEL_MAX_WIDTH = 960
export const overlayPanelScreen = `(max-width: ${OVERLAY_PANEL_MAX_WIDTH}px)`

export function useMedia(query: string): boolean {
  const [matches, setMatches] = useState(() => globalThis.document?.defaultView?.matchMedia?.(query).matches ?? false)
  useLayoutEffect(() => {
    const list = globalThis.document?.defaultView?.matchMedia?.(query)
    if (!list) return
    const update = () => setMatches(list.matches)
    update()
    list.addEventListener("change", update)
    return () => list.removeEventListener("change", update)
  }, [query])
  return matches
}

export const useCompact = (): boolean => useMedia(compactScreen)
export const useOverlayPanel = (): boolean => useMedia(overlayPanelScreen)
