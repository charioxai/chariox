// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The browser's live audio for calls and voice conversations: microphone capture using the browser's own echo
// cancellation and noise suppression with automatic gain control off (so loud echo is not pumped above speech),
// a single speech-gated uplink leveler (lifts quiet speech toward -26 dBFS without lifting silence or downlink echo),
// and gap-free playback of PCM frames directly to a persistent hardware audio context with a small jitter lead.
import { reportUiError } from "../ui-error.js"
import { DictationRecorderError } from "@chariox/terminal-domain"
import { dictationMessage } from "@chariox/terminal-domain/dictation"
import { createChromeFakeBeepDetector, openRealMicrophoneSession, type ChromeFakeBeepDetector } from "@chariox/ui-web-platform/browser-microphone"
import { UplinkVoiceLeveler } from "./uplink-voice-leveler.js"

export interface LiveVoicePageTelemetry {
  preAecRmsDb: number
  postAecRmsDb: number
  uplinkBlocks: number
  stopPlaybackCount: number
  updatedAtMs: number
}

function liveVoiceTelemetryHost(): { __charioxLiveVoiceStats?: LiveVoicePageTelemetry } {
  return globalThis as unknown as { __charioxLiveVoiceStats?: LiveVoicePageTelemetry }
}

function rmsDb(samples: Float32Array): number {
  let sq = 0
  for (let i = 0; i < samples.length; i++) sq += samples[i]! * samples[i]!
  const rms = Math.sqrt(sq / Math.max(1, samples.length))
  return rms > 1e-6 ? Math.round(200 * Math.log10(rms)) / 10 : -120
}

function publishLiveVoiceTelemetry(rawSamples: Float32Array, outSamples: Float32Array = rawSamples, reset = false): void {
  const host = liveVoiceTelemetryHost()
  const prev = host.__charioxLiveVoiceStats
  const preDb = rawSamples.length > 0 ? rmsDb(rawSamples) : -120
  const postDb = outSamples.length > 0 ? rmsDb(outSamples) : -120
  host.__charioxLiveVoiceStats = {
    preAecRmsDb: preDb,
    postAecRmsDb: postDb,
    uplinkBlocks: reset ? 0 : (prev?.uplinkBlocks ?? 0) + (rawSamples.length > 0 ? 1 : 0),
    stopPlaybackCount: reset ? 0 : (prev?.stopPlaybackCount ?? 0),
    updatedAtMs: Date.now(),
  }
}

export function recordLiveVoiceStopPlayback(): void {
  const host = liveVoiceTelemetryHost()
  const prev = host.__charioxLiveVoiceStats
  host.__charioxLiveVoiceStats = {
    preAecRmsDb: prev?.preAecRmsDb ?? -120,
    postAecRmsDb: prev?.postAecRmsDb ?? -120,
    uplinkBlocks: prev?.uplinkBlocks ?? 0,
    stopPlaybackCount: (prev?.stopPlaybackCount ?? 0) + 1,
    updatedAtMs: Date.now(),
  }
}

export interface LiveDownlinkOptions {
  /**
   * Optional cap on queued playout backlog in seconds (used by live 1x remote calls).
   * When omitted (e.g. burst-delivered Talk speech), every frame plays strictly back-to-back.
   * When set, excess incoming frames beyond the cap are skipped so latency stays bounded without overlapping voices.
   */
  readonly maxQueueSecs?: number
}

/** Injectable browser audio adapter so Node unit tests exercise the exact framing and teardown lifecycle. */
export interface LiveAudioDriver {
  startDownlink(sampleRateHz: number, options?: LiveDownlinkOptions): {
    playFrame(samples: Float32Array, sampleRateHz: number): void
    /** Clears queued playback immediately without closing the hardware AudioContext so AEC stays delay-locked. */
    flush?(): void
    stop(): void
  }
  startUplink(onChunk: (samples: Float32Array, sampleRateHz: number) => void): Promise<{ stop(): void }>
}

const JITTER_LEAD_SECS = 0.04
/** Far-end frame RMS above this threshold marks downlink playback active so uplink never boosts remaining echo. */
const DOWNLINK_ACTIVE_RMS_DB = -48
/** Covers hardware output buffer + room reverberation tail after audible downlink playback ends. */
const DOWNLINK_ECHO_TAIL_MS = 300
const UPLINK_WORKLET_NAME = "chariox-live-capture"
declare const __CHARIOX_LIVE_AUDIO_WORKLET_URL__: string | undefined

function resolveLiveAudioWorkletUrl(): string | null {
  const raw = typeof __CHARIOX_LIVE_AUDIO_WORKLET_URL__ === "string"
    ? __CHARIOX_LIVE_AUDIO_WORKLET_URL__
    : (globalThis as { __CHARIOX_LIVE_AUDIO_WORKLET_URL__?: unknown }).__CHARIOX_LIVE_AUDIO_WORKLET_URL__
  if (typeof raw !== "string" || !raw) return null
  const base = globalThis.document?.baseURI
  if (!base) return raw
  try {
    return new URL(raw, base).href
  } catch {
    return raw
  }
}

export function createBrowserLiveAudioDriver(): LiveAudioDriver {
  let downlinkActiveUntilMs = 0
  let sharedCtx: AudioContext | null = null
  let sharedCtxUsers = 0
  // Share ONE hardware AudioContext across live Talk downlink and uplink so the browser opens
  // only one audio output stream and native AEC shares one hardware clock.
  const acquireContext = (AudioCtx: typeof AudioContext): AudioContext => {
    if (!sharedCtx || sharedCtx.state === "closed") {
      sharedCtx = new AudioCtx()
      sharedCtxUsers = 0
    }
    sharedCtxUsers += 1
    return sharedCtx
  }
  const releaseContext = (ctx: AudioContext): void => {
    if (ctx !== sharedCtx) {
      void ctx.close().catch(() => {})
      return
    }
    sharedCtxUsers = Math.max(0, sharedCtxUsers - 1)
    if (sharedCtxUsers === 0) {
      sharedCtx = null
      void ctx.close().catch(() => {})
    }
  }
  const markDownlinkActive = (durationMs: number) => {
    const until = Date.now() + Math.max(0, Math.ceil(durationMs)) + DOWNLINK_ECHO_TAIL_MS
    if (until > downlinkActiveUntilMs) downlinkActiveUntilMs = until
  }
  const trimDownlinkTail = () => {
    const cap = Date.now() + DOWNLINK_ECHO_TAIL_MS
    if (downlinkActiveUntilMs > cap) downlinkActiveUntilMs = cap
  }

  return {
    startDownlink(_defaultSampleRateHz, options) {
      const AudioCtx = (globalThis as { AudioContext?: typeof AudioContext; webkitAudioContext?: typeof AudioContext }).AudioContext
        ?? (globalThis as { webkitAudioContext?: typeof AudioContext }).webkitAudioContext
      if (!AudioCtx) {
        return { playFrame() {}, flush() {}, stop() {} }
      }
      // Run downlink on the shared hardware AudioContext directly (no ScriptProcessorNode tap) so
      // the browser opens one output stream and native AEC sees a low-jitter playback reference.
      const ctx = acquireContext(AudioCtx)
      let bus = ctx.createGain()
      bus.gain.value = 1
      bus.connect(ctx.destination)
      const activeSources = new Set<AudioBufferSourceNode>()
      const maxQueueSecs = options?.maxQueueSecs
      let nextStart = 0
      let closed = false

      const clearScheduledSources = () => {
        try { bus.gain.value = 0 } catch { /* ignore */ }
        for (const src of activeSources) {
          src.onended = null
          try { src.stop(0) } catch { /* already ended */ }
          try { src.disconnect() } catch { /* already disconnected */ }
        }
        activeSources.clear()
        try { bus.disconnect() } catch { /* already disconnected */ }
      }

      return {
        playFrame(samples, sampleRateHz) {
          if (closed || samples.length === 0) return
          if (ctx.state === "suspended") void ctx.resume().catch(() => {})
          const now = ctx.currentTime
          if (maxQueueSecs !== undefined && nextStart > now && nextStart - now > maxQueueSecs) {
            return
          }
          const buffer = ctx.createBuffer(1, samples.length, sampleRateHz)
          buffer.copyToChannel(samples as Float32Array<ArrayBuffer>, 0)
          const source = ctx.createBufferSource()
          source.buffer = buffer
          source.connect(bus)
          // Only an empty queue starts the clock anew; burst frames always play strictly back-to-back.
          if (nextStart <= now) {
            nextStart = now + JITTER_LEAD_SECS
          }
          activeSources.add(source)
          source.onended = () => {
            source.onended = null
            activeSources.delete(source)
            try { source.disconnect() } catch { /* already disconnected */ }
          }
          source.start(nextStart)
          nextStart += buffer.duration
          if (rmsDb(samples) > DOWNLINK_ACTIVE_RMS_DB) {
            markDownlinkActive((nextStart - now) * 1000)
          }
        },
        flush() {
          if (closed) return
          clearScheduledSources()
          bus = ctx.createGain()
          bus.gain.value = 1
          bus.connect(ctx.destination)
          nextStart = 0
          trimDownlinkTail()
        },
        stop() {
          if (closed) return
          closed = true
          nextStart = 0
          clearScheduledSources()
          trimDownlinkTail()
          releaseContext(ctx)
        },
      }
    },
    async startUplink(onChunk) {
      const mediaDevices = globalThis.navigator?.mediaDevices
      if (!mediaDevices?.getUserMedia) {
        throw new Error("This browser does not expose a microphone.")
      }
      let session: Awaited<ReturnType<typeof openRealMicrophoneSession>>
      try {
        session = await openRealMicrophoneSession({
          echoCancellation: true,
          noiseSuppression: true,
          autoGainControl: false,
          channelCount: 1,
        })
      } catch (error) {
        if (error instanceof DictationRecorderError) {
          const notice = error.failure === "aborted" || error.failure === "modelNeeded" ? "stopped" : error.failure
          throw new Error(dictationMessage(notice))
        }
        throw error
      }
      let activeStream = session.stream
      const AudioCtx = (globalThis as { AudioContext?: typeof AudioContext; webkitAudioContext?: typeof AudioContext }).AudioContext
        ?? (globalThis as { webkitAudioContext?: typeof AudioContext }).webkitAudioContext
      if (!AudioCtx) {
        for (const track of activeStream.getTracks()) track.stop()
        throw new Error("WebAudio is not available in this browser.")
      }
      let ctx: AudioContext | null = null
      let source: MediaStreamAudioSourceNode | null = null
      let workletNode: AudioWorkletNode | null = null
      let processor: ScriptProcessorNode | null = null
      let silentGain: GainNode | null = null
      try {
        publishLiveVoiceTelemetry(new Float32Array(0), new Float32Array(0), true)
        ctx = acquireContext(AudioCtx)
        if (ctx.state === "suspended") await ctx.resume().catch(() => {})
        source = ctx.createMediaStreamSource(activeStream)
        silentGain = ctx.createGain()
        silentGain.gain.value = 0
        const leveler = new UplinkVoiceLeveler()
        let stopped = false
        let switchingToFallback = false
        const activeCtx = ctx
        let activeSource = source
        const activeGain = silentGain
        let beepDetector: ChromeFakeBeepDetector | null = session.fallbackToConcrete
          ? createChromeFakeBeepDetector(activeCtx.sampleRate)
          : null
        let pendingFrames: Float32Array[] = []
        const deliverFrame = (input: Float32Array) => {
          const downlinkActive = Date.now() < downlinkActiveUntilMs
          const leveled = leveler.process(input, activeCtx.sampleRate, downlinkActive)
          publishLiveVoiceTelemetry(input, leveled)
          onChunk(leveled, activeCtx.sampleRate)
        }
        let targetNode: AudioNode | null = null
        const switchFromFakeDefault = () => {
          if (stopped || switchingToFallback || !session.fallbackToConcrete) return
          switchingToFallback = true
          pendingFrames = []
          beepDetector = null
          try { activeSource.disconnect() } catch { /* already disconnected */ }
          for (const track of activeStream.getTracks()) track.stop()
          void session.fallbackToConcrete().then(
            replacement => {
              if (stopped) {
                for (const track of replacement.getTracks()) track.stop()
                return
              }
              activeStream = replacement
              activeSource = activeCtx.createMediaStreamSource(activeStream)
              if (targetNode) activeSource.connect(targetNode)
              switchingToFallback = false
            },
            () => {
              switchingToFallback = false
            },
          )
        }
        const emitChunk = (input: Float32Array) => {
          if (stopped || switchingToFallback || input.length === 0) return
          if (beepDetector) {
            pendingFrames.push(new Float32Array(input))
            const verdict = beepDetector.push(input)
            if (verdict === "pending") return
            if (verdict === "fakeBeep") {
              switchFromFakeDefault()
              return
            }
            beepDetector = null
            const buffered = pendingFrames
            pendingFrames = []
            for (const frame of buffered) deliverFrame(frame)
            return
          }
          deliverFrame(input)
        }

        // Prefer audio-thread AudioWorklet capture from our own static 'self' asset so strict
        // script-src 'self' CSP allows addModule() without blob: URLs; log the reason before
        // falling back to ScriptProcessorNode when AudioWorklet loading fails.
        const WorkletNodeCtor = (globalThis as { AudioWorkletNode?: typeof AudioWorkletNode }).AudioWorkletNode
        const workletUrl = resolveLiveAudioWorkletUrl()
        if (activeCtx.audioWorklet && WorkletNodeCtor && workletUrl) {
          try {
            await activeCtx.audioWorklet.addModule(workletUrl)
            workletNode = new WorkletNodeCtor(activeCtx, UPLINK_WORKLET_NAME)
            workletNode.port.onmessage = event => {
              const frame = event.data
              if (frame instanceof Float32Array) emitChunk(frame)
            }
            targetNode = workletNode
            activeSource.connect(workletNode)
            workletNode.connect(activeGain)
            activeGain.connect(activeCtx.destination)
          } catch (error) {
            if (workletNode) {
              workletNode.port.onmessage = null
              try { workletNode.disconnect() } catch { /* ignore */ }
            }
            reportUiError("voice.live-audio-worklet", error)
            workletNode = null
            targetNode = null
          }
        } else if (activeCtx.audioWorklet && WorkletNodeCtor && !workletUrl) {
          reportUiError("voice.live-audio-worklet", "Static AudioWorklet asset URL is unavailable; falling back to ScriptProcessorNode")
        }

        if (!workletNode) {
          processor = activeCtx.createScriptProcessor(1024, 1, 1)
          processor.onaudioprocess = event => {
            emitChunk(event.inputBuffer.getChannelData(0))
          }
          targetNode = processor
          activeSource.connect(processor)
          processor.connect(activeGain)
          activeGain.connect(activeCtx.destination)
        }

        const activeWorklet = workletNode
        const activeProcessor = processor
        return {
          stop() {
            if (stopped) return
            stopped = true
            pendingFrames = []
            beepDetector = null
            if (activeWorklet) activeWorklet.port.onmessage = null
            if (activeProcessor) activeProcessor.onaudioprocess = null
            try { activeSource.disconnect() } catch { /* already disconnected */ }
            try { activeWorklet?.disconnect() } catch { /* already disconnected */ }
            try { activeProcessor?.disconnect() } catch { /* already disconnected */ }
            try { activeGain.disconnect() } catch { /* already disconnected */ }
            for (const track of activeStream.getTracks()) track.stop()
            releaseContext(activeCtx)
          },
        }
      } catch (err) {
        if (workletNode) workletNode.port.onmessage = null
        if (processor) processor.onaudioprocess = null
        try { source?.disconnect() } catch { /* ignore */ }
        try { workletNode?.disconnect() } catch { /* ignore */ }
        try { processor?.disconnect() } catch { /* ignore */ }
        try { silentGain?.disconnect() } catch { /* ignore */ }
        for (const track of activeStream.getTracks()) track.stop()
        if (ctx) releaseContext(ctx)
        throw err
      }
    },
  }
}
