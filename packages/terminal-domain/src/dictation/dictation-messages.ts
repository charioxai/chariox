// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { DictationNotice } from "../platform/dictation.js"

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
