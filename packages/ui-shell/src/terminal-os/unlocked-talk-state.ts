// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Unlocked double-press talk state helpers for PromptBar (no floating overlay covering Browser or Apps).
import { useMemo } from "react"
import { deviceLockResource, type KernelId, type LockTalk, type OutlineKernel } from "@chariox/terminal-domain"
import { useHolders } from "./data/use-resource.js"
import { useOnGlass } from "./glass-mark.js"

/** Keeps the kiosk "listens" mark in the window title while unlocked double-press talk is active. */
export function UnlockedTalkGlassMark(): null {
  useOnGlass("listens")
  return null
}

export interface UnlockedTalk {
  readonly kernelId: KernelId
  readonly talk: LockTalk
}

const talkBars = 36
export const unlockedTalkRestingLevels: readonly number[] = Array.from({ length: talkBars }, () => 0)

/** Returns active double-press talk state reported by this device's kernel while the screen is unlocked. */
export function useUnlockedTalk(outline: readonly OutlineKernel[]): UnlockedTalk | null {
  const holders = useHolders(deviceLockResource)
  return useMemo(() => {
    for (const kernel of outline) {
      const lock = holders.find(entry => entry.kernel === kernel.id)?.data
      if (lock && lock.enforced_for_client && !lock.locked && lock.talk) {
        return { kernelId: kernel.id, talk: lock.talk }
      }
    }
    return null
  }, [outline, holders])
}

export function isUnlockedTalkRunning(state: LockTalk["state"]): boolean {
  return state === "listening" || state === "understanding" || state === "heard" || state === "thinking" || state === "answering"
}

export function unlockedTalkLabel(state: LockTalk["state"]): string {
  if (state === "listening") return "Listening"
  if (state === "understanding") return "Understanding…"
  if (state === "heard" || state === "thinking") return "Thinking…"
  if (state === "answering") return "Speaking…"
  return ""
}

export function unlockedTalkProblemText(state: LockTalk["state"]): string | null {
  if (state === "nothing_heard") return "Nothing heard."
  if (state === "no_microphone") return "The microphone gives no sound. Check that it is not muted."
  if (state === "no_speech_model") return "Set up speech recognition in Settings → Voice."
  if (state === "no_agent") return "There is nobody to talk to yet. Create an Assistant."
  if (state === "failed") return "That did not work."
  return null
}

export function unlockedTalkLevels(levels: readonly number[] | undefined): readonly number[] {
  return levels?.length ? levels.map(level => level / 100) : unlockedTalkRestingLevels
}
