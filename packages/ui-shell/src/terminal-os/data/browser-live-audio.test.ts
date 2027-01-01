// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { mkdtemp, readFile, rm } from "node:fs/promises"
import { tmpdir } from "node:os"
import { basename, join } from "node:path"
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
      queueMicrotask(() => { uplinkHandler = node.onaudioprocess })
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

test("Row 1248: browser live audio prefers AudioWorklet capture from a static same-origin asset (never blob:) and cleans up port/nodes on stop", async () => {
  const prevNavigator = globalThis.navigator
  const prevAudioContext = (globalThis as { AudioContext?: unknown }).AudioContext
  const prevWorkletNode = (globalThis as { AudioWorkletNode?: unknown }).AudioWorkletNode
  const prevWorkletUrl = (globalThis as { __CHARIOX_LIVE_AUDIO_WORKLET_URL__?: unknown }).__CHARIOX_LIVE_AUDIO_WORKLET_URL__

  const loadedWorkletUrls: string[] = []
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
      async addModule(url: string) { loadedWorkletUrls.push(url) },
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
  ;(globalThis as { __CHARIOX_LIVE_AUDIO_WORKLET_URL__?: unknown }).__CHARIOX_LIVE_AUDIO_WORKLET_URL__ = "/assets/live-audio-worklet.test.js"

  try {
    const driver = createBrowserLiveAudioDriver()
    const chunks: Float32Array[] = []
    const uplink = await driver.startUplink(frame => { chunks.push(frame) })

    assert.deepEqual(loadedWorkletUrls, ["/assets/live-audio-worklet.test.js"], "AudioWorklet must load from static same-origin asset URL")
    assert.equal(loadedWorkletUrls.some(url => url.startsWith("blob:")), false, "AudioWorklet must never use blob: URLs blocked by script-src 'self'")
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
    if (prevWorkletUrl === undefined) delete (globalThis as { __CHARIOX_LIVE_AUDIO_WORKLET_URL__?: unknown }).__CHARIOX_LIVE_AUDIO_WORKLET_URL__
    else (globalThis as { __CHARIOX_LIVE_AUDIO_WORKLET_URL__?: unknown }).__CHARIOX_LIVE_AUDIO_WORKLET_URL__ = prevWorkletUrl
  }
})

test("buildShellAssets emits live-audio-worklet as a static asset for standalone and hosted shells without blob URLs", async () => {
  const source = await readFile(new URL("../../../src/terminal-os/data/browser-live-audio.ts", import.meta.url), "utf8")
  assert.doesNotMatch(source, /URL\.createObjectURL|new Blob\(/, "browser-live-audio must not load AudioWorklet via blob: URL")

  const { buildShellAssets } = await import(new URL("../../../build.mjs", import.meta.url).href)
  for (const standalone of [false, true]) {
    const dir = await mkdtemp(join(tmpdir(), "chariox-worklet-asset-"))
    try {
      const { define } = await buildShellAssets(dir, { standalone })
      const definedUrl = JSON.parse(define.__CHARIOX_LIVE_AUDIO_WORKLET_URL__) as string
      assert.match(definedUrl, standalone ? /^\.\/assets\/live-audio-worklet\.[0-9a-f]{16}\.js$/ : /^\/assets\/live-audio-worklet\.[0-9a-f]{16}\.js$/)
      const emitted = await readFile(join(dir, basename(definedUrl)), "utf8")
      assert.match(emitted, /registerProcessor\(["']chariox-live-capture["']/, "emitted worklet asset must register chariox-live-capture")
    } finally {
      await rm(dir, { recursive: true, force: true })
    }
  }
})

test("browser live audio logs the failure reason before falling back to ScriptProcessorNode", async () => {
  const prevNavigator = globalThis.navigator
  const prevAudioContext = (globalThis as { AudioContext?: unknown }).AudioContext
  const prevWorkletNode = (globalThis as { AudioWorkletNode?: unknown }).AudioWorkletNode
  const prevWorkletUrl = (globalThis as { __CHARIOX_LIVE_AUDIO_WORKLET_URL__?: unknown }).__CHARIOX_LIVE_AUDIO_WORKLET_URL__
  const prevConsoleError = console.error

  const logged: unknown[][] = []
  let scriptProcessorsCreated = 0
  console.error = (...args: unknown[]) => { logged.push(args) }

  class FailingWorkletAudioContext {
    sampleRate = 48_000
    state = "running"
    destination = {}
    audioWorklet = {
      async addModule() { throw new Error("worklet fetch failed: 404") },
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
    value: { mediaDevices: { async getUserMedia() { return { getTracks: () => [{ stop() {} }] } as unknown as MediaStream } } },
  })
  ;(globalThis as { AudioContext?: unknown }).AudioContext = FailingWorkletAudioContext
  ;(globalThis as { AudioWorkletNode?: unknown }).AudioWorkletNode = class {}
  ;(globalThis as { __CHARIOX_LIVE_AUDIO_WORKLET_URL__?: unknown }).__CHARIOX_LIVE_AUDIO_WORKLET_URL__ = "/assets/live-audio-worklet.missing.js"

  try {
    const driver = createBrowserLiveAudioDriver()
    const uplink = await driver.startUplink(() => {})
    assert.equal(scriptProcessorsCreated, 1, "falls back to ScriptProcessorNode when addModule rejects")
    assert.ok(
      logged.some(args => String(args[0]).includes("voice.live-audio-worklet") && String(args[1]).includes("worklet fetch failed: 404")),
      `fallback must log the worklet failure reason (logged: ${JSON.stringify(logged)})`,
    )
    uplink.stop()
  } finally {
    console.error = prevConsoleError
    Object.defineProperty(globalThis, "navigator", { configurable: true, value: prevNavigator })
    ;(globalThis as { AudioContext?: unknown }).AudioContext = prevAudioContext
    ;(globalThis as { AudioWorkletNode?: unknown }).AudioWorkletNode = prevWorkletNode
    if (prevWorkletUrl === undefined) delete (globalThis as { __CHARIOX_LIVE_AUDIO_WORKLET_URL__?: unknown }).__CHARIOX_LIVE_AUDIO_WORKLET_URL__
    else (globalThis as { __CHARIOX_LIVE_AUDIO_WORKLET_URL__?: unknown }).__CHARIOX_LIVE_AUDIO_WORKLET_URL__ = prevWorkletUrl
  }
})

test("Talk downlink plays 3x/4x/10x burst audio and 30 s answers strictly back-to-back without foldback, restarts only on empty queue, and halts every queued node on stop()", () => {
  const prevAudioContext = (globalThis as { AudioContext?: unknown }).AudioContext

  interface ScheduledNode {
    readonly start: number
    readonly end: number
    stopped: boolean
    disconnected: boolean
    onended: (() => void) | null
  }
  const contexts: FakePlayContext[] = []

  class FakePlayContext {
    sampleRate = 48_000
    state = "running"
    currentTime = 0
    closed = false
    destination = { kind: "destination" }
    readonly nodes: ScheduledNode[] = []
    constructor() { contexts.push(this) }
    resume() { return Promise.resolve() }
    close() { this.closed = true; this.state = "closed"; return Promise.resolve() }
    createGain() { return { gain: { value: 1 }, connect() {}, disconnect() {} } }
    createBuffer(_ch: number, len: number, sr: number) {
      return { duration: len / sr, copyToChannel() {} }
    }
    createBufferSource() {
      const ctx = this
      const rec: ScheduledNode = { start: -1, end: -1, stopped: false, disconnected: false, onended: null }
      const node = {
        buffer: null as { duration: number } | null,
        get onended() { return rec.onended },
        set onended(fn: (() => void) | null) { rec.onended = fn },
        connect() {},
        disconnect() { rec.disconnected = true },
        start(when = 0) {
          ;(rec as { start: number }).start = when
          ;(rec as { end: number }).end = when + (node.buffer?.duration ?? 0)
          ctx.nodes.push(rec)
        },
        stop() { rec.stopped = true },
      }
      return node
    }
  }

  ;(globalThis as { AudioContext?: unknown }).AudioContext = FakePlayContext
  try {
    const driver = createBrowserLiveAudioDriver()

    // 1. 1x, 2x, 3x, 4x, 8x, and 10x bursts (2.5 s each), phone2's 260-char (~15 s) answer at 4x,
    //    and a 30 s long answer at 10x: strictly sequential, zero overlap, full length preserved.
    for (const [speed, totalSec] of [[1, 2.5], [2, 2.5], [3, 2.5], [4, 2.5], [8, 2.5], [10, 2.5], [4, 15], [10, 30]] as const) {
      const downlink = driver.startDownlink(24_000)
      const ctx = contexts.at(-1)!
      const chunkSamples = 2_400 // 100 ms @ 24 kHz
      const chunks = Math.round(totalSec / 0.1)
      for (let i = 0; i < chunks; i++) {
        ctx.currentTime = (i * 0.1) / speed
        // Retire already-finished nodes as real WebAudio fires onended.
        for (const n of ctx.nodes) {
          if (!n.disconnected && n.end <= ctx.currentTime) n.onended?.()
        }
        downlink.playFrame(new Float32Array(chunkSamples).fill(0.4), 24_000)
      }
      assert.equal(ctx.nodes.length, chunks, `speed=${speed}x total=${totalSec}s scheduled all chunks`)
      for (let i = 1; i < ctx.nodes.length; i++) {
        assert.ok(
          ctx.nodes[i]!.start >= ctx.nodes[i - 1]!.end - 1e-6,
          `speed=${speed}x total=${totalSec}s chunk ${i} overlapped previous: start=${ctx.nodes[i]!.start} prevEnd=${ctx.nodes[i - 1]!.end}`,
        )
      }
      const span = ctx.nodes.at(-1)!.end - ctx.nodes[0]!.start
      assert.ok(Math.abs(span - totalSec) < 1e-3, `speed=${speed}x total=${totalSec}s full span=${span}`)
      // Mid-queue stop() immediately halts every still-queued node and closes the context.
      downlink.stop()
      assert.equal(ctx.closed, true)
      const stillQueued = ctx.nodes.filter(n => n.end > ctx.currentTime)
      if (speed > 1) {
        assert.ok(stillQueued.length > 0, "expected still-queued nodes at stop time")
      }
      assert.ok(stillQueued.every(n => n.stopped && n.disconnected), "stop() must halt and disconnect every queued source node")
      // No late frame plays after stop().
      const countAfterStop = ctx.nodes.length
      downlink.playFrame(new Float32Array(chunkSamples).fill(0.4), 24_000)
      assert.equal(ctx.nodes.length, countAfterStop)
    }

    // 1b. 0.5 s audio-clock stall mid-burst (e.g. sound-server hiccup) still schedules sequentially with zero foldback.
    {
      const downlink = driver.startDownlink(24_000)
      const ctx = contexts.at(-1)!
      for (let i = 0; i < 20; i++) {
        const wall = i * 0.025
        // Freeze ctx.currentTime for 0.5 s after 0.1 s
        ctx.currentTime = wall < 0.1 ? wall : wall < 0.6 ? 0.1 : wall - 0.5
        downlink.playFrame(new Float32Array(2_400).fill(0.4), 24_000)
      }
      for (let i = 1; i < ctx.nodes.length; i++) {
        assert.ok(ctx.nodes[i]!.start >= ctx.nodes[i - 1]!.end - 1e-6, "0.5 s clock stall must never fold back")
      }
      assert.ok(Math.abs((ctx.nodes.at(-1)!.end - ctx.nodes[0]!.start) - 2.0) < 1e-3)
      downlink.stop()
    }

    // 2. Second answer right after the first (while still queued -> back-to-back; after queue drains -> restarts clock anew).
    const downlink = driver.startDownlink(24_000)
    const ctx = contexts.at(-1)!
    for (let i = 0; i < 6; i++) {
      ctx.currentTime = i * 0.025
      downlink.playFrame(new Float32Array(2_400).fill(0.3), 24_000)
    }
    const firstEnd = ctx.nodes.at(-1)!.end
    // Second answer starts while first still has audio queued -> appends seamlessly right at firstEnd.
    ctx.currentTime = 0.2
    downlink.playFrame(new Float32Array(2_400).fill(0.3), 24_000)
    assert.ok(Math.abs(ctx.nodes.at(-1)!.start - firstEnd) < 1e-6, "back-to-back answer appends to queued tail")
    // After queue fully drains, empty queue starts the clock anew at currentTime + 0.04 s.
    ctx.currentTime = ctx.nodes.at(-1)!.end + 1.5
    downlink.playFrame(new Float32Array(2_400).fill(0.3), 24_000)
    assert.ok(Math.abs(ctx.nodes.at(-1)!.start - (ctx.currentTime + 0.04)) < 1e-6, "empty queue restarts clock with 40 ms jitter lead")
    downlink.stop()
  } finally {
    ;(globalThis as { AudioContext?: unknown }).AudioContext = prevAudioContext
  }
})

test("Remote call downlink bounds latency with maxQueueSecs by skipping excess frames without overlapping voices", () => {
  const prevAudioContext = (globalThis as { AudioContext?: unknown }).AudioContext
  const starts: { start: number; end: number }[] = []
  let fakeNow = 0

  class FakeCallContext {
    sampleRate = 48_000
    state = "running"
    get currentTime() { return fakeNow }
    destination = { kind: "destination" }
    resume() { return Promise.resolve() }
    close() { this.state = "closed"; return Promise.resolve() }
    createGain() { return { gain: { value: 1 }, connect() {}, disconnect() {} } }
    createBuffer(_ch: number, len: number, sr: number) { return { duration: len / sr, copyToChannel() {} } }
    createBufferSource() {
      const node = {
        buffer: null as { duration: number } | null,
        onended: null as (() => void) | null,
        connect() {},
        disconnect() {},
        stop() {},
        start(when = 0) { starts.push({ start: when, end: when + (node.buffer?.duration ?? 0) }) },
      }
      return node
    }
  }

  ;(globalThis as { AudioContext?: unknown }).AudioContext = FakeCallContext
  try {
    const driver = createBrowserLiveAudioDriver()
    const downlink = driver.startDownlink(16_000, { maxQueueSecs: 0.25 })
    // Network stall dumps 20 x 40 ms (800 ms) of cellular frames at t=0.
    for (let i = 0; i < 20; i++) {
      downlink.playFrame(new Float32Array(640).fill(0.25), 16_000)
    }
    assert.ok(starts.length < 20, "excess stale call frames must be skipped so delay stays bounded")
    assert.ok(starts.at(-1)!.end - fakeNow <= 0.35, `queued call lag must stay bounded (got ${starts.at(-1)!.end - fakeNow}s)`)
    for (let i = 1; i < starts.length; i++) {
      assert.ok(starts[i]!.start >= starts[i - 1]!.end - 1e-6, "bounded call downlink must never overlap frames")
    }
    // Once playout catches up, live frames resume smoothly.
    fakeNow = starts.at(-1)!.end + 0.05
    const beforeResume = starts.length
    downlink.playFrame(new Float32Array(640).fill(0.25), 16_000)
    assert.equal(starts.length, beforeResume + 1)
    assert.ok(Math.abs(starts.at(-1)!.start - (fakeNow + 0.04)) < 1e-6)
    downlink.stop()
  } finally {
    ;(globalThis as { AudioContext?: unknown }).AudioContext = prevAudioContext
  }
})

test("row 2441: startUplink surfaces plain-English dictation messages instead of raw DictationRecorderError tokens", async t => {
  const originalNavigator = Object.getOwnPropertyDescriptor(globalThis, "navigator")
  t.after(() => {
    if (originalNavigator) Object.defineProperty(globalThis, "navigator", originalNavigator)
    else delete (globalThis as Record<string, unknown>).navigator
  })

  // Zero real microphones -> plain-English "No microphone found." message, never "microphoneUnavailable".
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

test("row 2530: Talk startUplink hot-swaps from opaque Linux default Chrome AUDIO_FAKE beep to concrete[0] without sending beep frames", async t => {
  const originalNavigator = Object.getOwnPropertyDescriptor(globalThis, "navigator")
  const prevAudioContext = (globalThis as { AudioContext?: unknown }).AudioContext
  t.after(() => {
    if (originalNavigator) Object.defineProperty(globalThis, "navigator", originalNavigator)
    else delete (globalThis as Record<string, unknown>).navigator
    ;(globalThis as { AudioContext?: unknown }).AudioContext = prevAudioContext
  })

  const sr = 16_000
  let defaultStopped = 0
  let concreteStopped = 0
  const gumRequests: unknown[] = []
  const attachedStreams: string[] = []
  const defaultStream = {
    id: "talk-default-fake",
    getTracks: () => [{ label: "Default", getSettings: () => ({ deviceId: "default" }), stop: () => { defaultStopped += 1 } }],
    getAudioTracks: () => [{ label: "Default", getSettings: () => ({ deviceId: "default" }), stop: () => { defaultStopped += 1 } }],
  } as unknown as MediaStream
  const concreteStream = {
    id: "talk-concrete-first",
    getTracks: () => [{ label: "First Mic", getSettings: () => ({ deviceId: "hw-first" }), stop: () => { concreteStopped += 1 } }],
    getAudioTracks: () => [{ label: "First Mic", getSettings: () => ({ deviceId: "hw-first" }), stop: () => { concreteStopped += 1 } }],
  } as unknown as MediaStream

  let proc: { onaudioprocess: ((ev: { inputBuffer: { getChannelData: (c: number) => Float32Array } }) => void) | null } | null = null
  class FakeCtx {
    state = "running"
    sampleRate = sr
    destination = {}
    resume() { return Promise.resolve() }
    close() { return Promise.resolve() }
    createGain() { return { gain: { value: 1 }, connect() {}, disconnect() {} } }
    createMediaStreamSource(stream: MediaStream) {
      attachedStreams.push((stream as unknown as { id: string }).id)
      return { connect() {}, disconnect() {} }
    }
    createScriptProcessor() {
      proc = { onaudioprocess: null }
      return Object.assign(proc, { connect() {}, disconnect() {} })
    }
  }

  Object.defineProperty(globalThis, "navigator", {
    configurable: true,
    value: {
      mediaDevices: {
        enumerateDevices: async () => [
          { kind: "audioinput", deviceId: "default", groupId: "grp-default-hash", label: "Default" },
          { kind: "audioinput", deviceId: "hw-first", groupId: "grp-first", label: "First Mic" },
          { kind: "audioinput", deviceId: "hw-second", groupId: "grp-second", label: "Second Mic" },
        ],
        getUserMedia: async (constraints: MediaStreamConstraints) => {
          const id = (constraints.audio as MediaTrackConstraints).deviceId ?? null
          gumRequests.push(id)
          return id === null ? defaultStream : concreteStream
        },
      },
    },
  })
  ;(globalThis as { AudioContext?: unknown }).AudioContext = FakeCtx

  const sent: Float32Array[] = []
  const driver = createBrowserLiveAudioDriver()
  const uplink = await driver.startUplink(chunk => sent.push(chunk))

  // Feed 1300ms of Chrome AUDIO_FAKE 500ms 325Hz beep.
  const fakeBuf = new Float32Array(Math.round((sr * 1300) / 1000))
  for (const startMs of [480, 980]) {
    const s0 = Math.round((sr * startMs) / 1000)
    const s1 = Math.round((sr * (startMs + 100)) / 1000)
    for (let i = s0; i < s1; i++) fakeBuf[i] = 0.55 * Math.sin((2 * Math.PI * 325 * (i - s0)) / sr)
  }
  for (let off = 0; off + 320 <= fakeBuf.length; off += 320) {
    proc!.onaudioprocess!({ inputBuffer: { getChannelData: () => fakeBuf.subarray(off, off + 320) } })
  }
  await new Promise(resolve => setTimeout(resolve, 20))

  assert.equal(defaultStopped, 1, "Talk must stop fake default stream on Chrome AUDIO_FAKE beep")
  assert.deepEqual(gumRequests, [null, { exact: "hw-first" }], "Talk must fall back to concrete[0]")
  assert.deepEqual(attachedStreams, ["talk-default-fake", "talk-concrete-first"])
  assert.equal(sent.length, 0, "Talk must never transmit Chrome fake beep frames")

  // Real audio from concrete[0] must flow after fallback.
  const realTone = makeTone(320, 0.25, 880, sr)
  proc!.onaudioprocess!({ inputBuffer: { getChannelData: () => realTone } })
  assert.equal(sent.length, 1, "Talk must emit real mic audio after switching to concrete[0]")

  uplink.stop()
  assert.equal(concreteStopped, 1)
})

test("Row 2521: live Talk shares one output AudioContext across downlink and uplink and closes it only after both stop", async t => {
  const originalNavigator = Object.getOwnPropertyDescriptor(globalThis, "navigator")
  const prevAudioContext = (globalThis as { AudioContext?: unknown }).AudioContext
  t.after(() => {
    if (originalNavigator) Object.defineProperty(globalThis, "navigator", originalNavigator)
    else delete (globalThis as Record<string, unknown>).navigator
    ;(globalThis as { AudioContext?: unknown }).AudioContext = prevAudioContext
  })

  let nextCtxId = 0
  let closeCalls = 0
  let micTrackStopped = 0
  let proc: { onaudioprocess: ((e: { inputBuffer: { getChannelData: () => Float32Array } }) => void) | null } | null = null
  const connectedCtxIds = new Set<number>()
  const gainsToDestination: Array<{ readonly gain: { value: number }; readonly sources: number }> = []
  class FakeOutputTrackingCtx {
    readonly id = ++nextCtxId
    state = "running"
    sampleRate = 48_000
    currentTime = 0
    readonly destination = { ctxId: this.id }
    resume() { return Promise.resolve() }
    close() {
      this.state = "closed"
      closeCalls += 1
      return Promise.resolve()
    }
    createGain() {
      const destRef = this.destination
      const id = this.id
      const node = {
        gain: { value: 1 },
        sources: 0,
        connect(target: unknown) {
          if (target === destRef) {
            connectedCtxIds.add(id)
            gainsToDestination.push(node)
          }
        },
        disconnect() {},
      }
      return node
    }
    createBuffer(_ch: number, len: number, sr: number) { return { duration: len / sr, copyToChannel() {} } }
    createBufferSource() {
      return {
        buffer: null,
        onended: null,
        connect(target: unknown) {
          const bus = target as { sources?: number } | null
          if (bus && typeof bus.sources === "number") bus.sources += 1
        },
        disconnect() {},
        stop() {},
        start() {},
      }
    }
    createMediaStreamSource() { return { connect() {}, disconnect() {} } }
    createScriptProcessor() {
      proc = { onaudioprocess: null }
      return Object.assign(proc, { connect() {}, disconnect() {} })
    }
  }

  const micStream = {
    getTracks: () => [{ label: "Mic", getSettings: () => ({ deviceId: "hw-1" }), stop() { micTrackStopped += 1 } }],
    getAudioTracks: () => [{ label: "Mic", getSettings: () => ({ deviceId: "hw-1" }), stop() { micTrackStopped += 1 } }],
  } as unknown as MediaStream

  Object.defineProperty(globalThis, "navigator", {
    configurable: true,
    value: {
      mediaDevices: {
        enumerateDevices: async () => [{ kind: "audioinput", deviceId: "hw-1", groupId: "g1", label: "Mic" }],
        getUserMedia: async () => micStream,
      },
    },
  })
  ;(globalThis as { AudioContext?: unknown }).AudioContext = FakeOutputTrackingCtx

  let receivedChunks = 0
  const driver = createBrowserLiveAudioDriver()
  const downlink = driver.startDownlink(24_000)
  const uplink = await driver.startUplink(() => { receivedChunks += 1 })
  try {
    assert.ok(
      connectedCtxIds.size <= 1,
      `live Talk opened ${connectedCtxIds.size} simultaneous output AudioContexts connected to destination`,
    )
    assert.equal(nextCtxId, 1, "downlink and uplink must share one AudioContext")
    // Reply plays straight into the shared destination bus at unity gain (AEC playback reference),
    // while uplink's sink gain stays muted at 0 so mic audio never contaminates the AEC reference.
    downlink.playFrame(new Float32Array([0.2, -0.2, 0.2, -0.2]), 24_000)
    assert.equal(
      gainsToDestination.filter(g => g.gain.value === 1 && g.sources === 1).length,
      1,
      "downlink reply must drive the shared destination at unity gain for AEC reference",
    )
    assert.equal(
      gainsToDestination.filter(g => g.gain.value === 0).length,
      1,
      "uplink sink gain must remain muted at 0 on the shared destination",
    )
    // Stopping downlink (e.g. toggling speaker off mid-Talk) must keep the shared context and mic alive.
    downlink.stop()
    assert.equal(closeCalls, 0, "stopping downlink while uplink is active must not close shared AudioContext")
    assert.equal(micTrackStopped, 0, "stopping downlink must not stop the microphone track")
    const liveMicFrame = new Float32Array(320).fill(0.2)
    proc!.onaudioprocess!({ inputBuffer: { getChannelData: () => liveMicFrame } })
    assert.equal(receivedChunks, 1, "microphone uplink must keep delivering chunks after downlink stops")
  } finally {
    uplink.stop()
    downlink.stop()
  }
  assert.equal(micTrackStopped, 1, "microphone track stops once uplink stops")
  assert.equal(closeCalls, 1, "shared AudioContext closes once both downlink and uplink stop")
})
