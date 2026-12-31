// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useRef } from "react"
import { linkFinished, type DataStore, type KernelId, type Navigator } from "@chariox/terminal-domain"

import { loadWindows } from "./program-windows-chunk.js"
import { filesBrowserChunk } from "./files/files-browser-chunk.js"
import { loadWorkflowWorkbench } from "../use-room-desk-views.js"

const again = 10_000
const tile = "[data-dock-item], [data-desktop-builtin], [data-launcher-builtin]"
const workflowView = "[data-room-panel='workflows'], [data-room-workflow]"

// A new lease on an ended link retires it for all its readers. Leave recovery to the active views.
function ended(navigator: Navigator, kernel: KernelId): boolean {
  const link = navigator.kernels?.get().byId[kernel]?.link
  return !!link && linkFinished(link)
}

/** What a window shows first, read from the machine. The data layer keeps the answer, so the window finds it there. */
async function readFirst(feature: "vault" | "files" | "contacts", navigator: Navigator, data: DataStore, kernel: KernelId, phone: boolean): Promise<void | false> {
  if (feature === "files") void filesBrowserChunk.load().catch(() => {})
  const windows = await loadWindows()
  if (ended(navigator, kernel)) return false
  await windows.prepareWindowData(feature, navigator, data, kernel, phone)
}

/**
 * Vault, Files and Contacts ask their machine for their first content once they are open, and stand empty until it answers. So each machine is asked once
 * while the browser is idle: a quick tap leaves no time for an answer. The pointer or the finger on the tile asks again for what is new since then, at
 * most once in ten seconds. A failed read is said by the window itself, when it asks again.
 *
 * A Room's Workflow view is by far the largest piece of code. Fetched on the press, it narrowed the Room and moved everything beside it a while after
 * the press; the pointer near its button fetches it first.
 */
export function usePreparedWindowData(navigator: Navigator, data: DataStore, kernel: KernelId | null, phone: boolean, read = readFirst): void {
  const asked = useRef(new Map<string, number>())
  useEffect(() => {
    if (!kernel) return
    const ask = (feature: "vault" | "files" | "contacts") => {
      const key = `${kernel} ${feature}`, now = Date.now()
      if (now - (asked.current.get(key) ?? -again) < again) return
      if (ended(navigator, kernel)) return
      asked.current.set(key, now)
      const forget = () => { if (asked.current.get(key) === now) asked.current.delete(key) }
      read(feature, navigator, data, kernel, phone).then(result => { if (result === false) forget() }, forget)
    }
    const prepare = (event: Event) => {
      if ((event.target as Element | null)?.closest?.(workflowView)) loadWorkflowWorkbench().catch(() => {})
      const at = (event.target as Element | null)?.closest?.<HTMLElement>(tile)
      const feature = at?.dataset.dockItem ?? at?.dataset.desktopBuiltin ?? at?.dataset.launcherBuiltin
      if (feature === "vault" || feature === "files" || feature === "contacts") ask(feature)
    }
    const first = () => { ask("vault"); ask("files"); ask("contacts") }
    const whenIdle = window.requestIdleCallback as typeof window.requestIdleCallback | undefined
    const idle = whenIdle ? whenIdle(first, { timeout: 2_000 }) : window.setTimeout(first, 200)
    const events = ["pointerover", "pointerdown", "focusin"] as const
    for (const event of events) document.addEventListener(event, prepare, { passive: true, capture: true })
    return () => {
      if (whenIdle) window.cancelIdleCallback(idle); else window.clearTimeout(idle)
      for (const event of events) document.removeEventListener(event, prepare, { capture: true })
    }
  }, [navigator, data, kernel, phone, read])
}
