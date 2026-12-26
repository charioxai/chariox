// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1764: what an App on another machine plays (Music) sounds here, with no Browser window and no window of the App
// open. The machine sends it only to the screen the person used last; its own screen hears its speaker.
import { useEffect, useState } from "react"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import type { RemoteBrowserAudioFrame, RemoteBrowserAudioPlayer } from "../../kernel-browser/remote-browser-audio.js"

export const APP_SOUND_RESOURCE = "app_sound"

const APP_SOUND_TAB_KEY = "chariox.app_sound.tab"
const APP_SOUND_TAB_LOCK_PREFIX = "chariox.app_sound.tab:"
const TAB_ID_PATTERN = /^[A-Za-z0-9_-]{1,128}$/

type TabStorage = Pick<Storage, "getItem" | "setItem">

export interface TabLockManager {
  request(
    name: string,
    options: { readonly ifAvailable: true },
    callback: (lock: unknown | null) => Promise<void> | void,
  ): Promise<unknown>
}

interface ClaimedTab {
  readonly idPromise: Promise<string>
  release(): void
}

const claimedTabs = new WeakMap<TabStorage, ClaimedTab>()

function defaultSessionStorage(): TabStorage | null {
  try {
    return globalThis.window?.sessionStorage ?? null
  } catch {
    return null
  }
}

function defaultLockManager(): TabLockManager | null {
  try {
    const locks = (globalThis.navigator as { readonly locks?: TabLockManager } | undefined)?.locks
    return locks && typeof locks.request === "function" ? locks : null
  } catch {
    return null
  }
}

function newTabId(): string {
  if (typeof globalThis.crypto?.randomUUID === "function") return globalThis.crypto.randomUUID()
  return `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 12)}`
}

function readOrCreateTabIdSync(storage: TabStorage): string {
  const existing = storage.getItem(APP_SOUND_TAB_KEY)
  if (existing && TAB_ID_PATTERN.test(existing)) return existing
  const created = newTabId()
  storage.setItem(APP_SOUND_TAB_KEY, created)
  return created
}

function tryAcquireTabLock(locks: TabLockManager, tabId: string): Promise<(() => void) | null> {
  return new Promise(resolve => {
    let settled = false
    const finish = (release: (() => void) | null) => {
      if (settled) return
      settled = true
      resolve(release)
    }
    void Promise.resolve(
      locks.request(`${APP_SOUND_TAB_LOCK_PREFIX}${tabId}`, { ifAvailable: true }, lock => {
        if (!lock) {
          finish(null)
          return
        }
        return new Promise<void>(releaseLock => {
          let released = false
          finish(() => {
            if (released) return
            released = true
            releaseLock()
          })
        })
      }),
    ).catch(() => finish(null))
  })
}

/**
 * Row 2121: keeps one per-tab id in sessionStorage so a reloaded Cloud page keeps its sound,
 * while holding an exclusive Web Lock for the tab's lifetime so a duplicated tab (whose
 * sessionStorage was copied while the original tab stayed open) mints its own distinct id.
 */
function claimAppSoundWatchParams(): {
  readonly sync: Record<string, string> | null
  readonly async?: Promise<Record<string, string>>
} {
  const storage = defaultSessionStorage()
  if (!storage) return { sync: {} }
  const locks = defaultLockManager()
  if (!locks) {
    try {
      return { sync: { tab: readOrCreateTabIdSync(storage) } }
    } catch {
      return { sync: {} }
    }
  }
  const existingClaim = claimedTabs.get(storage)
  if (existingClaim) {
    return { sync: null, async: existingClaim.idPromise.then(tab => ({ tab })) }
  }
  let releaseHeld: (() => void) | null = null
  let released = false
  const win = globalThis.window
  const onPageHide = () => {
    claim.release()
  }
  const claim: ClaimedTab = {
    release() {
      if (released) return
      released = true
      claimedTabs.delete(storage)
      releaseHeld?.()
      releaseHeld = null
      if (typeof win?.removeEventListener === "function") win.removeEventListener("pagehide", onPageHide)
    },
    idPromise: (async () => {
      try {
        const stored = storage.getItem(APP_SOUND_TAB_KEY)
        if (stored && TAB_ID_PATTERN.test(stored)) {
          const held = await tryAcquireTabLock(locks, stored)
          if (held) {
            if (released) held()
            else releaseHeld = held
            return stored
          }
        }
        const created = newTabId()
        storage.setItem(APP_SOUND_TAB_KEY, created)
        const held = await tryAcquireTabLock(locks, created)
        if (held) {
          if (released) held()
          else releaseHeld = held
        }
        return created
      } catch {
        return newTabId()
      }
    })(),
  }
  claimedTabs.set(storage, claim)
  if (typeof win?.addEventListener === "function") win.addEventListener("pagehide", onPageHide, { once: true })
  return { sync: null, async: claim.idPromise.then(tab => ({ tab })) }
}

export interface AppSoundTools {
  createPlayer(): RemoteBrowserAudioPlayer
  /** One frame of the feed, or null for anything else. */
  frame(data: unknown): RemoteBrowserAudioFrame | null
}

/** Loaded with the first sound: most sessions never play one. */
const loadTools = async (): Promise<AppSoundTools> => {
  const { createWebCodecsOpusAudioPlayer, decodeAudioBase64, parseBrowserAudioFeedEvent } = await import("../../kernel-browser/remote-browser-audio.js")
  return {
    createPlayer: createWebCodecsOpusAudioPlayer,
    frame(data) {
      const event = parseBrowserAudioFeedEvent(data)
      if (event?.kind !== "frame") return null
      return { data: decodeAudioBase64(event.data_base64), timestampUs: event.timestamp_us, durationUs: event.duration_us, codec: event.codec, sampleRateHz: event.sample_rate_hz, channels: event.channels }
    },
  }
}

/** Plays what one machine sends here, until the returned function is called. */
export function playAppSound(
  navigator: Pick<Navigator, "watchKernelFeed">,
  kernelId: KernelId,
  load: () => Promise<AppSoundTools> = loadTools,
  onPlayingChange?: (playing: boolean) => void,
): () => void {
  let tools: AppSoundTools | null = null
  let loading: Promise<void> | null = null
  let early: unknown[] = []
  let player: RemoteBrowserAudioPlayer | null = null
  let stopped = false
  let stopWatch: (() => void) | null = null
  let playing = false
  const setPlaying = (next: boolean) => {
    if (playing === next) return
    playing = next
    onPlayingChange?.(next)
  }
  const silent = () => {
    early = []
    player?.stop()
    player = null
    setPlaying(false)
  }
  const play = (data: unknown) => {
    const frame = tools!.frame(data)
    if (frame) {
      ;(player ??= tools!.createPlayer()).playFrame(frame)
      setPlaying(true)
    }
  }
  const startWatch = (params: Record<string, string>) => {
    if (stopped) return
    stopWatch = navigator.watchKernelFeed(kernelId, APP_SOUND_RESOURCE, params, {
      snapshot(data) {
        if ((data as { readonly kind?: unknown } | null)?.kind !== "frame") { silent(); return }
        if (tools) { play(data); return }
        early.push(data)
        setPlaying(true)
        loading ??= load().then(loaded => {
          tools = loaded
          const waiting = early.splice(0)
          for (const item of waiting) play(item)
          if (!player) setPlaying(false)
        }).catch(() => { loading = null; early = []; setPlaying(false) })
      },
      refused: silent,
    })
  }
  const claimed = claimAppSoundWatchParams()
  if (claimed.sync) {
    startWatch(claimed.sync)
  } else {
    void claimed.async!.then(startWatch)
  }
  return () => {
    stopped = true
    stopWatch?.()
    stopWatch = null
    silent()
  }
}

/** `kernelIds`: the person's machines, one per line. Returns whether remote App audio is currently playing. */
export function useAppSound(navigator: Navigator, kernelIds: string): boolean {
  const [audible, setAudible] = useState(false)
  useEffect(() => {
    if (!("AudioDecoder" in globalThis)) { setAudible(false); return }
    const active = new Set<string>()
    const update = (id: string, playing: boolean) => {
      if (playing) active.add(id)
      else active.delete(id)
      setAudible(active.size > 0)
    }
    const stops = kernelIds.split("\n").filter(Boolean).map(id =>
      playAppSound(navigator, id as KernelId, loadTools, playing => update(id, playing)),
    )
    return () => {
      for (const stop of stops) stop()
      active.clear()
      setAudible(false)
    }
  }, [navigator, kernelIds])
  return audible
}
