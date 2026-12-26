// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Live voice conversations (row 1248): the kernel runs the conversation on its live voice engine; a client only
// starts it, streams its microphone up and plays what the `voice_conversation` feed sends down.
import type { KernelRequest } from "../platform/kernel-link.js"
import type { AgentRef } from "../prompt-target.js"

/** Microphone frames are 16 kHz mono PCM16LE, like dictation and call audio. */
export const VOICE_CONVERSATION_INPUT_RATE_HZ = 16_000
export const VOICE_CONVERSATION_RESOURCE = "voice_conversation"

export type VoiceConversationState = "listening" | "thinking" | "speaking" | "reconnecting"
export type VoiceCaptionSpeaker = "person" | "voice"

export type VoiceConversationEngine =
  | { readonly kind: "live"; readonly provider_id: string; readonly stand_in: boolean }
  | { readonly kind: "step_by_step"; readonly reason: string }
  /** Speaker on with no conversation: the agent's replies read aloud as they stream. */
  | { readonly kind: "read_aloud"; readonly service: string }

export interface VoiceConversationView {
  readonly conversation_id: string
  readonly target: { readonly session_id: string; readonly agent_id: string }
  readonly agent_name: string
  readonly engine: VoiceConversationEngine
  readonly state: VoiceConversationState
  readonly speaker: boolean
  readonly started_at_unix_ms: number
}

export type VoiceConversationFeedEvent =
  | { readonly kind: "ready"; readonly conversation: VoiceConversationView }
  | { readonly kind: "state"; readonly state: VoiceConversationState }
  | { readonly kind: "caption"; readonly line: number; readonly speaker: VoiceCaptionSpeaker; readonly text: string }
  | { readonly kind: "audio"; readonly seq: number; readonly sample_rate_hz: number; readonly pcm_base64: string }
  | { readonly kind: "stop_playback" }
  | { readonly kind: "ended"; readonly reason: string }

const conversationReq = (command: Record<string, unknown>): KernelRequest => ({ VoiceConversation: { command } })

/** Starts a conversation with `agent` from the client that holds the microphone. */
export const voiceConversationStartRequest = (agent: AgentRef): KernelRequest =>
  conversationReq({ op: "start", target: { session_id: agent.sessionId, agent_id: agent.agentId } })
export const voiceConversationPushAudioRequest = (conversationId: string, seq: number, pcmBase64: string): KernelRequest =>
  conversationReq({ op: "push_audio", conversation_id: conversationId, seq, pcm_base64: pcmBase64 })
export const voiceConversationSetSpeakerRequest = (conversationId: string, speaker: boolean): KernelRequest =>
  conversationReq({ op: "set_speaker", conversation_id: conversationId, speaker })
/** Speaker on with no conversation: read `agent`'s replies aloud as they stream, on the same feed. */
export const voiceReadAloudRequest = (agent: AgentRef): KernelRequest =>
  conversationReq({ op: "read_aloud", target: { session_id: agent.sessionId, agent_id: agent.agentId } })
export const voiceConversationEndRequest = (conversationId: string): KernelRequest =>
  conversationReq({ op: "end", conversation_id: conversationId })
export const voiceConversationListRequest = (): KernelRequest => conversationReq({ op: "list" })

const isRecord = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null && !Array.isArray(value)
const whole = (value: unknown): value is number => typeof value === "number" && Number.isInteger(value) && value >= 0
const words = (value: unknown): value is string => typeof value === "string"
const oneOf = <T extends string>(...values: readonly T[]) => (value: unknown): value is T => values.includes(value as T)
const conversationState = oneOf<VoiceConversationState>("listening", "thinking", "speaking", "reconnecting")
const captionSpeaker = oneOf<VoiceCaptionSpeaker>("person", "voice")

function engineOf(value: unknown): VoiceConversationEngine | undefined {
  if (!isRecord(value)) return undefined
  if (value.kind === "live" && words(value.provider_id) && typeof value.stand_in === "boolean") {
    return { kind: "live", provider_id: value.provider_id, stand_in: value.stand_in }
  }
  if (value.kind === "step_by_step" && words(value.reason)) return { kind: "step_by_step", reason: value.reason }
  if (value.kind === "read_aloud" && words(value.service)) return { kind: "read_aloud", service: value.service }
  return undefined
}

export function voiceConversationViewOf(value: unknown): VoiceConversationView | undefined {
  if (!isRecord(value) || !isRecord(value.target)) return undefined
  const engine = engineOf(value.engine)
  if (
    !words(value.conversation_id) || !words(value.target.session_id) || !words(value.target.agent_id)
    || !words(value.agent_name) || !engine || !conversationState(value.state) || typeof value.speaker !== "boolean"
    || !whole(value.started_at_unix_ms)
  ) return undefined
  return {
    conversation_id: value.conversation_id,
    target: { session_id: value.target.session_id, agent_id: value.target.agent_id },
    agent_name: value.agent_name,
    engine,
    state: value.state,
    speaker: value.speaker,
    started_at_unix_ms: value.started_at_unix_ms,
  }
}

export function voiceConversationFeedEventOf(value: unknown): VoiceConversationFeedEvent | undefined {
  if (!isRecord(value)) return undefined
  switch (value.kind) {
    case "ready": {
      const conversation = voiceConversationViewOf(value.conversation)
      return conversation && { kind: "ready", conversation }
    }
    case "state":
      return conversationState(value.state) ? { kind: "state", state: value.state } : undefined
    case "caption":
      return whole(value.line) && captionSpeaker(value.speaker) && words(value.text)
        ? { kind: "caption", line: value.line, speaker: value.speaker, text: value.text }
        : undefined
    case "audio":
      return whole(value.seq) && whole(value.sample_rate_hz) && words(value.pcm_base64)
        ? { kind: "audio", seq: value.seq, sample_rate_hz: value.sample_rate_hz, pcm_base64: value.pcm_base64 }
        : undefined
    case "stop_playback":
      return { kind: "stop_playback" }
    case "ended":
      return words(value.reason) ? { kind: "ended", reason: value.reason } : undefined
    default:
      return undefined
  }
}

/** The conversation in a Start or SetSpeaker reply. */
export function readVoiceConversationResponse(value: unknown): VoiceConversationView | undefined {
  if (!isRecord(value) || !isRecord(value.VoiceConversation) || !isRecord(value.VoiceConversation.result)) return undefined
  const result = value.VoiceConversation.result
  return result.event === "conversation" ? voiceConversationViewOf(result.conversation) : undefined
}
