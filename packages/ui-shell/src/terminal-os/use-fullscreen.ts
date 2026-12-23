// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Full screen for the whole page: the browser owns the state, so the shell follows its fullscreenchange events
// (Escape leaves full screen without going through the button).
import { useEffect, useState } from "react"
import { reportUiError } from "./ui-error.js"

export function useFullscreen(): { readonly active: boolean; readonly toggle: () => void; readonly change: (wanted: boolean) => Promise<void> } {
  const [active, setActive] = useState(() => Boolean(document.fullscreenElement))
  useEffect(() => {
    const follow = () => setActive(Boolean(document.fullscreenElement))
    document.addEventListener("fullscreenchange", follow)
    return () => document.removeEventListener("fullscreenchange", follow)
  }, [])
  /** Enters or leaves full screen; settles once the browser has, and rejects when it refuses (it enters only on the person's own gesture). */
  const change = (wanted: boolean): Promise<void> => {
    if (Boolean(document.fullscreenElement) === wanted) return Promise.resolve()
    const request = wanted ? document.documentElement.requestFullscreen?.({ navigationUI: "hide" }) : document.exitFullscreen?.()
    return request ?? Promise.reject(new Error("Full screen is unavailable in this browser"))
  }
  const toggle = () => { change(!document.fullscreenElement).catch(error => reportUiError("fullscreen", error)) }
  return { active, toggle, change }
}
