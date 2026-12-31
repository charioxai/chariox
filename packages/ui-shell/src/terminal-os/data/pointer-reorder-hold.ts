// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

/**
 * Watches window-level pointerup, pointercancel, and blur so a reorder hold started on pointerdown
 * inside a list container always releases even when the pointer leaves the container or window.
 */
export function watchWindowPointerRelease(onRelease: () => void): () => void {
  if (typeof window === "undefined") return () => {}
  let active = true
  const cleanup = () => {
    window.removeEventListener("pointerup", release, true)
    window.removeEventListener("pointercancel", release, true)
    window.removeEventListener("blur", release)
  }
  const release = () => {
    if (!active) return
    active = false
    cleanup()
    onRelease()
  }
  window.addEventListener("pointerup", release, true)
  window.addEventListener("pointercancel", release, true)
  window.addEventListener("blur", release)
  return () => {
    active = false
    cleanup()
  }
}
