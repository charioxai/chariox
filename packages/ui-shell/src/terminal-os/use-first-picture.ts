// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useState } from "react"

/** With `wait`, false until the browser has shown the first drawing of the component. A page nobody sees gets no pictures, so there it is true at once. */
export function useFirstPicture(wait: boolean): boolean {
  const [shown, setShown] = useState(() => !wait || document.visibilityState !== "visible" || typeof requestAnimationFrame !== "function")
  useEffect(() => {
    if (shown) return
    let timer: ReturnType<typeof setTimeout> | undefined
    // The frame runs just before the picture and a task started in it right after.
    const frame = requestAnimationFrame(() => { timer = setTimeout(() => setShown(true)) })
    return () => { cancelAnimationFrame(frame); clearTimeout(timer) }
  }, [shown])
  return shown
}
