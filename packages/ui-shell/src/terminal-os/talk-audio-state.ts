// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Tracks whether any Talk session (live voice conversation or active read-aloud speech) is using audio
// in this document or a popped-out window on the same origin so notification chimes stay silent while
// banners still show.
import type { ClientStorage, ClientStorageKey } from "@chariox/terminal-domain"

const CHANNEL_NAME = "chariox:active-talk-audio"
const STALE_CLAIM_CLEANUP_MS = 50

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
let prunedStoredPeers = new Set<string>()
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

function setStoredPeerClaim(peerId: string, active: boolean, storage?: ClientStorage): void {
  const current = readStoredTabs(storage).filter(id => id !== peerId)
  if (active) current.push(peerId)
  writeStoredTabs(current, storage)
}

function pruneUnverifiedStoredPeers(): void {
  if (unverifiedStoredPeers.size === 0) return
  const stale = unverifiedStoredPeers
  unverifiedStoredPeers = new Set()
  for (const id of stale) prunedStoredPeers.add(id)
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
    setStoredPeerClaim(tabId, false)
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
      const before = isActiveTalkAudio(storage)
      unverifiedStoredPeers.delete(data.tabId)
      if (data.active) {
        remoteActiveTabs.add(data.tabId)
        if (prunedStoredPeers.delete(data.tabId)) {
          // A slow peer confirmed after stale-claim cleanup; restore its stored claim for future reloads.
          setStoredPeerClaim(data.tabId, true)
        }
        handshakePending = false
        clearHandshakeTimer()
      } else {
        prunedStoredPeers.delete(data.tabId)
        remoteActiveTabs.delete(data.tabId)
      }
      if (isActiveTalkAudio() !== before) notify()
    }
    channel = ch
    if (!unloadBound && typeof window !== "undefined" && typeof window.addEventListener === "function") {
      unloadBound = true
      window.addEventListener("pagehide", onPageUnload)
      window.addEventListener("beforeunload", onPageUnload)
    }
    if (storedPeers.length > 0) {
      unverifiedStoredPeers = new Set(storedPeers)
      prunedStoredPeers = new Set()
      handshakePending = true
      clearHandshakeTimer()
      handshakeTimer = setTimeout(() => {
        handshakeTimer = null
        const before = isActiveTalkAudio()
        handshakePending = false
        pruneUnverifiedStoredPeers()
        if (isActiveTalkAudio() !== before) notify()
      }, STALE_CLAIM_CLEANUP_MS)
      ;(handshakeTimer as { unref?: () => void }).unref?.()
    } else {
      unverifiedStoredPeers = new Set()
      prunedStoredPeers = new Set()
      handshakePending = false
    }
    post({ kind: "talk-audio-query", tabId })
  } catch {
    channel = null
    handshakePending = false
    unverifiedStoredPeers = new Set()
    prunedStoredPeers = new Set()
  }
}

function maybeCloseChannel(): void {
  if (claims.size > 0 || listeners.size > 0 || retainers > 0) return
  clearHandshakeTimer()
  handshakePending = false
  unverifiedStoredPeers = new Set()
  prunedStoredPeers = new Set()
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
  const before = isActiveTalkAudio(storage)
  openChannel(storage)
  claims.add(token)
  if (!wasLocal) {
    setStoredPeerClaim(tabId, true, storage)
    post({ kind: "talk-audio", tabId, active: true })
  }
  if (isActiveTalkAudio(storage) !== before) notify()
  return () => {
    if (!claims.delete(token)) return
    const stillLocal = claims.size > 0
    if (!stillLocal) {
      setStoredPeerClaim(tabId, false, storage)
      post({ kind: "talk-audio", tabId, active: false })
    }
    if (!isActiveTalkAudio()) notify()
    maybeCloseChannel()
  }
}

/**
 * True whenever notification chimes must stay silent: active local Talk audio, confirmed remote
 * Talk audio in a popped-out window, or an unresolved stored peer claim during startup verification.
 * Stale-claim cleanup only clears future arrivals; banners that arrived during uncertainty stay silent.
 */
export function isActiveTalkAudio(storage?: ClientStorage): boolean {
  if (claims.size > 0 || remoteActiveTabs.size > 0) return true
  if (handshakePending) return true
  if (!channel && readOtherStoredPeers(storage).length > 0) return true
  return false
}

export function subscribeActiveTalkAudio(listener: () => void, storage?: ClientStorage): () => void {
  openChannel(storage)
  listeners.add(listener)
  return () => {
    listeners.delete(listener)
    maybeCloseChannel()
  }
}
