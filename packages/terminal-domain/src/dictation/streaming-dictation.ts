// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Streaming dictation (P2 Listen) and conversation-mode barge-in detector.
// Streams 16 kHz mono s16le PCM chunks to the kernel while speaking, emits
// progressive partial transcripts, and interrupts active TTS playback on speech onset.
import type { KernelId, KernelLink, KernelRequest } from "../platform/kernel-link.js"
import { DICTATION_MAX_AUDIO_BYTES } from "../platform/dictation.js"
import { DictationServiceError } from "./dictation-error.js"
import { dictationFailureOf } from "./dictation-requests.js"
import type { DictationContext } from "./kernel-dictation.js"

export const STREAMING_SAMPLE_RATE_HZ = 16_000
/** 20 ms at 16 kHz mono signed 16-bit LE PCM = 640 bytes. */
export const VAD_FRAME_BYTES = (STREAMING_SAMPLE_RATE_HZ / 50) * 2
/** Minimum newly uploaded audio before requesting another partial hypothesis (0.5 s). */
export const MIN_PARTIAL_DELTA_BYTES = STREAMING_SAMPLE_RATE_HZ
const MAX_CHUNK_BYTES = 256 * 1024
// Bound chunk upload & partial timeouts so a dropped relay never stalls dictation for 10 minutes (row 1430).
const APPEND_TIMEOUT_MS = 15_000
const PARTIAL_TIMEOUT_MS = 15_000
// Match kernel-dictation.ts: allow time for both Vault unlock and lease prompts before final transcription times out.
const TRANSCRIBE_TIMEOUT_MS = 120_000 + 2 * 60_000

export type BargeInEvent = "silent" | "speechOnset" | "speaking" | "speechEnded"

export interface BargeInOptions {
  readonly speechThresholdDbfs?: number
  readonly minSpeechFrames?: number
  readonly hangoverFrames?: number
}

export interface BargeInDetector {
  feedPcm(pcm16khzS16le: Uint8Array): BargeInEvent
  reset(): void
}

/** Root-mean-square level in dBFS for 16-bit signed little-endian PCM (-96 for silence, 0 full scale). */
export function pcm16RmsDbfs(pcm: Uint8Array): number {
  const sampleCount = Math.floor(pcm.byteLength / 2)
  if (sampleCount === 0) return -96
  const view = new DataView(pcm.buffer, pcm.byteOffset, sampleCount * 2)
  let sumSquares = 0
  for (let index = 0; index < sampleCount; index += 1) {
    const normalized = view.getInt16(index * 2, true) / 32768
    sumSquares += normalized * normalized
  }
  const rms = Math.sqrt(sumSquares / sampleCount)
  if (rms <= 1e-5) return -96
  return Math.max(-96, Math.min(0, 20 * Math.log10(rms)))
}

/** Deterministic energy-based VAD that ignores brief clicks and triggers barge-in on sustained speech. */
export function createBargeInDetector(options: BargeInOptions = {}): BargeInDetector {
  const threshold = options.speechThresholdDbfs ?? -34
  const minSpeechFrames = Math.max(1, options.minSpeechFrames ?? 3)
  const hangoverFrames = Math.max(1, options.hangoverFrames ?? 15)
  let speaking = false
  let consecutiveSpeech = 0
  let consecutiveSilence = 0
  let remainder: Uint8Array = new Uint8Array(0)

  const stepFrame = (frame: Uint8Array): BargeInEvent => {
    const active = pcm16RmsDbfs(frame) >= threshold
    if (!speaking) {
      if (active) {
        consecutiveSpeech += 1
        if (consecutiveSpeech >= minSpeechFrames) {
          speaking = true
          consecutiveSilence = 0
          return "speechOnset"
        }
      } else {
        consecutiveSpeech = 0
      }
      return "silent"
    }
    if (active) {
      consecutiveSilence = 0
      return "speaking"
    }
    consecutiveSilence += 1
    if (consecutiveSilence >= hangoverFrames) {
      speaking = false
      consecutiveSpeech = 0
      consecutiveSilence = 0
      return "speechEnded"
    }
    return "speaking"
  }

  return {
    feedPcm(pcm) {
      if (pcm.byteLength === 0) return speaking ? "speaking" : "silent"
      const combined = new Uint8Array(remainder.byteLength + pcm.byteLength)
      combined.set(remainder, 0)
      combined.set(pcm, remainder.byteLength)
      let event: BargeInEvent = speaking ? "speaking" : "silent"
      let offset = 0
      while (offset + VAD_FRAME_BYTES <= combined.byteLength) {
        const next = stepFrame(combined.subarray(offset, offset + VAD_FRAME_BYTES))
        // Preserve speechOnset over speechEnded so a single multi-frame buffer spanning a short burst still barges in.
        if (next === "speechOnset") event = next
        else if (next === "speechEnded" && event !== "speechOnset") event = next
        else if (event !== "speechOnset" && event !== "speechEnded") event = next
        offset += VAD_FRAME_BYTES
      }
      remainder = combined.slice(offset)
      return event
    },
    reset() {
      speaking = false
      consecutiveSpeech = 0
      consecutiveSilence = 0
      remainder = new Uint8Array(0)
    },
  }
}

export interface PartialTranscriptUpdate {
  readonly text: string
  readonly stablePrefix: string
  readonly language: string
  readonly processedBytes: number
}

type Send = (request: KernelRequest, options?: { readonly timeoutMs?: number }) => Promise<unknown>

function base64(bytes: Uint8Array): string {
  const native = (bytes as Uint8Array & { toBase64?: () => string }).toBase64
  if (typeof native === "function") return native.call(bytes)
  let binary = ""
  for (let index = 0; index < bytes.length; index += 0x8000) {
    binary += String.fromCharCode(...bytes.subarray(index, index + 0x8000))
  }
  return btoa(binary)
}

function joinFrames(frames: readonly Uint8Array[]): Uint8Array {
  const pcm = new Uint8Array(frames.reduce((sum, frame) => sum + frame.byteLength, 0))
  let offset = 0
  for (const frame of frames) {
    pcm.set(frame, offset)
    offset += frame.byteLength
  }
  return pcm
}

let streamCounter = 0

export interface StreamingDictationSession {
  readonly uploadId: string
  readonly limitReached: boolean
  pushPcm(pcm: Uint8Array): Promise<PartialTranscriptUpdate | null>
  /** Stop launching or delivering partial transcripts once the user stops recording. */
  stopPartials(): void
  finish(): Promise<string>
  abort(): void
}

function isAudioTooLongError(error: unknown): boolean {
  if (error instanceof DictationServiceError && error.failure === "tooLong") return true
  if (typeof error === "object" && error !== null && (error as { code?: unknown }).code === "dictation_audio_too_long") return true
  const message = error instanceof Error ? error.message : String(error)
  return message.includes("dictation_audio_too_long")
}

/** Streams PCM chunks to the kernel while speaking, requesting bounded partial hypotheses along the way. */
export function createStreamingDictationSession(
  send: Send,
  options: {
    readonly context?: DictationContext
    readonly onPartial?: (update: PartialTranscriptUpdate) => void
    readonly minPartialDeltaBytes?: number
    readonly enablePartials?: boolean
    readonly maxAudioBytes?: number
    readonly onLimitReached?: () => void
  } = {},
): StreamingDictationSession {
  const uploadId = `stream-${Date.now().toString(36)}-${++streamCounter}`
  const minDelta = options.minPartialDeltaBytes ?? MIN_PARTIAL_DELTA_BYTES
  const maxAudioBytes = Math.max(2, (options.maxAudioBytes ?? DICTATION_MAX_AUDIO_BYTES) & ~1)
  let uploadedBytes = 0
  let lastPartialBytes = 0
  let appendStarted = false
  let discardSent = false
  let aborted = false
  let finishing = false
  let closed = false
  let limitReached = false
  let uploadError: unknown = null
  let partialInFlight = false
  let partialsDisabled = options.enablePartials === false
  let queue: Promise<void> = Promise.resolve()
  let queued: { frames: Uint8Array[]; result: Promise<PartialTranscriptUpdate | null> } | null = null

  const markLimitReached = () => {
    if (limitReached) return
    limitReached = true
    partialsDisabled = true
    options.onLimitReached?.()
  }

  const serialize = <T>(work: () => Promise<T>): Promise<T> => {
    const next = queue.then(work, work)
    queue = next.then(() => undefined, () => undefined)
    return next
  }

  const isPermanentPartialRefusal = (error: unknown): boolean => {
    const message = error instanceof Error ? error.message : String(error)
    return (
      message.includes("dictation_partial_unsupported")
      || message.includes("unknown variant `transcribe_partial`")
      || message.includes("dictation_model_missing")
      || message.includes("dictation_not_configured")
      || message.includes("dictation_no_key")
      || message.includes("dictation_bad_key")
      || message.includes("dictation_quota")
      || message.includes("dictation_vault_locked")
      || message.includes("dictation_mic_muted")
      || message.includes("dictation_audio_too_long")
      || message.includes("dictation_busy")
    )
  }

  const requestPartialOutOfBand = (snapshotBytes: number): Promise<PartialTranscriptUpdate | null> => {
    partialInFlight = true
    let succeeded = false
    return (async () => {
      try {
        const reply = await send({
          Dictation: {
            command: {
              op: "transcribe_partial",
              upload_id: uploadId,
              ...(options.context
                ? { context: { session_id: options.context.sessionId, agent_id: options.context.agentId } }
                : {}),
            },
          },
        }, { timeoutMs: PARTIAL_TIMEOUT_MS }) as { Dictation?: { result?: { event?: string; text?: string; stable_prefix?: string; language?: string; processed_bytes?: number } } }
        if (aborted || finishing || partialsDisabled) return null
        const result = reply?.Dictation?.result
        if (result?.event !== "partial_transcript" || typeof result.text !== "string") return null
        const update: PartialTranscriptUpdate = {
          text: result.text,
          stablePrefix: typeof result.stable_prefix === "string" ? result.stable_prefix : "",
          language: typeof result.language === "string" ? result.language : "",
          processedBytes: typeof result.processed_bytes === "number" ? result.processed_bytes : snapshotBytes,
        }
        succeeded = true
        options.onPartial?.(update)
        return update
      } catch (error) {
        if (isPermanentPartialRefusal(error)) {
          partialsDisabled = true
        }
        return null
      } finally {
        // Always advance the watermark so transient failures or unexpected shapes respect minDelta instead of storming.
        lastPartialBytes = Math.max(lastPartialBytes, snapshotBytes)
        partialInFlight = false
        // If another full delta uploaded while this partial was in flight, launch one catch-up pass right away
        // so trailing words appear as soon as the person pauses instead of waiting for another audio chunk.
        if (succeeded && !aborted && !finishing && !closed && !partialsDisabled && uploadedBytes - lastPartialBytes >= minDelta) {
          void requestPartialOutOfBand(uploadedBytes)
        }
      }
    })()
  }

  return {
    uploadId,
    get limitReached() { return limitReached },
    pushPcm(pcm) {
      const evenLength = pcm.byteLength - (pcm.byteLength % 2)
      if (aborted || finishing || closed || limitReached || evenLength === 0) return Promise.resolve(null)
      // The microphone can deliver several frames per relay round trip. Send those together
      // as soon as the preceding append completes, without delaying the first frame or finish.
      const frame = pcm.subarray(0, evenLength)
      if (queued) {
        queued.frames.push(frame)
        return queued.result
      }
      const frames = [frame]
      const result = serialize(async (): Promise<{ readonly pending: Promise<PartialTranscriptUpdate | null> } | null> => {
        queued = null
        if (aborted || closed || limitReached) return null
        const rawSlice = frames.length === 1 ? frame : joinFrames(frames)
        const remaining = Math.max(0, maxAudioBytes - uploadedBytes) & ~1
        const hitCap = rawSlice.byteLength >= remaining
        const slice = hitCap ? rawSlice.subarray(0, remaining) : rawSlice
        for (let pos = 0; pos < slice.byteLength; pos += MAX_CHUNK_BYTES) {
          if (aborted || closed) return null
          const piece = slice.subarray(pos, pos + MAX_CHUNK_BYTES)
          appendStarted = true
          try {
            await send({
              Dictation: {
                command: {
                  op: "append_audio",
                  upload_id: uploadId,
                  offset: uploadedBytes,
                  pcm_base64: base64(piece),
                },
              },
            }, { timeoutMs: APPEND_TIMEOUT_MS })
          } catch (error) {
            if (isAudioTooLongError(error) && uploadedBytes > 0) {
              // Kernel preserved everything captured up to the limit; stop uploading and let finish() transcribe it.
              markLimitReached()
              return null
            }
            const mapped = dictationFailureOf(error)
            aborted = true
            uploadError = mapped
            throw mapped
          }
          uploadedBytes += piece.byteLength
        }
        if (hitCap) {
          markLimitReached()
          return null
        }
        if (aborted || finishing || closed || partialsDisabled || partialInFlight || uploadedBytes - lastPartialBytes < minDelta) {
          return null
        }
        return { pending: requestPartialOutOfBand(uploadedBytes) }
      }).then(wrapped => (wrapped ? wrapped.pending : null))
      queued = { frames, result }
      return result
    },
    stopPartials() {
      partialsDisabled = true
    },
    finish() {
      if (finishing || closed) {
        return Promise.reject(new DictationServiceError("transcriptionFailed", "Streaming dictation session is already finished."))
      }
      finishing = true
      return serialize(async () => {
        try {
          if (uploadError !== null) throw uploadError
          if (aborted || uploadedBytes === 0) return ""
          let reply: { Dictation?: { result?: { event?: string; text?: string } } }
          try {
            reply = await send({
              Dictation: {
                command: {
                  op: "transcribe",
                  upload_id: uploadId,
                  ...(options.context
                    ? { context: { session_id: options.context.sessionId, agent_id: options.context.agentId } }
                    : {}),
                },
              },
            }, { timeoutMs: TRANSCRIBE_TIMEOUT_MS }) as { Dictation?: { result?: { event?: string; text?: string } } }
          } catch (error) {
            throw dictationFailureOf(error)
          }
          const result = reply?.Dictation?.result
          if (result?.event !== "transcript" || typeof result.text !== "string") {
            throw new DictationServiceError("transcriptionFailed", "Machine returned an unexpected dictation transcript reply.")
          }
          return result.text
        } finally {
          closed = true
        }
      })
    },
    abort() {
      aborted = true
      partialsDisabled = true
      queued = null
      // Release any kernel upload slot immediately after in-flight appends settle (row 2441).
      void serialize(async () => {
        if (!appendStarted || closed || discardSent) return
        discardSent = true
        closed = true
        try {
          await send({
            Dictation: {
              command: {
                op: "discard_audio",
                upload_id: uploadId,
              },
            },
          }, { timeoutMs: APPEND_TIMEOUT_MS })
        } catch {
          // Best-effort cleanup: ignore offline relays or kernels that predate discard_audio.
        }
      })
    },
  }
}

export interface KernelStreamingDictation {
  openSession(
    kernelId: KernelId,
    options?: {
      readonly context?: DictationContext
      readonly onPartial?: (update: PartialTranscriptUpdate) => void
      readonly minPartialDeltaBytes?: number
      readonly enablePartials?: boolean
      readonly maxAudioBytes?: number
      readonly onLimitReached?: () => void
    },
  ): StreamingDictationSession
  close(): Promise<void>
}

export function startKernelStreamingDictation(open: (kernelId: KernelId) => KernelLink): KernelStreamingDictation {
  const links = new Map<KernelId, KernelLink>()
  let closed = false
  const linkFor = (kernelId: KernelId): KernelLink => {
    if (closed) throw new DictationServiceError("kernelUnreachable", "Streaming dictation is closed.")
    let link = links.get(kernelId)
    const linkState = link?.status().state
    if (link && (linkState === "unreachable" || linkState === "access-expired" || linkState === "reconnecting")) {
      void link.close().catch(() => {})
      links.delete(kernelId)
      link = undefined
    }
    if (!link) {
      link = open(kernelId)
      links.set(kernelId, link)
    }
    return link
  }
  return {
    openSession(kernelId, options) {
      return createStreamingDictationSession(
        async (request, sendOptions) => {
          const active = linkFor(kernelId)
          try {
            return await active.send(request, sendOptions)
          } catch (error) {
            const mapped = dictationFailureOf(error)
            if (mapped.failure === "kernelUnreachable" && links.get(kernelId) === active) {
              links.delete(kernelId)
              void active.close().catch(() => {})
            }
            throw mapped
          }
        },
        options,
      )
    },
    async close() {
      closed = true
      await Promise.all([...links.values()].map(link => link.close().catch(() => {})))
      links.clear()
    },
  }
}

interface StreamingDictationLinkSource {
  readonly openViewLink: (kernelId: KernelId) => KernelLink
  readonly onClose?: (listener: () => void | Promise<void>) => () => void
}

let navigatorStreamingDictation: WeakMap<StreamingDictationLinkSource, KernelStreamingDictation> | undefined

/** Shared lazy KernelStreamingDictation instance for a Navigator so streaming dictation stays out of the initial bundle. */
export function kernelStreamingDictationFor(source: StreamingDictationLinkSource): KernelStreamingDictation {
  navigatorStreamingDictation ??= new WeakMap()
  let streaming = navigatorStreamingDictation.get(source)
  if (!streaming) {
    streaming = startKernelStreamingDictation(kernelId => source.openViewLink(kernelId))
    navigatorStreamingDictation.set(source, streaming)
    const created = streaming
    source.onClose?.(() => {
      navigatorStreamingDictation?.delete(source)
      return created.close()
    })
  }
  return streaming
}

export interface BargeInMeasurement {
  readonly interruptedAtMs: number
  readonly stopLatencyMs: number
}

/** Coordinates live microphone frames with active TTS playback for instant conversation-mode barge-in. */
export function createConversationBargeInController(params: {
  readonly isSpeaking: () => boolean
  readonly stopPlayback: () => void
  readonly onBargeIn?: (measurement: BargeInMeasurement) => void
  readonly detectorOptions?: BargeInOptions
  readonly now?: () => number
}): {
  feedPcm(pcm16khzS16le: Uint8Array): BargeInEvent
  reset(): void
} {
  const detector = createBargeInDetector(params.detectorOptions)
  const now = params.now ?? (() => performance.now())
  return {
    feedPcm(pcm) {
      const event = detector.feedPcm(pcm)
      if (event === "speechOnset" && params.isSpeaking()) {
        const started = now()
        params.stopPlayback()
        const finished = now()
        params.onBargeIn?.({ interruptedAtMs: started, stopLatencyMs: Math.max(0, finished - started) })
      }
      return event
    },
    reset() {
      detector.reset()
    },
  }
}
