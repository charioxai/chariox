// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1764: what an App on another machine plays (Music) sounds here, with no Browser window and no window of the App
// open. The machine sends it only to the screen the person used last; its own screen hears its speaker.
import { useEffect, useState } from "react"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
export type { AppSoundTools, TabLockManager } from "./app-sound-runtime.js"

/** `kernelIds`: the person's machines, one per line. Returns whether remote App audio is currently playing. */
export function useAppSound(navigator: Navigator, kernelIds: string): boolean {
  const [audible, setAudible] = useState(false)
  useEffect(() => {
    const ids = kernelIds.split("\n").filter(Boolean)
    if (!("AudioDecoder" in globalThis) || ids.length === 0) { setAudible(false); return }
    let cancelled = false
    const active = new Set<string>()
    let stops: (() => void)[] = []
    const update = (id: string, playing: boolean) => {
      if (cancelled) return
      if (playing) active.add(id)
      else active.delete(id)
      setAudible(active.size > 0)
    }
    void import("./app-sound-runtime.js").then(({ loadAppSoundTools, playAppSound }) => {
      if (cancelled) return
      stops = ids.map(id =>
        playAppSound(navigator, id as KernelId, loadAppSoundTools, playing => update(id, playing)),
      )
    }).catch(() => {})
    return () => {
      cancelled = true
      for (const stop of stops) stop()
      active.clear()
      setAudible(false)
    }
  }, [navigator, kernelIds])
  return audible
}
