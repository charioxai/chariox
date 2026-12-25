// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { createBrowserLiveAudioDriver } from "./browser-live-audio.js"

function makeTone(len: number, amp: number, freqHz = 300, sr = 48_000): Float32Array {
  const buf = new Float32Array(len)
  for (let i = 0; i < len; i++) buf[i] = amp * Math.sin((2 * Math.PI * freqHz * i) / sr)
  return buf
}

function rmsDb(buf: Float32Array): number {
  let sq = 0
  for (let i = 0; i < buf.length; i++) sq += buf[i]! * buf[i]!
  const r = Math.sqrt(sq / Math.max(1, buf.length))
  return r > 1e-7 ? 20 * Math.log10(r) : -120
}

test("Row 1248: browser live audio keeps Chrome AEC+NS on with AGC off, no downlink ScriptProcessor tap, persistent downlink AudioContext on flush, and speech-gated uplink leveling", async () => {
  const prevNavigator = globalThis.navigator
  const prevAudioContext = (globalThis as { AudioContext?: unknown }).AudioContext

  let capturedConstraints: MediaStreamConstraints | null = null
  let downlinkScriptProcessors = 0
  let downlinkCtxCloses = 0
  let sourceStops = 0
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
    close() {
      if (this.index === 1) downlinkCtxCloses += 1
      return Promise.resolve()
    }
    createGain() { return { gain: { value: 1 }, connect() {}, disconnect() {} } }
    createBuffer(_ch: number, len: number, sr: number) {
      return { duration: len / sr, copyToChannel() {} }
    }
    createBufferSource() {
      return {
        buffer: null,
        onended: null as (() => void) | null,
        connect() {},
        disconnect() {},
        start() {},
        stop() { sourceStops += 1 },
      }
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
    // Audible far-end frame marks downlink active so remaining echo is never boosted.
    downlink.playFrame(makeTone(480, 0.2, 400, 24_000), 24_000)
    assert.equal(downlinkScriptProcessors, 0, "downlink must connect directly to destination with no ScriptProcessorNode tap")

    const received: Float32Array[] = []
    const uplink = await driver.startUplink(chunk => {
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

    const handler = uplinkHandler as AudioProcHandler | null
    assert.ok(handler, "uplink handler must be attached")

    // While downlink is active, residual echo (-40 dBFS) must pass through with ZERO boost.
    const echo = makeTone(1024, 0.014, 300, 48_000)
    for (let i = 0; i < 6; i++) handler({ inputBuffer: { getChannelData: () => echo } })
    const echoInDb = rmsDb(echo)
    const echoOutDb = rmsDb(received[received.length - 1]!)
    assert.ok(echoOutDb <= echoInDb + 0.1, `downlink echo must never be boosted (in=${echoInDb.toFixed(1)}, out=${echoOutDb.toFixed(1)})`)

    // flush() stops queued playback immediately without closing the downlink AudioContext.
    downlink.flush?.()
    assert.equal(sourceStops, 1, "flush must stop scheduled buffer sources")
    assert.equal(downlinkCtxCloses, 0, "flush must keep hardware AudioContext open for AEC delay lock")

    // After echo tail expires, quiet voice (-42 dBFS) lifts smoothly toward -26 dBFS, while silence stays unboosted.
    await new Promise(resolve => setTimeout(resolve, 340))
    const silence = makeTone(1024, 0.00005, 300, 48_000)
    handler({ inputBuffer: { getChannelData: () => silence } })
    const silenceOutDb = rmsDb(received[received.length - 1]!)
    assert.ok(silenceOutDb <= rmsDb(silence) + 0.2, `silence must remain unboosted (out=${silenceOutDb.toFixed(1)})`)

    const quietVoice = makeTone(1024, 0.011, 320, 48_000) // ~ -42 dBFS RMS
    for (let i = 0; i < 20; i++) handler({ inputBuffer: { getChannelData: () => quietVoice } })
    const quietOutDb = rmsDb(received[received.length - 1]!)
    assert.ok(quietOutDb >= -26.5 && quietOutDb <= -20.5, `quiet voice must lift near target when downlink is silent (got ${quietOutDb.toFixed(1)})`)

    uplink.stop()
    downlink.stop()
    assert.equal(downlinkCtxCloses, 1, "final stop closes downlink AudioContext")
    assert.equal(stopTrackCalls, 1)
  } finally {
    Object.defineProperty(globalThis, "navigator", { configurable: true, value: prevNavigator })
    ;(globalThis as { AudioContext?: unknown }).AudioContext = prevAudioContext
  }
})

test("Row 1248: browser live audio prefers AudioWorklet capture when available and cleans up port/nodes on stop", async () => {
  const prevNavigator = globalThis.navigator
  const prevAudioContext = (globalThis as { AudioContext?: unknown }).AudioContext
  const prevWorkletNode = (globalThis as { AudioWorkletNode?: unknown }).AudioWorkletNode

  let workletModulesAdded = 0
  let scriptProcessorsCreated = 0
  let portOnMessage: ((ev: { data: unknown }) => void) | null = null
  let workletDisconnected = 0

  class FakeAudioWorkletNode {
    port = {
      set onmessage(fn: ((ev: { data: unknown }) => void) | null) { portOnMessage = fn },
      get onmessage() { return portOnMessage },
    }
    connect() {}
    disconnect() { workletDisconnected += 1 }
  }

  class FakeWorkletAudioContext {
    sampleRate = 48_000
    state = "running"
    destination = {}
    audioWorklet = {
      async addModule() { workletModulesAdded += 1 },
    }
    resume() { return Promise.resolve() }
    close() { return Promise.resolve() }
    createGain() { return { gain: { value: 1 }, connect() {}, disconnect() {} } }
    createMediaStreamSource() { return { connect() {}, disconnect() {} } }
    createScriptProcessor() {
      scriptProcessorsCreated += 1
      return { onaudioprocess: null, connect() {}, disconnect() {} }
    }
  }

  Object.defineProperty(globalThis, "navigator", {
    configurable: true,
    value: {
      mediaDevices: {
        async getUserMedia() {
          return { getTracks: () => [{ stop() {} }] } as unknown as MediaStream
        },
      },
    },
  })
  ;(globalThis as { AudioContext?: unknown }).AudioContext = FakeWorkletAudioContext
  ;(globalThis as { AudioWorkletNode?: unknown }).AudioWorkletNode = FakeAudioWorkletNode

  try {
    const driver = createBrowserLiveAudioDriver()
    const chunks: Float32Array[] = []
    const uplink = await driver.startUplink(frame => { chunks.push(frame) })

    assert.equal(workletModulesAdded, 1, "AudioWorklet module must be loaded")
    assert.equal(scriptProcessorsCreated, 0, "ScriptProcessorNode must not be created when AudioWorklet succeeds")
    assert.ok(portOnMessage, "worklet message handler must be registered")

    const frame = makeTone(512, 0.08, 300, 48_000)
    ;(portOnMessage as (ev: { data: unknown }) => void)({ data: frame })
    assert.equal(chunks.length, 1, "AudioWorklet frame must be forwarded")

    uplink.stop()
    assert.equal(portOnMessage, null, "stop clears worklet onmessage handler")
    assert.equal(workletDisconnected, 1, "stop disconnects worklet node")
  } finally {
    Object.defineProperty(globalThis, "navigator", { configurable: true, value: prevNavigator })
    ;(globalThis as { AudioContext?: unknown }).AudioContext = prevAudioContext
    ;(globalThis as { AudioWorkletNode?: unknown }).AudioWorkletNode = prevWorkletNode
  }
})
