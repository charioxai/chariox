// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { DictationRecorderError } from "@chariox/terminal-domain"
import { openRealMicrophoneStream, selectConcreteMicrophone, type RealMicrophoneDevice } from "./browser-microphone.js"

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

test("row 2441: selectConcreteMicrophone preserves user default mic choice, bypasses default monitor, and rejects zero real mics", () => {
  // Multiple mics: matches system default by label/groupId so the person's choice stays (second real mic is default).
  const multi: RealMicrophoneDevice[] = [
    { kind: "audioinput", deviceId: "default", groupId: "grp-usb", label: "Default - USB Headset Mic" },
    { kind: "audioinput", deviceId: "hw-builtin", groupId: "grp-builtin", label: "Built-in Audio" },
    { kind: "audioinput", deviceId: "hw-usb", groupId: "grp-usb", label: "USB Headset Mic" },
  ]
  assert.deepEqual(selectConcreteMicrophone(multi), { kind: "concrete", deviceId: "hw-usb" })

  // Two real mics where the second is default matched via groupId alone (localized or unlabeled "Default").
  const multiByGroup: RealMicrophoneDevice[] = [
    { kind: "audioinput", deviceId: "default", groupId: "grp-second", label: "Default" },
    { kind: "audioinput", deviceId: "hw-first", groupId: "grp-first", label: "Built-in Mic" },
    { kind: "audioinput", deviceId: "hw-second", groupId: "grp-second", label: "Bluetooth Headset" },
  ]
  assert.deepEqual(selectConcreteMicrophone(multiByGroup), { kind: "concrete", deviceId: "hw-second" })

  // PulseAudio default is a monitor with two real mics present: falls back to the first real concrete mic, never "default".
  const monitorDefaultMulti: RealMicrophoneDevice[] = [
    { kind: "audioinput", deviceId: "default", groupId: "grp-monitor", label: "Default - Monitor of Speaker" },
    { kind: "audioinput", deviceId: "vmic-real-1", groupId: "grp-vmic-1", label: "chariox_vmic" },
    { kind: "audioinput", deviceId: "vmic-real-2", groupId: "grp-vmic-2", label: "USB Headset Mic" },
  ]
  assert.deepEqual(selectConcreteMicrophone(monitorDefaultMulti), { kind: "concrete", deviceId: "vmic-real-1" })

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

test("row 2441: first-time permission grant re-enumerates and switches away from virtual default to concrete deviceId", async () => {
  let granted = false
  const requested: unknown[] = []
  const first = fakeStream({ deviceId: "default", label: "Default" })
  const second = fakeStream({ deviceId: "real-hw-1", label: "Built-in Mic" })

  const stream = await openRealMicrophoneStream(
    { channelCount: 1, echoCancellation: true, noiseSuppression: true },
    {
      enumerateDevices: async () => granted
        ? [
            { kind: "audioinput", deviceId: "default", groupId: "g-real", label: "Default - Built-in Mic" },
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

  assert.equal(first.stopped, 1, "temporary default stream is closed once concrete id is opened")
  assert.equal(stream, second.stream)
  assert.deepEqual(requested, [null, { exact: "real-hw-1" }])
})

test("row 2441: needsPermission pauses startTimeoutMs even when permissions.query throws TypeError (Firefox)", async () => {
  let granted = false
  const promptEvents: boolean[] = []
  const first = fakeStream({ deviceId: "default", label: "Default" })
  const second = fakeStream({ deviceId: "real-ff-1", label: "Built-in Mic" })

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
        if (!granted) {
          await new Promise(resolve => setTimeout(resolve, 90))
          granted = true
          return first.stream
        }
        return second.stream
      },
    },
    { onPermissionPrompt: waiting => promptEvents.push(waiting) },
  )

  assert.deepEqual(promptEvents, [true, false], "needsPermission notifies permission prompt even when permissions.query throws")
  assert.equal(stream, second.stream)
})
