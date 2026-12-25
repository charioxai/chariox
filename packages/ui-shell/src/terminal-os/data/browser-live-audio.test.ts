// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { dictationMessage } from "@chariox/terminal-domain"
import { createBrowserLiveAudioDriver } from "./browser-live-audio.js"

test("row 2441: microphone wording uses phone no-sound sentence on phones and no-microphone sentence only on machines without one", () => {
  assert.equal(dictationMessage("noAudio"), "The microphone gives no sound. Press again to retry.")
  assert.equal(dictationMessage("microphoneUnavailable", { phone: true }), "The microphone gives no sound. Press again to retry.")
  assert.equal(dictationMessage("microphoneUnavailable", { phone: false }), "No microphone found. Connect one and try again.")
  assert.equal(dictationMessage("microphoneUnavailable"), "No microphone found. Connect one and try again.")
})

test("row 2441: startUplink surfaces plain-English dictation messages instead of raw DictationRecorderError tokens", async t => {
  const originalNavigator = Object.getOwnPropertyDescriptor(globalThis, "navigator")
  const originalWindow = Object.getOwnPropertyDescriptor(globalThis, "window")
  t.after(() => {
    if (originalNavigator) Object.defineProperty(globalThis, "navigator", originalNavigator)
    else delete (globalThis as Record<string, unknown>).navigator
    if (originalWindow) Object.defineProperty(globalThis, "window", originalWindow)
    else delete (globalThis as Record<string, unknown>).window
  })

  // Machine without a microphone (non-phone) -> "No microphone found. Connect one and try again.", never "microphoneUnavailable".
  Object.defineProperty(globalThis, "navigator", {
    configurable: true,
    value: {
      mediaDevices: {
        enumerateDevices: async () => [{ kind: "audiooutput", deviceId: "spk-1", label: "Speaker" }],
        getUserMedia: async () => { throw new Error("must not be called") },
      },
    },
  })
  const driver = createBrowserLiveAudioDriver()
  await assert.rejects(
    driver.startUplink(() => {}),
    (err: Error) => err.message === "No microphone found. Connect one and try again.",
  )

  // Phone viewport (always has a built-in microphone) -> "The microphone gives no sound. Press again to retry."
  Object.defineProperty(globalThis, "window", {
    configurable: true,
    value: { matchMedia: () => ({ matches: true }) },
  })
  await assert.rejects(
    driver.startUplink(() => {}),
    (err: Error) => err.message === "The microphone gives no sound. Press again to retry.",
  )

  // Permission denied -> plain-English settings hint, never raw "denied".
  Object.defineProperty(globalThis, "navigator", {
    configurable: true,
    value: {
      mediaDevices: {
        enumerateDevices: async () => [{ kind: "audioinput", deviceId: "hw-1", label: "Mic" }],
        getUserMedia: async () => { throw Object.assign(new Error("denied"), { name: "NotAllowedError" }) },
      },
    },
  })
  await assert.rejects(
    driver.startUplink(() => {}),
    (err: Error) => /microphone is blocked/i.test(err.message) && err.message !== "denied",
  )
})

test("Row 1248: browser live audio keeps Chrome AEC+NS on with AGC off, no downlink ScriptProcessor tap, and no second-stage mic attenuation", async () => {
  const prevNavigator = globalThis.navigator
  const prevAudioContext = (globalThis as { AudioContext?: unknown }).AudioContext

  let capturedConstraints: MediaStreamConstraints | null = null
  let downlinkScriptProcessors = 0
  type AudioProcHandler = (ev: { inputBuffer: { getChannelData(ch: number): Float32Array } }) => void
  let uplinkHandler: AudioProcHandler | null = null
  let stopTrackCalls = 0
  let audioCtxCalls = 0

  class FakeAudioContext {
    sampleRate = 48_000
    state = "running"
    currentTime = 0
    destination = { kind: "destination" }
    readonly index: number
    constructor(opts?: { sampleRate?: number }) {
      audioCtxCalls += 1
      this.index = audioCtxCalls
      if (opts?.sampleRate) this.sampleRate = opts.sampleRate
    }
    resume() { return Promise.resolve() }
    close() { return Promise.resolve() }
    createGain() { return { gain: { value: 1 }, connect() {}, disconnect() {} } }
    createBuffer(_ch: number, len: number, sr: number) {
      return { duration: len / sr, copyToChannel() {} }
    }
    createBufferSource() {
      return { buffer: null, connect() {}, start() {} }
    }
    createMediaStreamSource() {
      return { connect() {}, disconnect() {} }
    }
    createScriptProcessor(_size: number) {
      if (this.index === 1) downlinkScriptProcessors += 1
      const node = {
        onaudioprocess: null as ((ev: { inputBuffer: { getChannelData(ch: number): Float32Array } }) => void) | null,
        connect() {},
        disconnect() {},
      }
      if (this.index >= 2) {
        queueMicrotask(() => { uplinkHandler = node.onaudioprocess })
      }
      return node
    }
  }

  Object.defineProperty(globalThis, "navigator", {
    configurable: true,
    value: {
      mediaDevices: {
        async getUserMedia(constraints: MediaStreamConstraints) {
          capturedConstraints = constraints
          return {
            getTracks() {
              return [{ stop() { stopTrackCalls += 1 } }]
            },
          } as unknown as MediaStream
        },
      },
    },
  })
  ;(globalThis as { AudioContext?: unknown }).AudioContext = FakeAudioContext

  try {
    const driver = createBrowserLiveAudioDriver()
    const downlink = driver.startDownlink(24_000)
    downlink.playFrame(new Float32Array(480).fill(0.2), 24_000)
    assert.equal(downlinkScriptProcessors, 0, "downlink must connect directly to destination with no ScriptProcessorNode tap")

    const received: Float32Array[] = []
    const uplink = await driver.startUplink((chunk) => {
      received.push(chunk)
    })
    await Promise.resolve()

    assert.deepEqual(capturedConstraints, {
      audio: {
        echoCancellation: true,
        noiseSuppression: true,
        autoGainControl: false,
        channelCount: 1,
      },
    })

    // Deliver a soft -40 dBFS sine wave on uplink while downlink is active: must pass straight through untouched
    const handler = uplinkHandler as AudioProcHandler | null
    assert.ok(handler, "uplink handler must be attached")
    const voice = new Float32Array(1024)
    for (let i = 0; i < voice.length; i++) voice[i] = 0.01 * Math.sin((2 * Math.PI * 300 * i) / 48_000)
    handler({ inputBuffer: { getChannelData: () => voice } })
    assert.equal(received.length, 1, "uplink chunk must be emitted immediately without block buffering or second-stage suppression")
    let maxDiff = 0
    for (let i = 0; i < voice.length; i++) maxDiff = Math.max(maxDiff, Math.abs(received[0]![i]! - voice[i]!))
    assert.ok(maxDiff < 1e-6, `uplink audio must pass untouched (maxDiff=${maxDiff})`)

    uplink.stop()
    downlink.stop()
    assert.equal(stopTrackCalls, 1)
  } finally {
    Object.defineProperty(globalThis, "navigator", { configurable: true, value: prevNavigator })
    ;(globalThis as { AudioContext?: unknown }).AudioContext = prevAudioContext
  }
})
