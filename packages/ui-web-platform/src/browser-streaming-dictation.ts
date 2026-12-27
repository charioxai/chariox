// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Real-time browser microphone PCM streamer for P2 Listen (streaming partials + conversation barge-in).
// Downsamples live AudioContext input to 16 kHz mono signed 16-bit LE PCM without waiting for MediaRecorder stop.
import {
  DICTATION_MAX_AUDIO_BYTES,
  DICTATION_MAX_DURATION_SECONDS,
  DictationRecorderError,
  type DictationRecorderEvents,
  type DictationRecording,
  type LiveDictationRecording,
} from "@chariox/terminal-domain"
import { STREAMING_SAMPLE_RATE_HZ } from "@chariox/terminal-domain/dictation/streaming-dictation"
import type { BrowserDictationEnvironment, BrowserDictationRecorder } from "./browser-dictation.js"
import { captureMicrophoneFailure, createChromeFakeBeepDetector, defaultMicrophoneEnvironment, openRealMicrophoneSession, type ChromeFakeBeepDetector, type RealMicrophoneEnvironment } from "./browser-microphone.js"
import { insecureMicrophoneMessage } from "./microphone-secure-context.js"

const maxSeconds = DICTATION_MAX_DURATION_SECONDS
const maxPcmBytes = DICTATION_MAX_AUDIO_BYTES
const preferredTypes = ["audio/webm;codecs=opus", "audio/ogg;codecs=opus", "audio/mp4"]
const batchTimesliceMs = 100
const defaultPieceStallTimeoutMs = 1_000
/** Hold back 100 ms (5 Opus 20 ms frames) during progressive prefix uploads so splice boundaries are bit-exact. */
const progressiveTailMarginBytes = (STREAMING_SAMPLE_RATE_HZ / 10) * 2
/** Minimum newly decoded audio (0.5 s) per background pre-upload chunk while speaking. */
const progressiveMinStepBytes = Math.floor(STREAMING_SAMPLE_RATE_HZ * 2 * 0.5)
const progressiveDecodeIntervalMs = 500
/** Cap full-prefix Opus re-decoding to the first 2.5 s so long recordings stay O(1) instead of O(N^2) (row 2440). */
const progressiveMaxPrefixBytes = Math.floor(STREAMING_SAMPLE_RATE_HZ * 2 * 2.5)
const progressiveMaxChunks = Math.ceil(3_000 / batchTimesliceMs)

/** Downsamples mono float32 samples from `inputRate` to 16 kHz signed 16-bit LE PCM. */
export function downsampleFloat32ToPcm16(samples: Float32Array, inputRate: number): Uint8Array {
  if (samples.length === 0 || !Number.isFinite(inputRate) || inputRate <= 0) return new Uint8Array(0)
  const ratio = inputRate / STREAMING_SAMPLE_RATE_HZ
  const outLength = Math.max(1, Math.floor(samples.length / ratio))
  const pcm = new DataView(new ArrayBuffer(outLength * 2))
  for (let i = 0; i < outLength; i += 1) {
    const start = Math.floor(i * ratio)
    const end = Math.min(samples.length, Math.max(start + 1, Math.floor((i + 1) * ratio)))
    let sum = 0
    for (let j = start; j < end; j += 1) {
      const sample = samples[j]!
      if (Number.isFinite(sample)) sum += sample
    }
    const clamped = Math.max(-1, Math.min(1, sum / (end - start)))
    pcm.setInt16(i * 2, Math.round(clamped * 32767), true)
  }
  return new Uint8Array(pcm.buffer)
}

export interface LivePcmCapture {
  stop(): Promise<void>
}

interface CaptureEnvironment extends RealMicrophoneEnvironment {
  readonly AudioContext?: new () => AudioContext
  readonly pieceStallTimeoutMs?: number
}

function defaultEnv(): CaptureEnvironment {
  const view = globalThis as unknown as {
    AudioContext?: new () => AudioContext
    webkitAudioContext?: new () => AudioContext
  }
  return {
    ...defaultMicrophoneEnvironment(),
    AudioContext: view.AudioContext ?? view.webkitAudioContext,
  }
}

/** Grace window for PipeWire/Chromium to deliver the first audio buffer and clear initial track.muted=true (row 1430). */
const defaultTrackUnmuteGraceMs = 350

async function waitForUnmutedCaptureStream(stream: MediaStream, graceMs = defaultTrackUnmuteGraceMs): Promise<boolean> {
  const track = typeof stream.getAudioTracks === "function" ? stream.getAudioTracks()[0] : undefined
  if (!track) return false
  if (track.enabled === false) return true
  if (!track.muted) return false
  if (graceMs <= 0 || typeof track.addEventListener !== "function") return true
  return await new Promise<boolean>(resolve => {
    let settled = false
    const done = (muted: boolean) => {
      if (settled) return
      settled = true
      clearTimeout(timer)
      try { track.removeEventListener("unmute", onUnmute) } catch { /* ignore */ }
      resolve(muted)
    }
    const onUnmute = () => done(track.enabled === false || track.muted)
    const timer = setTimeout(() => done(track.enabled === false || track.muted), graceMs)
    track.addEventListener("unmute", onUnmute, { once: true })
    if (!track.muted) done(track.enabled === false)
  })
}

const levelMeterIntervalMs = 100
const levelNoiseFloorDbfs = -48
const levelCeilingDbfs = -10

/** Maps a mono float32 audio frame into [0, 1] for live waveform bars (0 = silent flat dotted baseline). */
export function computeNormalizedLevel(samples: Float32Array): number {
  if (samples.length === 0) return 0
  let sumSq = 0
  for (let i = 0; i < samples.length; i += 1) {
    const s = samples[i]!
    if (Number.isFinite(s)) sumSq += s * s
  }
  const rms = Math.sqrt(sumSq / samples.length)
  if (rms <= 1e-5) return 0
  const dbfs = 20 * Math.log10(rms)
  if (dbfs <= levelNoiseFloorDbfs) return 0
  const linear = Math.min(1, (dbfs - levelNoiseFloorDbfs) / (levelCeilingDbfs - levelNoiseFloorDbfs))
  return Math.min(1, Math.pow(linear, 0.75))
}

function startStreamLevelMeter(
  stream: MediaStream,
  AudioContextCtor: new () => AudioContext,
  onLevel: (level: number) => void,
): () => void {
  let context: AudioContext | undefined
  let source: MediaStreamAudioSourceNode | undefined
  let analyser: AnalyserNode | undefined
  let timer: ReturnType<typeof setInterval> | undefined
  try {
    context = new AudioContextCtor()
    if (typeof context.createMediaStreamSource !== "function" || typeof context.createAnalyser !== "function") {
      void context.close?.().catch(() => {})
      return () => {}
    }
    if (context.state === "suspended" && typeof context.resume === "function") {
      void context.resume().catch(() => {})
    }
    source = context.createMediaStreamSource(stream)
    analyser = context.createAnalyser()
    analyser.fftSize = 256
    analyser.smoothingTimeConstant = 0.55
    source.connect(analyser)
    const buffer = new Float32Array(analyser.fftSize)
    timer = setInterval(() => {
      if (!analyser) return
      if (typeof analyser.getFloatTimeDomainData === "function") {
        analyser.getFloatTimeDomainData(buffer)
        onLevel(computeNormalizedLevel(buffer))
      }
    }, levelMeterIntervalMs)
  } catch {
    void context?.close?.().catch(() => {})
    return () => {}
  }
  return () => {
    if (timer !== undefined) clearInterval(timer)
    try { source?.disconnect() } catch { /* already disconnected */ }
    try { analyser?.disconnect() } catch { /* already disconnected */ }
    void context?.close?.().catch(() => {})
  }
}

/** Captures live 16 kHz mono PCM16 blocks from the browser microphone and delivers them to `onPcm`. */
export async function startBrowserLivePcmCapture(
  onPcm: (pcm: Uint8Array) => void,
  env: CaptureEnvironment = defaultEnv(),
  onLevel?: (level: number) => void,
  events?: DictationRecorderEvents,
): Promise<LivePcmCapture> {
  if (!env.getUserMedia || !env.AudioContext) {
    throw new Error((!env.getUserMedia ? insecureMicrophoneMessage() : null) ?? "Live microphone audio capture is unavailable in this browser.")
  }
  const session = await openRealMicrophoneSession(
    { channelCount: 1, echoCancellation: true, noiseSuppression: true },
    env,
    events,
  )
  let activeStream = session.stream
  if (await waitForUnmutedCaptureStream(activeStream)) {
    activeStream.getTracks().forEach(track => track.stop())
    throw new DictationRecorderError("micMuted")
  }
  let context: AudioContext | undefined
  let trackEnded = false
  let streamEndNotified = false
  let stallTimer: ReturnType<typeof setTimeout> | null = null
  let audioTracks: MediaStreamTrack[] = []
  const clearStallTimer = () => {
    if (stallTimer !== null) {
      clearTimeout(stallTimer)
      stallTimer = null
    }
  }
  const notifyStreamEnded = () => {
    clearStallTimer()
    if (streamEndNotified) return
    streamEndNotified = true
    events?.onStreamEnded?.()
  }
  const onTrackEnded = () => {
    trackEnded = true
    notifyStreamEnded()
  }
  const detachTrackListeners = () => {
    for (const track of audioTracks) {
      try { track.removeEventListener?.("ended", onTrackEnded) } catch { /* ignore */ }
    }
    audioTracks = []
  }
  const attachTrackListeners = (stream: MediaStream) => {
    detachTrackListeners()
    audioTracks = typeof stream.getAudioTracks === "function" ? stream.getAudioTracks() : []
    for (const track of audioTracks) {
      if (track.readyState === "ended") {
        trackEnded = true
      } else if (typeof track.addEventListener === "function") {
        track.addEventListener("ended", onTrackEnded)
      }
    }
  }
  attachTrackListeners(activeStream)
  try {
    context = new env.AudioContext()
    if (context.state === "suspended" && typeof context.resume === "function") {
      await context.resume()
    }
    if (context.state === "suspended") {
      throw new Error("Audio capture context could not be resumed.")
    }
    let activeSource = context.createMediaStreamSource(activeStream)
    const processor = context.createScriptProcessor(2048, 1, 1)
    let stopped = false
    let switchingToFallback = false
    let lastLevelAt = 0
    let beepDetector: ChromeFakeBeepDetector | null = session.fallbackToConcrete
      ? createChromeFakeBeepDetector(context.sampleRate)
      : null
    let pendingPcm: Uint8Array[] = []
    const pieceStallMs = env.pieceStallTimeoutMs ?? defaultPieceStallTimeoutMs
    const armStallTimer = () => {
      clearStallTimer()
      if (stopped || trackEnded || pieceStallMs <= 0) return
      stallTimer = setTimeout(() => {
        stallTimer = null
        if (!stopped) notifyStreamEnded()
      }, pieceStallMs)
    }
    const switchFromFakeDefault = () => {
      if (stopped || switchingToFallback || !session.fallbackToConcrete) return
      switchingToFallback = true
      pendingPcm = []
      beepDetector = null
      detachTrackListeners()
      try { activeSource.disconnect() } catch { /* already disconnected */ }
      activeStream.getTracks().forEach(track => track.stop())
      void session.fallbackToConcrete().then(
        replacement => {
          if (stopped) {
            replacement.getTracks().forEach(track => track.stop())
            return
          }
          activeStream = replacement
          attachTrackListeners(activeStream)
          activeSource = context!.createMediaStreamSource(activeStream)
          activeSource.connect(processor)
          switchingToFallback = false
          armStallTimer()
          if (trackEnded) notifyStreamEnded()
        },
        () => {
          switchingToFallback = false
          if (!stopped) notifyStreamEnded()
        },
      )
    }
    processor.onaudioprocess = event => {
      if (stopped || trackEnded || switchingToFallback) return
      const input = event.inputBuffer.getChannelData(0)
      const pcm = downsampleFloat32ToPcm16(input, context!.sampleRate)
      if (beepDetector) {
        if (pcm.byteLength > 0) {
          armStallTimer()
          pendingPcm.push(pcm)
        }
        const verdict = beepDetector.push(input)
        if (verdict === "pending") return
        if (verdict === "fakeBeep") {
          switchFromFakeDefault()
          return
        }
        beepDetector = null
        const buffered = pendingPcm
        pendingPcm = []
        if (onLevel) {
          lastLevelAt = Date.now()
          onLevel(computeNormalizedLevel(input))
        }
        for (const chunk of buffered) {
          events?.onAudioPiece?.()
          onPcm(chunk)
        }
        return
      }
      if (onLevel) {
        const now = Date.now()
        if (now - lastLevelAt >= levelMeterIntervalMs) {
          lastLevelAt = now
          onLevel(computeNormalizedLevel(input))
        }
      }
      if (pcm.byteLength > 0) {
        events?.onAudioPiece?.()
        armStallTimer()
        onPcm(pcm)
      }
    }
    activeSource.connect(processor)
    // ScriptProcessorNode needs a sink connection to pump onaudioprocess; mute it via a zero-gain node so live capture never emits to speakers.
    let silentSink: GainNode | null = null
    if (typeof context.createGain === "function") {
      silentSink = context.createGain()
      silentSink.gain.value = 0
      processor.connect(silentSink)
      silentSink.connect(context.destination)
    } else {
      processor.connect(context.destination)
    }
    if (trackEnded) queueMicrotask(notifyStreamEnded)
    return {
      async stop() {
        if (stopped) return
        stopped = true
        if (beepDetector && !switchingToFallback && pendingPcm.length > 0) {
          const finalVerdict = beepDetector.finish()
          const buffered = pendingPcm
          pendingPcm = []
          beepDetector = null
          if (finalVerdict === "real") {
            for (const chunk of buffered) {
              events?.onAudioPiece?.()
              onPcm(chunk)
            }
          }
        } else {
          pendingPcm = []
          beepDetector = null
        }
        clearStallTimer()
        detachTrackListeners()
        processor.onaudioprocess = null
        try { activeSource.disconnect() } catch { /* node already disconnected */ }
        try { processor.disconnect() } catch { /* node already disconnected */ }
        try { silentSink?.disconnect() } catch { /* node already disconnected */ }
        activeStream.getTracks().forEach(track => track.stop())
        await context?.close().catch(() => undefined)
      },
    }
  } catch (error) {
    clearStallTimer()
    detachTrackListeners()
    activeStream.getTracks().forEach(track => track.stop())
    await context?.close?.().catch(() => undefined)
    throw error
  }
}

const decode = (context: Pick<AudioContext, "decodeAudioData">, bytes: ArrayBuffer) => new Promise<AudioBuffer>((resolve, reject) => {
  void context.decodeAudioData(bytes, resolve, reject)?.then?.(resolve, reject)
})

function downsampleAudioBufferToPcm16(buffer: AudioBuffer): Uint8Array {
  const channels = Math.max(1, buffer.numberOfChannels || 1)
  if (channels === 1) {
    return downsampleFloat32ToPcm16(buffer.getChannelData(0), buffer.sampleRate)
  }
  const first = buffer.getChannelData(0)
  const mixed = new Float32Array(first.length)
  for (let channel = 0; channel < channels; channel += 1) {
    const data = buffer.getChannelData(channel)
    for (let index = 0; index < first.length; index += 1) {
      mixed[index] = mixed[index]! + data[index]! / channels
    }
  }
  return downsampleFloat32ToPcm16(mixed, buffer.sampleRate)
}

const clampPcmToLimit = (pcm: Uint8Array): Uint8Array => (
  pcm.byteLength > maxPcmBytes ? pcm.subarray(0, maxPcmBytes) : pcm
)

async function toKernelPcm(
  recording: Blob,
  env: Required<Pick<BrowserDictationEnvironment, "AudioContext" | "OfflineAudioContext">>,
  options: { readonly fastOnly?: boolean } = {},
): Promise<Uint8Array> {
  const bytes = await recording.arrayBuffer()
  // Decode via OfflineAudioContext when supported so Stop never opens a hardware AudioContext/PipeWire stream
  // or spins up a second OfflineAudioContext render pass (~12x faster in Chromium).
  const offlineHasDecode = typeof (env.OfflineAudioContext as unknown as { prototype?: { decodeAudioData?: unknown } }).prototype?.decodeAudioData === "function"
  if (offlineHasDecode) {
    try {
      const decoder = new env.OfflineAudioContext(1, 1, STREAMING_SAMPLE_RATE_HZ) as unknown as Pick<AudioContext, "decodeAudioData">
      // Pass a copy when fallback decoding is allowed because Web Audio decodeAudioData detaches its ArrayBuffer even on rejection.
      const decoded = await decode(decoder, options.fastOnly ? bytes : bytes.slice(0))
      if (typeof decoded.getChannelData === "function" && typeof decoded.sampleRate === "number" && decoded.sampleRate > 0) {
        return clampPcmToLimit(downsampleAudioBufferToPcm16(decoded))
      }
    } catch (error) {
      if (error instanceof DictationRecorderError || options.fastOnly) throw error
      // Fall back to AudioContext.decodeAudioData if OfflineAudioContext rejects this container (row 1430).
    }
  }
  if (options.fastOnly) {
    throw new Error("fast offline decode unavailable")
  }
  const context = new env.AudioContext()
  try {
    const decoded = await decode(context, bytes)
    if (typeof decoded.getChannelData === "function" && typeof decoded.sampleRate === "number" && decoded.sampleRate > 0) {
      return clampPcmToLimit(downsampleAudioBufferToPcm16(decoded))
    }
    const clampedSeconds = Math.min(decoded.duration, maxSeconds)
    const offline = new env.OfflineAudioContext(1, Math.max(1, Math.ceil(clampedSeconds * STREAMING_SAMPLE_RATE_HZ)), STREAMING_SAMPLE_RATE_HZ)
    const source = offline.createBufferSource()
    source.buffer = decoded
    source.connect(offline.destination)
    source.start()
    const samples = (await offline.startRendering()).getChannelData(0)
    const pcm = new DataView(new ArrayBuffer(samples.length * 2))
    for (let index = 0; index < samples.length; index += 1) {
      const clamped = Math.max(-1, Math.min(1, samples[index]!))
      pcm.setInt16(index * 2, Math.round(clamped * 32767), true)
    }
    return clampPcmToLimit(new Uint8Array(pcm.buffer))
  } finally {
    void context.close().catch(() => {})
  }
}

export async function beginBrowserBatchDictation(
  env: Pick<Required<BrowserDictationEnvironment>, "getUserMedia" | "MediaRecorder" | "AudioContext" | "OfflineAudioContext"> & {
    readonly enumerateDevices?: BrowserDictationEnvironment["enumerateDevices"]
    readonly permissionsQuery?: BrowserDictationEnvironment["permissionsQuery"]
    readonly startTimeoutMs?: number
    readonly pieceStallTimeoutMs?: number
    readonly stopFallbackMs?: number
  },
  onPcm?: (pcm: Uint8Array) => void,
  onLevel?: (level: number) => void,
  events?: DictationRecorderEvents,
): Promise<DictationRecording> {
  const { MediaRecorder, AudioContext, OfflineAudioContext } = env
  let session: Awaited<ReturnType<typeof openRealMicrophoneSession>>
  try {
    session = await openRealMicrophoneSession(
      { channelCount: 1, echoCancellation: true, noiseSuppression: true },
      env,
      events,
    )
  } catch (error) {
    if (error instanceof DictationRecorderError) throw error
    throw new DictationRecorderError(captureMicrophoneFailure(error))
  }
  let activeStream = session.stream
  let stopMeter = () => {}
  let stopBeepProbe = () => {}
  let released = false
  let stopped = false
  let switchingToFallback = false
  let trackEnded = false
  let readyForEvents = false
  let sawBufferedPiece = false
  let streamEndNotified = false
  let stopFallbackTimer: ReturnType<typeof setTimeout> | null = null
  let pieceStallTimer: ReturnType<typeof setTimeout> | null = null
  const pieceStallMs = env.pieceStallTimeoutMs ?? defaultPieceStallTimeoutMs
  let audioTracks: MediaStreamTrack[] = []
  const clearStopFallback = () => {
    if (stopFallbackTimer !== null) {
      clearTimeout(stopFallbackTimer)
      stopFallbackTimer = null
    }
  }
  const clearPieceStall = () => {
    if (pieceStallTimer !== null) {
      clearTimeout(pieceStallTimer)
      pieceStallTimer = null
    }
  }
  const notifyStreamEnded = () => {
    clearPieceStall()
    if (stopped || streamEndNotified) return
    streamEndNotified = true
    if (readyForEvents) events?.onStreamEnded?.()
  }
  const armPieceStall = () => {
    clearPieceStall()
    if (stopped || trackEnded || pieceStallMs <= 0) return
    pieceStallTimer = setTimeout(() => {
      pieceStallTimer = null
      if (!stopped) notifyStreamEnded()
    }, pieceStallMs)
  }
  const onTrackEnded = () => {
    trackEnded = true
    notifyStreamEnded()
  }
  const detachTrackListeners = () => {
    for (const track of audioTracks) {
      try { track.removeEventListener?.("ended", onTrackEnded) } catch { /* ignore */ }
    }
    audioTracks = []
  }
  const attachTrackListeners = (stream: MediaStream) => {
    detachTrackListeners()
    audioTracks = typeof stream.getAudioTracks === "function" ? stream.getAudioTracks() : []
    for (const track of audioTracks) {
      if (track.readyState === "ended") {
        trackEnded = true
      } else if (typeof track.addEventListener === "function") {
        track.addEventListener("ended", onTrackEnded)
      }
    }
  }
  attachTrackListeners(activeStream)
  const release = () => {
    clearStopFallback()
    clearPieceStall()
    detachTrackListeners()
    if (released) return
    released = true
    stopBeepProbe()
    stopBeepProbe = () => {}
    stopMeter()
    stopMeter = () => {}
    if (!switchingToFallback) {
      activeStream.getTracks().forEach(track => track.stop())
    }
  }
  const mimeType = preferredTypes.find(type => MediaRecorder.isTypeSupported?.(type))
  let recorder: BrowserDictationRecorder
  try {
    recorder = new MediaRecorder(activeStream, mimeType ? { mimeType } : undefined)
  } catch { release(); throw new DictationRecorderError("microphoneUnavailable") }
  const parts: Blob[] = []
  let emittedBytes = 0
  let progressiveDisabled = !onPcm
  let prefixDecoding = false
  let lastPrefixDecodeAt = 0
  let decodedPartsCount = 0
  let prefixDecodeFailures = 0
  let recorderGeneration = 0
  let beepClassificationPending = false
  let beepDetector: ChromeFakeBeepDetector | null = null

  // The recorder can end by itself (the microphone was unplugged or its track ended); what it recorded still counts.
  let settled = false
  let resolveFinished!: (blob: Blob) => void
  let abortFinished!: () => void
  let failFinished!: () => void
  const finished = new Promise<Blob>((resolve, reject) => {
    const finishResolve = (blob: Blob) => {
      if (settled) return
      settled = true
      release()
      resolve(blob)
    }
    const finishReject = (error: unknown) => {
      if (settled) return
      settled = true
      release()
      reject(error)
    }
    resolveFinished = finishResolve
    abortFinished = () => finishReject(new DictationRecorderError("stopped"))
    failFinished = () => finishReject(new DictationRecorderError("microphoneUnavailable"))
  })
  finished.catch(() => {})
  const maybeDecodePrefix = (generation: number, force = false) => {
    if (
      stopped
      || progressiveDisabled
      || prefixDecoding
      || beepClassificationPending
      || generation !== recorderGeneration
      || !onPcm
      || parts.length <= decodedPartsCount
    ) return
    const now = Date.now()
    if (!force && now - lastPrefixDecodeAt < progressiveDecodeIntervalMs) return
    lastPrefixDecodeAt = now
    decodedPartsCount = parts.length
    prefixDecoding = true
    const prefix = new Blob(parts, { type: parts[0]?.type })
    void toKernelPcm(prefix, { AudioContext, OfflineAudioContext }, { fastOnly: true })
      .then(pcm => {
        if (generation !== recorderGeneration || beepClassificationPending) return
        prefixDecodeFailures = 0
        if (stopped || !onPcm) return
        const safeEnd = Math.min(maxPcmBytes, Math.max(0, pcm.byteLength - progressiveTailMarginBytes) & ~1)
        if (safeEnd - emittedBytes >= progressiveMinStepBytes) {
          const chunk = pcm.subarray(emittedBytes, safeEnd)
          emittedBytes = safeEnd
          onPcm(chunk)
        }
        // MediaRecorder writes one container header in parts[0], so decoding `new Blob(parts)` re-decodes
        // from t=0 each time. Stop background prefix re-decoding once the recording passes 2.5 s so CPU
        // stays constant over two-minute recordings; stop() decodes the final recording once.
        if (pcm.byteLength >= progressiveMaxPrefixBytes || parts.length >= progressiveMaxChunks) {
          progressiveDisabled = true
        }
      })
      .catch(() => {
        if (generation !== recorderGeneration) return
        // The first 100 ms WebM/Opus chunk can hold only container headers before decodable frames arrive.
        // Only disable progressive pre-upload after repeated failures (e.g. fragmented audio/mp4).
        prefixDecodeFailures += 1
        if (prefixDecodeFailures >= 3) progressiveDisabled = true
      })
      .finally(() => {
        if (generation === recorderGeneration) prefixDecoding = false
      })
  }
  const wireRecorder = (target: BrowserDictationRecorder, generation: number) => {
    target.onstop = () => {
      if (generation !== recorderGeneration) return
      const unexpected = !stopped
      resolveFinished(new Blob(parts, { type: parts[0]?.type }))
      if (unexpected) notifyStreamEnded()
    }
    target.onerror = () => {
      if (generation !== recorderGeneration) return
      const unexpected = !stopped
      failFinished()
      if (unexpected) notifyStreamEnded()
    }
    target.ondataavailable = event => {
      if (generation !== recorderGeneration || !event.data.size) return
      parts.push(event.data)
      if (!stopped && !trackEnded) {
        if (readyForEvents) {
          events?.onAudioPiece?.()
          armPieceStall()
        } else {
          sawBufferedPiece = true
        }
      }
      maybeDecodePrefix(generation)
    }
  }
  wireRecorder(recorder, recorderGeneration)
  // Start MediaRecorder immediately before awaiting PipeWire's transient track-unmute grace so the
  // very first unmuted frame is captured without waiting through setup afterwards (row 2449).
  if (session.fallbackToConcrete) {
    // Hold progressive pre-uploads until the opaque Linux "Default" probe classifies the stream
    // so synthetic AUDIO_FAKE beep bytes never reach the append-only kernel upload.
    beepClassificationPending = true
  }
  try { recorder.start(batchTimesliceMs) } catch { release(); throw new DictationRecorderError("microphoneUnavailable") }
  if (await waitForUnmutedCaptureStream(activeStream)) {
    stopped = true
    recorder.ondataavailable = null; recorder.onstop = null; recorder.onerror = null
    try { recorder.stop() } catch { /* Already inactive. */ }
    release()
    throw new DictationRecorderError("micMuted")
  }
  if (onLevel) stopMeter = startStreamLevelMeter(activeStream, AudioContext, onLevel)
  if (session.fallbackToConcrete) {
    try {
      const probeCtx = new AudioContext()
      if (typeof probeCtx.createMediaStreamSource === "function" && typeof probeCtx.createScriptProcessor === "function") {
        if (probeCtx.state === "suspended" && typeof probeCtx.resume === "function") {
          void probeCtx.resume().catch(() => {})
        }
        const probeSource = probeCtx.createMediaStreamSource(activeStream)
        const probeProcessor = probeCtx.createScriptProcessor(2048, 1, 1)
        const probeGain = typeof probeCtx.createGain === "function" ? probeCtx.createGain() : null
        const detector = createChromeFakeBeepDetector(probeCtx.sampleRate)
        beepDetector = detector
        let probeClosed = false
        const closeProbe = () => {
          if (probeClosed) return
          probeClosed = true
          probeProcessor.onaudioprocess = null
          try { probeSource.disconnect() } catch { /* ignore */ }
          try { probeProcessor.disconnect() } catch { /* ignore */ }
          try { probeGain?.disconnect() } catch { /* ignore */ }
          void probeCtx.close?.().catch(() => {})
        }
        stopBeepProbe = closeProbe
        probeProcessor.onaudioprocess = event => {
          if (probeClosed || stopped || released) return
          const verdict = detector.push(event.inputBuffer.getChannelData(0))
          if (verdict === "pending") return
          closeProbe()
          if (verdict === "real") {
            beepClassificationPending = false
            beepDetector = null
            maybeDecodePrefix(recorderGeneration, true)
            return
          }
          if (verdict !== "fakeBeep" || stopped || released || !session.fallbackToConcrete) return
          recorderGeneration += 1
          const nextGeneration = recorderGeneration
          beepClassificationPending = false
          beepDetector = null
          switchingToFallback = true
          const oldRecorder = recorder
          oldRecorder.ondataavailable = null; oldRecorder.onstop = null; oldRecorder.onerror = null
          try { oldRecorder.stop() } catch { /* ignore */ }
          parts.length = 0
          emittedBytes = 0
          decodedPartsCount = 0
          prefixDecoding = false
          prefixDecodeFailures = 0
          stopMeter()
          stopMeter = () => {}
          detachTrackListeners()
          activeStream.getTracks().forEach(track => track.stop())
          void session.fallbackToConcrete().then(
            replacement => {
              if (stopped || released || nextGeneration !== recorderGeneration) {
                replacement.getTracks().forEach(track => track.stop())
                return
              }
              activeStream = replacement
              attachTrackListeners(activeStream)
              try {
                recorder = new MediaRecorder(activeStream, mimeType ? { mimeType } : undefined)
                wireRecorder(recorder, nextGeneration)
                recorder.start(batchTimesliceMs)
                switchingToFallback = false
                if (onLevel) stopMeter = startStreamLevelMeter(activeStream, AudioContext, onLevel)
              } catch {
                switchingToFallback = false
                notifyStreamEnded()
              }
            },
            () => {
              switchingToFallback = false
              if (!stopped) notifyStreamEnded()
            },
          )
        }
        probeSource.connect(probeProcessor)
        if (probeGain) {
          probeGain.gain.value = 0
          probeProcessor.connect(probeGain)
          probeGain.connect(probeCtx.destination)
        } else {
          probeProcessor.connect(probeCtx.destination)
        }
      } else {
        beepClassificationPending = false
        void probeCtx.close?.().catch(() => {})
      }
    } catch {
      beepClassificationPending = false
    }
  }
  readyForEvents = true
  if (sawBufferedPiece) {
    events?.onAudioPiece?.()
    armPieceStall()
  }
  if (trackEnded || streamEndNotified || recorder.state === "inactive") {
    streamEndNotified = true
    queueMicrotask(() => { if (!stopped) events?.onStreamEnded?.() })
  }
  const stopFallbackMs = env.stopFallbackMs ?? 1_500
  return {
    stop() {
      stopped = true
      clearPieceStall()
      const discardFakeBeep =
        switchingToFallback
        || (beepClassificationPending && beepDetector?.finish() === "fakeBeep")
      beepClassificationPending = false
      beepDetector = null
      if (discardFakeBeep) {
        parts.length = 0
        recorder.ondataavailable = null; recorder.onstop = null; recorder.onerror = null
        if (recorder.state !== "inactive") {
          try { recorder.stop() } catch { /* ignore */ }
        }
        resolveFinished(new Blob([]))
        return finished.finally(release).then(() => new Uint8Array(0))
      }
      if (recorder.state !== "inactive") {
        try {
          recorder.stop()
        } catch {
          abortFinished()
          return finished.then(() => new Uint8Array(0))
        }
        if (!settled && stopFallbackTimer === null) {
          stopFallbackTimer = setTimeout(() => {
            stopFallbackTimer = null
            recorder.ondataavailable = null; recorder.onstop = null; recorder.onerror = null
            resolveFinished(new Blob(parts, { type: parts[0]?.type }))
          }, stopFallbackMs)
        }
      } else if (!settled) {
        recorder.ondataavailable = null; recorder.onstop = null; recorder.onerror = null
        resolveFinished(new Blob(parts, { type: parts[0]?.type }))
      }
      return finished.finally(release).then(async blob => {
        const pcm = await toKernelPcm(blob, { AudioContext, OfflineAudioContext })
        if (emittedBytes > 0) {
          return pcm.byteLength > emittedBytes ? pcm.subarray(emittedBytes) : new Uint8Array(0)
        }
        return pcm
      })
    },
    abort() {
      stopped = true
      beepClassificationPending = false
      beepDetector = null
      clearPieceStall()
      recorder.ondataavailable = null; recorder.onstop = null; recorder.onerror = null
      try { recorder.stop() } catch { /* Already inactive. */ }
      abortFinished()
    },
  }
}

export async function beginBrowserLiveDictation(
  onPcm: (pcm: Uint8Array) => void,
  env: CaptureEnvironment = defaultEnv(),
  onLevel?: (level: number) => void,
  events?: DictationRecorderEvents,
): Promise<LiveDictationRecording> {
  try {
    const live = await startBrowserLivePcmCapture(onPcm, env, onLevel, events)
    return {
      stop: () => live.stop(),
      abort: () => { void live.stop().catch(() => {}) },
    }
  } catch (error) {
    if (error instanceof DictationRecorderError) throw error
    throw new DictationRecorderError(captureMicrophoneFailure(error))
  }
}

export const browserStreamingDictation = startBrowserLivePcmCapture
