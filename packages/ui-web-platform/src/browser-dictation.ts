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
  readonly enumerateDevices?: () => Promise<readonly { readonly kind: string; readonly deviceId: string; readonly groupId?: string; readonly label?: string }[]>
  readonly MediaRecorder?: { new (stream: MediaStream, options?: { mimeType?: string }): BrowserDictationRecorder; isTypeSupported?(type: string): boolean }
  readonly AudioContext?: new () => AudioContext
  readonly OfflineAudioContext?: new (channels: number, length: number, sampleRate: number) => OfflineAudioContext
  readonly permissionsQuery?: (descriptor: PermissionDescriptor) => Promise<{ readonly state: PermissionState }>
  readonly startTimeoutMs?: number
  readonly pieceStallTimeoutMs?: number
}

function currentEnvironment(): BrowserDictationEnvironment {
  const view = globalThis as unknown as { navigator?: Navigator; MediaRecorder?: BrowserDictationEnvironment["MediaRecorder"]; AudioContext?: BrowserDictationEnvironment["AudioContext"]; webkitAudioContext?: BrowserDictationEnvironment["AudioContext"]; OfflineAudioContext?: BrowserDictationEnvironment["OfflineAudioContext"]; webkitOfflineAudioContext?: BrowserDictationEnvironment["OfflineAudioContext"] }
  const media = view.navigator?.mediaDevices
  const permissions = view.navigator?.permissions
  return {
    getUserMedia: media?.getUserMedia ? constraints => media.getUserMedia(constraints) : undefined,
    enumerateDevices: media?.enumerateDevices ? () => media.enumerateDevices() : undefined,
    MediaRecorder: view.MediaRecorder,
    AudioContext: view.AudioContext ?? view.webkitAudioContext,
    OfflineAudioContext: view.OfflineAudioContext ?? view.webkitOfflineAudioContext,
    permissionsQuery: permissions?.query ? descriptor => permissions.query(descriptor) : undefined,
  }
}

/** The recorder for this browser, or undefined where it cannot record and decode audio. */
export function browserDictationRecorder(env: BrowserDictationEnvironment = currentEnvironment()): DictationRecorder | undefined {
  const { getUserMedia, enumerateDevices, MediaRecorder, AudioContext, OfflineAudioContext, permissionsQuery, startTimeoutMs, pieceStallTimeoutMs } = env
  if (!getUserMedia || !MediaRecorder || !AudioContext || !OfflineAudioContext) return undefined
  const ready = {
    getUserMedia,
    ...(enumerateDevices ? { enumerateDevices } : {}),
    MediaRecorder,
    AudioContext,
    OfflineAudioContext,
    ...(permissionsQuery ? { permissionsQuery } : {}),
    ...(startTimeoutMs !== undefined ? { startTimeoutMs } : {}),
    ...(pieceStallTimeoutMs !== undefined ? { pieceStallTimeoutMs } : {}),
  }
  const load = () => import("./browser-streaming-dictation.js")
  return {
    begin: (onPcm, onLevel, events) => load().then(m => m.beginBrowserBatchDictation(ready, onPcm, onLevel, events)),
    beginLive: (onPcm, onLevel, events) => load().then(m => m.beginBrowserLiveDictation(onPcm, ready, onLevel, events)),
  }
}
