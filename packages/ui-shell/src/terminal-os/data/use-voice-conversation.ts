// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A live voice conversation with an agent (row 1248). The kernel runs the conversation; this device starts it, streams
// its microphone up in 40 ms 16 kHz PCM16LE frames and plays, shows and follows what the `voice_conversation` feed
// sends down: state, captions, audio, barge-in and the end. Nothing is buffered beyond the playback lead.
import { useCallback, useEffect, useRef, useState } from "react"
import {
  REMOTE_CALL_AUDIO_FRAME_SAMPLES,
  float32ToPcm16LeBase64,
  pcm16LeBase64ToFloat32,
  resampleMonoFloat32,
} from "@chariox/terminal-domain/phone/call-audio-pcm"
import {
  deviceLockRefusal,
  type AgentRef,
  type KernelId,
  type Navigator,
} from "@chariox/terminal-domain"
import {
  VOICE_CONVERSATION_INPUT_RATE_HZ,
  VOICE_CONVERSATION_RESOURCE,
  readVoiceConversationResponse,
  voiceConversationEndRequest,
  voiceConversationFeedEventOf,
  voiceConversationPushAudioRequest,
  voiceConversationSetSpeakerRequest,
  voiceConversationStartRequest,
  voiceReadAloudRequest,
  type VoiceCaptionSpeaker,
  type VoiceConversationState,
  type VoiceConversationView,
} from "@chariox/terminal-domain/voice"
import { createBrowserLiveAudioDriver, type LiveAudioDriver } from "./browser-live-audio.js"
import { useScreenLocked } from "../screen-lock-context.js"
import { claimActiveTalkAudio } from "../talk-audio-state.js"

/** The newest caption lines the pill shows. */
const SHOWN_CAPTIONS = 2
const MAX_IN_FLIGHT_UPLINK = 3
const DEFAULT_OUTPUT_RATE_HZ = 24_000
const TERMINAL_VOICE_PUSH_CODES: ReadonlySet<string> = new Set([
  "device_locked",
  "voice_conversation_unknown",
  "voice_conversation_ended",
  "voice_conversation_not_found",
  "not_found",
])

export interface VoiceCaption {
  readonly line: number
  readonly speaker: VoiceCaptionSpeaker
  readonly text: string
}

export interface ActiveVoiceConversation {
  readonly kernelId: KernelId
  readonly view: VoiceConversationView
  readonly state: VoiceConversationState
  readonly captions: readonly VoiceCaption[]
  readonly micMuted: boolean
  readonly speaker: boolean
  /** Why the microphone could not start; the conversation still shows captions. */
  readonly micError: string | null
}

export interface VoiceConversationController {
  readonly active: ActiveVoiceConversation | null
  /** Why the last start or the conversation ended, for the person to read. */
  readonly ended: string | null
  /** Talk with `agent`: the microphone streams up and the live voice answers. */
  start(kernelId: KernelId, agent: AgentRef): Promise<void>
  /** Speaker on with no conversation: `agent`'s replies are read aloud as they stream; replaces an earlier read-aloud. */
  readAloud(kernelId: KernelId, agent: AgentRef): Promise<void>
  end(): Promise<void>
  setMicMuted(muted: boolean): void
  setSpeaker(speaker: boolean): Promise<void>
}

interface Session {
  kernelId: KernelId
  conversationId: string
  listens: boolean
  closed: boolean
  micMuted: boolean
  speaker: boolean
  nextSeq: number
  inFlight: number
  pending: Float32Array
  downlink: ReturnType<LiveAudioDriver["startDownlink"]> | null
  stopFeed: (() => void) | null
  stopUplink: (() => void) | null
  releaseTalkAudio: (() => void) | null
}

export function useVoiceConversation(
  navigator: Pick<Navigator, "requestKernel" | "watchKernelFeed">,
  driver: LiveAudioDriver = createBrowserLiveAudioDriver(),
  screenLockedProp = false,
): VoiceConversationController {
  const [active, setActive] = useState<ActiveVoiceConversation | null>(null)
  const [ended, setEnded] = useState<string | null>(null)
  const sessionRef = useRef<Session | null>(null)
  const driverRef = useRef(driver)
  driverRef.current = driver
  const mountedRef = useRef(true)
  const openGenerationRef = useRef(0)
  const contextLocked = useScreenLocked()
  const screenLocked = screenLockedProp || contextLocked
  const screenLockedRef = useRef(screenLocked)
  screenLockedRef.current = screenLocked

  const teardown = useCallback((session: Session, reason: string | null) => {
    if (session.closed) return
    session.closed = true
    session.releaseTalkAudio?.()
    session.releaseTalkAudio = null
    session.stopUplink?.()
    session.stopFeed?.()
    session.downlink?.stop()
    if (sessionRef.current === session) {
      sessionRef.current = null
      setActive(null)
      setEnded(reason)
    }
  }, [])

  useEffect(() => {
    if (!screenLocked) return
    openGenerationRef.current += 1
    setEnded(null)
    const session = sessionRef.current
    if (!session) return
    teardown(session, null)
    void navigator.requestKernel(session.kernelId, voiceConversationEndRequest(session.conversationId)).catch(() => {})
  }, [screenLocked, navigator, teardown])

  useEffect(() => {
    mountedRef.current = true
    return () => {
      mountedRef.current = false
      openGenerationRef.current += 1
      const session = sessionRef.current
      if (!session) return
      void navigator.requestKernel(session.kernelId, voiceConversationEndRequest(session.conversationId)).catch(() => {})
      teardown(session, null)
    }
  }, [navigator, teardown])

  const open = useCallback(async (kernelId: KernelId, agent: AgentRef, listens: boolean) => {
    if (screenLockedRef.current) return
    const earlier = sessionRef.current
    if (earlier && listens) return
    // A read-aloud follows the focus: the kernel replaces the earlier one, this device drops its feed.
    if (earlier) teardown(earlier, null)
    const generation = ++openGenerationRef.current
    setEnded(null)
    let pendingClaim: (() => void) | null = listens ? claimActiveTalkAudio() : null
    const releasePending = () => {
      pendingClaim?.()
      pendingClaim = null
    }
    let view: VoiceConversationView | undefined
    try {
      view = readVoiceConversationResponse(await navigator.requestKernel(kernelId, listens ? voiceConversationStartRequest(agent) : voiceReadAloudRequest(agent)))
    } catch (error) {
      releasePending()
      if (!mountedRef.current || openGenerationRef.current !== generation) return
      if (screenLockedRef.current || deviceLockRefusal(error).code === "device_locked") return
      setEnded(error instanceof Error ? error.message : "The conversation could not start.")
      return
    }
    if (!mountedRef.current || openGenerationRef.current !== generation || screenLockedRef.current) {
      releasePending()
      if (view) void navigator.requestKernel(kernelId, voiceConversationEndRequest(view.conversation_id)).catch(() => {})
      return
    }
    if (!view) {
      releasePending()
      setEnded("The machine did not start the conversation.")
      return
    }
    const syncReadAloudClaim = (session: Session, speaking: boolean) => {
      if (session.listens) return
      if (speaking && session.speaker && !session.closed) {
        session.releaseTalkAudio ??= claimActiveTalkAudio()
      } else {
        session.releaseTalkAudio?.()
        session.releaseTalkAudio = null
      }
    }
    const session: Session = {
      kernelId, conversationId: view.conversation_id, listens, closed: false, micMuted: false, speaker: view.speaker,
      nextSeq: 0, inFlight: 0, pending: new Float32Array(0), downlink: null, stopFeed: null, stopUplink: null,
      releaseTalkAudio: pendingClaim,
    }
    pendingClaim = null
    syncReadAloudClaim(session, view.state === "speaking")
    sessionRef.current = session
    setActive({ kernelId, view, state: view.state, captions: [], micMuted: false, speaker: view.speaker, micError: null })
    const update = (change: (current: ActiveVoiceConversation) => ActiveVoiceConversation) =>
      setActive(current => current && current.view.conversation_id === session.conversationId ? change(current) : current)
    const playback = () => session.downlink ??= driverRef.current.startDownlink(DEFAULT_OUTPUT_RATE_HZ)

    session.stopFeed = navigator.watchKernelFeed(kernelId, VOICE_CONVERSATION_RESOURCE, { conversation_id: session.conversationId }, {
      snapshot(data) {
        if (session.closed) return
        const event = voiceConversationFeedEventOf(data)
        if (!event) return
        switch (event.kind) {
          case "ready":
            syncReadAloudClaim(session, event.conversation.state === "speaking")
            update(current => ({ ...current, view: event.conversation, state: event.conversation.state, speaker: event.conversation.speaker }))
            return
          case "state":
            syncReadAloudClaim(session, event.state === "speaking")
            update(current => ({ ...current, state: event.state }))
            return
          case "caption":
            update(current => ({
              ...current,
              captions: [...current.captions.filter(caption => caption.line !== event.line), { line: event.line, speaker: event.speaker, text: event.text }]
                .sort((a, b) => a.line - b.line)
                .slice(-SHOWN_CAPTIONS),
            }))
            return
          case "audio":
            if (!session.speaker) return
            syncReadAloudClaim(session, true)
            try { playback().playFrame(pcm16LeBase64ToFloat32(event.pcm_base64), event.sample_rate_hz) } catch { /* one malformed frame is skipped */ }
            return
          case "stop_playback":
            // The person talked over the voice, or turned the speaker off: drop what is still queued.
            syncReadAloudClaim(session, false)
            session.downlink?.stop()
            session.downlink = null
            return
          case "ended":
            teardown(session, event.reason)
        }
      },
      refused(refusal) {
        if (session.closed) return
        const reason = refusal.code === "device_locked" ? null : (refusal.message || "The voice conversation ended.")
        teardown(session, reason)
      },
    })

    if (!listens) return
    try {
      const uplink = await driverRef.current.startUplink((chunk, inputRate) => {
        if (session.closed || session.micMuted) return
        const resampled = inputRate === VOICE_CONVERSATION_INPUT_RATE_HZ ? chunk : resampleMonoFloat32(chunk, inputRate, VOICE_CONVERSATION_INPUT_RATE_HZ)
        const combined = new Float32Array(session.pending.length + resampled.length)
        combined.set(session.pending, 0)
        combined.set(resampled, session.pending.length)
        let offset = 0
        while (offset + REMOTE_CALL_AUDIO_FRAME_SAMPLES <= combined.length) {
          const frame = combined.subarray(offset, offset + REMOTE_CALL_AUDIO_FRAME_SAMPLES)
          offset += REMOTE_CALL_AUDIO_FRAME_SAMPLES
          if (session.inFlight >= MAX_IN_FLIGHT_UPLINK) continue
          session.nextSeq += 1
          session.inFlight += 1
          void navigator
            .requestKernel(kernelId, voiceConversationPushAudioRequest(session.conversationId, session.nextSeq, float32ToPcm16LeBase64(frame)))
            .catch((error: unknown) => {
              const { code } = deviceLockRefusal(error)
              if (code && TERMINAL_VOICE_PUSH_CODES.has(code)) {
                teardown(session, null)
              }
            })
            .finally(() => { session.inFlight = Math.max(0, session.inFlight - 1) })
        }
        session.pending = combined.slice(offset)
      })
      if (session.closed || screenLockedRef.current) {
        uplink.stop()
        if (!session.closed) {
          teardown(session, null)
          void navigator.requestKernel(kernelId, voiceConversationEndRequest(session.conversationId)).catch(() => {})
        }
        return
      }
      session.stopUplink = () => uplink.stop()
    } catch (error) {
      if (session.closed || screenLockedRef.current) return
      update(current => ({ ...current, micError: error instanceof Error ? error.message : "Allow microphone access to talk on this device." }))
    }
  }, [navigator, teardown])
  const start = useCallback((kernelId: KernelId, agent: AgentRef) => open(kernelId, agent, true), [open])
  const readAloud = useCallback((kernelId: KernelId, agent: AgentRef) => open(kernelId, agent, false), [open])

  const end = useCallback(async () => {
    openGenerationRef.current += 1
    const session = sessionRef.current
    if (!session) return
    teardown(session, null)
    await navigator.requestKernel(session.kernelId, voiceConversationEndRequest(session.conversationId)).catch(() => {})
  }, [navigator, teardown])

  const setMicMuted = useCallback((muted: boolean) => {
    const session = sessionRef.current
    if (!session) return
    session.micMuted = muted
    if (muted) session.pending = new Float32Array(0)
    setActive(current => current && { ...current, micMuted: muted })
  }, [])

  const setSpeaker = useCallback(async (speaker: boolean) => {
    const session = sessionRef.current
    if (!session) return
    session.speaker = speaker
    if (!speaker) {
      session.downlink?.stop()
      session.downlink = null
      if (!session.listens) {
        session.releaseTalkAudio?.()
        session.releaseTalkAudio = null
      }
    }
    setActive(current => current && { ...current, speaker })
    const view = readVoiceConversationResponse(
      await navigator.requestKernel(session.kernelId, voiceConversationSetSpeakerRequest(session.conversationId, speaker)).catch(() => undefined),
    )
    if (view && sessionRef.current === session) setActive(current => current && { ...current, view, speaker: view.speaker })
  }, [navigator])

  return { active, ended, start, readAloud, end, setMicMuted, setSpeaker }
}
