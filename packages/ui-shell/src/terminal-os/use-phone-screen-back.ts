// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useRef } from "react"

type Back = () => void

/** All open phone screens in one document share a history entry. The top screen decides whether
 * to step back within itself, dismiss, or keep a required decision on screen. */
function phoneHistory(win: Window) {
  const screens: Back[] = []
  let returning = false
  const guarded = () => win.history.state?.phoneScreen === true
  const guard = () => { if (!guarded()) win.history.pushState({ ...win.history.state, phoneScreen: true }, "") }
  const pop = () => {
    // back() from dismissing the last screen is asynchronous. A new screen may already be open.
    const dismissal = returning
    returning = false
    const back = screens.at(-1)
    if (!back) { win.removeEventListener("popstate", pop); return }
    guard()
    if (!dismissal) back()
  }
  return (back: Back) => {
    screens.push(back)
    win.addEventListener("popstate", pop)
    if (!returning) guard()
    return () => {
      screens.splice(screens.indexOf(back), 1)
      if (screens.length || returning) return
      if (guarded()) { returning = true; win.history.back() }
      else win.removeEventListener("popstate", pop)
    }
  }
}

const byWindow = new WeakMap<Window, ReturnType<typeof phoneHistory>>()

export function usePhoneScreenBack(back: Back | undefined) {
  const latest = useRef(back)
  latest.current = back
  useEffect(() => {
    const win = document.defaultView!
    const register = byWindow.get(win) ?? phoneHistory(win)
    byWindow.set(win, register)
    return register(() => latest.current?.())
  }, [])
}
