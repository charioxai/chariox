// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { createContext, useContext, useEffect, useMemo, useRef, type ReactNode } from "react"
import { documentVisibility, type PageVisibility } from "./visible-poll.js"

const PanelVisibilityContext = createContext<PageVisibility | null>(null)

/**
 * Provides a stable `PageVisibility` that is visible only while both the browser page
 * (document visibility and screen blank state) and this panel/tab are shown.
 * Uses a stable handle ref so flipping `visible` notifies `pollWhileVisible` subscribers
 * without re-rendering memoized descendants.
 */
export function PanelVisibilityProvider({ visible, children }: { readonly visible: boolean; readonly children: ReactNode }) {
  const shown = useRef(visible)
  const listeners = useRef<Set<() => void>>(new Set())
  const handle = useRef<PageVisibility | null>(null)
  if (!handle.current) {
    const page = documentVisibility()
    handle.current = {
      visible: () => shown.current && page.visible(),
      onChange: listener => {
        listeners.current.add(listener)
        const offPage = page.onChange(listener)
        return () => {
          listeners.current.delete(listener)
          offPage()
        }
      },
    }
  }
  useEffect(() => {
    if (shown.current === visible) return
    shown.current = visible
    for (const listener of [...listeners.current]) listener()
  }, [visible])
  return <PanelVisibilityContext.Provider value={handle.current}>{children}</PanelVisibilityContext.Provider>
}

/** Visibility of the enclosing panel/tab combined with document visibility (defaults to document visibility outside a provider). */
export function usePanelVisibility(): PageVisibility {
  const panel = useContext(PanelVisibilityContext)
  const fallback = useMemo(() => documentVisibility(), [])
  return panel ?? fallback
}
