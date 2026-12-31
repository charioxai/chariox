// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Lazy-loaded streaming dictation runner (P2 Listen + conversation barge-in).
// Kept out of the initial bundle and imported dynamically only when live PCM streaming starts.
import { createKernelDictationPort, dictationMessage, DictationServiceError } from "@chariox/terminal-domain/dictation"
import {
  deviceLockRefusal,
  DICTATION_MAX_AUDIO_BYTES,
  DICTATION_MAX_DURATION_SECONDS,
  DictationRecorderError,
  type DictationCapture,
  type DictationFailure,
  type DictationNotice,
  type DictationPort,
  type DictationRecording,
  type LiveDictationRecording,
} from "@chariox/terminal-domain"
import {
  createConversationBargeInController,
  kernelStreamingDictationFor,
  pcm16RmsDbfs,
  type StreamingDictationSession,
} from "@chariox/terminal-domain/dictation/streaming-dictation"
import { readKernelDefaultInputMuted, unmuteKernelDefaultInput } from "./data/device-input-mute.js"

import { compactScreen } from "./use-compact.js"
import type { BargeInHandoff, StreamingDictationOptions } from "./use-dictation.js"

function isCompactPhoneViewport(): boolean {
  const view = globalThis.document?.defaultView ?? (typeof window !== "undefined" ? window : undefined)
  return Boolean(view?.matchMedia?.(compactScreen)?.matches)
}

/** Shorter recordings (under 0.3 s) hold no speech; the kernel would answer with nothing. */
const minimumStreamingPcmBytes = 16_000 * 2 * 0.3
/** If no audio piece arrives within this time after microphone access is ready, retry once automatically (row 2441; covers slow phone open + first Opus frame). */
const firstPieceTimeoutMs = 1_500
/** If status() has been stalled this long when the person taps Stop, tell them the machine could not be reached instead of silently vanishing (row 1430). */
const stalledStatusStopMs = 1_000

function failureFrom(error: unknown): DictationFailure {
  if (deviceLockRefusal(error).code === "device_locked") return "aborted"
  if (error instanceof DictationRecorderError || error instanceof DictationServiceError) return error.failure
  const message = error instanceof Error ? error.message : String(error)
  const code = /code=([a-z_]+)/.exec(message)?.[1]
  if (code) {
    const mapped: Partial<Record<string, DictationFailure>> = {
      dictation_model_missing: "modelNeeded",
      dictation_vault_locked: "vaultLocked",
      dictation_no_key: "noKey",
      dictation_bad_key: "badKey",
      dictation_quota: "quota",
      dictation_network: "network",
      dictation_service_changed: "serviceChanged",
      dictation_audio_too_long: "tooLong",
      dictation_mic_muted: "micMuted",
      dictation_busy: "busy",
    }
    if (mapped[code]) return mapped[code]!
    if (code.startsWith("dictation_")) return "transcriptionFailed"
  }
  if (/timed out|unreachable|relay|socket|offline|closed|disconnect|failed to fetch|network/i.test(message)) {
    return "kernelUnreachable"
  }
  return "stopped"
}

export const messageFor = dictationMessage

export async function unmuteMicrophone(
  navigator: StreamingDictationOptions["navigator"],
  kernelId: NonNullable<StreamingDictationOptions["kernelId"]>,
): Promise<boolean> {
  return unmuteKernelDefaultInput(navigator, kernelId)
}

export function nextDictationLevels(current: readonly number[], raw: number): readonly number[] | null {
  const clamped = Number.isFinite(raw) ? Math.max(0, Math.min(1, raw)) : 0
  const value = clamped > 0.01 ? Math.round(clamped * 100) / 100 : 0
  if (value === 0 && current.every(level => level === 0)) return null
  return [...current.slice(1), value]
}

export async function runUnmuteAndRetry(params: {
  readonly options: StreamingDictationOptions
  readonly deviceKernelId: NonNullable<StreamingDictationOptions["kernelId"]>
  readonly notify: (message: string | null) => void
  readonly onUnmuted: () => void
}): Promise<void> {
  try {
    const ok = await unmuteMicrophone(params.options.navigator, params.deviceKernelId)
    if (!ok) {
      params.notify("Could not unmute microphone. Check Sound settings and try again.")
      return
    }
    params.onUnmuted()
  } catch {
    params.notify("Could not unmute microphone. Check Sound settings and try again.")
  }
}

export function createDictationCapture(params: {
  readonly options: StreamingDictationOptions
  readonly port?: DictationPort | undefined
  readonly handoff?: BargeInHandoff
  readonly onListening?: () => void
  readonly onPartial: (text: string) => void
  readonly onLevel?: (level: number) => void
  readonly onWords: (words: string) => void
  readonly onError: (failure: DictationFailure | "unsupported") => void
  readonly onEnd: () => void
  readonly onStopping?: () => void
  readonly onNotice?: (notice: DictationNotice) => void
}): DictationCapture | null {
  const effectiveKernelId = params.options.captureKernelId ?? params.options.kernelId ?? null
  // Room/agent context belongs to the Room's kernel, not a different local device kernel.
  const effectiveContext = effectiveKernelId === params.options.kernelId ? params.options.context : undefined
  const port = params.port ?? createKernelDictationPort({
    recorder: params.options.recorder,
    dictation: params.options.navigator.dictation,
    kernelId: effectiveKernelId,
    ...(effectiveContext ? { context: effectiveContext } : {}),
    ...(params.options.maxDurationMs !== undefined ? { maxDurationMs: params.options.maxDurationMs } : {}),
    ...(params.options.maxAudioBytes !== undefined ? { maxAudioBytes: params.options.maxAudioBytes } : {}),
  })
  if (params.options.recorder?.beginLive && effectiveKernelId) {
    return createStreamingDictationCapture({ ...params, options: { ...params.options, kernelId: effectiveKernelId, context: effectiveContext }, port })
  }
  const prepared = port.createCapture({
    onWords: params.onWords,
    onError: params.onError,
    onEnd: params.onEnd,
    ...(params.onStopping ? { onStopping: params.onStopping } : {}),
    ...(params.onNotice ? { onNotice: params.onNotice } : {}),
  })
  if (prepared.kind !== "ready") return null
  return {
    start() {
      prepared.capture.start()
      params.onListening?.()
    },
    stop() { prepared.capture.stop() },
    abort() { prepared.capture.abort() },
  }
}

export function createStreamingDictationCapture(params: {
  readonly options: StreamingDictationOptions
  readonly port: DictationPort | undefined
  readonly handoff?: BargeInHandoff
  readonly onListening?: () => void
  readonly onPartial: (text: string) => void
  readonly onLevel?: (level: number) => void
  readonly onWords: (words: string) => void
  readonly onError: (failure: DictationFailure | "unsupported") => void
  readonly onEnd: () => void
  readonly onStopping?: () => void
  readonly onNotice?: (notice: DictationNotice) => void
}): DictationCapture {
  const { options, handoff } = params
  const recorder = options.recorder
  const kernelId = options.kernelId
  // Only query/unmute Device.sound on the kernel that actually owns this browser's capture hardware.
  const captureKernelId = options.captureKernelId ?? null
  const maxDurationMs = Math.max(1, options.maxDurationMs ?? DICTATION_MAX_DURATION_SECONDS * 1_000)
  const maxAudioBytes = Math.max(2, (options.maxAudioBytes ?? DICTATION_MAX_AUDIO_BYTES) & ~1)

  let live = true
  let stopRequested = false
  let stopRequestedAt: number | null = null
  let listeningReported = false
  let sawAudioPiece = false
  let awaitingPermission = false
  let attemptToken = 0
  let firstPieceTimer: ReturnType<typeof setTimeout> | null = null
  let reachedLimit = false
  let limitTimer: ReturnType<typeof setTimeout> | null = null
  let sawDirectLevel = false
  let batchRecording: DictationRecording | null = null
  let batchTailPromise: Promise<Uint8Array> | null = null
  let usedBatchRecording = false
  let liveRecording: LiveDictationRecording | null = null
  let liveStopPromise: Promise<void> | null = null
  let streamSession: StreamingDictationSession | null = null
  let bargeInController: { feedPcm(pcm: Uint8Array): unknown; reset(): void } | null = null
  let totalPcmBytes = handoff?.initialPcm?.byteLength ?? 0
  const pendingPcm: Uint8Array[] = []
  if (handoff?.initialPcm && handoff.initialPcm.byteLength > 0) {
    pendingPcm.push(handoff.initialPcm)
  }

  const clearPending = () => {
    pendingPcm.length = 0
    totalPcmBytes = 0
  }

  const clearFirstPieceTimer = () => {
    if (firstPieceTimer !== null) {
      clearTimeout(firstPieceTimer)
      firstPieceTimer = null
    }
  }

  const markListening = () => {
    if (!live || stopRequested || listeningReported) return
    listeningReported = true
    params.onListening?.()
  }

  const clearLimitTimer = () => {
    if (limitTimer !== null) {
      clearTimeout(limitTimer)
      limitTimer = null
    }
  }

  const abortBatchRecording = () => {
    const current = batchRecording
    batchRecording = null
    current?.abort()
  }

  const abortLiveRecording = () => {
    const current = liveRecording
    liveRecording = null
    current?.abort()
  }

  const stopActiveRecorderNow = () => {
    if (batchRecording && !batchTailPromise) {
      const current = batchRecording
      batchRecording = null
      let stopped: Promise<Uint8Array>
      try { stopped = Promise.resolve(current.stop()) } catch (error) { stopped = Promise.reject(error) }
      batchTailPromise = stopped
      // Attach a noop rejection handler so failing ready/abort before stop() awaits this never leaks unhandledRejection.
      void stopped.catch(() => undefined)
    }
    if (liveRecording && !liveStopPromise) {
      const current = liveRecording
      liveRecording = null
      let stopped: Promise<void>
      try { stopped = Promise.resolve(current.stop()) } catch (error) { stopped = Promise.reject(error) }
      liveStopPromise = stopped
      void stopped.catch(() => undefined)
    }
  }

  const readBatchTail = async (promise: Promise<Uint8Array>): Promise<Uint8Array> => {
    try {
      return await promise
    } catch (error) {
      // Stopping MediaRecorder before its first decodable timeslice (e.g. a quick tap-stop) yields an
      // empty or header-only Blob whose decodeAudioData rejects with EncodingError. Preserve genuine
      // recorder/service errors while treating an undecodable empty tail as zero tail bytes.
      if (error instanceof DictationRecorderError || error instanceof DictationServiceError) throw error
      return new Uint8Array(0)
    }
  }

  const handleLevel = (level: number) => {
    if (!live || stopRequested) return
    sawDirectLevel = true
    params.onLevel?.(level)
  }

  const emitPcmLevelFallback = (pcm: Uint8Array) => {
    if (sawDirectLevel || !params.onLevel || stopRequested) return
    const dbfs = pcm16RmsDbfs(pcm)
    const level = dbfs <= -48 ? 0 : Math.min(1, Math.pow(Math.min(1, (dbfs + 48) / 38), 0.75))
    params.onLevel(level)
  }

  let resolveCaptureReady!: () => void
  let captureReadySettled = false
  const settleCaptureReady = () => {
    if (captureReadySettled) return
    captureReadySettled = true
    resolveCaptureReady()
  }
  const captureReady = new Promise<void>(resolve => { resolveCaptureReady = resolve })

  const fail = (error: unknown) => {
    if (!live) return
    live = false
    attemptToken += 1
    clearFirstPieceTimer()
    clearLimitTimer()
    clearPending()
    batchTailPromise = null
    liveStopPromise = null
    streamSession?.abort()
    abortBatchRecording()
    abortLiveRecording()
    settleCaptureReady()
    params.onError(failureFrom(error))
  }

  const triggerLimitStop = () => {
    if (!live) return
    reachedLimit = true
    if (stopRequested) return
    params.onStopping?.()
    capture.stop()
  }

  const noteAudioPiece = () => {
    if (!live || stopRequested) return
    sawAudioPiece = true
    clearFirstPieceTimer()
    // PCM may be the first piece after begin resolves, without a separate recorder event.
    if (batchRecording || liveRecording) settleCaptureReady()
    markListening()
  }

  const pushChunk = (pcm: Uint8Array) => {
    if (!live || stopRequested || pcm.byteLength === 0) return
    noteAudioPiece()
    const remaining = Math.max(0, maxAudioBytes - totalPcmBytes) & ~1
    const hitCap = pcm.byteLength >= remaining
    const accepted = hitCap ? pcm.subarray(0, remaining) : pcm
    if (accepted.byteLength > 0) {
      totalPcmBytes += accepted.byteLength
      emitPcmLevelFallback(accepted)
      bargeInController?.feedPcm(accepted)
      if (!streamSession) {
        pendingPcm.push(accepted)
      } else {
        void streamSession.pushPcm(accepted).catch(fail)
      }
    }
    if (hitCap) triggerLimitStop()
  }

  if (handoff?.takeLiveRecording) {
    liveRecording = handoff.takeLiveRecording(pushChunk)
  }

  let ready: Promise<void> = Promise.resolve()

  const capture: DictationCapture = {
    start() {
      ready = (async () => {
        if (!kernelId) throw new DictationRecorderError("noKernel")
        if (!recorder?.beginLive) throw new DictationRecorderError("stopped")
        const startedAt = Date.now()
        const micMutedCheck = captureKernelId
          ? readKernelDefaultInputMuted(options.navigator, captureKernelId)
          : Promise.resolve(false)
        const statusPromise = options.navigator.dictation.status(kernelId)
        // Row 2441 & 2449: start microphone capture on tap in parallel with kernel checks,
        // show "listening" only once the first audio piece arrives, and retry once automatically
        // if no audio arrives within 1.5 s or the stream ends at once.
        let captureError: unknown = null
        if (liveRecording) {
          noteAudioPiece()
        } else {
          const startBatch = isCompactPhoneViewport() && !handoff
          const isRetryableStartFailure = (error: unknown): boolean => {
            const kind = failureFrom(error)
            return kind === "noAudio" || kind === "microphoneUnavailable" || kind === "stopped"
          }
          const startAttempt = (attempt: 0 | 1) => {
            if (!live || stopRequested) {
              settleCaptureReady()
              return
            }
            const token = ++attemptToken
            clearFirstPieceTimer()
            const armFirstPieceTimer = () => {
              clearFirstPieceTimer()
              if (!live || stopRequested || sawAudioPiece || awaitingPermission || token !== attemptToken) return
              firstPieceTimer = setTimeout(() => {
                firstPieceTimer = null
                if (!live || stopRequested || sawAudioPiece || awaitingPermission || token !== attemptToken) return
                abortBatchRecording()
                abortLiveRecording()
                if (attempt === 0) {
                  startAttempt(1)
                } else {
                  const err = new DictationRecorderError("noAudio")
                  captureError = err
                  fail(err)
                }
              }, firstPieceTimeoutMs)
            }
            const handleNoAudioStart = (error: unknown) => {
              if (!live || stopRequested || sawAudioPiece || token !== attemptToken) return
              clearFirstPieceTimer()
              abortBatchRecording()
              abortLiveRecording()
              if (attempt === 0 && isRetryableStartFailure(error)) {
                startAttempt(1)
              } else {
                captureError = error
                fail(error)
              }
            }
            armFirstPieceTimer()
            const events = {
              onPermissionPrompt: (waiting: boolean) => {
                if (!live || stopRequested || token !== attemptToken) return
                awaitingPermission = waiting
                if (waiting) clearFirstPieceTimer()
                else armFirstPieceTimer()
              },
              onAudioPiece: () => {
                if (!live || stopRequested || token !== attemptToken) return
                noteAudioPiece()
              },
              onStreamEnded: () => {
                if (!live || stopRequested || token !== attemptToken) return
                if (!sawAudioPiece) {
                  handleNoAudioStart(new DictationRecorderError("noAudio"))
                  return
                }
                params.onStopping?.()
                capture.stop()
              },
            }
            const attemptPromise = startBatch
              ? recorder.begin(
                  pcm => { if (token === attemptToken) pushChunk(pcm) },
                  level => { if (token === attemptToken) handleLevel(level) },
                  events,
                ).then(begun => {
                  if (!live || token !== attemptToken || (stopRequested && !listeningReported)) {
                    begun.abort()
                    return
                  }
                  usedBatchRecording = true
                  batchRecording = begun
                  if (sawAudioPiece) settleCaptureReady()
                })
              : recorder.beginLive!(
                  pcm => { if (token === attemptToken) pushChunk(pcm) },
                  level => { if (token === attemptToken) handleLevel(level) },
                  events,
                ).then(begun => {
                  if (!live || token !== attemptToken || (stopRequested && !listeningReported)) {
                    begun.abort()
                    return
                  }
                  liveRecording = begun
                  if (sawAudioPiece) settleCaptureReady()
                })
            void attemptPromise.catch(error => {
              if (token !== attemptToken || !live) return
              handleNoAudioStart(error)
            })
          }
          startAttempt(0)
        }
        const status = await statusPromise
        if (!live) {
          await captureReady
          return
        }
        if (stopRequested && stopRequestedAt !== null && stopRequestedAt - startedAt >= stalledStatusStopMs) {
          throw new DictationServiceError("kernelUnreachable", "Dictation could not reach your machine.")
        }
        if (!status.configured || (status.service === "local" && status.model.state !== "ready")) {
          throw new DictationServiceError("modelNeeded", "Set up dictation in Settings.")
        }
        if (status.keyState === "locked" && !options.context) throw new DictationRecorderError("roomNeeded")
        if (status.keyState === "missing") throw new DictationServiceError("noKey", "Add the API key in Settings → Dictation.")
        if (await micMutedCheck) throw new DictationRecorderError("micMuted")
        if (!live) {
          await captureReady
          return
        }
        if (stopRequested && stopRequestedAt !== null && stopRequestedAt - startedAt >= stalledStatusStopMs) {
          throw new DictationServiceError("kernelUnreachable", "Dictation could not reach your machine.")
        }
        await captureReady
        if (captureError !== null || !live) return

        // If Stop arrived before status() returned, switch the mic off at once;
        // transcribe kept audio if >= 0.3 s was recorded, otherwise end quietly without opening a session or error.
        const endQuietlyIfStoppedShort = async (): Promise<boolean> => {
          if (!stopRequested) return false
          stopActiveRecorderNow()
          let keptBytes = totalPcmBytes
          if (usedBatchRecording && batchTailPromise) {
            const tail = await readBatchTail(batchTailPromise)
            if (!live) return true
            batchTailPromise = Promise.resolve(tail)
            keptBytes += tail.byteLength
          } else if (liveStopPromise) {
            await liveStopPromise
            if (!live) return true
            liveStopPromise = null
            keptBytes = totalPcmBytes
          }
          if (!reachedLimit && (!listeningReported || keptBytes < minimumStreamingPcmBytes)) {
            live = false
            clearPending()
            batchTailPromise = null
            liveStopPromise = null
            abortBatchRecording()
            abortLiveRecording()
            params.onEnd()
            return true
          }
          return false
        }
        if (await endQuietlyIfStoppedShort()) return

        // Keep the already-running desktop live capture active through status() for both local and remote
        // services so cloud turns never stop and re-open the microphone mid-utterance. Phone viewports
        // already start in batch capture on tap (startBatch above) and stay on that path.
        const bridgeRef = !usedBatchRecording && (status.service === "local" || Boolean(handoff))
          ? options.speakerBridgeRef
          : undefined
        if (bridgeRef) {
          bargeInController = createConversationBargeInController({
            isSpeaking: () => {
              const bridge = bridgeRef.current
              return bridge ? bridge.isBargeInEnabled() && bridge.isSpeaking() : false
            },
            stopPlayback: () => bridgeRef.current?.stopNow(),
          })
        }
        const kernelStreaming = kernelStreamingDictationFor(options.navigator)
        const session = kernelStreaming.openSession(kernelId, {
          ...(options.context ? { context: options.context } : {}),
          enablePartials: !stopRequested,
          minPartialDeltaBytes: status.service === "local" ? 16_000 : 32_000,
          maxAudioBytes,
          onLimitReached: triggerLimitStop,
          onPartial: update => {
            if (!live) return
            const text = update.text.trim()
            if (text) params.onPartial(text)
          },
        })
        // Drain every chunk kept since the tap in order, once, before exposing streamSession to new chunks.
        while (pendingPcm.length > 0 && live) {
          const queued = pendingPcm.shift()!
          if (queued.byteLength > 0) {
            bargeInController?.feedPcm(queued)
            void session.pushPcm(queued).catch(fail)
          }
        }
        streamSession = session
        if (live && !stopRequested) {
          limitTimer = setTimeout(() => {
            limitTimer = null
            triggerLimitStop()
          }, maxDurationMs)
        }
      })().catch(fail)
    },
    stop() {
      if (!live || stopRequested) return
      stopRequested = true
      stopRequestedAt = Date.now()
      clearFirstPieceTimer()
      clearLimitTimer()
      settleCaptureReady()
      streamSession?.stopPartials()
      stopActiveRecorderNow()
      void (async () => {
        await ready
        if (!live) return
        streamSession?.stopPartials()
        stopActiveRecorderNow()
        if (usedBatchRecording) {
          const tailPromise = batchTailPromise
          batchTailPromise = null
          let tail = tailPromise ? await readBatchTail(tailPromise) : new Uint8Array(0)
          if (!live) return
          const remaining = Math.max(0, maxAudioBytes - totalPcmBytes) & ~1
          if (tail.byteLength > remaining) {
            reachedLimit = true
            tail = tail.subarray(0, remaining)
          }
          if (!streamSession || totalPcmBytes + tail.byteLength < minimumStreamingPcmBytes) {
            if (reachedLimit || streamSession?.limitReached) {
              live = false
              params.onNotice?.("limitReachedNoSpeech")
              params.onEnd()
              return
            }
            throw new DictationRecorderError("noSpeech")
          }
          if (tail.byteLength > 0) {
            totalPcmBytes += tail.byteLength
            await streamSession.pushPcm(tail)
          }
        } else {
          const stopPromise = liveStopPromise
          liveStopPromise = null
          await stopPromise
          if (!live) return
          if (!streamSession || totalPcmBytes < minimumStreamingPcmBytes) {
            if (reachedLimit || streamSession?.limitReached) {
              live = false
              params.onNotice?.("limitReachedNoSpeech")
              params.onEnd()
              return
            }
            throw new DictationRecorderError("noSpeech")
          }
        }
        if (!live) return
        const words = (await streamSession.finish()).trim()
        if (!live) return
        const hitLimit = reachedLimit || streamSession.limitReached
        if (!words) {
          if (captureKernelId && await readKernelDefaultInputMuted(options.navigator, captureKernelId)) {
            throw new DictationRecorderError("micMuted")
          }
          if (hitLimit) {
            live = false
            params.onNotice?.("limitReachedNoSpeech")
            params.onEnd()
            return
          }
          throw new DictationRecorderError("noSpeech")
        }
        live = false
        params.onWords(words)
        if (hitLimit) params.onNotice?.("limitReached")
        params.onEnd()
      })().catch(fail)
    },
    abort() {
      live = false
      attemptToken += 1
      clearFirstPieceTimer()
      clearLimitTimer()
      clearPending()
      batchTailPromise = null
      liveStopPromise = null
      streamSession?.abort()
      abortBatchRecording()
      abortLiveRecording()
      settleCaptureReady()
    },
  }
  return capture
}
