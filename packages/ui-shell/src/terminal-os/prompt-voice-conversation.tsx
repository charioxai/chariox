// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Prompt bar live voice conversation entry (row 1248): no floating pill — state lives on the Talk icon,
// speaker and microphone mute use the Prompt bar's own icons, and errors show in the single banner line above the prompt.
// Lazy-loaded from prompt-bar.tsx so browser live audio and PCM framing stay in a deferred chunk.
import { PromptIconButton } from "../design-system/PromptIconButton.js"
import { useEffect, useMemo, useRef, useState, type MutableRefObject } from "react"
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
  readonly onStateChange?: ((state: VoiceConversationState | "connecting" | null) => void) | undefined
  readonly onSpeakerChange?: ((speaker: boolean | null) => void) | undefined
  readonly speakerControlRef?: MutableRefObject<((speaker: boolean) => void) | null> | undefined
  readonly onMicMutedChange?: ((muted: boolean | null) => void) | undefined
  readonly micMuteControlRef?: MutableRefObject<((muted: boolean) => void) | null> | undefined
  readonly onProblem?: ((problem: string | null) => void) | undefined
  readonly endRef?: MutableRefObject<(() => void) | null> | undefined
  readonly notify: (message: string) => void
  readonly audioDriver?: LiveAudioDriver | undefined
}

function stateTooltip(state: VoiceConversationState | "connecting", speakerOn: boolean): string {
  if (state === "connecting") return "Connecting — press to end"
  if (state === "reconnecting") return "Reconnecting — press to end"
  if (state === "listening") return "Listening — press to end"
  if (state === "thinking") return "Thinking — press to end"
  return speakerOn ? "Speaking — press to end" : "Speaking (speaker muted) — press to end"
}

function voiceProblemText(reason: string | null): string | null {
  if (!reason) return null
  if (/live voice connection was interrupted/i.test(reason)) {
    return "The talk ended because the line dropped. Press Talk to go on."
  }
  return reason
}

export default function PromptVoiceConversation({
  navigator,
  target,
  targetName,
  phone,
  onBeforeStart,
  onActiveChange,
  onStateChange,
  onSpeakerChange,
  speakerControlRef,
  onMicMutedChange,
  micMuteControlRef,
  onProblem,
  endRef,
  notify,
  audioDriver,
}: PromptVoiceConversationProps) {
  const driver = useMemo(() => audioDriver ?? createBrowserLiveAudioDriver(), [audioDriver])
  const conversation = useVoiceConversation(navigator, driver)
  const [starting, setStarting] = useState(false)
  const startingRef = useRef(false)
  const notifyRef = useRef(notify)
  notifyRef.current = notify
  const problemRef = useRef(onProblem)
  problemRef.current = onProblem
  const lastReportedRef = useRef<string | null>(null)
  const active = conversation.active

  useEffect(() => {
    onActiveChange?.(Boolean(active || starting))
    return () => { onActiveChange?.(false) }
  }, [onActiveChange, active, starting])

  useEffect(() => {
    onSpeakerChange?.(active ? active.speaker : null)
    return () => { onSpeakerChange?.(null) }
  }, [onSpeakerChange, active?.speaker, active])

  useEffect(() => {
    if (!speakerControlRef) return
    speakerControlRef.current = active ? (speaker: boolean) => { void conversation.setSpeaker(speaker) } : null
    return () => { speakerControlRef.current = null }
  }, [speakerControlRef, active, conversation.setSpeaker])

  useEffect(() => {
    onMicMutedChange?.(active ? active.micMuted : null)
    return () => { onMicMutedChange?.(null) }
  }, [onMicMutedChange, active?.micMuted, active])

  useEffect(() => {
    if (!micMuteControlRef) return
    micMuteControlRef.current = active ? (muted: boolean) => { conversation.setMicMuted(muted) } : null
    return () => { micMuteControlRef.current = null }
  }, [micMuteControlRef, active, conversation.setMicMuted])

  useEffect(() => {
    if (!endRef) return
    endRef.current = active || starting ? () => { void conversation.end() } : null
    return () => { endRef.current = null }
  }, [endRef, active, starting, conversation.end])

  const currentProblem = voiceProblemText(active?.micError ?? conversation.ended ?? null)
  useEffect(() => {
    if (currentProblem && currentProblem !== lastReportedRef.current) {
      lastReportedRef.current = currentProblem
      if (problemRef.current) problemRef.current(currentProblem)
      else notifyRef.current(currentProblem)
    } else if (!currentProblem && lastReportedRef.current !== null) {
      lastReportedRef.current = null
      problemRef.current?.(null)
    }
  }, [currentProblem])

  const toggle = () => {
    if (active || startingRef.current) {
      void conversation.end()
      return
    }
    if (!target) return
    startingRef.current = true
    setStarting(true)
    lastReportedRef.current = null
    problemRef.current?.(null)
    onBeforeStart()
    void conversation.start(target.kernelId, target).finally(() => {
      startingRef.current = false
      setStarting(false)
    })
  }

  const voiceState: VoiceConversationState | "connecting" | undefined = active
    ? active.state
    : starting
      ? "connecting"
      : undefined
  useEffect(() => {
    onStateChange?.(voiceState ?? null)
    return () => { onStateChange?.(null) }
  }, [onStateChange, voiceState])
  const speakerOn = active ? active.speaker : true
  const voiceSpeaker = active ? (active.speaker ? "on" : "muted") : undefined
  const talkName = targetName?.trim() || ""
  const label = voiceState ? "End live voice conversation" : target && talkName ? `Talk to ${talkName}` : "Talk"
  const tooltip = voiceState
    ? stateTooltip(voiceState, speakerOn)
    : target
      ? talkName ? `Talk to ${talkName}` : "Talk"
      : "Open a Room or Assistant to talk"

  return (
    <PromptIconButton
      className={`${voiceState ? " active" : ""}`}
      data-action="toggle-voice-conversation"
      data-voice-state={voiceState}
      data-voice-speaker={voiceSpeaker}
      data-voice-engine={active?.view.engine.kind}
      data-voice-target-name={target && talkName ? talkName : undefined}
      data-tooltip={tooltip}
      aria-label={label}
      aria-pressed={Boolean(voiceState)}
      aria-busy={starting || undefined}
      disabled={!voiceState && !target}
      onMouseDown={event => { if (phone) event.preventDefault() }}
      onPointerDown={event => { if (phone) event.preventDefault() }}
      onClick={toggle}
    >
      <svg className="icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" aria-hidden="true">
        <line className="voice-bar voice-bar-1" x1="4" y1="10" x2="4" y2="14" />
        <line className="voice-bar voice-bar-2" x1="8" y1="6" x2="8" y2="18" />
        <line className="voice-bar voice-bar-3" x1="12" y1="4" x2="12" y2="20" />
        <line className="voice-bar voice-bar-4" x1="16" y1="7" x2="16" y2="17" />
        <line className="voice-bar voice-bar-5" x1="20" y1="10" x2="20" y2="14" />
      </svg>
    </PromptIconButton>
  )
}
