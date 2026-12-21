// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The browser's microphone (L5): MediaRecorder captures, Web Audio decodes and resamples to the
// 16 kHz mono PCM the kernel transcribes. Both batch and live capture load lazily on first use.
import type { DictationRecorder } from "@chariox/terminal-domain"

export interface BrowserDictationRecorder {
  readonly state: "inactive" | "recording" | "paused"
  start(timesliceMs: number): void
  stop(): void
  ondataavailable: ((event: { readonly data: Blob }) => void) | null
  onstop: (() => void) | null
  onerror: (() => void) | null
}
export interface BrowserDictationEnvironment {
  readonly getUserMedia?: (constraints: MediaStreamConstraints) => Promise<MediaStream>
  readonly MediaRecorder?: { new (stream: MediaStream, options?: { mimeType?: string }): BrowserDictationRecorder; isTypeSupported?(type: string): boolean }
  readonly AudioContext?: new () => AudioContext
  readonly OfflineAudioContext?: new (channels: number, length: number, sampleRate: number) => OfflineAudioContext
}

function currentEnvironment(): BrowserDictationEnvironment {
  const view = globalThis as unknown as { navigator?: Navigator; MediaRecorder?: BrowserDictationEnvironment["MediaRecorder"]; AudioContext?: BrowserDictationEnvironment["AudioContext"]; webkitAudioContext?: BrowserDictationEnvironment["AudioContext"]; OfflineAudioContext?: BrowserDictationEnvironment["OfflineAudioContext"]; webkitOfflineAudioContext?: BrowserDictationEnvironment["OfflineAudioContext"] }
  const media = view.navigator?.mediaDevices
  return {
    getUserMedia: media?.getUserMedia ? constraints => media.getUserMedia(constraints) : undefined,
    MediaRecorder: view.MediaRecorder,
    AudioContext: view.AudioContext ?? view.webkitAudioContext,
    OfflineAudioContext: view.OfflineAudioContext ?? view.webkitOfflineAudioContext,
  }
}

/** The recorder for this browser, or undefined where it cannot record and decode audio. */
export function browserDictationRecorder(env: BrowserDictationEnvironment = currentEnvironment()): DictationRecorder | undefined {
  const { getUserMedia, MediaRecorder, AudioContext, OfflineAudioContext } = env
  if (!getUserMedia || !MediaRecorder || !AudioContext || !OfflineAudioContext) return undefined
  const ready = { getUserMedia, MediaRecorder, AudioContext, OfflineAudioContext }
  const load = () => import("./browser-streaming-dictation.js")
  return {
    begin: (onPcm, onLevel) => load().then(m => m.beginBrowserBatchDictation(ready, onPcm, onLevel)),
    beginLive: (onPcm, onLevel) => load().then(m => m.beginBrowserLiveDictation(onPcm, ready, onLevel)),
  }
}
