// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The browser's live audio for calls and voice conversations: microphone capture with echo cancellation, noise
// suppression and gain control, and gap-free playback of PCM frames with a small jitter lead.
import { dictationMessage, DictationRecorderError } from "@chariox/terminal-domain"
import { openRealMicrophoneStream } from "@chariox/ui-web-platform/browser-microphone"
import { compactScreen } from "../use-compact.js"

function isCompactPhoneViewport(): boolean {
  const view = globalThis.document?.defaultView ?? (typeof window !== "undefined" ? window : undefined)
  return Boolean(view?.matchMedia?.(compactScreen)?.matches)
}
/** Injectable browser audio adapter so Node unit tests exercise the exact framing and teardown lifecycle. */
export interface LiveAudioDriver {
  startDownlink(sampleRateHz: number): {
    playFrame(samples: Float32Array, sampleRateHz: number): void
    stop(): void
  }
  startUplink(onChunk: (samples: Float32Array, sampleRateHz: number) => void): Promise<{ stop(): void }>
}

const JITTER_LEAD_SECS = 0.04
const MAX_PLAYOUT_DRIFT_SECS = 0.25

export function createBrowserLiveAudioDriver(): LiveAudioDriver {
  return {
    startDownlink(defaultSampleRateHz) {
      const AudioCtx = (globalThis as { AudioContext?: typeof AudioContext; webkitAudioContext?: typeof AudioContext }).AudioContext
        ?? (globalThis as { webkitAudioContext?: typeof AudioContext }).webkitAudioContext
      if (!AudioCtx) {
        return { playFrame() {}, stop() {} }
      }
      const ctx = new AudioCtx({ sampleRate: defaultSampleRateHz })
      let nextStart = 0
      let closed = false
      return {
        playFrame(samples, sampleRateHz) {
          if (closed || samples.length === 0) return
          if (ctx.state === "suspended") void ctx.resume().catch(() => {})
          const buffer = ctx.createBuffer(1, samples.length, sampleRateHz)
          buffer.copyToChannel(samples as Float32Array<ArrayBuffer>, 0)
          const source = ctx.createBufferSource()
          source.buffer = buffer
          source.connect(ctx.destination)
          const now = ctx.currentTime
          if (nextStart < now || nextStart - now > MAX_PLAYOUT_DRIFT_SECS) {
            nextStart = now + JITTER_LEAD_SECS
          }
          source.start(nextStart)
          nextStart += buffer.duration
        },
        stop() {
          if (closed) return
          closed = true
          void ctx.close().catch(() => {})
        },
      }
    },
    async startUplink(onChunk) {
      const mediaDevices = globalThis.navigator?.mediaDevices
      if (!mediaDevices?.getUserMedia) {
        throw new Error("This browser does not expose a microphone.")
      }
      let stream: MediaStream
      try {
        stream = await openRealMicrophoneStream({
          echoCancellation: true,
          noiseSuppression: true,
          autoGainControl: true,
          channelCount: 1,
        })
      } catch (error) {
        if (error instanceof DictationRecorderError) {
          const notice = error.failure === "aborted" || error.failure === "modelNeeded" ? "stopped" : error.failure
          throw new Error(dictationMessage(notice, { phone: isCompactPhoneViewport() }))
        }
        throw error
      }
      const AudioCtx = (globalThis as { AudioContext?: typeof AudioContext; webkitAudioContext?: typeof AudioContext }).AudioContext
        ?? (globalThis as { webkitAudioContext?: typeof AudioContext }).webkitAudioContext
      if (!AudioCtx) {
        for (const track of stream.getTracks()) track.stop()
        throw new Error("WebAudio is not available in this browser.")
      }
      let ctx: AudioContext | null = null
      let source: MediaStreamAudioSourceNode | null = null
      let processor: ScriptProcessorNode | null = null
      let silentGain: GainNode | null = null
      try {
        ctx = new AudioCtx()
        if (ctx.state === "suspended") await ctx.resume().catch(() => {})
        source = ctx.createMediaStreamSource(stream)
        processor = ctx.createScriptProcessor(2048, 1, 1)
        silentGain = ctx.createGain()
        silentGain.gain.value = 0
        let stopped = false
        const activeCtx = ctx
        const activeSource = source
        const activeProcessor = processor
        const activeGain = silentGain
        activeProcessor.onaudioprocess = event => {
          if (stopped) return
          const input = event.inputBuffer.getChannelData(0)
          if (input.length > 0) onChunk(input.slice(), activeCtx.sampleRate)
        }
        activeSource.connect(activeProcessor)
        activeProcessor.connect(activeGain)
        activeGain.connect(activeCtx.destination)
        return {
          stop() {
            if (stopped) return
            stopped = true
            activeProcessor.onaudioprocess = null
            try { activeSource.disconnect() } catch { /* already disconnected */ }
            try { activeProcessor.disconnect() } catch { /* already disconnected */ }
            try { activeGain.disconnect() } catch { /* already disconnected */ }
            for (const track of stream.getTracks()) track.stop()
            void activeCtx.close().catch(() => {})
          },
        }
      } catch (err) {
        if (processor) processor.onaudioprocess = null
        try { source?.disconnect() } catch { /* ignore */ }
        try { processor?.disconnect() } catch { /* ignore */ }
        try { silentGain?.disconnect() } catch { /* ignore */ }
        for (const track of stream.getTracks()) track.stop()
        void ctx?.close().catch(() => {})
        throw err
      }
    },
  }
}
