// SPDX-License-Identifier: AGPL-3.0-only
// Lazy-loaded streaming dictation runner (P2 Listen + conversation barge-in).
// Kept out of the initial bundle and imported dynamically only when live PCM streaming starts.
import { createKernelDictationPort } from "@chariox/terminal-domain/dictation"
import {
  deviceLockRefusal,
  dictationMessage,
  DictationRecorderError,
  DictationServiceError,
  type DictationCapture,
  type DictationFailure,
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
import { readDefaultInputMuted, unmuteDefaultInput } from "@chariox/terminal-domain/device"

import { compactScreen } from "./use-compact.js"
import type { BargeInHandoff, StreamingDictationOptions } from "./use-dictation.js"

function isCompactPhoneViewport(): boolean {
  const view = globalThis.document?.defaultView ?? (typeof window !== "undefined" ? window : undefined)
  return Boolean(view?.matchMedia?.(compactScreen)?.matches)
}

/** Shorter recordings (under 0.3 s) hold no speech; the kernel would answer with nothing. */
const minimumStreamingPcmBytes = 16_000 * 2 * 0.3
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
      dictation_too_long: "tooLong",
      dictation_mic_muted: "micMuted",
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
  if (!navigator.requestKernel) return false
  return unmuteDefaultInput((id, req) => navigator.requestKernel!(id, req), kernelId)
}

export function createDictationCapture(params: {
  readonly options: StreamingDictationOptions
  readonly port?: DictationPort | undefined
  readonly handoff?: BargeInHandoff
  readonly onPartial: (text: string) => void
  readonly onLevel?: (level: number) => void
  readonly onWords: (words: string) => void
  readonly onError: (failure: DictationFailure | "unsupported") => void
  readonly onEnd: () => void
}): DictationCapture | null {
  const effectiveKernelId = params.options.kernelId ?? params.options.captureKernelId ?? null
  const port = params.port ?? createKernelDictationPort({
    recorder: params.options.recorder,
    dictation: params.options.navigator.dictation,
    kernelId: effectiveKernelId,
    ...(params.options.context ? { context: params.options.context } : {}),
  })
  if (params.options.recorder?.beginLive && effectiveKernelId) {
    return createStreamingDictationCapture({ ...params, options: { ...params.options, kernelId: effectiveKernelId }, port })
  }
  const prepared = port.createCapture({
    onWords: params.onWords,
    onError: params.onError,
    onEnd: params.onEnd,
  })
  return prepared.kind === "ready" ? prepared.capture : null
}

export function createStreamingDictationCapture(params: {
  readonly options: StreamingDictationOptions
  readonly port: DictationPort | undefined
  readonly handoff?: BargeInHandoff
  readonly onPartial: (text: string) => void
  readonly onLevel?: (level: number) => void
  readonly onWords: (words: string) => void
  readonly onError: (failure: DictationFailure | "unsupported") => void
  readonly onEnd: () => void
}): DictationCapture {
  const { options, handoff } = params
  const recorder = options.recorder
  const kernelId = options.kernelId
  // Only query/unmute Device.sound on the kernel that actually owns this browser's capture hardware.
  const captureKernelId = options.captureKernelId ?? null

  let live = true
  let stopRequested = false
  let sawDirectLevel = false
  let batchRecording: DictationRecording | null = null
  let liveRecording: LiveDictationRecording | null = null
  let streamSession: StreamingDictationSession | null = null
  let bargeInController: { feedPcm(pcm: Uint8Array): unknown; reset(): void } | null = null
  let totalPcmBytes = handoff?.initialPcm?.byteLength ?? 0
  const pendingPcm: Uint8Array[] = []
  if (handoff?.initialPcm && handoff.initialPcm.byteLength > 0) {
    pendingPcm.push(handoff.initialPcm)
  }

  const abortLiveRecording = () => {
    const current = liveRecording
    liveRecording = null
    current?.abort()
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

  const fail = (error: unknown) => {
    if (!live) return
    live = false
    streamSession?.abort()
    batchRecording?.abort()
    abortLiveRecording()
    params.onError(failureFrom(error))
  }

  const pushChunk = (pcm: Uint8Array) => {
    if (!live || pcm.byteLength === 0) return
    totalPcmBytes += pcm.byteLength
    emitPcmLevelFallback(pcm)
    bargeInController?.feedPcm(pcm)
    if (!streamSession) {
      pendingPcm.push(pcm)
      return
    }
    void streamSession.pushPcm(pcm).catch(fail)
  }

  if (handoff?.takeLiveRecording) {
    liveRecording = handoff.takeLiveRecording(pushChunk)
  }

  let ready: Promise<void> = Promise.resolve()

  return {
    start() {
      ready = (async () => {
        if (!kernelId) throw new DictationRecorderError("noKernel")
        if (!recorder?.beginLive) throw new DictationRecorderError("stopped")
        const micMutedCheck = captureKernelId && options.navigator.requestKernel
          ? readDefaultInputMuted((id, req) => options.navigator.requestKernel!(id, req), captureKernelId)
          : Promise.resolve(false)
        const startedAt = Date.now()
        const status = await options.navigator.dictation.status(kernelId)
        if (!live) return
        if (stopRequested) {
          if (Date.now() - startedAt >= stalledStatusStopMs) {
            throw new DictationServiceError("kernelUnreachable", "Dictation could not reach your machine.")
          }
          live = false; liveRecording?.abort(); params.onEnd(); return
        }
        if (!status.configured || (status.service === "local" && status.model.state !== "ready")) {
          throw new DictationServiceError("modelNeeded", "Set up dictation in Settings.")
        }
        if (status.keyState === "locked" && !options.context) throw new DictationRecorderError("roomNeeded")
        if (status.keyState === "missing") throw new DictationServiceError("noKey", "Add the API key in Settings → Dictation.")
        if (await micMutedCheck) throw new DictationRecorderError("micMuted")
        if (!live) return
        if (stopRequested) {
          if (Date.now() - startedAt >= stalledStatusStopMs) {
            throw new DictationServiceError("kernelUnreachable", "Dictation could not reach your machine.")
          }
          live = false; liveRecording?.abort(); params.onEnd(); return
        }
        // Cloud providers and compact phone viewports without a barge-in handoff use batch recorder capture
        // with progressive pre-upload so audio streams to the kernel while speaking (zero duplicate status RPC).
        const useBatch = (status.service !== "local" || isCompactPhoneViewport()) && !handoff
        const bridgeRef = !useBatch ? options.speakerBridgeRef : undefined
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
        streamSession = kernelStreaming.openSession(kernelId, {
          ...(options.context ? { context: options.context } : {}),
          enablePartials: true,
          minPartialDeltaBytes: status.service === "local" ? 16_000 : 32_000,
          onPartial: update => {
            if (!live) return
            const text = update.text.trim()
            if (text) params.onPartial(text)
          },
        })
        if (useBatch) {
          liveRecording?.abort()
          liveRecording = null
          const begun = await recorder.begin(pushChunk, handleLevel)
          if (!live || stopRequested) {
            begun.abort()
            streamSession?.abort()
            if (stopRequested && live) { live = false; params.onEnd() }
            return
          }
          batchRecording = begun
        } else if (!liveRecording) {
          const begun = await recorder.beginLive(pushChunk, handleLevel)
          if (!live || stopRequested) {
            begun.abort()
            streamSession?.abort()
            if (stopRequested && live) { live = false; params.onEnd() }
            return
          }
          liveRecording = begun
        }
        while (pendingPcm.length > 0 && live) {
          const queued = pendingPcm.shift()!
          if (queued.byteLength > 0) void streamSession.pushPcm(queued).catch(fail)
        }
      })().catch(fail)
    },
    stop() {
      stopRequested = true
      streamSession?.stopPartials()
      void (async () => {
        await ready
        if (!live) return
        streamSession?.stopPartials()
        if (batchRecording) {
          const tail = await batchRecording.stop()
          if (!live) return
          if (!streamSession || totalPcmBytes + tail.byteLength < minimumStreamingPcmBytes) {
            throw new DictationRecorderError("noSpeech")
          }
          if (tail.byteLength > 0) {
            totalPcmBytes += tail.byteLength
            await streamSession.pushPcm(tail)
          }
        } else {
          await liveRecording?.stop()
          if (!live) return
          if (!streamSession || totalPcmBytes < minimumStreamingPcmBytes) {
            throw new DictationRecorderError("noSpeech")
          }
        }
        if (!live) return
        const words = (await streamSession.finish()).trim()
        if (!live) return
        if (!words) {
          if (captureKernelId && options.navigator.requestKernel && await readDefaultInputMuted((id, req) => options.navigator.requestKernel!(id, req), captureKernelId)) {
            throw new DictationRecorderError("micMuted")
          }
          throw new DictationRecorderError("noSpeech")
        }
        live = false
        params.onWords(words)
        params.onEnd()
      })().catch(fail)
    },
    abort() {
      live = false
      streamSession?.abort()
      batchRecording?.abort()
      abortLiveRecording()
    },
  }
}
