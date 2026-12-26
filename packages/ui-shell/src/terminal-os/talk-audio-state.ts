// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Tracks whether any Talk session (live voice conversation or active read-aloud speech) is using audio
// in this document or a popped-out window on the same origin so notification chimes stay silent while
// banners still show.
import type { ClientStorage, ClientStorageKey } from "@chariox/terminal-domain"

const CHANNEL_NAME = "chariox:active-talk-audio"
const VERIFY_HANDSHAKE_MS = 50

export const activeTalkAudioStorageKey: ClientStorageKey<readonly string[]> = {
  name: "chariox:active-talk-audio",
  parse(raw) {
    try {
      const parsed = JSON.parse(raw)
      return Array.isArray(parsed) ? parsed.filter((id): id is string => typeof id === "string" && id.length > 0) : []
    } catch {
      return []
    }
  },
  serialize(value) {
    return JSON.stringify(value)
  },
}

export type TalkAudioStatus = "active" | "pending" | "idle"

type ChannelMessage =
  | { readonly kind: "talk-audio"; readonly tabId: string; readonly active: boolean }
  | { readonly kind: "talk-audio-query"; readonly tabId: string }

const tabId = typeof crypto !== "undefined" && typeof crypto.randomUUID === "function"
  ? crypto.randomUUID()
  : `tab-${Math.random().toString(36).slice(2)}`

const listeners = new Set<() => void>()
const claims = new Set<symbol>()
const remoteActiveTabs = new Set<string>()

let channel: BroadcastChannel | null = null
let activeStorage: ClientStorage | null = null
let unloadBound = false
let retainers = 0
let handshakePending = false
let unverifiedStoredPeers = new Set<string>()
let handshakeTimer: ReturnType<typeof setTimeout> | null = null

function notify(): void {
  for (const listener of [...listeners]) listener()
}

function clearHandshakeTimer(): void {
  if (handshakeTimer !== null) {
    clearTimeout(handshakeTimer)
    handshakeTimer = null
  }
}

function resolveStorage(storage?: ClientStorage): ClientStorage | null {
  if (storage) activeStorage = storage
  return storage ?? activeStorage
}

function readStoredTabs(storage?: ClientStorage): readonly string[] {
  const port = resolveStorage(storage)
  if (!port) return []
  return port.read(activeTalkAudioStorageKey) ?? []
}

function writeStoredTabs(tabs: readonly string[], storage?: ClientStorage): void {
  const port = resolveStorage(storage)
  if (!port) return
  port.write(activeTalkAudioStorageKey, tabs)
}

function readOtherStoredPeers(storage?: ClientStorage): string[] {
  return readStoredTabs(storage).filter(id => id !== tabId)
}

function setOwnStoredClaim(active: boolean, storage?: ClientStorage): void {
  const current = readStoredTabs(storage).filter(id => id !== tabId)
  if (active) current.push(tabId)
  writeStoredTabs(current, storage)
}

function pruneUnverifiedStoredPeers(): void {
  if (unverifiedStoredPeers.size === 0) return
  const stale = unverifiedStoredPeers
  unverifiedStoredPeers = new Set()
  const remaining = readStoredTabs().filter(id => !stale.has(id))
  writeStoredTabs(remaining)
}

function post(message: ChannelMessage): void {
  try {
    channel?.postMessage(message)
  } catch {
    // Channel may already be closing during document unload.
  }
}

const onPageUnload = () => {
  if (claims.size > 0) {
    setOwnStoredClaim(false)
    post({ kind: "talk-audio", tabId, active: false })
  }
}

function openChannel(storage?: ClientStorage): void {
  resolveStorage(storage)
  if (channel) return
  const storedPeers = readOtherStoredPeers(storage)
  const Ctor = (globalThis as { BroadcastChannel?: typeof BroadcastChannel }).BroadcastChannel
  if (typeof Ctor !== "function") {
    handshakePending = false
    unverifiedStoredPeers = new Set()
    return
  }
  try {
    const ch = new Ctor(CHANNEL_NAME)
    ch.onmessage = (event: MessageEvent) => {
      const data = event.data as Partial<ChannelMessage> | null | undefined
      if (!data || typeof data !== "object" || data.tabId === tabId || typeof data.tabId !== "string") return
      if (data.kind === "talk-audio-query") {
        if (claims.size > 0) post({ kind: "talk-audio", tabId, active: true })
        return
      }
      if (data.kind !== "talk-audio") return
      const before = getTalkAudioStatus()
      unverifiedStoredPeers.delete(data.tabId)
      if (data.active) {
        remoteActiveTabs.add(data.tabId)
        handshakePending = false
        clearHandshakeTimer()
      } else {
        remoteActiveTabs.delete(data.tabId)
      }
      if (getTalkAudioStatus() !== before) notify()
    }
    channel = ch
    if (!unloadBound && typeof window !== "undefined" && typeof window.addEventListener === "function") {
      unloadBound = true
      window.addEventListener("pagehide", onPageUnload)
      window.addEventListener("beforeunload", onPageUnload)
    }
    if (storedPeers.length > 0) {
      unverifiedStoredPeers = new Set(storedPeers)
      handshakePending = true
      clearHandshakeTimer()
      handshakeTimer = setTimeout(() => {
        handshakeTimer = null
        const before = getTalkAudioStatus()
        handshakePending = false
        pruneUnverifiedStoredPeers()
        if (getTalkAudioStatus() !== before) notify()
      }, VERIFY_HANDSHAKE_MS)
      ;(handshakeTimer as { unref?: () => void }).unref?.()
    } else {
      unverifiedStoredPeers = new Set()
      handshakePending = false
    }
    post({ kind: "talk-audio-query", tabId })
  } catch {
    channel = null
    handshakePending = false
    unverifiedStoredPeers = new Set()
  }
}

function maybeCloseChannel(): void {
  if (claims.size > 0 || listeners.size > 0 || retainers > 0) return
  clearHandshakeTimer()
  handshakePending = false
  unverifiedStoredPeers = new Set()
  if (channel) {
    try { channel.close() } catch { /* ignore */ }
    channel = null
  }
  remoteActiveTabs.clear()
  activeStorage = null
  if (unloadBound && typeof window !== "undefined" && typeof window.removeEventListener === "function") {
    unloadBound = false
    window.removeEventListener("pagehide", onPageUnload)
    window.removeEventListener("beforeunload", onPageUnload)
  }
}

/** Keeps the cross-window Talk audio channel open and synced before the banner chunk loads. */
export function retainActiveTalkAudioChannel(storage?: ClientStorage): () => void {
  retainers += 1
  openChannel(storage)
  let released = false
  return () => {
    if (released) return
    released = true
    retainers = Math.max(0, retainers - 1)
    maybeCloseChannel()
  }
}

/** Claims active Talk audio until the returned release function is called. Safe to call release multiple times. */
export function claimActiveTalkAudio(storage?: ClientStorage): () => void {
  const token = Symbol("talk-audio")
  const wasLocal = claims.size > 0
  const before = getTalkAudioStatus(storage)
  openChannel(storage)
  claims.add(token)
  if (!wasLocal) {
    setOwnStoredClaim(true, storage)
    post({ kind: "talk-audio", tabId, active: true })
  }
  if (getTalkAudioStatus(storage) !== before) notify()
  return () => {
    if (!claims.delete(token)) return
    const stillLocal = claims.size > 0
    if (!stillLocal) {
      setOwnStoredClaim(false, storage)
      post({ kind: "talk-audio", tabId, active: false })
    }
    if (!isActiveTalkAudio()) notify()
    maybeCloseChannel()
  }
}

export function isActiveTalkAudio(): boolean {
  return claims.size > 0 || remoteActiveTabs.size > 0
}

/**
 * Current cross-window Talk audio status:
 * - `"active"`: this tab or a confirmed popped-out peer on the same origin is running Talk audio.
 * - `"pending"`: another tab recorded an active Talk claim in shared storage and the brief BroadcastChannel
 *   verification handshake is in flight; callers hold chimes until confirmed or pruned.
 * - `"idle"`: no active Talk audio locally or in another tab.
 */
export function getTalkAudioStatus(storage?: ClientStorage): TalkAudioStatus {
  if (claims.size > 0 || remoteActiveTabs.size > 0) return "active"
  if (handshakePending) return "pending"
  if (!channel && readOtherStoredPeers(storage).length > 0) return "pending"
  return "idle"
}

export function subscribeActiveTalkAudio(listener: () => void, storage?: ClientStorage): () => void {
  openChannel(storage)
  listeners.add(listener)
  return () => {
    listeners.delete(listener)
    maybeCloseChannel()
  }
}
