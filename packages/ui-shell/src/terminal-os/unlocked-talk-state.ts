// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Unlocked double-press talk state helpers for PromptBar (no floating overlay covering Browser or Apps).
import { useEffect, useMemo, useRef, type RefObject } from "react"
import { deviceLockResource, type KernelId, type LockTalk, type OutlineKernel } from "@chariox/terminal-domain"
import { EMBEDDED_USER_ACTIVITY_EVENT } from "../embedded-user-activity.js"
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
  if (state === "remote_unreachable") return "I can’t reach this agent’s machine."
  if (state === "remote_older") return "Update this agent’s machine to talk to it from the phone."
  if (state === "delivery_uncertain") return "I can’t tell whether the message arrived."
  if (state === "no_agent") return "There is nobody to talk to yet. Create an Assistant."
  if (state === "failed") return "That did not work."
  return null
}

export function unlockedTalkLevels(levels: readonly number[] | undefined): readonly number[] {
  return levels?.length ? levels.map(level => level / 100) : unlockedTalkRestingLevels
}

/**
 * Row 2501: once nobody spoke, clear unlocked "Nothing heard." on the next press, key,
 * embedded App/Browser iframe interaction, or shell window/tab/overlay change without swallowing it.
 */
export function useAutoClearNothingHeardTalk({
  active,
  surfaceKey,
  onDismiss,
  rootRef,
}: {
  readonly active: boolean
  readonly surfaceKey?: string | undefined
  readonly onDismiss: () => void
  readonly rootRef: RefObject<HTMLElement | null>
}): void {
  const dismissRef = useRef(onDismiss)
  dismissRef.current = onDismiss

  const surfaceRef = useRef<string | undefined>(undefined)
  useEffect(() => {
    if (!active) {
      surfaceRef.current = undefined
      return
    }
    if (surfaceRef.current === undefined) {
      surfaceRef.current = surfaceKey
      return
    }
    if (surfaceKey !== surfaceRef.current) {
      surfaceRef.current = surfaceKey
      dismissRef.current()
    }
  }, [active, surfaceKey])

  useEffect(() => {
    if (!active) return
    const doc = rootRef.current?.ownerDocument ?? document
    const win = doc.defaultView
    const clear = () => dismissRef.current()
    const onWindowBlur = () => {
      if (doc.activeElement?.tagName === "IFRAME") clear()
    }
    const extraDocs = new Set<Document>()
    const seenShadows = new Set<ShadowRoot>()
    const collect = (scope: ParentNode | null | undefined, depth = 0) => {
      if (!scope || depth > 64) return
      for (const el of Array.from(scope.querySelectorAll("*"))) {
        const shadow = el.shadowRoot
        if (shadow && !seenShadows.has(shadow)) {
          seenShadows.add(shadow)
          collect(shadow, depth + 1)
        }
        if (el.localName === "iframe") {
          try {
            const innerDoc = (el as HTMLIFrameElement).contentDocument
            if (!innerDoc || innerDoc === doc || extraDocs.has(innerDoc)) continue
            extraDocs.add(innerDoc)
            collect(innerDoc, depth + 1)
          } catch { /* cross-origin or opaque-origin iframe */ }
        }
      }
    }
    collect(doc)
    doc.addEventListener("pointerdown", clear, true)
    doc.addEventListener("click", clear, true)
    doc.addEventListener("keydown", clear, true)
    doc.addEventListener(EMBEDDED_USER_ACTIVITY_EVENT, clear)
    win?.addEventListener("blur", onWindowBlur)
    for (const innerDoc of extraDocs) {
      innerDoc.addEventListener("pointerdown", clear, true)
      innerDoc.addEventListener("click", clear, true)
      innerDoc.addEventListener("keydown", clear, true)
    }
    return () => {
      doc.removeEventListener("pointerdown", clear, true)
      doc.removeEventListener("click", clear, true)
      doc.removeEventListener("keydown", clear, true)
      doc.removeEventListener(EMBEDDED_USER_ACTIVITY_EVENT, clear)
      win?.removeEventListener("blur", onWindowBlur)
      for (const innerDoc of extraDocs) {
        innerDoc.removeEventListener("pointerdown", clear, true)
        innerDoc.removeEventListener("click", clear, true)
        innerDoc.removeEventListener("keydown", clear, true)
      }
    }
  }, [active, rootRef])
}
