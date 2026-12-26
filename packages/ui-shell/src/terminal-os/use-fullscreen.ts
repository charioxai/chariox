// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Full screen for the whole page: prefers a native desktop host bridge when present (so both the person's click
// and agent UI actions can enter/exit native full screen without browser user-activation restrictions), and
// otherwise follows the browser's Fullscreen API (which managed kiosk policies also allow programmatically).
import { useEffect, useRef, useState } from "react"
import { reportUiError } from "./ui-error.js"

export interface DesktopFullscreenBridge {
  active(): Promise<boolean>
  change(wanted: boolean): Promise<boolean>
  subscribe(listener: (active: boolean) => void): () => void
}

function desktopFullscreenBridge(): DesktopFullscreenBridge | null {
  const candidate = (globalThis as { __charioxDesktopFullscreen?: unknown }).__charioxDesktopFullscreen
  if (!candidate || typeof candidate !== "object") return null
  const bridge = candidate as Partial<DesktopFullscreenBridge>
  if (typeof bridge.active !== "function" || typeof bridge.change !== "function" || typeof bridge.subscribe !== "function") {
    return null
  }
  return bridge as DesktopFullscreenBridge
}

/** Whether full screen can be toggled in this host (native Desktop window bridge or browser Fullscreen API). */
export function isFullscreenAvailable(): boolean {
  return desktopFullscreenBridge() !== null || Boolean(document.fullscreenEnabled)
}

export function useFullscreen(): { readonly active: boolean; readonly native: boolean; readonly toggle: () => void; readonly change: (wanted: boolean) => Promise<void> } {
  const bridge = desktopFullscreenBridge()
  const [active, setActive] = useState(() => (bridge ? false : Boolean(document.fullscreenElement)))
  // Guard against an initial `bridge.active()` IPC read resolving after a newer `change()` or `subscribe()` update.
  const versionRef = useRef(0)
  useEffect(() => {
    if (bridge) {
      let disposed = false
      const readVersion = ++versionRef.current
      void bridge.active()
        .then(value => {
          if (!disposed && versionRef.current === readVersion) setActive(Boolean(value))
        })
        .catch(() => undefined)
      const unsubscribe = bridge.subscribe(next => {
        if (disposed) return
        versionRef.current += 1
        setActive(Boolean(next))
      })
      return () => {
        disposed = true
        unsubscribe()
      }
    }
    const follow = () => setActive(Boolean(document.fullscreenElement))
    document.addEventListener("fullscreenchange", follow)
    return () => document.removeEventListener("fullscreenchange", follow)
  }, [bridge])
  /** Enters or leaves full screen; settles once the host or browser has, and rejects when it refuses. */
  const change = (wanted: boolean): Promise<void> => {
    if (bridge) {
      const changeVersion = ++versionRef.current
      return bridge.change(wanted).then(actual => {
        const next = Boolean(actual)
        if (versionRef.current === changeVersion) setActive(next)
        if (next !== wanted) {
          throw new Error(wanted ? "The window did not enter full screen" : "The window did not leave full screen")
        }
      })
    }
    if (Boolean(document.fullscreenElement) === wanted) return Promise.resolve()
    const request = wanted ? document.documentElement.requestFullscreen?.({ navigationUI: "hide" }) : document.exitFullscreen?.()
    return request ?? Promise.reject(new Error("Full screen is unavailable in this browser"))
  }
  const toggle = () => {
    if (bridge) {
      void bridge.active().then(current => change(!current)).catch(error => reportUiError("fullscreen", error))
      return
    }
    change(!document.fullscreenElement).catch(error => reportUiError("fullscreen", error))
  }
  return { active, native: bridge !== null, toggle, change }
}
