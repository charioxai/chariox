// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { unlockRemoteBrowserAudio } from "./remote-browser-audio.js"

/**
 * Rows 497/489: the mirrored page is its own document inside an iframe, so a pointer or key in it never reaches the
 * surfaces around it. This watches that document (again after each load of the frame) and reports the person's own
 * activity: trusted pointer and key events only. Not focus: the renderer moves focus itself when the kernel's does.
 */
const TYPES = ["pointerdown", "keydown", "wheel"] as const

export function watchMirrorActivity(frame: HTMLIFrameElement, note: (activation: boolean) => void): () => void {
  let win: Window | null = null
  const seen = (event: Event) => {
    if (!event.isTrusted) return
    if (event.type === "pointerdown" || event.type === "keydown") unlockRemoteBrowserAudio()
    note(event.type !== "wheel")
  }
  const unbind = () => { for (const type of TYPES) win?.removeEventListener(type, seen, true); win = null }
  const bind = () => {
    unbind()
    try { win = frame.contentWindow; for (const type of TYPES) win?.addEventListener(type, seen, { capture: true, passive: true }) } catch { win = null }
  }
  frame.addEventListener("load", bind); bind()
  return () => { frame.removeEventListener("load", bind); unbind() }
}
