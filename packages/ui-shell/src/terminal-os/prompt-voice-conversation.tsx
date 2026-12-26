// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Prompt bar live voice conversation entry and floating voice pill (row 1248).
// Lazy-loaded from prompt-bar.tsx so browser live audio and PCM framing stay in a deferred chunk.
import { PromptIconButton } from "../design-system/PromptIconButton.js"
import { useEffect, useMemo, useRef, useState, type MutableRefObject } from "react"
import { createPortal } from "react-dom"
import type { AgentRef, Navigator } from "@chariox/terminal-domain"
import type { VoiceConversationState } from "@chariox/terminal-domain/voice"

import { createBrowserLiveAudioDriver, type LiveAudioDriver } from "./data/browser-live-audio.js"
import { useVoiceConversation } from "./data/use-voice-conversation.js"

export interface PromptVoiceConversationProps {
  readonly navigator: Navigator
  readonly target: AgentRef | null
  readonly targetName?: string | undefined
  readonly phone: boolean
  readonly onBeforeStart: () => void
  readonly onActiveChange?: ((active: boolean) => void) | undefined
  readonly endRef?: MutableRefObject<(() => void) | null> | undefined
  readonly notify: (message: string) => void
  readonly host: HTMLElement | null
  readonly audioDriver?: LiveAudioDriver | undefined
}

function stateLabel(state: VoiceConversationState): string {
  if (state === "listening") return "Listening"
  if (state === "thinking") return "Thinking"
  return "Speaking"
}

export default function PromptVoiceConversation({
  navigator,
  target,
  targetName,
  phone,
  onBeforeStart,
  onActiveChange,
  endRef,
  notify,
  host,
  audioDriver,
}: PromptVoiceConversationProps) {
  const driver = useMemo(() => audioDriver ?? createBrowserLiveAudioDriver(), [audioDriver])
  const conversation = useVoiceConversation(navigator, driver)
  const [starting, setStarting] = useState(false)
  const startingRef = useRef(false)
  const notifyRef = useRef(notify)
  notifyRef.current = notify
  const lastEndedRef = useRef<string | null>(null)
  const active = conversation.active

  useEffect(() => {
    onActiveChange?.(Boolean(active || starting))
    return () => { onActiveChange?.(false) }
  }, [onActiveChange, active, starting])

  useEffect(() => {
    if (!endRef) return
    endRef.current = active || starting ? () => { void conversation.end() } : null
    return () => { endRef.current = null }
  }, [endRef, active, starting, conversation.end])

  useEffect(() => {
    if (conversation.ended && conversation.ended !== lastEndedRef.current) {
      lastEndedRef.current = conversation.ended
      notifyRef.current(conversation.ended)
    } else if (!conversation.ended) {
      lastEndedRef.current = null
    }
  }, [conversation.ended])

  const toggle = () => {
    if (active) {
      void conversation.end()
      return
    }
    if (!target || startingRef.current) return
    startingRef.current = true
    setStarting(true)
    onBeforeStart()
    void conversation.start(target.kernelId, target).finally(() => {
      startingRef.current = false
      setStarting(false)
    })
  }

  const talkName = targetName?.trim() || ""
  const label = active ? "End live voice conversation" : target && talkName ? `Talk to ${talkName}` : "Talk"
  const tooltip = active
    ? "End voice conversation"
    : target
      ? talkName ? `Talk to ${talkName}` : "Talk"
      : "Open a Room or Assistant to talk"

  const pillHost = host ?? (typeof document !== "undefined" ? document.querySelector<HTMLElement>(".terminal-os .shell") : null)
  const kernelAgentName = active?.view.agent_name?.trim() || ""
  const sameActiveTarget = Boolean(
    active
    && target
    && active.view.target.session_id === target.sessionId
    && active.view.target.agent_id === target.agentId,
  )
  const kernelIsRawId = Boolean(active && kernelAgentName === active.view.target.agent_id)
  const pillAgentName = active
    ? ((!kernelIsRawId && kernelAgentName) || (sameActiveTarget ? talkName : "") || kernelAgentName || "Assistant")
    : (talkName || "Assistant")
  const pillState = active ? stateLabel(active.state) : "Connecting…"
  const pill = (active || starting) && pillHost ? createPortal(
    <div
      className="voice-pill"
      role="region"
      aria-label={`Voice conversation with ${pillAgentName}`}
      data-voice-conversation-pill=""
      data-voice-state={active?.state ?? "starting"}
      data-voice-engine={active?.view.engine.kind ?? "starting"}
    >
      <div className="voice-pill-row">
        <span className="voice-pill-identity">
          <span className="voice-pill-dot" aria-hidden="true" />
          <span className="voice-pill-agent">{pillAgentName}</span>
          <span className="voice-pill-state">{pillState}</span>
          {active?.view.engine.kind === "step_by_step" ? <span className="voice-pill-mode">Step-by-step</span> : null}
        </span>
        <span className="voice-pill-actions">
          {active ? (
            <>
              <button
                type="button"
                className={`voice-pill-icon${active.micMuted ? " muted" : ""}`}
                data-action="voice-conversation-mute"
                aria-label={active.micMuted ? "Unmute microphone" : "Mute microphone"}
                aria-pressed={active.micMuted}
                data-tooltip={active.micMuted ? "Unmute microphone" : "Mute microphone"}
                onClick={() => conversation.setMicMuted(!active.micMuted)}
              >
                <svg className="icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" aria-hidden="true">
                  <rect x="9" y="3" width="6" height="11" rx="3" />
                  <path d="M5 11a7 7 0 0 0 14 0M12 18v3" />
                  {active.micMuted ? <path d="m4 4 16 16" /> : null}
                </svg>
              </button>
              <button
                type="button"
                className={`voice-pill-icon${active.speaker ? "" : " muted"}`}
                data-action="voice-conversation-speaker"
                aria-label={active.speaker ? "Mute voice speaker" : "Unmute voice speaker"}
                aria-pressed={!active.speaker}
                data-tooltip={active.speaker ? "Mute voice speaker" : "Unmute voice speaker"}
                onClick={() => { void conversation.setSpeaker(!active.speaker) }}
              >
                <svg className="icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" aria-hidden="true">
                  <path d="M3 9h4l5-4v14l-5-4H3z" />
                  <path d={active.speaker ? "M16 8q5 4 0 8m2-11q8 7 0 14" : "m16 9 5 6m0-6-5 6"} />
                </svg>
              </button>
            </>
          ) : null}
          <button
            type="button"
            className="voice-pill-end"
            data-action="voice-conversation-end"
            aria-label="End voice conversation"
            onClick={() => { void conversation.end() }}
          >
            End
          </button>
        </span>
      </div>
      {active && active.captions.length > 0 ? (
        <div className="voice-pill-captions" data-voice-captions="" aria-live="polite">
          {active.captions.map(caption => (
            <p key={caption.line} className="voice-pill-caption" data-voice-speaker={caption.speaker}>
              <strong>{caption.speaker === "person" ? "You" : pillAgentName}:</strong> {caption.text}
            </p>
          ))}
        </div>
      ) : null}
      {active?.micError ? (
        <p className="voice-pill-error" data-voice-mic-error="" role="status">{active.micError}</p>
      ) : null}
    </div>,
    pillHost,
  ) : null

  return (
    <>
      <PromptIconButton
        className={`${active ? " active" : ""}`}
        data-action="toggle-voice-conversation"
        data-voice-state={active?.state}
        data-voice-target-name={target && talkName ? talkName : undefined}
        data-tooltip={tooltip}
        aria-label={label}
        aria-pressed={Boolean(active)}
        aria-busy={starting || undefined}
        disabled={!active && (!target || starting)}
        onClick={toggle}
      >
        <svg className="icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" aria-hidden="true">
          <path d="M4 10v4M8 6v12M12 4v16M16 7v10M20 10v4" />
        </svg>
      </PromptIconButton>
      {pill}
    </>
  )
}
