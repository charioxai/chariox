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

const messages: Record<DictationNotice, string> = {
  roomNeeded: "Open a Room on this machine to unlock its Vault, then try dictation again.",
  vaultLocked: "Unlock your machine’s Vault, then try dictation again.",
  serviceChanged: "The dictation service changed while this recording was waiting. Try the microphone again.",
  noKey: "Add your speech service API key in Settings → Dictation, then try again.",
  badKey: "The speech service rejected the API key. Replace it in Settings → Dictation, then try again.",
  quota: "The speech service quota or rate limit was reached. Check your account’s limits, then try again.",
  network: "Your machine could not reach the speech service. Check its network connection and try again.",
  denied: "The microphone is blocked. Allow the microphone for this site in your browser or system settings, then try again.",
  microphoneUnavailable: "No microphone found. Connect one and try again.",
  micMuted: "Microphone is muted",
  mobileData: "Not on Wi-Fi",
  noKernel: "Dictation runs on your machine. Select a Room, or choose a machine in the Prompt bar, then try again.",
  kernelUnreachable: "Dictation could not reach your machine. Check that it is online and try again.",
  kernelOutdated: "This machine is too old for dictation. Update it, then try again.",
  busy: "Too many recordings are in progress. Try again in a moment.",
  noAudio: "No audio reached the microphone. Try again.",
  noSpeech: "No speech was heard. Try the microphone again and speak clearly.",
  transcriptionFailed: "Your machine could not transcribe that recording. Try the microphone again.",
  tooLong: "That recording reached the two-minute limit. Dictate in shorter parts.",
  limitReached: "Stopped at the two-minute limit and transcribed what you said.",
  limitReachedNoSpeech: "Stopped at the two-minute limit. No speech was heard.",
  stopped: "Dictation stopped. Try the microphone again.",
  unsupported: "This browser cannot record audio for dictation. Update it, or use your system's dictation in the Prompt field.",
  startFailed: "Dictation could not start. Check your microphone and browser settings, then try again.",
  stopFailed: "Dictation could not stop normally. Try the microphone again.",
}

export const dictationMessage = (notice: DictationNotice): string => messages[notice]
