// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The browser's live audio for calls and voice conversations: microphone capture with echo cancellation, noise
// suppression and gain control, and gap-free playback of PCM frames with a small jitter lead.
import { dictationMessage, DictationRecorderError } from "@chariox/terminal-domain"
import { openRealMicrophoneStream } from "@chariox/ui-web-platform/browser-microphone"
import { compactScreen } from "../use-compact.js"
import { FullDuplexEchoCanceller, type FullDuplexAecStats } from "./full-duplex-aec.js"

function isCompactPhoneViewport(): boolean {
  const view = globalThis.document?.defaultView ?? (typeof window !== "undefined" ? window : undefined)
  return Boolean(view?.matchMedia?.(compactScreen)?.matches)
}

export interface LiveVoicePageTelemetry extends FullDuplexAecStats {
  stopPlaybackCount: number
  updatedAtMs: number
}

function liveVoiceTelemetryHost(): { __charioxLiveVoiceStats?: LiveVoicePageTelemetry } {
  return globalThis as unknown as { __charioxLiveVoiceStats?: LiveVoicePageTelemetry }
}

export function publishLiveVoiceAecStats(stats: FullDuplexAecStats, resetStopCount = false): void {
  const host = liveVoiceTelemetryHost()
  const prevStops = resetStopCount ? 0 : (host.__charioxLiveVoiceStats?.stopPlaybackCount ?? 0)
  host.__charioxLiveVoiceStats = {
    ...stats,
    stopPlaybackCount: prevStops,
    updatedAtMs: Date.now(),
  }
}

export function recordLiveVoiceStopPlayback(): void {
  const host = liveVoiceTelemetryHost()
  const prev = host.__charioxLiveVoiceStats
  host.__charioxLiveVoiceStats = {
    preAecRmsDb: prev?.preAecRmsDb ?? -120,
    postAecRmsDb: prev?.postAecRmsDb ?? -120,
    maxPostAecDbDuringFarSpeech: prev?.maxPostAecDbDuringFarSpeech ?? -120,
    erleDb: prev?.erleDb ?? 0,
    farActive: prev?.farActive ?? false,
    uplinkBlocks: prev?.uplinkBlocks ?? 0,
    stopPlaybackCount: (prev?.stopPlaybackCount ?? 0) + 1,
    updatedAtMs: Date.now(),
  }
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
  const aec = new FullDuplexEchoCanceller()
  return {
    startDownlink(defaultSampleRateHz) {
      const AudioCtx = (globalThis as { AudioContext?: typeof AudioContext; webkitAudioContext?: typeof AudioContext }).AudioContext
        ?? (globalThis as { webkitAudioContext?: typeof AudioContext }).webkitAudioContext
      if (!AudioCtx) {
        return { playFrame() {}, stop() {} }
      }
      const ctx = new AudioCtx({ sampleRate: defaultSampleRateHz })
      const bus = ctx.createGain()
      bus.gain.value = 1
      let tap: ScriptProcessorNode | null = null
      if (typeof ctx.createScriptProcessor === "function") {
        tap = ctx.createScriptProcessor(512, 1, 1)
        tap.onaudioprocess = event => {
          const input = event.inputBuffer.getChannelData(0)
          const output = event.outputBuffer.getChannelData(0)
          output.set(input)
          aec.feedDownlink(input, ctx.sampleRate)
        }
        bus.connect(tap)
        tap.connect(ctx.destination)
      } else {
        bus.connect(ctx.destination)
      }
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
          source.connect(bus)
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
          aec.clearDownlink()
          if (tap) {
            tap.onaudioprocess = null
            try { tap.disconnect() } catch { /* already disconnected */ }
          }
          try { bus.disconnect() } catch { /* already disconnected */ }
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
        aec.reset()
        publishLiveVoiceAecStats(aec.stats(), true)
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
          if (input.length === 0) return
          const cleaned = aec.processUplink(input, activeCtx.sampleRate)
          publishLiveVoiceAecStats(aec.stats())
          if (cleaned.length > 0) onChunk(cleaned, activeCtx.sampleRate)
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
