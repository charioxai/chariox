// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useRef } from "react"
import type { DataStore, KernelId, Navigator } from "@chariox/terminal-domain"

import { loadWindows } from "./program-windows-chunk.js"
import { pathChain } from "./files/files-paths.js"

const again = 10_000
const tile = "[data-dock-item], [data-desktop-builtin], [data-launcher-builtin]"

/** What a window shows first, read from the machine. The data layer keeps the answer, so the window finds it there. */
async function readFirst(feature: "vault" | "files", navigator: Navigator, data: DataStore, kernel: KernelId, phone: boolean): Promise<void> {
  const windows = await loadWindows()
  if (feature === "vault") { await windows.accountRegistryFor(navigator).vaultForKernel(kernel).refresh(); return }
  const files = windows.filesRegistryFor(navigator, data).forKernel(kernel)
  const home = await files.home()
  // A phone shows one folder, a desktop a column for each one above it too.
  await Promise.all((phone ? [home] : pathChain(home)).map(folder => files.list(folder)))
}

/**
 * The Vault and Files ask their machine for their first content once they are open, and stand empty until it answers. The pointer or the finger is on
 * the tile a moment earlier: the question goes out then, at most once in ten seconds. A failed read is said by the window itself, when it asks again.
 */
export function usePreparedWindowData(navigator: Navigator, data: DataStore, kernel: KernelId | null, phone: boolean, read = readFirst): void {
  const asked = useRef(new Map<string, number>())
  useEffect(() => {
    if (!kernel) return
    const prepare = (event: Event) => {
      const at = (event.target as Element | null)?.closest?.<HTMLElement>(tile)
      const feature = at?.dataset.dockItem ?? at?.dataset.desktopBuiltin ?? at?.dataset.launcherBuiltin
      if (feature !== "vault" && feature !== "files") return
      const key = `${kernel} ${feature}`, now = Date.now()
      if (now - (asked.current.get(key) ?? -again) < again) return
      asked.current.set(key, now)
      read(feature, navigator, data, kernel, phone).catch(() => asked.current.delete(key))
    }
    const events = ["pointerover", "pointerdown", "focusin"] as const
    for (const event of events) document.addEventListener(event, prepare, { passive: true, capture: true })
    return () => { for (const event of events) document.removeEventListener(event, prepare, { capture: true }) }
  }, [navigator, data, kernel, phone, read])
}
