// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Tracks whether any Talk session (live voice conversation or active read-aloud speech) is using audio
// in this document or a popped-out window on the same origin so notification chimes stay silent while
// banners still show.
const CHANNEL_NAME = "chariox:active-talk-audio"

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
let unloadBound = false

function notify(): void {
  for (const listener of [...listeners]) listener()
}

function post(message: ChannelMessage): void {
  try {
    channel?.postMessage(message)
  } catch {
    // Channel may already be closing during document unload.
  }
}

const onPageUnload = () => {
  if (claims.size > 0) post({ kind: "talk-audio", tabId, active: false })
}

function openChannel(): void {
  if (channel) return
  const Ctor = (globalThis as { BroadcastChannel?: typeof BroadcastChannel }).BroadcastChannel
  if (typeof Ctor !== "function") return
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
      const wasActive = isActiveTalkAudio()
      if (data.active) remoteActiveTabs.add(data.tabId)
      else remoteActiveTabs.delete(data.tabId)
      if (isActiveTalkAudio() !== wasActive) notify()
    }
    channel = ch
    if (!unloadBound && typeof window !== "undefined" && typeof window.addEventListener === "function") {
      unloadBound = true
      window.addEventListener("pagehide", onPageUnload)
      window.addEventListener("beforeunload", onPageUnload)
    }
    post({ kind: "talk-audio-query", tabId })
  } catch {
    channel = null
  }
}

function maybeCloseChannel(): void {
  if (claims.size > 0 || listeners.size > 0) return
  if (channel) {
    try { channel.close() } catch { /* ignore */ }
    channel = null
  }
  remoteActiveTabs.clear()
  if (unloadBound && typeof window !== "undefined" && typeof window.removeEventListener === "function") {
    unloadBound = false
    window.removeEventListener("pagehide", onPageUnload)
    window.removeEventListener("beforeunload", onPageUnload)
  }
}

/** Claims active Talk audio until the returned release function is called. Safe to call release multiple times. */
export function claimActiveTalkAudio(): () => void {
  const token = Symbol("talk-audio")
  const wasLocal = claims.size > 0
  const wasActive = isActiveTalkAudio()
  openChannel()
  claims.add(token)
  if (!wasLocal) post({ kind: "talk-audio", tabId, active: true })
  if (!wasActive) notify()
  return () => {
    if (!claims.delete(token)) return
    const stillLocal = claims.size > 0
    if (!stillLocal) post({ kind: "talk-audio", tabId, active: false })
    if (!isActiveTalkAudio()) notify()
    maybeCloseChannel()
  }
}

export function isActiveTalkAudio(): boolean {
  return claims.size > 0 || remoteActiveTabs.size > 0
}

export function subscribeActiveTalkAudio(listener: () => void): () => void {
  openChannel()
  listeners.add(listener)
  return () => {
    listeners.delete(listener)
    maybeCloseChannel()
  }
}
