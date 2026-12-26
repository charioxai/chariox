// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Tracks whether any Talk session (live voice conversation, active read-aloud speech, or kernel double-press Talk)
// is using audio on this terminal so notification chimes stay silent while banners still show.
import type { LockTalk } from "@chariox/terminal-domain"

const listeners = new Set<() => void>()
const claims = new Set<symbol>()

function notify(): void {
  for (const listener of [...listeners]) listener()
}

/** Claims active Talk audio until the returned release function is called. Safe to call release multiple times. */
export function claimActiveTalkAudio(): () => void {
  const token = Symbol("talk-audio")
  const wasActive = claims.size > 0
  claims.add(token)
  if (!wasActive) notify()
  return () => {
    if (!claims.delete(token)) return
    if (claims.size === 0) notify()
  }
}

export function isActiveTalkAudio(): boolean {
  return claims.size > 0
}

export function subscribeActiveTalkAudio(listener: () => void): () => void {
  listeners.add(listener)
  return () => { listeners.delete(listener) }
}

const RUNNING_LOCK_TALK_STATES: ReadonlySet<LockTalk["state"]> = new Set([
  "listening",
  "understanding",
  "heard",
  "thinking",
  "answering",
])

export function isLockTalkRunning(talk: Pick<LockTalk, "state"> | null | undefined): boolean {
  return Boolean(talk && RUNNING_LOCK_TALK_STATES.has(talk.state))
}
