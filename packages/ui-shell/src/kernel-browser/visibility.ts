// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
let visible = false
const listeners = new Set<() => void>()
export const kernelBrowserVisible = () => visible
export const subscribeKernelBrowserVisibility = (listener: () => void) => {
  listeners.add(listener)
  return () => { listeners.delete(listener) }
}
export function setKernelBrowserVisible(value: boolean): void {
  if (visible === value) return
  visible = value
  for (const listener of [...listeners]) {
    try { listener() } catch { /* isolate one visibility listener so the rest still run */ }
  }
}
