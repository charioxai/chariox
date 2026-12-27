// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Shared browser microphone opener (L5): verifies a real audioinput exists before calling
// getUserMedia so Chromium on Linux/PulseAudio never hits AUDIO_FAKE when no real mic is present,
// honors an explicit settings deviceId first, otherwise opens the system default microphone so
// Linux/PulseAudio/PipeWire respects the person's chosen mic and follows default switches.
import { DictationRecorderError, type DictationFailure, type DictationRecorderEvents } from "@chariox/terminal-domain"

const defaultStartTimeoutMs = 1_500
const defaultLabelPrefix = "Default - "

export interface RealMicrophoneDevice {
  readonly kind: string
  readonly deviceId: string
  readonly groupId?: string
  readonly label?: string
}

export interface RealMicrophoneEnvironment {
  readonly getUserMedia?: (constraints: MediaStreamConstraints) => Promise<MediaStream>
  readonly enumerateDevices?: () => Promise<readonly RealMicrophoneDevice[]>
  readonly permissionsQuery?: (descriptor: PermissionDescriptor) => Promise<{ readonly state: PermissionState }>
  readonly startTimeoutMs?: number
}

export type ConcreteMicrophoneSelection =
  | { readonly kind: "concrete"; readonly deviceId: string }
  | { readonly kind: "default"; readonly fallbackDeviceId: string }
  | { readonly kind: "needsPermission" }
  | { readonly kind: "none" }

export type ChromeFakeBeepVerdict = "pending" | "real" | "fakeBeep"

export interface ChromeFakeBeepDetector {
  readonly state: ChromeFakeBeepVerdict
  push(samples: Float32Array): ChromeFakeBeepVerdict
  /** Finalizes an undecided stream on Stop: returns `"fakeBeep"` when only an unrefuted
   *  synthetic pure-tone beep was observed, and `"real"` for speech or non-beep silence. */
  finish(): "real" | "fakeBeep"
}

export interface RealMicrophoneSession {
  readonly stream: MediaStream
  /** Present only when an opaque Linux `"default"` track was opened and a concrete microphone exists as fallback. */
  readonly fallbackToConcrete?: () => Promise<MediaStream>
}

/**
 * Classifies whether an opaque Linux `"Default"` stream is Chromium's built-in `AUDIO_FAKE`
 * fallback (`FakeAudioInputStream`: exact digital silence interrupted every ~500 ms by a short
 * ~325 Hz tone burst when PulseAudio/PipeWire's default source is a loudspeaker monitor).
 *
 * Exits to `"real"` quickly on continuous audio, room noise, out-of-band frequencies, or quiet
 * silence past the first-beep window so real microphones never trigger a false fallback.
 */
export function createChromeFakeBeepDetector(sampleRate: number): ChromeFakeBeepDetector {
  let state: ChromeFakeBeepVerdict = Number.isFinite(sampleRate) && sampleRate > 0 ? "pending" : "real"
  const windowMs = 10
  const windowSamples = Math.max(1, Math.round((sampleRate * windowMs) / 1000))
  const windowBuf = new Float32Array(windowSamples)
  let windowFill = 0

  let totalSamples = 0
  let elapsedMs = 0
  let nonSilentRunMs = 0
  let interBurstSilenceMs = 0
  let silentWindowsCount = 0
  let hasNonZeroOutsideBurst = false
  let firstBurst: { readonly startMs: number; readonly freqHz: number; readonly certainFakeBeep: boolean } | null = null

  let inBurst = false
  let burstPeakRms = 0
  let burstStartSampleOffset = -1
  let burstFirstActiveSample = -1
  let burstLastActiveSample = -1
  let burstPosCrossings = 0
  let burstPrevSample = 0
  let burstHasPrev = false
  let burstLastCrossingSample = -1
  let burstIntervalCount = 0
  let burstIntervalSum = 0
  let burstIntervalSumSq = 0
  let burstSamples: number[] = []

  const silenceRmsMax = 0.0025
  const activeRmsMin = 0.015
  const activeSampleMin = 0.01
  const beepPeakRmsMin = 0.03
  const exactZeroMaxAbs = 1e-5
  const maxTwoBurstCv = 0.2
  const maxSingleBeepCv = 0.03
  const minSingleBeepPurity = 0.88
  const minSingleBeepFlatness = 0.8
  const minSingleBeepCrest = 1.32
  const maxSingleBeepCrest = 1.52
  const minSingleBeepFreqHz = 280
  const maxSingleBeepFreqHz = 440
  const maxSingleBeepDurationMs = 130
  const maxNonSilentRunMs = 240
  const maxBurstStoredSamples = Math.max(1, Math.ceil((sampleRate * (maxNonSilentRunMs + windowMs * 2)) / 1000))
  const firstBurstDeadlineMs = 850

  const resetBurst = () => {
    inBurst = false
    burstPeakRms = 0
    burstStartSampleOffset = -1
    burstFirstActiveSample = -1
    burstLastActiveSample = -1
    burstPosCrossings = 0
    burstPrevSample = 0
    burstHasPrev = false
    burstLastCrossingSample = -1
    burstIntervalCount = 0
    burstIntervalSum = 0
    burstIntervalSumSq = 0
    burstSamples = []
  }

  const zeroCrossingCv = (): number => {
    if (burstIntervalCount < 3) return Number.POSITIVE_INFINITY
    const mean = burstIntervalSum / burstIntervalCount
    if (mean <= 0) return Number.POSITIVE_INFINITY
    const variance = Math.max(0, burstIntervalSumSq / burstIntervalCount - mean * mean)
    return Math.sqrt(variance) / mean
  }

  const isPureToneIntervals = (maxCv: number): boolean => (
    burstIntervalCount < 3 ? true : zeroCrossingCv() <= maxCv
  )

  /** Checks whether the current active burst is certainly a synthetic pure-tone AUDIO_FAKE beep:
   *  steady frequency (tight ZC CV), high single-tone spectral purity, and flat rectangular loudness. */
  const isCertainSyntheticBeepBurst = (activeDurationMs: number, peak: number, freqHz: number): boolean => {
    if (
      activeDurationMs < 10
      || activeDurationMs > maxSingleBeepDurationMs
      || peak < beepPeakRmsMin
      || freqHz < 200
      || freqHz > 550
      || burstIntervalCount < 3
      || zeroCrossingCv() > maxSingleBeepCv
      || burstStartSampleOffset < 0
      || burstFirstActiveSample < burstStartSampleOffset
      || burstLastActiveSample <= burstFirstActiveSample
    ) {
      return false
    }
    const startIdx = burstFirstActiveSample - burstStartSampleOffset
    const endIdx = Math.min(burstSamples.length - 1, burstLastActiveSample - burstStartSampleOffset)
    const n = endIdx - startIdx + 1
    if (n < 32) return false

    const meanInterval = burstIntervalSum / burstIntervalCount
    if (meanInterval <= 0) return false
    const preciseFreqHz = sampleRate / meanInterval
    if (preciseFreqHz < minSingleBeepFreqHz || preciseFreqHz > maxSingleBeepFreqHz) return false

    let energy = 0
    let peakAbs = 0
    let cosSum = 0
    let sinSum = 0
    const omega = (2 * Math.PI * preciseFreqHz) / sampleRate
    for (let i = 0; i < n; i++) {
      const x = burstSamples[startIdx + i]!
      energy += x * x
      const abs = Math.abs(x)
      if (abs > peakAbs) peakAbs = abs
      const angle = omega * i
      cosSum += x * Math.cos(angle)
      sinSum += x * Math.sin(angle)
    }
    if (energy <= 0) return false
    const totalRms = Math.sqrt(energy / n)
    const crest = totalRms > 0 ? peakAbs / totalRms : Number.POSITIVE_INFINITY
    if (crest < minSingleBeepCrest || crest > maxSingleBeepCrest) return false

    const toneEnergy = (2 * (cosSum * cosSum + sinSum * sinSum)) / n
    const purity = toneEnergy / energy
    if (purity < minSingleBeepPurity) return false

    // Flat loudness across the burst (4 equal quarters must all carry steady amplitude).
    const qLen = Math.floor(n / 4)
    if (qLen < 8) return false
    let minQRms = Number.POSITIVE_INFINITY
    let maxQRms = 0
    for (let q = 0; q < 4; q++) {
      let qSumSq = 0
      const qStart = startIdx + q * qLen
      for (let i = 0; i < qLen; i++) {
        const x = burstSamples[qStart + i]!
        qSumSq += x * x
      }
      const qRms = Math.sqrt(qSumSq / qLen)
      if (qRms < minQRms) minQRms = qRms
      if (qRms > maxQRms) maxQRms = qRms
    }
    return maxQRms > 0 && minQRms / maxQRms >= minSingleBeepFlatness
  }

  const analyzeWindow = () => {
    if (state !== "pending") return
    let sumSq = 0
    for (let i = 0; i < windowSamples; i++) {
      const sample = windowBuf[i]!
      sumSq += sample * sample
    }
    const rms = Math.sqrt(sumSq / windowSamples)
    const windowBaseSample = totalSamples
    totalSamples += windowSamples
    elapsedMs += windowMs

    if (rms >= silenceRmsMax) {
      nonSilentRunMs += windowMs
      if (nonSilentRunMs > maxNonSilentRunMs) {
        state = "real"
        return
      }
      if (rms >= activeRmsMin) {
        if (!inBurst) {
          resetBurst()
          inBurst = true
          burstStartSampleOffset = windowBaseSample
        }
        if (rms > burstPeakRms) burstPeakRms = rms
      } else if (!inBurst) {
        // Non-zero sub-burst sound (soft room floor or gradual speech onset) rules out exact digital silence.
        hasNonZeroOutsideBurst = true
      }
      if (inBurst) {
        // Measure frequency strictly over the burst's active sample span so short ~20 ms beeps
        // straddling window boundaries never get diluted by leading/trailing silence.
        for (let i = 0; i < windowSamples; i++) {
          const sample = windowBuf[i]!
          if (burstSamples.length < maxBurstStoredSamples) {
            burstSamples.push(sample)
          }
          const abs = Math.abs(sample)
          const idx = windowBaseSample + i
          if (abs >= activeSampleMin) {
            if (burstFirstActiveSample < 0) burstFirstActiveSample = idx
            burstLastActiveSample = idx
          }
          if (burstHasPrev && burstFirstActiveSample >= 0 && burstPrevSample <= 0 && sample > 0) {
            if (abs >= 0.005 || Math.abs(burstPrevSample) >= 0.005) {
              burstPosCrossings += 1
              if (burstLastCrossingSample >= 0) {
                const interval = idx - burstLastCrossingSample
                burstIntervalCount += 1
                burstIntervalSum += interval
                burstIntervalSumSq += interval * interval
              }
              burstLastCrossingSample = idx
            }
          }
          burstPrevSample = sample
          burstHasPrev = true
        }
        const spanSamples = burstLastActiveSample - burstFirstActiveSample
        if (burstFirstActiveSample >= 0 && spanSamples >= Math.round(sampleRate * 0.015)) {
          const liveFreqHz = (burstPosCrossings * sampleRate) / spanSamples
          if (liveFreqHz > 620) {
            state = "real"
            return
          }
        }
      }
      return
    }

    silentWindowsCount += 1
    if (!hasNonZeroOutsideBurst) {
      let nonZeroCount = 0
      for (let i = 0; i < windowSamples; i++) {
        if (Math.abs(windowBuf[i]!) > exactZeroMaxAbs) nonZeroCount += 1
      }
      // Require exact digital zero in silent windows (allow at most a tiny <5% tail on a burst-boundary window).
      if (nonZeroCount > Math.max(2, Math.floor(windowSamples * 0.05))) {
        hasNonZeroOutsideBurst = true
      }
    }

    nonSilentRunMs = 0
    if (inBurst) {
      const spanSamples = burstFirstActiveSample >= 0 ? burstLastActiveSample - burstFirstActiveSample : 0
      const activeDurationMs = (spanSamples * 1000) / sampleRate
      const burstStartMs = (burstFirstActiveSample * 1000) / sampleRate
      const peak = burstPeakRms
      const freqHz = spanSamples > 0 ? (burstPosCrossings * sampleRate) / spanSamples : 0
      const pureTone = isPureToneIntervals(maxTwoBurstCv)
      const certainFakeBeep = isCertainSyntheticBeepBurst(activeDurationMs, peak, freqHz)
      resetBurst()

      if (activeDurationMs < 10 || activeDurationMs > maxNonSilentRunMs || peak < beepPeakRmsMin || freqHz < 200 || freqHz > 550 || !pureTone) {
        state = "real"
        return
      }
      if (firstBurst === null) {
        firstBurst = { startMs: burstStartMs, freqHz, certainFakeBeep }
        interBurstSilenceMs = windowMs
      } else {
        const periodMs = burstStartMs - firstBurst.startMs
        const freqConsistent = Math.abs(freqHz - firstBurst.freqHz) <= Math.max(90, firstBurst.freqHz * 0.3)
        if (periodMs >= 400 && periodMs <= 600 && interBurstSilenceMs >= 160 && freqConsistent) {
          state = "fakeBeep"
        } else {
          state = "real"
        }
        return
      }
    } else if (firstBurst !== null) {
      interBurstSilenceMs += windowMs
    }

    if (firstBurst === null && elapsedMs >= firstBurstDeadlineMs) {
      state = "real"
    } else if (firstBurst !== null && elapsedMs >= firstBurst.startMs + 700) {
      state = "real"
    }
  }

  return {
    get state() { return state },
    push(samples: Float32Array): ChromeFakeBeepVerdict {
      if (state !== "pending" || samples.length === 0) return state
      let offset = 0
      while (offset < samples.length && state === "pending") {
        const take = Math.min(windowSamples - windowFill, samples.length - offset)
        windowBuf.set(samples.subarray(offset, offset + take), windowFill)
        windowFill += take
        offset += take
        if (windowFill === windowSamples) {
          windowFill = 0
          analyzeWindow()
        }
      }
      return state
    },
    finish(): "real" | "fakeBeep" {
      if (state === "fakeBeep") return "fakeBeep"
      if (state === "real") return "real"
      if (!inBurst && windowFill > 0 && !hasNonZeroOutsideBurst) {
        let nonZeroCount = 0
        for (let i = 0; i < windowFill; i++) {
          if (Math.abs(windowBuf[i]!) > exactZeroMaxAbs) nonZeroCount += 1
        }
        if (nonZeroCount > Math.max(2, Math.floor(windowFill * 0.05))) {
          hasNonZeroOutsideBurst = true
        }
      }
      // In doubt, keep the person's sound: only drop a single burst at Stop when exact digital
      // silence surrounds it AND the burst itself is certainly a steady, flat-loudness pure sine tone.
      if (silentWindowsCount < 1 || hasNonZeroOutsideBurst) {
        state = "real"
        return state
      }
      if (firstBurst !== null) {
        if (!firstBurst.certainFakeBeep) {
          state = "real"
          return state
        }
        if (inBurst) {
          const spanSamples = burstFirstActiveSample >= 0 ? burstLastActiveSample - burstFirstActiveSample : 0
          const activeDurationMs = (spanSamples * 1000) / sampleRate
          const freqHz = spanSamples > 0 ? (burstPosCrossings * sampleRate) / spanSamples : 0
          const looksLikeBeep =
            activeDurationMs < 10
              ? true
              : isCertainSyntheticBeepBurst(activeDurationMs, burstPeakRms, freqHz)
          state = looksLikeBeep ? "fakeBeep" : "real"
          return state
        }
        state = "fakeBeep"
        return state
      }
      if (inBurst) {
        const spanSamples = burstFirstActiveSample >= 0 ? burstLastActiveSample - burstFirstActiveSample : 0
        const activeDurationMs = (spanSamples * 1000) / sampleRate
        const freqHz = spanSamples > 0 ? (burstPosCrossings * sampleRate) / spanSamples : 0
        state = isCertainSyntheticBeepBurst(activeDurationMs, burstPeakRms, freqHz) ? "fakeBeep" : "real"
        return state
      }
      state = "real"
      return state
    },
  }
}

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

function isMonitorLabel(label: string): boolean {
  return /^monitor(\s+of\b|$)/i.test(label.trim())
}

function extractPreferredDeviceId(constraint: ConstrainDOMString | undefined): string | undefined {
  if (typeof constraint === "string") return constraint
  if (Array.isArray(constraint)) return constraint.find(id => typeof id === "string" && id.length > 0)
  if (constraint && typeof constraint === "object") {
    const exact = constraint.exact
    if (typeof exact === "string") return exact
    if (Array.isArray(exact)) return exact.find(id => typeof id === "string" && id.length > 0)
    const ideal = constraint.ideal
    if (typeof ideal === "string") return ideal
    if (Array.isArray(ideal)) return ideal.find(id => typeof id === "string" && id.length > 0)
  }
  return undefined
}

function withoutDeviceId(constraints: MediaTrackConstraints): MediaTrackConstraints {
  if (!("deviceId" in constraints)) return constraints
  const { deviceId: _ignored, ...rest } = constraints
  return rest
}

/**
 * Selects which microphone to open:
 * 1. An explicit non-virtual `preferredDeviceId` chosen in settings wins over the system default.
 * 2. Otherwise, when a real microphone exists and the browser exposes a usable `"default"` entry
 *    (not explicitly a monitor or unmatched `"Default - <name>"`), selects `"default"` so the OS
 *    chosen microphone is opened and default-source changes are followed while listening.
 * 3. Falls back to the first concrete microphone only when neither (1) nor (2) exists.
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
    const hasDefaultPrefix = defaultLabel.startsWith(defaultLabelPrefix)
    const defaultName = hasDefaultPrefix
      ? defaultLabel.slice(defaultLabelPrefix.length)
      : ""
    const defaultGroup = defaultEntry.groupId ?? ""

    const matchedConcrete =
      (defaultName && defaultGroup
        ? concrete.find(device => device.label === defaultName && device.groupId === defaultGroup)
        : undefined)
      ?? (defaultName ? concrete.find(device => device.label === defaultName) : undefined)
      ?? (defaultGroup ? concrete.find(device => device.groupId === defaultGroup) : undefined)

    const defaultNamesNonMicrophone =
      (hasDefaultPrefix && !matchedConcrete)
      || (!matchedConcrete && isMonitorLabel(defaultLabel))

    if (!defaultNamesNonMicrophone) {
      return {
        kind: "default",
        fallbackDeviceId: matchedConcrete?.deviceId ?? concrete[0]!.deviceId,
      }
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
  events?: DictationRecorderEvents,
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

function rejectIfFakeTrack(stream: MediaStream, rejectMonitor = false): MediaStream {
  const track = typeof stream.getAudioTracks === "function" ? stream.getAudioTracks()[0] : undefined
  if (track?.label && (/\bfake\b/i.test(track.label) || (rejectMonitor && isMonitorLabel(track.label)))) {
    stream.getTracks().forEach(t => t.stop())
    throw new DictationRecorderError("microphoneUnavailable")
  }
  return stream
}

function isMissingDeviceError(error: unknown): boolean {
  const name = (error as { name?: string } | null)?.name
  return name === "OverconstrainedError" || name === "NotFoundError"
}

function isOpaqueLinuxDefault(devices: readonly RealMicrophoneDevice[]): boolean {
  const audioInputs = devices.filter(device => device.kind === "audioinput")
  const concrete = audioInputs.filter(device => !isVirtualDefaultId(device.deviceId))
  const defaultEntry = audioInputs.find(device => device.deviceId === "default")
  if (!defaultEntry || concrete.length === 0) return false
  const defaultLabel = defaultEntry.label ?? ""
  const defaultName = defaultLabel.startsWith(defaultLabelPrefix)
    ? defaultLabel.slice(defaultLabelPrefix.length)
    : ""
  const defaultGroup = defaultEntry.groupId ?? ""
  const matched =
    (defaultName && defaultGroup
      ? concrete.find(device => device.label === defaultName && device.groupId === defaultGroup)
      : undefined)
    ?? (defaultName ? concrete.find(device => device.label === defaultName) : undefined)
    ?? (defaultGroup ? concrete.find(device => device.groupId === defaultGroup) : undefined)
  return !matched
}

function isTrackVirtualDefault(stream: MediaStream): boolean {
  const track = typeof stream.getAudioTracks === "function" ? stream.getAudioTracks()[0] : undefined
  const activeId = typeof track?.getSettings === "function" ? track.getSettings().deviceId : undefined
  return activeId === undefined || isVirtualDefaultId(activeId)
}

/**
 * Opens a microphone stream and, when Linux PulseAudio/PipeWire exposes an opaque `"Default"`
 * entry whose real underlying source cannot be verified from metadata alone, returns a
 * `fallbackToConcrete` opener so live capture can switch cleanly to the first concrete microphone
 * if Chromium's `AUDIO_FAKE` 500 ms beep is detected.
 */
export async function openRealMicrophoneSession(
  audioConstraints: MediaTrackConstraints,
  env: RealMicrophoneEnvironment = defaultMicrophoneEnvironment(),
  events?: DictationRecorderEvents,
): Promise<RealMicrophoneSession> {
  if (!env.getUserMedia) {
    throw new DictationRecorderError("microphoneUnavailable")
  }
  const preferredDeviceId = extractPreferredDeviceId(audioConstraints.deviceId)

  const openDirect = async (
    constraints: MediaTrackConstraints,
    expectPrompt = false,
    rejectMonitor = false,
  ): Promise<MediaStream> => {
    try {
      const stream = await requestStreamWithGuard(env.getUserMedia!, { audio: constraints }, env, events, expectPrompt)
      return rejectIfFakeTrack(stream, rejectMonitor)
    } catch (error) {
      if (error instanceof DictationRecorderError) throw error
      throw new DictationRecorderError(captureMicrophoneFailure(error))
    }
  }

  if (!env.enumerateDevices) {
    return { stream: await openDirect(audioConstraints) }
  }

  let devices: readonly RealMicrophoneDevice[]
  try {
    devices = await env.enumerateDevices()
  } catch {
    return { stream: await openDirect(audioConstraints) }
  }

  const openConcreteFallback = async (fallbackDeviceId: string): Promise<MediaStream> => {
    let targetId = fallbackDeviceId
    try {
      const freshDevices = await env.enumerateDevices!()
      const freshConcrete = freshDevices.filter(device => device.kind === "audioinput" && !isVirtualDefaultId(device.deviceId))
      if (freshConcrete.length === 0) {
        throw new DictationRecorderError("microphoneUnavailable")
      }
      targetId = freshConcrete.find(device => device.deviceId === fallbackDeviceId)?.deviceId ?? freshConcrete[0]!.deviceId
    } catch (error) {
      if (error instanceof DictationRecorderError) throw error
    }
    return await openDirect({ ...audioConstraints, deviceId: { exact: targetId } })
  }

  const wrapDefaultSession = (
    stream: MediaStream,
    currentDevices: readonly RealMicrophoneDevice[],
    fallbackDeviceId: string,
  ): RealMicrophoneSession => {
    if (isOpaqueLinuxDefault(currentDevices) && isTrackVirtualDefault(stream)) {
      return { stream, fallbackToConcrete: () => openConcreteFallback(fallbackDeviceId) }
    }
    return { stream }
  }

  const selection = selectConcreteMicrophone(devices, preferredDeviceId)
  if (selection.kind === "none") {
    throw new DictationRecorderError("microphoneUnavailable")
  }

  if (selection.kind === "default") {
    try {
      const stream = await openDirect(withoutDeviceId(audioConstraints), false, true)
      return wrapDefaultSession(stream, devices, selection.fallbackDeviceId)
    } catch (error) {
      if (error instanceof DictationRecorderError && error.failure === "microphoneUnavailable") {
        return { stream: await openConcreteFallback(selection.fallbackDeviceId) }
      }
      throw error
    }
  }

  if (selection.kind === "concrete") {
    try {
      const stream = await requestStreamWithGuard(
        env.getUserMedia,
        { audio: { ...audioConstraints, deviceId: { exact: selection.deviceId } } },
        env,
        events,
      )
      return { stream: rejectIfFakeTrack(stream) }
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
        if (retrySelection.kind === "concrete") {
          return { stream: await openDirect({ ...audioConstraints, deviceId: { exact: retrySelection.deviceId } }) }
        }
        if (retrySelection.kind === "default") {
          try {
            const stream = await openDirect(withoutDeviceId(audioConstraints), false, true)
            return wrapDefaultSession(stream, freshDevices, retrySelection.fallbackDeviceId)
          } catch (defaultError) {
            if (defaultError instanceof DictationRecorderError && defaultError.failure === "microphoneUnavailable") {
              return { stream: await openConcreteFallback(retrySelection.fallbackDeviceId) }
            }
            throw defaultError
          }
        }
        throw new DictationRecorderError("microphoneUnavailable")
      }
      if (error instanceof DictationRecorderError) throw error
      throw new DictationRecorderError(captureMicrophoneFailure(error))
    }
  }

  // Permission not yet granted: ask once (without timing out the browser's permission prompt even when permissions.query is unavailable), then re-enumerate to verify a real mic exists and honor explicit settings or bypass a monitor default.
  const initial = await openDirect(withoutDeviceId(audioConstraints), true)
  let postDevices: readonly RealMicrophoneDevice[]
  try {
    postDevices = await env.enumerateDevices()
  } catch {
    return { stream: initial }
  }
  const postSelection = selectConcreteMicrophone(postDevices, preferredDeviceId)
  if (postSelection.kind === "none") {
    initial.getTracks().forEach(track => track.stop())
    throw new DictationRecorderError("microphoneUnavailable")
  }
  if (postSelection.kind === "default") {
    const track = typeof initial.getAudioTracks === "function" ? initial.getAudioTracks()[0] : undefined
    if (track?.label && isMonitorLabel(track.label)) {
      initial.getTracks().forEach(t => t.stop())
      return { stream: await openDirect({ ...audioConstraints, deviceId: { exact: postSelection.fallbackDeviceId } }) }
    }
    return wrapDefaultSession(initial, postDevices, postSelection.fallbackDeviceId)
  }
  if (postSelection.kind === "concrete") {
    const track = typeof initial.getAudioTracks === "function" ? initial.getAudioTracks()[0] : undefined
    const activeId = typeof track?.getSettings === "function" ? track.getSettings().deviceId : undefined
    if (activeId === postSelection.deviceId) {
      return { stream: initial }
    }
    initial.getTracks().forEach(t => t.stop())
    return { stream: await openDirect({ ...audioConstraints, deviceId: { exact: postSelection.deviceId } }) }
  }
  return { stream: initial }
}

/**
 * Shared microphone acquisition for every page capture path (dictation, prompt barge-in,
 * incoming-call guidance, voice conversations, and remote browser calls).
 *
 * Enumerates audio inputs freshly before opening so zero real microphones fail immediately
 * with `microphoneUnavailable` without triggering Chromium's AUDIO_FAKE fallback, respects
 * any explicit settings `deviceId` over the system default, otherwise opens the system default
 * microphone so OS/PulseAudio/PipeWire choices and live default switches are followed, and
 * falls back to a concrete microphone only when neither exists or `"default"` fails/is unusable.
 */
export async function openRealMicrophoneStream(
  audioConstraints: MediaTrackConstraints,
  env: RealMicrophoneEnvironment = defaultMicrophoneEnvironment(),
  events?: DictationRecorderEvents,
): Promise<MediaStream> {
  return (await openRealMicrophoneSession(audioConstraints, env, events)).stream
}
