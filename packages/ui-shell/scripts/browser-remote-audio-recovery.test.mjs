// Row 1347 / Row 1449: verify remote browser audio tears down dead `ended` feeds,
// recovers from transient capture ends with bounded backoff, handles synchronous
// `ended` snapshots without leaking watch subscriptions, falls back when
// AudioContext rejects an explicit sampleRate, and handles >2-channel interleaved PCM.
import test from "node:test"
import assert from "node:assert/strict"
import { createRequire } from "node:module"
import path from "node:path"
import { fileURLToPath } from "node:url"

const here = path.dirname(fileURLToPath(import.meta.url))
const root = path.resolve(here, "../../..")
const require = createRequire(import.meta.url)
const esbuild = require(process.env.ESBUILD_MODULE || "esbuild")

async function loadRemoteAudio() {
  const built = await esbuild.build({
    entryPoints: [path.join(root, "packages/ui-shell/src/kernel-browser/remote-browser-audio.ts")],
    bundle: true,
    write: false,
    format: "esm",
    platform: "neutral",
    target: "es2022",
    mainFields: ["module", "main"],
  })
  const code = built.outputFiles[0].text
  return import(`data:text/javascript;base64,${Buffer.from(code, "utf8").toString("base64")}`)
}

function makeController(initial) {
  const listeners = new Set()
  let state = initial
  return {
    get current() { return state.current },
    get tabs() { return state.tabs },
    subscribe(fn) {
      listeners.add(fn)
      return () => listeners.delete(fn)
    },
    set(next) {
      state = next
      for (const fn of [...listeners]) fn()
    },
  }
}

test("Row 1347: ended feed tears down dead watch and recovers transiently with bounded backoff", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const mod = await loadRemoteAudio()
  const controller = makeController({
    current: { generation: 1, tab: { tab_id: "tab-1", audible: true, muted: false } },
    tabs: [{ tab_id: "tab-1", audible: true, muted: false }],
  })

  const watches = []
  const watchKernelFeed = (_kernelId, _feed, params, watcher) => {
    const entry = { params, watcher, stopped: 0 }
    watches.push(entry)
    return () => { entry.stopped += 1 }
  }
  const players = []
  const createPlayer = () => {
    const player = { configured: [], frames: [], stopped: 0 }
    players.push(player)
    return {
      configure(cfg) { player.configured.push(cfg) },
      playFrame(frame) { player.frames.push(frame) },
      stop() { player.stopped += 1 },
    }
  }

  const attachment = mod.attachRemoteBrowserAudio({
    watchKernelFeed,
    kernelId: "kernel-ended-recovery",
    controller,
    focused: true,
    createPlayer,
  })
  try {
    assert.equal(watches.length, 1)
    watches[0].watcher.snapshot({
      kind: "ready",
      tab_id: "tab-1",
      generation: 1,
      subscription_id: "sub-1",
      codec: "opus",
      sample_rate_hz: 48000,
      channels: 2,
      frame_duration_us: 20000,
    })
    assert.equal(players.length, 1)

    // Transient capture end (e.g. offscreen restart / track end): must unwatch dead feed.
    watches[0].watcher.snapshot({ kind: "ended", reason: "capture_ended" })
    assert.equal(watches[0].stopped, 1, "dead feed watch must be torn down on ended")
    assert.equal(players[0].stopped, 1, "active player must be stopped on ended")

    // Unrelated controller update during backoff must not bypass backoff and hammer immediately.
    controller.set({
      current: { generation: 1, tab: { tab_id: "tab-1", audible: true, muted: false } },
      tabs: [{ tab_id: "tab-1", audible: true, muted: false }],
    })
    assert.equal(watches.length, 1, "backoff timer must prevent immediate re-subscribe storm")

    // After first backoff (500ms), coordinator re-subscribes cleanly.
    t.mock.timers.tick(500)
    assert.equal(watches.length, 2, "transient capture_ended must re-subscribe after backoff")

    // Delivering a real audio frame resets the retry budget.
    watches[1].watcher.snapshot({
      kind: "frame",
      seq: 1,
      timestamp_us: 20000,
      duration_us: 20000,
      codec: "opus",
      sample_rate_hz: 48000,
      channels: 2,
      data_base64: Buffer.from("opus").toString("base64"),
    })
    assert.equal(players[1].frames.length, 1)

    // Three consecutive ends without frames hit the retry cap and stop looping.
    watches[1].watcher.snapshot({ kind: "ended", reason: "capture_ended" })
    assert.equal(watches[1].stopped, 1)
    t.mock.timers.tick(500)
    assert.equal(watches.length, 3)

    watches[2].watcher.snapshot({ kind: "ended", reason: "capture_ended" })
    t.mock.timers.tick(1000)
    assert.equal(watches.length, 4)

    watches[3].watcher.snapshot({ kind: "ended", reason: "capture_ended" })
    t.mock.timers.tick(2000)
    assert.equal(watches.length, 5)

    // 4th end with no frames received exceeds max retries -> no 6th subscription.
    watches[4].watcher.snapshot({ kind: "ended", reason: "capture_ended" })
    assert.equal(watches[4].stopped, 1)
    t.mock.timers.tick(10_000)
    assert.equal(watches.length, 5, "bounded retry cap must stop looping on persistent failure")

    // Tab goes silent then audible again -> resets retry budget and subscribes immediately.
    controller.set({
      current: { generation: 1, tab: { tab_id: "tab-1", audible: false, muted: false } },
      tabs: [{ tab_id: "tab-1", audible: false, muted: false }],
    })
    controller.set({
      current: { generation: 1, tab: { tab_id: "tab-1", audible: true, muted: false } },
      tabs: [{ tab_id: "tab-1", audible: true, muted: false }],
    })
    assert.equal(watches.length, 6, "silence -> audible transition must reset retry budget")

    // Ending again schedules a retry timer; stopping the attachment cancels it cleanly.
    watches[5].watcher.snapshot({ kind: "ended", reason: "capture_ended" })
    attachment.stop()
    t.mock.timers.tick(10_000)
    assert.equal(watches.length, 6, "attachment.stop() must cancel pending ended retry timer")
  } finally {
    attachment.stop()
  }
})

test("Row 1347: synchronous ended snapshot unsubscribes returned stopFeed and non-retryable ended does not auto-retry", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const mod = await loadRemoteAudio()
  const controller = makeController({
    current: { generation: 1, tab: { tab_id: "tab-2", audible: true, muted: false } },
    tabs: [{ tab_id: "tab-2", audible: true, muted: false }],
  })

  let stopped = 0
  let watchCount = 0
  const watchKernelFeed = (_kernelId, _feed, _params, watcher) => {
    watchCount += 1
    watcher.snapshot({ kind: "ended", reason: "tab_closed" })
    return () => { stopped += 1 }
  }

  const attachment = mod.attachRemoteBrowserAudio({
    watchKernelFeed,
    kernelId: "kernel-sync-ended",
    controller,
    focused: true,
    createPlayer: () => ({ configure() {}, playFrame() {}, stop() {} }),
  })
  try {
    assert.equal(watchCount, 1)
    assert.equal(stopped, 1, "synchronous ended snapshot must still invoke returned stopFeed")
    t.mock.timers.tick(10_000)
    assert.equal(watchCount, 1, "tab_closed must not schedule automatic retries")
  } finally {
    attachment.stop()
  }
})

test("Row 1347: a refused feed stops its player, releases its watch once and can be watched again", async () => {
  const mod = await loadRemoteAudio()
  const controller = makeController({
    current: { generation: 1, tab: { tab_id: "tab-3", audible: true, muted: false } },
    tabs: [{ tab_id: "tab-3", audible: true, muted: false }],
  })
  const watches = []
  let refuseAtOnce = false
  let playersStopped = 0
  const attachment = mod.attachRemoteBrowserAudio({
    watchKernelFeed: (_kernelId, _feed, _params, watcher) => {
      const entry = { watcher, stopped: 0 }
      watches.push(entry)
      if (refuseAtOnce) watcher.refused()
      return () => { entry.stopped += 1 }
    },
    kernelId: "kernel-refused",
    controller,
    focused: true,
    createPlayer: () => ({ configure() {}, playFrame() {}, stop() { playersStopped += 1 } }),
  })
  try {
    watches[0].watcher.snapshot({ kind: "ready", tab_id: "tab-3", generation: 1, subscription_id: "sub-3" })
    watches[0].watcher.refused()
    watches[0].watcher.refused()
    assert.equal(playersStopped, 1)
    assert.equal(watches[0].stopped, 1)

    refuseAtOnce = true
    controller.set({ current: controller.current, tabs: controller.tabs })
    assert.equal(watches.length, 2, "the next controller change must watch again")
    assert.equal(watches[1].stopped, 1, "a refusal inside watchKernelFeed must release the returned handle")
  } finally {
    attachment.stop()
  }
})

test("Row 1347: WebCodecs player falls back to default AudioContext sampleRate and downmixes >2-channel interleaved AudioData", async () => {
  const mod = await loadRemoteAudio()
  const prev = {
    AudioContext: globalThis.AudioContext,
    AudioDecoder: globalThis.AudioDecoder,
    EncodedAudioChunk: globalThis.EncodedAudioChunk,
  }
  const copiedChannels = []
  let startedAt = null
  let ctorCalls = 0
  let decodeOutput = null

  class FakeAudioContext {
    constructor(opts) {
      ctorCalls += 1
      if (opts && opts.sampleRate) throw new Error("NotSupportedError")
      this.state = "running"
      this.sampleRate = 44100
      this.currentTime = 1.0
      this.destination = {}
    }
    resume() { return Promise.resolve() }
    close() { return Promise.resolve() }
    createBuffer(channels, frames, sampleRate) {
      const planes = Array.from({ length: channels }, () => new Float32Array(frames))
      return {
        duration: frames / sampleRate,
        copyToChannel(src, ch) {
          planes[ch].set(src)
          copiedChannels[ch] = Array.from(src)
        },
      }
    }
    createBufferSource() {
      return {
        buffer: null,
        connect() {},
        start(when) { startedAt = when },
      }
    }
  }
  class FakeEncodedAudioChunk {
    constructor(init) { this.init = init }
  }
  class FakeAudioDecoder {
    constructor({ output }) {
      this.state = "unconfigured"
      decodeOutput = output
    }
    configure() { this.state = "configured" }
    decode() {
      // Simulate 6-channel interleaved f32 AudioData (fails f32-planar copyTo, succeeds f32 interleaved).
      const srcChannels = 6
      const frames = 2
      const interleaved = new Float32Array([
        0.1, 0.2, 0.3, 0.4, 0.5, 0.6,
        0.7, 0.8, 0.9, 1.0, 1.1, 1.2,
      ])
      decodeOutput({
        format: "f32",
        numberOfFrames: frames,
        numberOfChannels: srcChannels,
        sampleRate: 48000,
        copyTo(dest, opts) {
          if (opts.format === "f32-planar") throw new Error("Unsupported conversion")
          if (dest.length < interleaved.length) throw new TypeError("Destination buffer is too small")
          dest.set(interleaved)
        },
        close() {},
      })
    }
    close() { this.state = "closed" }
  }

  globalThis.AudioContext = FakeAudioContext
  globalThis.AudioDecoder = FakeAudioDecoder
  globalThis.EncodedAudioChunk = FakeEncodedAudioChunk
  try {
    const player = mod.createWebCodecsOpusAudioPlayer()
    try {
      player.playFrame({
        data: new Uint8Array([1, 2, 3]),
        timestampUs: 0,
        durationUs: 20000,
        codec: "opus",
        sampleRateHz: 48000,
        channels: 2,
      })
      assert.equal(ctorCalls, 2, "must fall back to default AudioContext() when { sampleRate } throws")
      assert.ok(startedAt !== null, "decoded >2-channel interleaved frame must schedule playback")
      assert.equal(copiedChannels.length, 2)
      assert.ok(Math.abs(copiedChannels[0][0] - 0.1) < 1e-5)
      assert.ok(Math.abs(copiedChannels[0][1] - 0.7) < 1e-5)
      assert.ok(Math.abs(copiedChannels[1][0] - 0.2) < 1e-5)
      assert.ok(Math.abs(copiedChannels[1][1] - 0.8) < 1e-5)
    } finally {
      player.stop()
    }
  } finally {
    globalThis.AudioContext = prev.AudioContext
    globalThis.AudioDecoder = prev.AudioDecoder
    globalThis.EncodedAudioChunk = prev.EncodedAudioChunk
  }
})
