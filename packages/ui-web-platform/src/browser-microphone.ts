// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Shared browser microphone opener (L5): resolves a concrete non-"default" audioinput deviceId
// before calling getUserMedia so Chromium on Linux/PulseAudio never hits the AUDIO_FAKE
// (FakeAudioInputStream 500 ms beep) fallback when the default source is a monitor or latched stale.
import { DictationRecorderError, type DictationFailure } from "@chariox/terminal-domain"

const defaultStartTimeoutMs = 1_500
const defaultLabelPrefix = "Default - "

export interface RealMicrophoneDevice {
  readonly kind: string
  readonly deviceId: string
  readonly groupId?: string
  readonly label?: string
}

export interface RealMicrophoneEvents {
  readonly onPermissionPrompt?: (waiting: boolean) => void
}

export interface RealMicrophoneEnvironment {
  readonly getUserMedia?: (constraints: MediaStreamConstraints) => Promise<MediaStream>
  readonly enumerateDevices?: () => Promise<readonly RealMicrophoneDevice[]>
  readonly permissionsQuery?: (descriptor: PermissionDescriptor) => Promise<{ readonly state: PermissionState }>
  readonly startTimeoutMs?: number
}

export type ConcreteMicrophoneSelection =
  | { readonly kind: "concrete"; readonly deviceId: string }
  | { readonly kind: "needsPermission" }
  | { readonly kind: "none" }

export function defaultMicrophoneEnvironment(): RealMicrophoneEnvironment {
  const view = globalThis as unknown as { navigator?: Navigator }
  const media = view.navigator?.mediaDevices
  const permissions = view.navigator?.permissions
  return {
    getUserMedia: media?.getUserMedia ? constraints => media.getUserMedia(constraints) : undefined,
    enumerateDevices: media?.enumerateDevices ? () => media.enumerateDevices() : undefined,
    permissionsQuery: permissions?.query ? descriptor => permissions.query(descriptor) : undefined,
  }
}

export function captureMicrophoneFailure(error: unknown): DictationFailure {
  if (error instanceof DictationRecorderError) return error.failure
  switch ((error as { name?: string } | null)?.name) {
    case "NotAllowedError": case "SecurityError": return "denied"
    case "NotFoundError": case "NotReadableError": case "OverconstrainedError": case "AbortError": return "microphoneUnavailable"
    default: return "stopped"
  }
}

function isVirtualDefaultId(deviceId: string): boolean {
  return deviceId === "" || deviceId === "default" || deviceId === "communications"
}

/**
 * Picks a concrete non-"default" audioinput deviceId while preserving the person's chosen
 * default microphone when multiple microphones are present.
 * Returns `"needsPermission"` when the browser redacts deviceIds prior to permission grant,
 * and `"none"` when zero concrete microphones exist.
 */
export function selectConcreteMicrophone(
  devices: readonly RealMicrophoneDevice[],
  preferredDeviceId?: string,
): ConcreteMicrophoneSelection {
  const audioInputs = devices.filter(device => device.kind === "audioinput")
  if (audioInputs.length === 0) return { kind: "none" }

  const concrete = audioInputs.filter(device => !isVirtualDefaultId(device.deviceId))
  if (concrete.length === 0) {
    // Before microphone permission is granted, browsers expose a single placeholder entry with empty deviceId.
    if (audioInputs.every(device => device.deviceId === "")) {
      return { kind: "needsPermission" }
    }
    return { kind: "none" }
  }

  if (preferredDeviceId && !isVirtualDefaultId(preferredDeviceId)) {
    const exact = concrete.find(device => device.deviceId === preferredDeviceId)
    if (exact) return { kind: "concrete", deviceId: exact.deviceId }
  }

  const defaultEntry = audioInputs.find(device => device.deviceId === "default")
  if (defaultEntry) {
    const defaultLabel = defaultEntry.label ?? ""
    const defaultName = defaultLabel.startsWith(defaultLabelPrefix)
      ? defaultLabel.slice(defaultLabelPrefix.length)
      : ""
    const defaultGroup = defaultEntry.groupId ?? ""

    if (defaultName && defaultGroup) {
      const both = concrete.find(device => device.label === defaultName && device.groupId === defaultGroup)
      if (both) return { kind: "concrete", deviceId: both.deviceId }
    }
    if (defaultName) {
      const byLabel = concrete.find(device => device.label === defaultName)
      if (byLabel) return { kind: "concrete", deviceId: byLabel.deviceId }
    }
    if (defaultGroup) {
      const byGroup = concrete.find(device => device.groupId === defaultGroup)
      if (byGroup) return { kind: "concrete", deviceId: byGroup.deviceId }
    }
  }

  return { kind: "concrete", deviceId: concrete[0]!.deviceId }
}

async function isMicrophonePermissionPrompt(
  permissionsQuery?: (descriptor: PermissionDescriptor) => Promise<{ readonly state: PermissionState }>,
): Promise<boolean> {
  if (!permissionsQuery) return false
  try {
    const status = await permissionsQuery({ name: "microphone" as PermissionName })
    return status?.state === "prompt"
  } catch {
    return false
  }
}

async function requestStreamWithGuard(
  getUserMedia: (constraints: MediaStreamConstraints) => Promise<MediaStream>,
  constraints: MediaStreamConstraints,
  env: RealMicrophoneEnvironment,
  events?: RealMicrophoneEvents,
  expectPrompt = false,
): Promise<MediaStream> {
  const prompting = expectPrompt || await isMicrophonePermissionPrompt(env.permissionsQuery)
  if (prompting) {
    // Never time out while the browser's own microphone permission prompt is open (row 2441).
    events?.onPermissionPrompt?.(true)
    try {
      return await getUserMedia(constraints)
    } finally {
      events?.onPermissionPrompt?.(false)
    }
  }
  const timeoutMs = env.startTimeoutMs ?? defaultStartTimeoutMs
  let abandoned = false
  let timer: ReturnType<typeof setTimeout> | null = null
  const pending = getUserMedia(constraints).then(
    stream => {
      if (abandoned) {
        stream.getTracks().forEach(track => track.stop())
      }
      return stream
    },
    error => {
      if (abandoned) return null as unknown as MediaStream
      throw error
    },
  )
  try {
    return await new Promise<MediaStream>((resolve, reject) => {
      timer = setTimeout(() => {
        timer = null
        abandoned = true
        reject(new DictationRecorderError("noAudio"))
      }, timeoutMs)
      pending.then(
        stream => {
          if (timer !== null) {
            clearTimeout(timer)
            timer = null
          }
          if (!abandoned) resolve(stream)
        },
        error => {
          if (timer !== null) {
            clearTimeout(timer)
            timer = null
          }
          if (!abandoned) reject(error)
        },
      )
    })
  } finally {
    if (timer !== null) clearTimeout(timer)
  }
}

function rejectIfFakeTrack(stream: MediaStream): MediaStream {
  const track = typeof stream.getAudioTracks === "function" ? stream.getAudioTracks()[0] : undefined
  if (track?.label && /\bfake\b/i.test(track.label)) {
    stream.getTracks().forEach(t => t.stop())
    throw new DictationRecorderError("microphoneUnavailable")
  }
  return stream
}

function isMissingDeviceError(error: unknown): boolean {
  const name = (error as { name?: string } | null)?.name
  return name === "OverconstrainedError" || name === "NotFoundError"
}

/**
 * Shared microphone acquisition for every page capture path (dictation, prompt barge-in,
 * incoming-call guidance, voice conversations, and remote browser calls).
 *
 * Always enumerates audio inputs freshly (so unplug/replug with a new deviceId works cleanly),
 * passes a concrete non-"default" deviceId to bypass Chromium's PulseAudio `default_source_is_monitor_`
 * AUDIO_FAKE fallback, preserves the user's chosen default mic, and throws `microphoneUnavailable`
 * immediately when no real microphone exists.
 */
export async function openRealMicrophoneStream(
  audioConstraints: MediaTrackConstraints,
  env: RealMicrophoneEnvironment = defaultMicrophoneEnvironment(),
  events?: RealMicrophoneEvents,
): Promise<MediaStream> {
  if (!env.getUserMedia) {
    throw new DictationRecorderError("microphoneUnavailable")
  }
  const preferredDeviceId = typeof audioConstraints.deviceId === "string"
    ? audioConstraints.deviceId
    : undefined

  const openDirect = async (constraints: MediaTrackConstraints, expectPrompt = false): Promise<MediaStream> => {
    try {
      const stream = await requestStreamWithGuard(env.getUserMedia!, { audio: constraints }, env, events, expectPrompt)
      return rejectIfFakeTrack(stream)
    } catch (error) {
      if (error instanceof DictationRecorderError) throw error
      throw new DictationRecorderError(captureMicrophoneFailure(error))
    }
  }

  if (!env.enumerateDevices) {
    return await openDirect(audioConstraints)
  }

  let devices: readonly RealMicrophoneDevice[]
  try {
    devices = await env.enumerateDevices()
  } catch {
    return await openDirect(audioConstraints)
  }

  const selection = selectConcreteMicrophone(devices, preferredDeviceId)
  if (selection.kind === "none") {
    throw new DictationRecorderError("microphoneUnavailable")
  }

  if (selection.kind === "concrete") {
    try {
      const stream = await requestStreamWithGuard(
        env.getUserMedia,
        { audio: { ...audioConstraints, deviceId: { exact: selection.deviceId } } },
        env,
        events,
      )
      return rejectIfFakeTrack(stream)
    } catch (error) {
      // If the mic was unplugged/replugged between enumerateDevices and getUserMedia, re-enumerate once.
      if (isMissingDeviceError(error)) {
        let freshDevices: readonly RealMicrophoneDevice[]
        try {
          freshDevices = await env.enumerateDevices()
        } catch {
          throw new DictationRecorderError("microphoneUnavailable")
        }
        const retrySelection = selectConcreteMicrophone(freshDevices, preferredDeviceId)
        if (retrySelection.kind !== "concrete") {
          throw new DictationRecorderError("microphoneUnavailable")
        }
        return await openDirect({ ...audioConstraints, deviceId: { exact: retrySelection.deviceId } })
      }
      if (error instanceof DictationRecorderError) throw error
      throw new DictationRecorderError(captureMicrophoneFailure(error))
    }
  }

  // Permission not yet granted: ask once (without timing out the browser's permission prompt even when permissions.query is unavailable), then re-enumerate to ensure we hold a concrete real mic.
  const initial = await openDirect(audioConstraints, true)
  let postDevices: readonly RealMicrophoneDevice[]
  try {
    postDevices = await env.enumerateDevices()
  } catch {
    return initial
  }
  const postSelection = selectConcreteMicrophone(postDevices, preferredDeviceId)
  if (postSelection.kind === "none") {
    initial.getTracks().forEach(track => track.stop())
    throw new DictationRecorderError("microphoneUnavailable")
  }
  if (postSelection.kind === "concrete") {
    const track = typeof initial.getAudioTracks === "function" ? initial.getAudioTracks()[0] : undefined
    const activeId = typeof track?.getSettings === "function" ? track.getSettings().deviceId : undefined
    if (activeId && !isVirtualDefaultId(activeId)) {
      return initial
    }
    initial.getTracks().forEach(t => t.stop())
    return await openDirect({ ...audioConstraints, deviceId: { exact: postSelection.deviceId } })
  }
  return initial
}
