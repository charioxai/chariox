// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, type RefObject } from "react"
import type { BrowserPaintMode } from "./page-runtime.js"
import { watchElement } from "./watched.js"

/** Whether a page's playback keeps the screen on: only while the page is live, so a lost kernel holds nothing. The mirror
 * says what plays; a page shown as video has no mirror and says it by its sound alone. */
export const pageHoldsScreen = (mode: BrowserPaintMode | null, playing: boolean, audible: boolean): boolean =>
  mode === "mirror" ? playing : mode === "video" && audible

/** Keeps the screen on while `playing` and a person can see the element (row 1524). The page's video plays in the kernel's
 * browser, so this device's own browser does not know of it. The browser takes the lock back whenever the document hides. */
export function useScreenWake(host: RefObject<HTMLElement | null>, playing: boolean): void {
  useEffect(() => {
    const element = host.current, wakeLock = element?.ownerDocument.defaultView?.navigator.wakeLock
    if (!playing || !element || !wakeLock) return
    const seen = watchElement(element)
    let lock: WakeLockSentinel | undefined, asking = false, closed = false
    const release = () => { void lock?.release().catch(() => {}); lock = undefined }
    const sync = () => {
      if (closed || !seen.value) { release(); return }
      if (asking || (lock && !lock.released)) return
      asking = true
      // Refused (a low battery): the screen locks as usual, and the next time the page is seen asks again.
      wakeLock.request("screen").then(next => { lock = next }, () => {}).finally(() => {
        asking = false
        if (closed || !seen.value) release()
      })
    }
    seen.subscribe(sync)
    sync()
    return () => { closed = true; seen.close(); release() }
  }, [host, playing])
}
