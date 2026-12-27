// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Prompt bar mute/unmute control (P1 Speak + P2 Conversation Barge-In): lazy-loaded so the initial bundle stays within budget.
// Reuses the exact mobile mute button (`data-action="toggle-mute"`, exact SVG paths) from phone-prompt-sound.tsx.
import { PromptIconButton } from "../design-system/PromptIconButton.js"
import { memo, useEffect, useMemo, useRef, useState, type MutableRefObject } from "react"
import {
  type AgentRef,
  type ClientStorage,
  type DictationRecorder,
  type KernelId,
  type LiveDictationRecording,
  type Navigator,
} from "@chariox/terminal-domain"
import {
  createVoiceSpeakerController,
  kernelVoiceFor,
  onVoiceBargeInChanged,
  promptSoundKey,
  readVoiceBargeInEnabled,
  voiceSetupKey,
  VoiceServiceError,
  type KernelVoice,
  type VoiceSpeakerController,
} from "@chariox/terminal-domain/voice"

import { browserVoicePlayer, type VoicePlayer } from "@chariox/ui-web-platform/browser-voice-player"
import { useScreenLocked } from "./screen-lock-context.js"
import { claimActiveTalkAudio } from "./talk-audio-state.js"
import { reportUiError } from "./ui-error.js"
import type { BargeInHandoff, VoicePlaybackBridge } from "./use-dictation.js"
import { VoiceModelMenu } from "./voice-model-menu.js"

/** Ring buffer cap (~250 ms at 16 kHz mono s16le) preserved across barge-in handoff so initial syllables are not lost. */
const bargeInRingMaxBytes = 16_000 * 2 * 0.25

function plainVoiceError(error: unknown): string | null {
  const failure = error instanceof VoiceServiceError ? error.failure : undefined
  if (failure === "kernelUnreachable") return null
  if (failure === "quota") return "Voice service rate limit or quota reached. Try again shortly or check your account limits."
  if (failure === "badKey") return "The speech service rejected the API key. Replace it in Settings → Voice, then try again."
  if (failure === "network") return "Your machine could not reach the speech service. Check its network connection and try again."
  if (failure === "synthesisFailed") return "Speech output could not play. Try again shortly."
  const raw = (error instanceof Error ? error.message : String(error ?? "")).trim()
  const code = (error instanceof Error ? (error as { code?: string }).code : undefined) ?? /code=([a-z_]+)/i.exec(raw)?.[1]
  if (code === "voice_quota") return "Voice service rate limit or quota reached. Try again shortly or check your account limits."
  if (code === "voice_bad_key") return "The speech service rejected the API key. Replace it in Settings → Voice, then try again."
  if (code === "voice_network") return "Your machine could not reach the speech service. Check its network connection and try again."
  return null
}

export interface PromptSoundProps {
  readonly navigator: Navigator
  readonly storage: ClientStorage
  readonly principal: string
  readonly focusedAgent: AgentRef | null
  readonly kernelId: KernelId | null
  readonly openVoiceSettings: (kernelId: KernelId | null) => void
  readonly notify: (message: string) => void
  /** Optional injected player for tests or headless live audio capture. */
  readonly player?: VoicePlayer | undefined
  /** Optional injected voice client for unit tests. */
  readonly voice?: KernelVoice | undefined
  /** Optional microphone recorder supporting live 16 kHz PCM capture for conversation barge-in. */
  readonly dictationRecorder?: DictationRecorder | undefined
  /** Lightweight coordination bridge populated with live speaker state and immediate stopNow(). */
  readonly speakerBridgeRef?: MutableRefObject<VoicePlaybackBridge | null> | undefined
  /** True while prompt dictation is already listening or transcribing. */
  readonly isDictating?: boolean | undefined
  /** True while a live voice conversation or unlocked double-press owns playback; suspends browser read-aloud without changing the single speaker state. */
  readonly suspended?: boolean | undefined
  /** Current speaker output state reported by an active live voice conversation (`null` when no live Talk is active). */
  readonly liveTalkSpeaker?: boolean | null | undefined
  /** Controls the active live voice conversation's speaker output so live Talk follows this single speaker button. */
  readonly liveTalkSpeakerControlRef?: MutableRefObject<((speaker: boolean) => void) | null> | undefined
  /** Non-zero while an unconsumed voice question (double-press or live Talk) requests turning the single speaker state on. */
  readonly voiceQuestionNonce?: number | undefined
  /** Clears the pending voice question once PromptSound has applied it so remounting PromptSound never re-enables sound. */
  readonly onVoiceQuestionHandled?: ((nonce: number) => void) | undefined
  /** Called when the person explicitly taps the speaker button. */
  readonly onUserToggle?: (() => void) | undefined
  /** Silences an active unlocked double-press talk immediately when the person taps the speaker button off. */
  readonly onSilenceUnlockedTalk?: (() => void) | undefined
  /** Invoked immediately after speech onset interrupts active TTS playback. */
  readonly onBargeIn?: ((handoff: BargeInHandoff) => void) | undefined
}

const PromptSound = memo(function PromptSound({
  navigator,
  storage,
  principal,
  focusedAgent,
  kernelId,
  openVoiceSettings,
  notify,
  player: injectedPlayer,
  voice: injectedVoice,
  dictationRecorder,
  speakerBridgeRef,
  isDictating = false,
  suspended = false,
  liveTalkSpeaker = null,
  liveTalkSpeakerControlRef,
  voiceQuestionNonce = 0,
  onVoiceQuestionHandled,
  onUserToggle,
  onSilenceUnlockedTalk,
  onBargeIn,
}: PromptSoundProps) {
  const soundKey = useMemo(() => promptSoundKey(principal), [principal])
  // Defaults to muted (`true`) when no explicit `"audible"` choice is stored for this principal.
  const [muted, setMuted] = useState(() => storage.read(soundKey) !== "audible")
  const [bargeInEnabled, setBargeInEnabled] = useState(() => readVoiceBargeInEnabled(storage, principal))
  const [speaking, setSpeaking] = useState(false)
  const [menuKernel, setMenuKernel] = useState<KernelId | null>(null)
  const screenLocked = useScreenLocked()
  const button = useRef<HTMLButtonElement | null>(null)
  const voice = useMemo(() => injectedVoice ?? kernelVoiceFor(navigator), [injectedVoice, navigator])

  const ownPlayer = useRef<VoicePlayer | undefined>(undefined)
  const speakerRef = useRef<VoiceSpeakerController | null>(null)
  const callbacks = useRef({ openVoiceSettings, notify, onBargeIn })
  callbacks.current = { openVoiceSettings, notify, onBargeIn }

  const mutedRef = useRef(muted)
  mutedRef.current = muted
  const screenLockedRef = useRef(screenLocked)
  screenLockedRef.current = screenLocked
  const suspendedRef = useRef(suspended)
  suspendedRef.current = suspended

  // Tracker #1465: one state for button and voice. Asking a question by voice (double-press or live Talk) turns the speaker button on once.
  useEffect(() => {
    if (voiceQuestionNonce <= 0) return
    onVoiceQuestionHandled?.(voiceQuestionNonce)
    if (!mutedRef.current) return
    mutedRef.current = false
    setMuted(false)
    const saved = storage.write(soundKey, "audible")
    if (!saved.saved) reportUiError("prompt.sound", saved.reason)
    getPlayer()?.unlock?.()
    if (!suspendedRef.current && !screenLockedRef.current) {
      speakerRef.current?.setMuted(false)
    }
  }, [voiceQuestionNonce, onVoiceQuestionHandled, storage, soundKey])

  // Keep an active live Talk conversation aligned with the single speaker state (no second switch).
  useEffect(() => {
    if (liveTalkSpeaker === null || !liveTalkSpeakerControlRef?.current) return
    const desiredSpeaker = !muted
    if (liveTalkSpeaker !== desiredSpeaker) {
      liveTalkSpeakerControlRef.current(desiredSpeaker)
    }
  }, [liveTalkSpeaker, liveTalkSpeakerControlRef, muted])

  useEffect(() => {
    setBargeInEnabled(readVoiceBargeInEnabled(storage, principal))
    return onVoiceBargeInChanged((changedPrincipal, choice) => {
      if (changedPrincipal === principal) setBargeInEnabled(choice !== "disabled")
    })
  }, [storage, principal])

  // Keep player stable; create a browser Web Audio player lazily only if none was injected.
  const getPlayer = (): VoicePlayer | undefined => {
    if (injectedPlayer) return injectedPlayer
    if (!ownPlayer.current) ownPlayer.current = browserVoicePlayer()
    return ownPlayer.current
  }

  useEffect(() => {
    const activePlayer = getPlayer()
    const controller = createVoiceSpeakerController({
      navigator,
      player: activePlayer,
      onError: error => {
        reportUiError("voice.speak", error)
        const message = plainVoiceError(error)
        if (message) callbacks.current.notify(message)
      },
      onSetupNeeded: targetKernel => checkSetupOnUnmute(targetKernel),
      onSpeakingChange: setSpeaking,
    })
    speakerRef.current = controller
    if (focusedAgent) controller.setFocusedAgent(focusedAgent)
    controller.setMuted(mutedRef.current || screenLockedRef.current || suspendedRef.current)
    return () => {
      controller.dispose()
      if (speakerRef.current === controller) speakerRef.current = null
      setSpeaking(false)
      if (!injectedPlayer && ownPlayer.current) {
        void ownPlayer.current.close().catch(() => {})
        ownPlayer.current = undefined
      }
    }
  }, [navigator, injectedPlayer])

  // Expose live playback state and immediate stopNow() to prompt dictation without duplicating controls.
  useEffect(() => {
    if (!speakerBridgeRef) return
    speakerBridgeRef.current = {
      isSpeaking: () => speakerRef.current?.isSpeaking() ?? false,
      stopNow: () => speakerRef.current?.stopNow(),
      isBargeInEnabled: () => !mutedRef.current && !screenLockedRef.current && !suspendedRef.current && readVoiceBargeInEnabled(storage, principal),
    }
    return () => { speakerBridgeRef.current = null }
  }, [speakerBridgeRef, storage, principal])

  // Track focused agent; null (hidden pane, minimized window, switched desk) retains the previous target.
  useEffect(() => {
    speakerRef.current?.setFocusedAgent(focusedAgent)
  }, [focusedAgent?.kernelId, focusedAgent?.sessionId, focusedAgent?.agentId])

  // Sync effective mute state into the controller (ends the feed on mute, screen lock, or active Talk, and resumes afterward when unmuted).
  useEffect(() => {
    const effectivelyMuted = muted || screenLocked || suspended
    speakerRef.current?.setMuted(effectivelyMuted)
    if (effectivelyMuted) setMenuKernel(null)
  }, [muted, screenLocked, suspended])

  useEffect(() => {
    if (!speaking) return
    return claimActiveTalkAudio(storage)
  }, [speaking, storage])

  // Conversation-mode barge-in: while the agent is speaking aloud and barge-in is enabled,
  // watch live microphone PCM and immediately stop playback + hand off to streaming dictation on speech onset.
  useEffect(() => {
    if (screenLocked || suspended || !speaking || muted || !bargeInEnabled || isDictating || !dictationRecorder?.beginLive) return
    if (!readVoiceBargeInEnabled(storage, principal)) return
    let active = true
    let handedOff = false
    let stoppedByOwner = false
    let liveRecording: LiveDictationRecording | null = null
    let forwardPcm: ((pcm: Uint8Array) => void) | null = null
    const onsetRing: Uint8Array[] = []
    let onsetRingBytes = 0
    const handoffPending: Uint8Array[] = []

    let handoffPendingBytes = 0
    const handoffMaxBytes = bargeInRingMaxBytes * 4
    let adoptionTimer: ReturnType<typeof setTimeout> | null = null
    const abortLive = () => {
      stoppedByOwner = true
      if (adoptionTimer !== null) {
        clearTimeout(adoptionTimer)
        adoptionTimer = null
      }
      handoffPending.length = 0
      handoffPendingBytes = 0
      const current = liveRecording
      liveRecording = null
      current?.abort()
    }
    const adoptedHandle: LiveDictationRecording = {
      async stop() {
        stoppedByOwner = true
        if (adoptionTimer !== null) {
          clearTimeout(adoptionTimer)
          adoptionTimer = null
        }
        handoffPending.length = 0
        handoffPendingBytes = 0
        const current = liveRecording
        liveRecording = null
        if (current) await current.stop()
      },
      abort: abortLive,
    }

    void (async () => {
      const { createConversationBargeInController } = await import(
        "@chariox/terminal-domain/dictation/streaming-dictation"
      )
      if (!active || !speakerRef.current?.isSpeaking()) return
      const controller = createConversationBargeInController({
        isSpeaking: () =>
          !mutedRef.current
          && !screenLockedRef.current
          && readVoiceBargeInEnabled(storage, principal)
          && (speakerRef.current?.isSpeaking() ?? false),
        stopPlayback: () => {
          speakerRef.current?.stopNow()
        },
        onBargeIn: () => {
          if (!active || handedOff) return
          const onBargeInCallback = callbacks.current.onBargeIn
          if (!onBargeInCallback) {
            abortLive()
            return
          }
          handedOff = true
          const total = onsetRing.reduce((sum, chunk) => sum + chunk.byteLength, 0)
          const initialPcm = new Uint8Array(total)
          let offset = 0
          for (const chunk of onsetRing) {
            initialPcm.set(chunk, offset)
            offset += chunk.byteLength
          }
          onsetRing.length = 0
          onsetRingBytes = 0
          adoptionTimer = setTimeout(() => {
            if (!forwardPcm) abortLive()
          }, 1500)
          onBargeInCallback({
            initialPcm,
            takeLiveRecording: receiver => {
              if (adoptionTimer !== null) {
                clearTimeout(adoptionTimer)
                adoptionTimer = null
              }
              if (stoppedByOwner || !liveRecording) return null
              forwardPcm = receiver
              while (handoffPending.length > 0) receiver(handoffPending.shift()!)
              handoffPendingBytes = 0
              return adoptedHandle
            },
          })
        },
      })
      const recording = await dictationRecorder.beginLive!(pcm => {
        if (handedOff) {
          if (forwardPcm) forwardPcm(pcm)
          else if (!stoppedByOwner) {
            handoffPending.push(pcm)
            handoffPendingBytes += pcm.byteLength
            while (handoffPendingBytes > handoffMaxBytes && handoffPending.length > 1) {
              handoffPendingBytes -= handoffPending.shift()!.byteLength
            }
          }
          return
        }
        if (!active) return
        onsetRing.push(pcm)
        onsetRingBytes += pcm.byteLength
        while (onsetRingBytes > bargeInRingMaxBytes && onsetRing.length > 1) {
          onsetRingBytes -= onsetRing.shift()!.byteLength
        }
        controller.feedPcm(pcm)
      })
      if (stoppedByOwner || (!active && !handedOff)) {
        recording.abort()
        return
      }
      liveRecording = recording
    })().catch(() => {
      // Passive barge-in mic access is best-effort and must never disrupt active speech playback.
    })

    return () => {
      active = false
      if (!handedOff && liveRecording) {
        const current = liveRecording
        liveRecording = null
        current.abort()
      }
    }
  }, [screenLocked, suspended, speaking, muted, bargeInEnabled, isDictating, dictationRecorder, storage, principal])

  // Close setup menu when clicking unmute discovers voice is ready or unconfigured.
  const checkSetupOnUnmute = (targetKernel: KernelId | null) => {
    if (!targetKernel) return
    void voice.status(targetKernel).then(status => {
      if (mutedRef.current) return
      const needsCloudKey = status.configured && status.service !== "local" && (status.keyState === "missing" || status.keyState === "locked")
      const needsLocalModel = status.service === "local" && status.model.state !== "ready"
      const localUnsupported = !status.localSupported && (!status.configured || status.service === "local")
      if (needsCloudKey || localUnsupported) {
        callbacks.current.openVoiceSettings(targetKernel)
        return
      }
      if (!status.configured && storage.read(voiceSetupKey(principal, targetKernel)) === "chosen") {
        callbacks.current.openVoiceSettings(targetKernel)
        return
      }
      if (!status.configured || needsLocalModel) {
        setMenuKernel(targetKernel)
      }
    }, error => {
      reportUiError("voice.status", error)
    })
  }

  const displayedMuted = liveTalkSpeaker !== null && liveTalkSpeakerControlRef?.current ? !liveTalkSpeaker : muted

  const toggle = () => {
    onUserToggle?.()
    const nextMuted = !displayedMuted
    mutedRef.current = nextMuted
    setMuted(nextMuted)
    const saved = storage.write(soundKey, nextMuted ? "muted" : "audible")
    if (!saved.saved) reportUiError("prompt.sound", saved.reason)
    if (liveTalkSpeaker !== null && liveTalkSpeakerControlRef?.current) {
      liveTalkSpeakerControlRef.current(!nextMuted)
    }
    if (nextMuted) {
      setMenuKernel(null)
      speakerRef.current?.setMuted(true)
      onSilenceUnlockedTalk?.()
    } else {
      getPlayer()?.unlock?.()
      if (!suspendedRef.current && !screenLockedRef.current) {
        speakerRef.current?.setMuted(false)
        const targetKernel = speakerRef.current?.activeTarget()?.kernelId ?? focusedAgent?.kernelId ?? kernelId
        checkSetupOnUnmute(targetKernel)
      }
    }
  }

  const chooseSetup = (targetKernel: KernelId) => {
    const saved = storage.write(voiceSetupKey(principal, targetKernel), "chosen")
    if (!saved.saved) reportUiError("voice.setup-choice", saved.reason)
  }

  return <>
    <PromptIconButton
      ref={button}
      className={`${displayedMuted ? " muted" : ""}`}
      data-action="toggle-mute"
      data-speaking={speaking ? "true" : undefined}
      data-tooltip={displayedMuted ? "Unmute" : "Mute"}
      aria-label={displayedMuted ? "Unmute" : "Mute"}
      aria-pressed={displayedMuted}
      onClick={toggle}
    >
      <svg className="icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" aria-hidden="true">
        <path d="M3 9h4l5-4v14l-5-4H3z" /><path d={displayedMuted ? "m16 9 5 6m0-6-5 6" : "M16 8q5 4 0 8m2-11q8 7 0 14"} />
      </svg>
    </PromptIconButton>
    {menuKernel && button.current ? (
      <VoiceModelMenu
        trigger={button.current}
        voice={voice}
        kernelId={menuKernel}
        close={() => setMenuKernel(null)}
        ready={() => callbacks.current.notify("Local voice on this machine is ready.")}
        chosen={() => chooseSetup(menuKernel)}
        settings={() => {
          const target = menuKernel
          setMenuKernel(null)
          callbacks.current.openVoiceSettings(target)
        }}
      />
    ) : null}
  </>
})

export default PromptSound
