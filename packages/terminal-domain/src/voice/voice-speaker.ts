// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Prompt bar speaker with no conversation open (row 1248): the kernel reads the focused agent's replies aloud as
// they stream, sentence by sentence, on the `voice_conversation` feed; this controller follows the focused agent,
// keeps following it when its pane is hidden or minimized, plays the audio and stops at once on mute.
import { decodeBase64Bytes } from "../phone/call-audio-pcm.js"
import type { FeedWatcher } from "../data/kernel-feed.js"
import type { KernelId, KernelRequest } from "../platform/kernel-link.js"
import type { AgentRef } from "../prompt-target.js"
import {
  VOICE_CONVERSATION_RESOURCE,
  readVoiceConversationResponse,
  voiceConversationEndRequest,
  voiceConversationFeedEventOf,
  voiceReadAloudRequest,
} from "./kernel-conversation.js"

export interface VoiceSpeakerPlayer {
  play(pcm: Uint8Array, sampleRateHz: number): Promise<void>
  stop(): void
  close(): Promise<void>
}

export interface VoiceSpeakerNavigator {
  requestKernel(kernelId: KernelId, request: KernelRequest): Promise<unknown>
  watchKernelFeed(kernelId: KernelId, resource: string, params: Record<string, unknown>, watcher: FeedWatcher): () => void
}

export interface VoiceSpeakerController {
  setFocusedAgent(agent: AgentRef | null): void
  setMuted(muted: boolean): void
  activeTarget(): AgentRef | null
  isSpeaking(): boolean
  /** Drops what is playing and queued and silences the rest of that reply; the agent's next reply still plays. */
  stopNow(): void
  dispose(): void
}

/** Kernel refusals that mean speech output needs setting up on that machine first. */
const setupCodes = ["voice_conversation_vault_locked", "voice_model", "voice_key", "voice_service"]
const needsSetup = (error: unknown): boolean => {
  const text = error instanceof Error ? `${(error as { code?: string }).code ?? ""} ${error.message}` : String(error)
  return setupCodes.some(code => text.includes(code)) || /Settings\s*(->|>|→)\s*Voice/.test(text)
}

/** Normal kernel read-aloud closures that should end quietly without reporting an error. */
const expectedEndReasons = new Set([
  "You ended the conversation.",
  "Talk started.",
  "The speaker follows another agent now.",
  "No device was listening any more.",
  "The agent is gone.",
])

const sameAgent = (a: AgentRef | null, b: AgentRef | null): boolean =>
  a !== null && b !== null && a.kernelId === b.kernelId && a.sessionId === b.sessionId && a.agentId === b.agentId

interface Following {
  readonly agent: AgentRef
  conversationId: string | null
  stopFeed: (() => void) | null
  closed: boolean
  /** The reply being read (its caption line). */
  line: number | null
  /** The reply the person talked over: its remaining sentences stay silent until the next reply begins. */
  silenced: number | null
}

export function createVoiceSpeakerController(options: {
  readonly navigator: VoiceSpeakerNavigator
  readonly player: VoiceSpeakerPlayer | undefined
  readonly onError?: (error: unknown) => void
  readonly onSetupNeeded?: (kernelId: KernelId) => void
  readonly onSpeakingChange?: (speaking: boolean) => void
}): VoiceSpeakerController {
  const { navigator, player, onError, onSetupNeeded, onSpeakingChange } = options
  let target: AgentRef | null = null
  let pendingTarget: AgentRef | null = null
  let muted = true
  let disposed = false
  let following: Following | null = null
  let playing = 0
  let replyActive = false
  let speaking = false

  const emitSpeaking = () => {
    const next = playing > 0
    if (next === speaking) return
    speaking = next
    onSpeakingChange?.(next)
  }

  const maybeSwitchToPending = () => {
    if (disposed || muted || !pendingTarget || playing > 0 || replyActive) return
    const next = pendingTarget
    pendingTarget = null
    if (!following || !sameAgent(following.agent, next)) {
      void follow(next)
    }
  }

  const stopFollowing = () => {
    const current = following
    following = null
    replyActive = false
    if (!current || current.closed) return
    current.closed = true
    current.stopFeed?.()
    player?.stop()
    playing = 0
    emitSpeaking()
    if (current.conversationId) {
      void navigator.requestKernel(current.agent.kernelId, voiceConversationEndRequest(current.conversationId)).catch(() => {})
    }
  }

  const follow = async (agent: AgentRef) => {
    stopFollowing()
    if (!player) return
    const current: Following = { agent, conversationId: null, stopFeed: null, closed: false, line: null, silenced: null }
    following = current
    let started
    try {
      started = readVoiceConversationResponse(await navigator.requestKernel(agent.kernelId, voiceReadAloudRequest(agent)))
    } catch (error) {
      if (following === current) following = null
      if (needsSetup(error)) onSetupNeeded?.(agent.kernelId)
      else onError?.(error)
      return
    }
    if (!started) {
      if (following === current) following = null
      onError?.(new Error("The machine did not start reading aloud."))
      return
    }
    current.conversationId = started.conversation_id
    if (current.closed || following !== current) {
      void navigator.requestKernel(agent.kernelId, voiceConversationEndRequest(started.conversation_id)).catch(() => {})
      return
    }
    current.stopFeed = navigator.watchKernelFeed(agent.kernelId, VOICE_CONVERSATION_RESOURCE, { conversation_id: started.conversation_id }, {
      snapshot(data) {
        if (current.closed) return
        const event = voiceConversationFeedEventOf(data)
        if (!event) return
        if (event.kind === "caption") {
          current.line = event.line
          if (current.silenced !== null && event.line !== current.silenced) current.silenced = null
          replyActive = true
        } else if (event.kind === "state") {
          if (event.state === "speaking") {
            replyActive = true
          } else if (event.state === "listening") {
            replyActive = false
            maybeSwitchToPending()
          }
        } else if (event.kind === "audio") {
          if (current.silenced !== null) return
          replyActive = true
          playing++
          emitSpeaking()
          void player.play(decodeBase64Bytes(event.pcm_base64), event.sample_rate_hz)
            .catch(() => {})
            .finally(() => {
              playing = Math.max(0, playing - 1)
              emitSpeaking()
              maybeSwitchToPending()
            })
        } else if (event.kind === "stop_playback") {
          player.stop()
        } else if (event.kind === "ended") {
          // Audio still scheduled keeps playing to its end; mute stops it (see setMuted).
          current.closed = true
          current.stopFeed?.()
          if (following === current) following = null
          replyActive = false
          if (needsSetup(event.reason)) onSetupNeeded?.(agent.kernelId)
          else if (event.reason.trim() && !expectedEndReasons.has(event.reason.trim())) onError?.(new Error(event.reason))
          maybeSwitchToPending()
        }
      },
    })
  }

  return {
    setFocusedAgent(agent) {
      // A hidden pane or minimized window reports no focus: keep reading the agent the person last chose.
      if (disposed || agent === null || sameAgent(agent, target)) return
      target = agent
      if (muted) return
      // An answer already being read finishes to its end even if focus shifts (e.g. swiping Home);
      // the newly focused agent takes over once the running answer ends.
      if (following && !following.closed && (playing > 0 || replyActive)) {
        pendingTarget = sameAgent(following.agent, agent) ? null : agent
        return
      }
      pendingTarget = null
      void follow(agent)
    },
    setMuted(nextMuted) {
      if (disposed || muted === nextMuted) return
      muted = nextMuted
      if (muted) {
        pendingTarget = null
        stopFollowing()
        // Also what is still playing from a read-aloud that already ended.
        player?.stop()
        playing = 0
        emitSpeaking()
      } else if (target) {
        pendingTarget = null
        void follow(target)
      }
    },
    activeTarget: () => target,
    isSpeaking: () => playing > 0,
    stopNow() {
      player?.stop()
      playing = 0
      replyActive = false
      emitSpeaking()
      // The person talked over this reply: its remaining sentences stay silent; the next reply is read again.
      if (following && following.line !== null) following.silenced = following.line
      maybeSwitchToPending()
    },
    dispose() {
      if (disposed) return
      disposed = true
      stopFollowing()
    },
  }
}
