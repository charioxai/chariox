// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { DictationRecorderError } from "@chariox/terminal-domain"
import { createChromeFakeBeepDetector, openRealMicrophoneSession, openRealMicrophoneStream, selectConcreteMicrophone, type RealMicrophoneDevice } from "./browser-microphone.js"

function fakeStream(options: { deviceId?: string; label?: string } = {}) {
  let stopped = 0
  const track = {
    label: options.label ?? "Real Microphone",
    getSettings: () => ({ deviceId: options.deviceId ?? "concrete-1" }),
    stop: () => { stopped += 1 },
  }
  return {
    get stopped() { return stopped },
    stream: {
      getTracks: () => [track],
      getAudioTracks: () => [track],
    } as unknown as MediaStream,
  }
}

test("row 2441 & 2530: selectConcreteMicrophone prefers explicit settings pick, then system default, then first concrete mic only when neither exists", () => {
  // Linux PulseAudio/PipeWire shape: "default" has label "Default" and a hashed groupId that matches no concrete mic.
  // Must select system default (NOT pin concrete[0]) so the OS-chosen mic is opened and live switches are followed.
  const linuxPulse: RealMicrophoneDevice[] = [
    { kind: "audioinput", deviceId: "default", groupId: "grp-default-hash", label: "Default" },
    { kind: "audioinput", deviceId: "hw-first", groupId: "grp-first", label: "Built-in Mic" },
    { kind: "audioinput", deviceId: "hw-second", groupId: "grp-second", label: "USB Headset Mic" },
  ]
  assert.deepEqual(selectConcreteMicrophone(linuxPulse), { kind: "default", fallbackDeviceId: "hw-first" })

  // Explicit settings pick wins over system default.
  assert.deepEqual(selectConcreteMicrophone(linuxPulse, "hw-second"), { kind: "concrete", deviceId: "hw-second" })

  // Multiple mics with matching "Default - <name>": selects system default (follows switches) with matched fallback.
  const multi: RealMicrophoneDevice[] = [
    { kind: "audioinput", deviceId: "default", groupId: "grp-usb", label: "Default - USB Headset Mic" },
    { kind: "audioinput", deviceId: "hw-builtin", groupId: "grp-builtin", label: "Built-in Audio" },
    { kind: "audioinput", deviceId: "hw-usb", groupId: "grp-usb", label: "USB Headset Mic" },
  ]
  assert.deepEqual(selectConcreteMicrophone(multi), { kind: "default", fallbackDeviceId: "hw-usb" })
  assert.deepEqual(selectConcreteMicrophone(multi, "hw-builtin"), { kind: "concrete", deviceId: "hw-builtin" })

  // Two real mics where default matches via groupId alone: selects system default with matched fallback.
  const multiByGroup: RealMicrophoneDevice[] = [
    { kind: "audioinput", deviceId: "default", groupId: "grp-second", label: "Default" },
    { kind: "audioinput", deviceId: "hw-first", groupId: "grp-first", label: "Built-in Mic" },
    { kind: "audioinput", deviceId: "hw-second", groupId: "grp-second", label: "Bluetooth Headset" },
  ]
  assert.deepEqual(selectConcreteMicrophone(multiByGroup), { kind: "default", fallbackDeviceId: "hw-second" })

  // System default is explicitly a monitor with real mics present: bypasses default and falls back to first concrete mic.
  const monitorDefaultMulti: RealMicrophoneDevice[] = [
    { kind: "audioinput", deviceId: "default", groupId: "grp-monitor", label: "Default - Monitor of Speaker" },
    { kind: "audioinput", deviceId: "vmic-real-1", groupId: "grp-vmic-1", label: "chariox_vmic" },
    { kind: "audioinput", deviceId: "vmic-real-2", groupId: "grp-vmic-2", label: "USB Headset Mic" },
  ]
  assert.deepEqual(selectConcreteMicrophone(monitorDefaultMulti), { kind: "concrete", deviceId: "vmic-real-1" })

  // No "default" entry exposed at all: falls back to first concrete mic.
  const noDefault: RealMicrophoneDevice[] = [
    { kind: "audioinput", deviceId: "hw-first", groupId: "grp-first", label: "Built-in Mic" },
    { kind: "audioinput", deviceId: "hw-second", groupId: "grp-second", label: "USB Mic" },
  ]
  assert.deepEqual(selectConcreteMicrophone(noDefault), { kind: "concrete", deviceId: "hw-first" })

  // Zero audioinput devices -> none.
  assert.deepEqual(selectConcreteMicrophone([{ kind: "audiooutput", deviceId: "spk-1" }]), { kind: "none" })

  // Only "default" (permission granted, zero real microphones) -> none.
  assert.deepEqual(
    selectConcreteMicrophone([{ kind: "audioinput", deviceId: "default", label: "Default" }]),
    { kind: "none" },
  )

  // Redacted pre-permission placeholder -> needsPermission.
  assert.deepEqual(
    selectConcreteMicrophone([{ kind: "audioinput", deviceId: "", label: "" }]),
    { kind: "needsPermission" },
  )
})

test("row 2530: openRealMicrophoneStream opens system default on Linux PulseAudio, honors explicit settings deviceId, and falls back only if default is unusable", async () => {
  const linuxDevices: RealMicrophoneDevice[] = [
    { kind: "audioinput", deviceId: "default", groupId: "grp-default-hash", label: "Default" },
    { kind: "audioinput", deviceId: "hw-first", groupId: "grp-first", label: "First Mic" },
    { kind: "audioinput", deviceId: "hw-second", groupId: "grp-second", label: "Second Mic" },
  ]

  // 1. Default path: opens system default (no concrete deviceId pin) so PulseAudio/PipeWire chosen mic is used and followed.
  const requestedDefault: MediaTrackConstraints[] = []
  const defaultStream = fakeStream({ deviceId: "default", label: "Default" })
  const openedDefault = await openRealMicrophoneStream(
    { channelCount: 1, echoCancellation: true },
    {
      enumerateDevices: async () => linuxDevices,
      getUserMedia: async constraints => {
        requestedDefault.push(constraints.audio as MediaTrackConstraints)
        return defaultStream.stream
      },
    },
  )
  assert.equal(openedDefault, defaultStream.stream)
  assert.equal(requestedDefault.length, 1)
  assert.equal(requestedDefault[0]!.deviceId, undefined, "must leave deviceId unset so browser opens system default")

  // 2. Explicit settings pick (string, { exact }, or { ideal }) wins over system default.
  for (const deviceId of ["hw-second", { exact: "hw-second" }, { ideal: "hw-second" }] as ConstrainDOMString[]) {
    const requested: unknown[] = []
    const picked = fakeStream({ deviceId: "hw-second", label: "Second Mic" })
    const stream = await openRealMicrophoneStream(
      { channelCount: 1, echoCancellation: true, deviceId },
      {
        enumerateDevices: async () => linuxDevices,
        getUserMedia: async constraints => {
          requested.push((constraints.audio as MediaTrackConstraints).deviceId)
          return picked.stream
        },
      },
    )
    assert.equal(stream, picked.stream)
    assert.deepEqual(requested, [{ exact: "hw-second" }])
  }

  // 3. If system default returns a fake or monitor track while real mics exist, stops it and falls back to concrete mic.
  const fakeOrMonitor = fakeStream({ deviceId: "default", label: "Monitor of Speaker" })
  const concreteFallback = fakeStream({ deviceId: "hw-first", label: "First Mic" })
  const fallbackRequests: unknown[] = []
  const recovered = await openRealMicrophoneStream(
    { channelCount: 1, echoCancellation: true },
    {
      enumerateDevices: async () => linuxDevices,
      getUserMedia: async constraints => {
        const id = (constraints.audio as MediaTrackConstraints).deviceId ?? null
        fallbackRequests.push(id)
        return id === null ? fakeOrMonitor.stream : concreteFallback.stream
      },
    },
  )
  assert.equal(fakeOrMonitor.stopped, 1, "monitor default track must be stopped before concrete fallback")
  assert.equal(recovered, concreteFallback.stream)
  assert.deepEqual(fallbackRequests, [null, { exact: "hw-first" }])
})

test("row 2441: openRealMicrophoneStream fails immediately with microphoneUnavailable when no real microphone exists", async () => {
  let gumCalls = 0
  await assert.rejects(
    openRealMicrophoneStream(
      { channelCount: 1, echoCancellation: true, noiseSuppression: true },
      {
        enumerateDevices: async () => [{ kind: "audiooutput", deviceId: "spk-1" }],
        getUserMedia: async () => { gumCalls += 1; return fakeStream().stream },
      },
    ),
    (err: DictationRecorderError) => err.failure === "microphoneUnavailable",
  )
  assert.equal(gumCalls, 0, "must never call getUserMedia when zero real microphones exist")
})

test("row 2441: openRealMicrophoneStream passes concrete deviceId and recovers after unplug/replug with a new deviceId", async () => {
  const requestedIds: unknown[] = []
  let pluggedId = "mic-gen-1"
  let failStaleOnce = false

  const env = {
    enumerateDevices: async (): Promise<RealMicrophoneDevice[]> => [
      { kind: "audioinput", deviceId: "default", groupId: "g1", label: "Default - Monitor" },
      { kind: "audioinput", deviceId: pluggedId, groupId: "g2", label: "USB Mic" },
    ],
    getUserMedia: async (constraints: MediaStreamConstraints) => {
      const audio = constraints.audio as MediaTrackConstraints
      requestedIds.push(audio.deviceId)
      if (failStaleOnce) {
        failStaleOnce = false
        pluggedId = "mic-gen-2"
        throw Object.assign(new Error("device gone"), { name: "OverconstrainedError" })
      }
      return fakeStream({ deviceId: pluggedId }).stream
    },
  }

  // First press uses concrete mic-gen-1 (never "default").
  await openRealMicrophoneStream({ channelCount: 1, echoCancellation: true }, env)
  assert.deepEqual(requestedIds, [{ exact: "mic-gen-1" }])

  // Unplug & replug with a brand-new id between enumerate and getUserMedia -> re-enumerates and opens mic-gen-2!
  failStaleOnce = true
  await openRealMicrophoneStream({ channelCount: 1, echoCancellation: true }, env)
  assert.deepEqual(requestedIds, [{ exact: "mic-gen-1" }, { exact: "mic-gen-1" }, { exact: "mic-gen-2" }])

  // Subsequent press after replug goes directly to fresh concrete mic-gen-3.
  pluggedId = "mic-gen-3"
  await openRealMicrophoneStream({ channelCount: 1, echoCancellation: true }, env)
  assert.deepEqual(requestedIds[3], { exact: "mic-gen-3" })
})

test("row 2441 & 2530: first-time permission grant keeps valid system default and switches away only when default is a monitor or settings picked another mic", async () => {
  // Valid system default after grant -> keeps initial stream bound to system default without re-opening.
  {
    let granted = false
    const requested: unknown[] = []
    const initial = fakeStream({ deviceId: "default", label: "Default" })
    const stream = await openRealMicrophoneStream(
      { channelCount: 1, echoCancellation: true, noiseSuppression: true },
      {
        enumerateDevices: async () => granted
          ? [
              { kind: "audioinput", deviceId: "default", groupId: "g-default", label: "Default" },
              { kind: "audioinput", deviceId: "real-hw-1", groupId: "g-real-1", label: "Built-in Mic" },
              { kind: "audioinput", deviceId: "real-hw-2", groupId: "g-real-2", label: "USB Mic" },
            ]
          : [{ kind: "audioinput", deviceId: "", label: "" }],
        getUserMedia: async constraints => {
          const audio = constraints.audio as MediaTrackConstraints
          requested.push(audio.deviceId ?? null)
          granted = true
          return initial.stream
        },
      },
    )
    assert.equal(initial.stopped, 0, "valid system default stream stays open")
    assert.equal(stream, initial.stream)
    assert.deepEqual(requested, [null])
  }

  // Monitor default after grant -> stops initial default stream and opens concrete mic.
  {
    let granted = false
    const requested: unknown[] = []
    const first = fakeStream({ deviceId: "default", label: "Default" })
    const second = fakeStream({ deviceId: "real-hw-1", label: "Built-in Mic" })

    const stream = await openRealMicrophoneStream(
      { channelCount: 1, echoCancellation: true, noiseSuppression: true },
      {
        enumerateDevices: async () => granted
          ? [
              { kind: "audioinput", deviceId: "default", groupId: "g-mon", label: "Default - Monitor of Speaker" },
              { kind: "audioinput", deviceId: "real-hw-1", groupId: "g-real", label: "Built-in Mic" },
            ]
          : [{ kind: "audioinput", deviceId: "", label: "" }],
        getUserMedia: async constraints => {
          const audio = constraints.audio as MediaTrackConstraints
          requested.push(audio.deviceId ?? null)
          if (!granted) {
            granted = true
            return first.stream
          }
          return second.stream
        },
      },
    )

    assert.equal(first.stopped, 1, "monitor default stream is closed once concrete id is opened")
    assert.equal(stream, second.stream)
    assert.deepEqual(requested, [null, { exact: "real-hw-1" }])
  }
})

test("row 2441: needsPermission pauses startTimeoutMs even when permissions.query throws TypeError (Firefox)", async () => {
  let granted = false
  const promptEvents: boolean[] = []
  const first = fakeStream({ deviceId: "default", label: "Default" })

  const stream = await openRealMicrophoneStream(
    { channelCount: 1, echoCancellation: true },
    {
      startTimeoutMs: 40,
      permissionsQuery: async () => { throw new TypeError("microphone is not a supported permission name") },
      enumerateDevices: async () => granted
        ? [
            { kind: "audioinput", deviceId: "default", groupId: "g-ff", label: "Default - Built-in Mic" },
            { kind: "audioinput", deviceId: "real-ff-1", groupId: "g-ff", label: "Built-in Mic" },
          ]
        : [{ kind: "audioinput", deviceId: "", label: "" }],
      getUserMedia: async () => {
        await new Promise(resolve => setTimeout(resolve, 90))
        granted = true
        return first.stream
      },
    },
    { onPermissionPrompt: waiting => promptEvents.push(waiting) },
  )

  assert.deepEqual(promptEvents, [true, false], "needsPermission notifies permission prompt even when permissions.query throws")
  assert.equal(stream, first.stream)
})

test("row 2530: createChromeFakeBeepDetector distinguishes Chrome AUDIO_FAKE 500ms beep from real audio, continuous tones, and quiet mics", () => {
  const sr = 16_000
  const makeBeep = (startsMs: number[], freqHz = 325, totalMs = 1300) => {
    const buf = new Float32Array(Math.round((sr * totalMs) / 1000))
    for (const startMs of startsMs) {
      const s0 = Math.round((sr * startMs) / 1000)
      const s1 = Math.min(buf.length, Math.round((sr * (startMs + 100)) / 1000))
      for (let i = s0; i < s1; i++) buf[i] = 0.55 * Math.sin((2 * Math.PI * freqHz * (i - s0)) / sr)
    }
    return buf
  }

  // Standard Chrome 151 AUDIO_FAKE beep (480ms, 980ms at 325 Hz) -> fakeBeep.
  {
    const det = createChromeFakeBeepDetector(sr)
    assert.equal(det.push(makeBeep([480, 980], 325, 1300)), "fakeBeep")
  }

  // Mid-phase Chrome AUDIO_FAKE beep (40ms, 540ms at 325 Hz) -> fakeBeep.
  {
    const det = createChromeFakeBeepDetector(sr)
    assert.equal(det.push(makeBeep([40, 540], 325, 800)), "fakeBeep")
  }

  // Short 20 ms Chrome AUDIO_FAKE beep straddling 20 ms window boundaries (every phase offset 0..19 ms at 48 kHz, 325 Hz & 400 Hz) -> fakeBeep.
  for (const freq of [325, 400]) {
    for (const phaseMs of [0, 7, 13, 17]) {
      const sr48 = 48_000
      const buf = new Float32Array(Math.round((sr48 * 1300) / 1000))
      for (const baseMs of [480, 980]) {
        const s0 = Math.round((sr48 * (baseMs + phaseMs)) / 1000)
        const s1 = Math.round((sr48 * (baseMs + phaseMs + 25)) / 1000)
        for (let i = s0; i < s1; i++) buf[i] = 0.55 * Math.sin((2 * Math.PI * freq * (i - s0)) / sr48)
      }
      const det = createChromeFakeBeepDetector(sr48)
      assert.equal(det.push(buf), "fakeBeep", `short beep at ${freq}Hz phase=${phaseMs}ms must be detected as fakeBeep`)
    }
  }

  // Real 880 Hz continuous mic tone -> real within the first 20 ms.
  {
    const det = createChromeFakeBeepDetector(sr)
    const buf = new Float32Array(320)
    for (let i = 0; i < buf.length; i++) buf[i] = 0.25 * Math.sin((2 * Math.PI * 880 * i) / sr)
    assert.equal(det.push(buf), "real")
  }

  // Real continuous 325 Hz tone (> 240 ms) -> real, never false positive.
  {
    const det = createChromeFakeBeepDetector(sr)
    const buf = new Float32Array(Math.round(sr * 0.3))
    for (let i = 0; i < buf.length; i++) buf[i] = 0.25 * Math.sin((2 * Math.PI * 325 * i) / sr)
    assert.equal(det.push(buf), "real")
  }

  // Quiet real microphone (silence > 850 ms, no beep) -> real, never false positive.
  {
    const det = createChromeFakeBeepDetector(sr)
    assert.equal(det.push(new Float32Array(Math.round(sr * 0.9))), "real")
  }

  // Stop between 1st and 2nd simulated beep at 16, 44.1, and 48 kHz (25 ms and 100 ms, exact digital zero around flat pure sine) -> fakeBeep.
  for (const rate of [16_000, 44_100, 48_000]) {
    for (const freq of [325, 400]) {
      for (const durMs of [25, 100]) {
        for (const phaseMs of [0, 3, 7, 11, 13, 17, 19]) {
          const buf = new Float32Array(Math.round((rate * 750) / 1000))
          const s0 = Math.round((rate * (480 + phaseMs)) / 1000)
          const s1 = Math.round((rate * (480 + phaseMs + durMs)) / 1000)
          for (let i = s0; i < s1; i++) buf[i] = 0.55 * Math.sin((2 * Math.PI * freq * (i - s0)) / rate)
          const det = createChromeFakeBeepDetector(rate)
          assert.equal(det.push(buf), "pending", `single fake beep ${rate}Hz ${freq}Hz ${durMs}ms phase=${phaseMs}ms stays pending`)
          assert.equal(det.finish(), "fakeBeep", `single fake beep ${rate}Hz ${freq}Hz ${durMs}ms phase=${phaseMs}ms must drop at Stop`)
        }
      }
    }
  }

  // Stop after a 190 ms voiced "no" (F0 225->250 Hz + 2nd harmonic + F2, quiet room floor 0.0005) -> MUST KEEP ("real").
  for (const rate of [16_000, 44_100, 48_000]) {
    const det = createChromeFakeBeepDetector(rate)
    const buf = new Float32Array(Math.round(rate * 0.7))
    for (let i = 0; i < buf.length; i++) {
      // Deterministic quiet room floor ~0.0005
      buf[i] = 0.0005 * Math.sin(i * 1.73205)
    }
    const s0 = Math.round(rate * 0.2)
    const s1 = Math.round(rate * 0.39)
    let phase = 0
    for (let i = s0; i < s1; i++) {
      const frac = (i - s0) / Math.max(1, s1 - s0)
      const f0 = 225 + 25 * frac
      phase += (2 * Math.PI * f0) / rate
      const env = Math.sin(Math.PI * frac)
      buf[i] += env * (
        0.22 * Math.sin(phase)
        + 0.14 * Math.sin(2 * phase + 0.3)
        + 0.09 * Math.sin((2 * Math.PI * 1150 * (i - s0)) / rate)
      )
    }
    det.push(buf)
    assert.equal(det.finish(), "real", `190 ms voiced "no" at ${rate} Hz must be kept at Stop`)
  }

  // Stop after a 180 ms hum at 260 Hz (quiet room floor 0.001, and also zero-floor tapered hum) -> MUST KEEP ("real").
  for (const [label, floorAmp, tapered] of [
    ["room-floor-0.001-flat", 0.001, false],
    ["zero-floor-tapered", 0, true],
  ] as const) {
    const det = createChromeFakeBeepDetector(48_000)
    const buf = new Float32Array(Math.round(48_000 * 0.65))
    if (floorAmp > 0) {
      for (let i = 0; i < buf.length; i++) buf[i] = floorAmp * Math.sin(i * 1.41421)
    }
    const s0 = Math.round(48_000 * 0.2)
    const s1 = Math.round(48_000 * 0.38)
    for (let i = s0; i < s1; i++) {
      const frac = (i - s0) / Math.max(1, s1 - s0)
      const env = tapered ? Math.sin(Math.PI * frac) : 1
      buf[i] += env * 0.25 * Math.sin((2 * Math.PI * 260 * (i - s0)) / 48_000)
    }
    det.push(buf)
    assert.equal(det.finish(), "real", `180 ms 260 Hz hum (${label}) must be kept at Stop`)
  }

  // Stop after a 150 ms whistle at 500 Hz (room floor 0.0005, and also zero-floor tapered whistle) -> MUST KEEP ("real").
  for (const [label, floorAmp, tapered] of [
    ["room-floor-0.0005-flat", 0.0005, false],
    ["zero-floor-tapered", 0, true],
  ] as const) {
    const det = createChromeFakeBeepDetector(48_000)
    const buf = new Float32Array(Math.round(48_000 * 0.65))
    if (floorAmp > 0) {
      for (let i = 0; i < buf.length; i++) buf[i] = floorAmp * Math.sin(i * 1.61803)
    }
    const s0 = Math.round(48_000 * 0.2)
    const s1 = Math.round(48_000 * 0.35)
    for (let i = s0; i < s1; i++) {
      const frac = (i - s0) / Math.max(1, s1 - s0)
      const env = tapered ? Math.sin(Math.PI * frac) : 1
      buf[i] += env * 0.25 * Math.sin((2 * Math.PI * 500 * (i - s0)) / 48_000)
    }
    det.push(buf)
    assert.equal(det.finish(), "real", `150 ms 500 Hz whistle (${label}) must be kept at Stop`)
  }

  // Stop during short 160 ms voiced speech with formants/pitch glide -> classified real, never discarded.
  {
    const det = createChromeFakeBeepDetector(sr)
    const buf = new Float32Array(Math.round(sr * 0.55))
    const s0 = Math.round(sr * 0.15)
    const s1 = Math.round(sr * 0.31)
    for (let i = s0; i < s1; i++) {
      const t = (i - s0) / sr
      const env = Math.sin((Math.PI * (i - s0)) / (s1 - s0))
      const f0 = 210 + 70 * (t / 0.16)
      buf[i] = env * (
        0.24 * Math.sin(2 * Math.PI * f0 * t)
        + 0.18 * Math.sin(2 * Math.PI * (f0 * 2.7) * t + 0.4)
        + 0.14 * Math.sin(2 * Math.PI * 1650 * t + 1.1)
      )
    }
    det.push(buf)
    assert.equal(det.finish(), "real")
  }
})

test("row 2530: openRealMicrophoneSession attaches concrete fallback only for opaque Linux default", async () => {
  const linuxOpaque: RealMicrophoneDevice[] = [
    { kind: "audioinput", deviceId: "default", groupId: "grp-opaque", label: "Default" },
    { kind: "audioinput", deviceId: "hw-first", groupId: "grp-1", label: "First Mic" },
    { kind: "audioinput", deviceId: "hw-second", groupId: "grp-2", label: "Second Mic" },
  ]
  const defaultStream = fakeStream({ deviceId: "default", label: "Default" })
  const concreteStream = fakeStream({ deviceId: "hw-first", label: "First Mic" })
  const session = await openRealMicrophoneSession(
    { channelCount: 1 },
    {
      enumerateDevices: async () => linuxOpaque,
      getUserMedia: async c => ((c.audio as MediaTrackConstraints).deviceId ? concreteStream.stream : defaultStream.stream),
    },
  )
  assert.equal(session.stream, defaultStream.stream)
  assert.equal(typeof session.fallbackToConcrete, "function")
  assert.equal(await session.fallbackToConcrete!(), concreteStream.stream)

  // Matched macOS/Windows "Default - Second Mic" does not need opaque-default beep fallback.
  const matchedDefault: RealMicrophoneDevice[] = [
    { kind: "audioinput", deviceId: "default", groupId: "grp-2", label: "Default - Second Mic" },
    { kind: "audioinput", deviceId: "hw-first", groupId: "grp-1", label: "First Mic" },
    { kind: "audioinput", deviceId: "hw-second", groupId: "grp-2", label: "Second Mic" },
  ]
  const matchedSession = await openRealMicrophoneSession(
    { channelCount: 1 },
    {
      enumerateDevices: async () => matchedDefault,
      getUserMedia: async () => defaultStream.stream,
    },
  )
  assert.equal(matchedSession.fallbackToConcrete, undefined)
})
