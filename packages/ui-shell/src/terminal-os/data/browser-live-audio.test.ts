// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { createBrowserLiveAudioDriver } from "./browser-live-audio.js"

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
