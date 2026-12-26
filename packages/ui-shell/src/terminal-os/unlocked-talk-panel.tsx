// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2429: compact non-destructive talk panel over an unlocked phone's open App or Browser.
import { memo, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react"
import { IconMicrophone, IconPlayerStop, IconX } from "@tabler/icons-react"
import { deviceLockRequest, type KernelId, type LockTalk, type Navigator } from "@chariox/terminal-domain"

import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { DictationWaveform } from "./dictation-waveform.js"
import { useOnGlass } from "./glass-mark.js"
import { useHeadStyle } from "./head-style.js"
import { phoneTypeScale } from "./phone-type-styles.js"
import { reportUiError } from "./ui-error.js"
import { EMBEDDED_USER_ACTIVITY_EVENT } from "../embedded-user-activity.js"

const talkBars = 36
const restingLevels: readonly number[] = Array.from({ length: talkBars }, () => 0)

function isTalkRunning(state: LockTalk["state"]): boolean {
  return state === "listening" || state === "understanding" || state === "heard" || state === "thinking" || state === "answering"
}

function unlockedTalkStatus(state: LockTalk["state"]): string {
  if (state === "listening") return "Listening"
  if (state === "understanding") return "Understanding…"
  if (state === "heard") return "You said"
  if (state === "thinking") return "Thinking…"
  if (state === "answering" || state === "answered") return "Answer"
  if (state === "nothing_heard") return "Nothing heard."
  if (state === "no_microphone") return "The microphone gives no sound. Press again to retry."
  if (state === "no_speech_model") return "Set up speech recognition in Settings → Voice."
  if (state === "no_agent") return "There is nobody to talk to yet. Create an Assistant."
  return "That did not work."
}

export const unlockedTalkStyles = `
.terminal-os .unlocked-talk-panel {
  position: fixed;
  left: var(--density-gap);
  right: var(--density-gap);
  bottom: calc(env(safe-area-inset-bottom, 0px) + var(--density-gap) * 2);
  max-width: calc(var(--px) * 440);
  margin-inline: auto;
  z-index: calc(var(--z-toast) * 5 + var(--z-dropdown) + var(--z-sidebar));
  display: grid;
  gap: var(--density-gap);
  padding: calc(var(--density-gap) * 1.5);
  background: var(--paper);
  color: var(--ink);
  border: var(--rule);
  border-radius: var(--pane-curve, calc(var(--density-radius) * 1.5));
  corner-shape: var(--cut, round);
  box-shadow: var(--window-shadow);
  font-family: var(--ui-font);
  box-sizing: border-box;
}
@media (max-width: 700px) {
  .terminal-os .unlocked-talk-panel {
    bottom: calc(env(safe-area-inset-bottom, 0px) + var(--phone-prompt-height, 3.375rem) + var(--density-radius) + var(--density-gap) * 2);
  }
}
.terminal-os .unlocked-talk-head {
  display: flex;
  align-items: center;
  gap: var(--density-gap);
  min-width: 0;
}
.terminal-os .unlocked-talk-badge {
  flex: 0 0 auto;
  width: calc(var(--px) * 32);
  height: calc(var(--px) * 32);
  border-radius: 50%;
  corner-shape: round;
  display: grid;
  place-items: center;
  background: var(--surface-hover);
  color: var(--ink);
}
.terminal-os .unlocked-talk-badge[data-active="true"] {
  background: var(--ink);
  color: var(--paper);
}
.terminal-os .unlocked-talk-titles {
  flex: 1 1 auto;
  min-width: 0;
  display: grid;
  gap: calc(var(--px) * 2);
}
.terminal-os .unlocked-talk-agent {
  margin: 0;
  font-size: ${phoneTypeScale.text};
  font-weight: 600;
  line-height: 1.25;
  color: var(--ink);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.terminal-os .unlocked-talk-status {
  margin: 0;
  font-size: ${phoneTypeScale.small};
  line-height: 1.3;
  color: var(--muted);
}
.terminal-os .unlocked-talk-close {
  flex: 0 0 auto;
  min-width: calc(var(--px) * 44);
  min-height: calc(var(--px) * 44);
  display: grid;
  place-items: center;
  padding: 0;
  border-radius: 50%;
  corner-shape: round;
  border: var(--rule);
  background: var(--panel);
  color: var(--ink);
  cursor: var(--cursor-pointer);
  touch-action: manipulation;
}
.terminal-os .unlocked-talk-close:hover:enabled {
  background: var(--surface-hover);
}
.terminal-os .unlocked-talk-close:disabled {
  opacity: 0.5;
  cursor: default;
}
.terminal-os .unlocked-talk-level {
  height: calc(var(--px) * 24);
  display: flex;
  align-items: center;
  justify-content: center;
}
.terminal-os .unlocked-talk-text {
  max-height: 24vh;
  overflow-y: auto;
  display: grid;
  gap: calc(var(--density-gap) * 0.75);
  overscroll-behavior: contain;
}
.terminal-os .unlocked-talk-words,
.terminal-os .unlocked-talk-answer {
  margin: 0;
  font-size: ${phoneTypeScale.text};
  line-height: 1.45;
  white-space: pre-wrap;
  word-break: break-word;
  color: var(--ink);
}
.terminal-os .unlocked-talk-text[data-has-answer="true"] > .unlocked-talk-words {
  font-size: ${phoneTypeScale.small};
  color: var(--muted);
}
`

export const UnlockedTalkPanel = memo(function UnlockedTalkPanel({
  navigator,
  kernelId,
  talk,
  surfaceKey = "",
}: {
  readonly navigator: Navigator
  readonly kernelId: KernelId
  readonly talk: LockTalk
  readonly surfaceKey?: string
}) {
  // Tell kiosk_screen.py while this unlocked panel is open so a touch Close clears talk state
  // cleanly and the next single Power press locks as expected.
  useOnGlass("listens")
  useHeadStyle("unlocked-talk", unlockedTalkStyles)

  const [stopping, setStopping] = useState(false)
  const stoppingRef = useRef(false)
  const panelRef = useRef<HTMLElement>(null)
  const textRef = useRef<HTMLDivElement>(null)
  const running = isTalkRunning(talk.state)
  const listening = talk.state === "listening"
  const levels = useMemo(() => (talk.levels?.length ? talk.levels.map(level => level / 100) : restingLevels), [talk.levels])

  useLayoutEffect(() => {
    stoppingRef.current = false
    setStopping(false)
  }, [talk.state])

  useLayoutEffect(() => {
    if (textRef.current && talk.answer) textRef.current.scrollTop = textRef.current.scrollHeight
  }, [talk.answer])

  const onDismiss = () => {
    if (stoppingRef.current) return
    stoppingRef.current = true
    setStopping(true)
    void navigator
      .requestKernel(kernelId, deviceLockRequest({ action: "talk", on: false }) as unknown as Record<string, unknown>)
      .catch(error => {
        stoppingRef.current = false
        setStopping(false)
        reportUiError("device.lock.talk", error)
      })
  }

  const dismissRef = useRef(onDismiss)
  dismissRef.current = onDismiss

  // Row 2501: once nobody spoke, opening another window/tab/overlay (including from inside an App,
  // notification, or deep link) clears "Nothing heard." automatically.
  const nothingHeardSurfaceRef = useRef<string | undefined>(undefined)
  useEffect(() => {
    if (talk.state !== "nothing_heard") {
      nothingHeardSurfaceRef.current = undefined
      return
    }
    if (nothingHeardSurfaceRef.current === undefined) {
      nothingHeardSurfaceRef.current = surfaceKey
      return
    }
    if (!stopping && surfaceKey !== nothingHeardSurfaceRef.current) {
      nothingHeardSurfaceRef.current = surfaceKey
      dismissRef.current()
    }
  }, [talk.state, surfaceKey, stopping])

  // Row 2501: once nobody spoke, the next press or any touch opening something else — including
  // touches/keys inside embedded App or Browser iframes — clears "Nothing heard." without swallowing it.
  useEffect(() => {
    if (talk.state !== "nothing_heard" || stopping) return
    const doc = panelRef.current?.ownerDocument ?? document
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
  }, [talk.state, stopping])

  if (talk.state === "nothing_heard" && stopping) return null

  const hasText = Boolean(talk.words || talk.answer)

  return (
    <section
      ref={panelRef}
      className="unlocked-talk-panel"
      role="region"
      aria-label={talk.agent ? `Talk to ${talk.agent}` : "Voice talk"}
      data-unlocked-talk={talk.state}
    >
      <header className="unlocked-talk-head">
        <span className="unlocked-talk-badge" data-active={running ? "true" : undefined} aria-hidden="true">
          {listening ? <IconMicrophone size={18} stroke={1.9} /> : <IconMicrophone size={18} stroke={1.7} />}
        </span>
        <div className="unlocked-talk-titles">
          {talk.agent ? <h2 className="unlocked-talk-agent" data-unlocked-talk-agent>{talk.agent}</h2> : null}
          <p className="unlocked-talk-status" role="status" data-unlocked-talk-status>
            {stopping ? "Stopping…" : unlockedTalkStatus(talk.state)}
          </p>
        </div>
        <ToolbarButton
          className="unlocked-talk-close"
          data-action="unlocked-talk-stop"
          label={running ? "Stop" : "Close"}
          disabled={stopping}
          onClick={onDismiss}
        >
          {running ? <IconPlayerStop size={18} stroke={1.9} aria-hidden="true" /> : <IconX size={18} stroke={1.9} aria-hidden="true" />}
        </ToolbarButton>
      </header>
      {listening ? (
        <div className="unlocked-talk-level" aria-hidden="true">
          <DictationWaveform phase="listening" levels={levels} />
        </div>
      ) : null}
      {hasText ? (
        <div ref={textRef} className="unlocked-talk-text" data-has-answer={talk.answer ? "true" : undefined}>
          {talk.words ? <p className="unlocked-talk-words" data-unlocked-talk-words>{talk.words}</p> : null}
          {talk.answer ? <p className="unlocked-talk-answer" data-unlocked-talk-answer aria-live="polite">{talk.answer}</p> : null}
        </div>
      ) : null}
    </section>
  )
})

export default UnlockedTalkPanel
