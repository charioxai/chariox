// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Kernel dictation behind the Prompt bar's dictation port: record, ask the kernel to transcribe, hand the words back.
import { deviceLockRefusal } from "../device/kernel-lock.js"
import type { KernelId } from "../platform/kernel-link.js"
import {
  DICTATION_MAX_AUDIO_BYTES,
  DICTATION_MAX_DURATION_SECONDS,
  DictationRecorderError,
  type DictationCapture,
  type DictationFailure,
  type DictationPort,
  type DictationRecorder,
  type DictationRecording,
} from "../platform/dictation.js"
import { DictationServiceError, dictationRequiresApiKey, type KernelDictation } from "./kernel-dictation.js"

/** Shorter recordings (under 0.3 s) hold no speech; the kernel would answer with nothing. */
const minimumPcmBytes = 16_000 * 2 * 0.3

export function createKernelDictationPort(options: {
  readonly recorder: DictationRecorder | undefined
  readonly dictation: Pick<KernelDictation, "status" | "transcribe">
  /** The kernel the Prompt targets; null where it targets none. */
  readonly kernelId: KernelId | null
  readonly context?: { readonly sessionId: string; readonly agentId: string }
  readonly maxDurationMs?: number
  readonly maxAudioBytes?: number
}): DictationPort {
  const maxDurationMs = Math.max(1, options.maxDurationMs ?? DICTATION_MAX_DURATION_SECONDS * 1_000)
  const maxAudioBytes = Math.max(2, (options.maxAudioBytes ?? DICTATION_MAX_AUDIO_BYTES) & ~1)
  return {
    createCapture(callbacks) {
      const { recorder, dictation, kernelId } = options
      if (!recorder) return { kind: "unsupported" }
      let recording: DictationRecording | null = null
      let live = true
      let stopRequested = false
      let reachedLimit = false
      let limitTimer: ReturnType<typeof setTimeout> | null = null
      const clearLimitTimer = () => {
        if (limitTimer !== null) {
          clearTimeout(limitTimer)
          limitTimer = null
        }
      }
      const abortRecording = () => {
        clearLimitTimer()
        const current = recording
        recording = null
        current?.abort()
      }
      const fail = (error: unknown) => {
        if (!live) return
        live = false
        clearLimitTimer()
        if (deviceLockRefusal(error).code === "device_locked") {
          abortRecording()
          callbacks.onError("aborted")
          return
        }
        const failure: DictationFailure = error instanceof DictationRecorderError || error instanceof DictationServiceError ? error.failure : "stopped"
        callbacks.onError(failure)
      }
      const capture: DictationCapture = {
        start() {
          void (async () => {
            if (!kernelId) throw new DictationRecorderError("noKernel")
            // Ask about the model before the microphone, so the person is not prompted for a recording that cannot be transcribed.
            const status = await dictation.status(kernelId)
            if (!live) return
            if (!status.configured || (status.service === "local" && status.model.state !== "ready")) throw new DictationServiceError("modelNeeded", "Set up dictation in Settings.")
            if (status.keyState === "locked" && !options.context) throw new DictationRecorderError("roomNeeded")
            if (dictationRequiresApiKey(status)) throw new DictationServiceError("noKey", "Add the API key in Settings → Dictation.")
            // Remote transcription opens the kernel-owned Vault interaction if unlocking is needed.
            const begun = await recorder.begin()
            if (!live) { begun.abort(); return }
            recording = begun
            if (!stopRequested) {
              limitTimer = setTimeout(() => {
                limitTimer = null
                if (!live || stopRequested) return
                reachedLimit = true
                callbacks.onStopping?.()
                capture.stop()
              }, maxDurationMs)
            }
          })().catch(fail)
        },
        stop() {
          if (!live || stopRequested) return
          stopRequested = true
          clearLimitTimer()
          void (async () => {
            if (!kernelId) throw new DictationRecorderError("noKernel")
            let pcm = await (recording?.stop() ?? Promise.reject(new DictationRecorderError("stopped")))
            if (!live) return
            if (pcm.byteLength > maxAudioBytes) {
              reachedLimit = true
              pcm = pcm.subarray(0, maxAudioBytes)
            }
            if (pcm.length < minimumPcmBytes) {
              if (reachedLimit) {
                live = false
                callbacks.onNotice?.("limitReachedNoSpeech")
                callbacks.onEnd()
                return
              }
              throw new DictationRecorderError("noSpeech")
            }
            const words = (await dictation.transcribe(kernelId, pcm, options.context)).trim()
            if (!live) return
            if (!words) {
              if (reachedLimit) {
                live = false
                callbacks.onNotice?.("limitReachedNoSpeech")
                callbacks.onEnd()
                return
              }
              throw new DictationRecorderError("noSpeech")
            }
            live = false
            callbacks.onWords(words)
            if (reachedLimit) callbacks.onNotice?.("limitReached")
            callbacks.onEnd()
          })().catch(fail)
        },
        abort() {
          live = false
          abortRecording()
        },
      }
      return { kind: "ready", capture }
    },
  }
}
