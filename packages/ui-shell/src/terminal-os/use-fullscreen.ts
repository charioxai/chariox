// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Full screen for the whole page: the browser owns the state, so the shell follows its fullscreenchange events
// (Escape leaves full screen without going through the button).
import { useEffect, useState } from "react"
import { reportUiError } from "./ui-error.js"

export function useFullscreen(): { readonly active: boolean; readonly toggle: () => void } {
  const [active, setActive] = useState(() => Boolean(document.fullscreenElement))
  useEffect(() => {
    const follow = () => setActive(Boolean(document.fullscreenElement))
    document.addEventListener("fullscreenchange", follow)
    return () => document.removeEventListener("fullscreenchange", follow)
  }, [])
  const toggle = () => {
    const request = document.fullscreenElement
      ? document.exitFullscreen?.()
      : document.documentElement.requestFullscreen?.({ navigationUI: "hide" })
    if (!request) { reportUiError("fullscreen", "Full screen is unavailable in this browser"); return }
    request.catch(error => reportUiError("fullscreen", error))
  }
  return { active, toggle }
}
