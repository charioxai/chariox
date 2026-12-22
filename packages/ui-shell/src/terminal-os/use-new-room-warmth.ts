// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Keeps a New Room ready before it is asked for: the launch defaults of every
// connected kernel are read once the shell is idle after its first paint, and
// again when the pointer or focus nears a New Room control, so the popup opens
// filled. The Navigator remembers what the kernels answered (the data layer's `launch.catalog`).
import { useEffect, useSyncExternalStore } from "react"
import type { Navigator } from "@chariox/terminal-domain"
import { listedKernelIds } from "@chariox/terminal-domain"

import { preloadNewRoomDialog } from "./new-room-dialog.js"

/** The controls that open the New Room popup. */
const newRoomControls = "[data-action='open-new-room'], [data-dock-item='room'], [data-desktop-builtin='room'], [data-prompt-input]"

export function useNewRoomWarmth(navigator: Navigator, host: HTMLElement) {
  const listedIdsKey = useSyncExternalStore(
    navigator.kernels.subscribe,
    () => listedKernelIds(navigator.kernels.get()).join("|"),
  )
  useEffect(() => {
    const warm = () => {
      preloadNewRoomDialog()
      for (const id of listedKernelIds(navigator.kernels.get())) navigator.warmLaunch(id)
    }
    const view = host.ownerDocument.defaultView
    const idle = view?.requestIdleCallback ? view.requestIdleCallback(warm) : view?.setTimeout(warm, 200)
    const near = (event: Event) => {
      if (event.type === "pointerover" && (event as PointerEvent).pointerType === "touch") return
      if ((event.target as Element | null)?.closest?.(newRoomControls)) warm()
    }
    host.addEventListener("pointerover", near, { passive: true })
    host.addEventListener("pointerdown", near, { passive: true })
    host.addEventListener("focusin", near)
    return () => {
      if (idle !== undefined) { if (view?.requestIdleCallback) view.cancelIdleCallback(idle); else view?.clearTimeout(idle) }
      host.removeEventListener("pointerover", near)
      host.removeEventListener("pointerdown", near)
      host.removeEventListener("focusin", near)
    }
  }, [navigator, host, listedIdsKey])
}
