// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/** Maximum single dictation recording length accepted by the kernel (120 s at 16 kHz mono s16le). */
export const DICTATION_MAX_DURATION_SECONDS = 120
export const DICTATION_MAX_AUDIO_BYTES = DICTATION_MAX_DURATION_SECONDS * 16_000 * 2

export type DictationFailure =
  | "denied" | "microphoneUnavailable" | "micMuted" | "mobileData" | "noKernel" | "kernelUnreachable" | "kernelOutdated" | "modelNeeded"
  | "noKey" | "roomNeeded" | "vaultLocked" | "badKey" | "quota" | "network" | "serviceChanged"
  | "busy" | "noAudio" | "noSpeech" | "tooLong" | "transcriptionFailed" | "aborted" | "stopped"

export type DictationNotice =
  | Exclude<DictationFailure, "aborted" | "modelNeeded">
  | "unsupported" | "startFailed" | "stopFailed" | "limitReached" | "limitReachedNoSpeech"

export interface DictationCapture {
  start(): void
  stop(): void
  abort(): void
}

export interface DictationPort {
  createCapture(callbacks: {
    readonly onWords: (words: string) => void
    readonly onError: (error: DictationFailure) => void
    readonly onEnd: () => void
    readonly onStopping?: () => void
    readonly onNotice?: (notice: DictationNotice) => void
  }): { readonly kind: "unsupported" } | { readonly kind: "ready"; readonly capture: DictationCapture }
}

/** One microphone recording. `stop` resolves with 16 kHz mono signed 16-bit little-endian PCM, the kernel's input. */
export interface DictationRecording {
  stop(): Promise<Uint8Array>
  abort(): void
}

/** One live 16 kHz mono signed 16-bit little-endian PCM stream for incremental partials and conversation barge-in. */
export interface LiveDictationRecording {
  stop(): Promise<void>
  abort(): void
}

/** Live audio delivery and stream health signals emitted by the platform microphone recorder. */
export interface DictationRecorderEvents {
  /** Fired whenever the microphone delivers a non-empty audio piece (including room silence). */
  readonly onAudioPiece?: () => void
  /** Fired when the underlying microphone track or recorder ends unexpectedly. */
  readonly onStreamEnded?: () => void
  /** Fired with true while the browser is showing its microphone permission prompt, and false once answered. */
  readonly onPermissionPrompt?: (waiting: boolean) => void
}

/** The platform's microphone (L5). `begin` rejects with a `DictationRecorderError` when the recording cannot start. */
export interface DictationRecorder {
  /** Optional `onPcm` receives verified pre-stop 16 kHz mono s16le PCM prefixes while speaking; optional `onLevel` receives normalized 0..1 live microphone levels. */
  begin(onPcm?: (pcm: Uint8Array) => void, onLevel?: (level: number) => void, events?: DictationRecorderEvents): Promise<DictationRecording>
  /** Optional live 16 kHz mono s16le PCM capture for streaming partials and barge-in. */
  beginLive?(onPcm: (pcm: Uint8Array) => void, onLevel?: (level: number) => void, events?: DictationRecorderEvents): Promise<LiveDictationRecording>
}

export class DictationRecorderError extends Error {
  constructor(readonly failure: DictationFailure) {
    super(failure)
    this.name = "DictationRecorderError"
  }
}
