// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { FeedParams, FeedWatcher, KernelId } from "@chariox/terminal-domain"
import {
  BROWSER_AUDIO_RESOURCE,
  attachRemoteBrowserAudio,
  createWebCodecsOpusAudioPlayer,
  parseBrowserAudioFeedEvent,
  type RemoteBrowserAudioConfig,
  type RemoteBrowserAudioControllerLike,
  type RemoteBrowserAudioFrame,
  type RemoteBrowserAudioPlayer,
} from "./remote-browser-audio.js"

function mockController(initial: { tabId: string; generation: number; muted?: boolean; audible?: boolean } | null) {
  const listeners = new Set<() => void>()
  let state = initial
  const controller: RemoteBrowserAudioControllerLike & {
    set(next: { tabId: string; generation: number; muted?: boolean; audible?: boolean } | null): void
  } = {
    get current() {
      if (!state) return null
      return {
        tab: {
          tab_id: state.tabId,
          muted: Boolean(state.muted),
          ...(typeof state.audible === "boolean" ? { audible: state.audible } : {}),
        },
        generation: state.generation,
      } as unknown as RemoteBrowserAudioControllerLike["current"]
    },
    get tabs() {
      if (!state) return []
      return [{
        tab_id: state.tabId,
        muted: Boolean(state.muted),
        ...(typeof state.audible === "boolean" ? { audible: state.audible } : {}),
      }] as unknown as RemoteBrowserAudioControllerLike["tabs"]
    },
    subscribe(listener) {
      listeners.add(listener)
      return () => { listeners.delete(listener) }
    },
    set(next) {
      state = next
      for (const listener of listeners) listener()
    },
  }
  return controller
}

test("Row 1347: attachRemoteBrowserAudio subscribes on active unmuted tab, decodes Opus frames, switches tabs, stops on mute/teardown, and skips WebAudio on local_audio", () => {
  const watches: Array<{
    kernelId: KernelId
    feed: string
    params: FeedParams
    watcher: FeedWatcher
    stopped: boolean
  }> = []
  const players: Array<{
    configured: RemoteBrowserAudioConfig[]
    frames: RemoteBrowserAudioFrame[]
    stopped: boolean
  }> = []
  const createPlayer = (): RemoteBrowserAudioPlayer => {
    const rec = { configured: [] as RemoteBrowserAudioConfig[], frames: [] as RemoteBrowserAudioFrame[], stopped: false }
    players.push(rec)
    return {
      configure(config) { rec.configured.push(config) },
      playFrame(frame) { rec.frames.push(frame) },
      stop() { rec.stopped = true },
    }
  }
  const controller = mockController({ tabId: "tab-1", generation: 1, muted: false })
  const audio = attachRemoteBrowserAudio({
    watchKernelFeed(kernelId, feed, params, watcher) {
      const entry = { kernelId, feed, params, watcher, stopped: false }
      watches.push(entry)
      return () => { entry.stopped = true }
    },
    kernelId: "kernel-remote-1" as KernelId,
    controller,
    createPlayer,
  })

  try {
    // 1. Subscribes immediately to browser_audio for active unmuted tab.
    assert.equal(watches.length, 1)
    assert.equal(watches[0]!.feed, BROWSER_AUDIO_RESOURCE)
    assert.deepEqual(watches[0]!.params, { tab_id: "tab-1", generation: 1 })

    // 2. Ready + Opus frame feed into player.
    watches[0]!.watcher.snapshot({
      kind: "ready",
      tab_id: "tab-1",
      generation: 1,
      subscription_id: "host-audio-1",
      codec: "opus",
      sample_rate_hz: 48000,
      channels: 2,
      frame_duration_us: 20000,
    }, "host-audio-1:0")
    const payload = Buffer.from([0xfc, 0x01, 0x02, 0x03, 0x04]).toString("base64")
    watches[0]!.watcher.snapshot({
      kind: "frame",
      seq: 1,
      timestamp_us: 20000,
      duration_us: 20000,
      codec: "opus",
      sample_rate_hz: 48000,
      channels: 2,
      data_base64: payload,
    }, "host-audio-1:1")
    assert.equal(players.length, 1)
    assert.deepEqual(players[0]!.configured, [{ codec: "opus", sampleRateHz: 48000, channels: 2 }])
    assert.equal(players[0]!.frames.length, 1)
    assert.deepEqual([...players[0]!.frames[0]!.data], [0xfc, 0x01, 0x02, 0x03, 0x04])

    // 3. Switching to another tab tears down the first watch + player and starts the new tab.
    controller.set({ tabId: "tab-2", generation: 1, muted: false })
    assert.equal(watches[0]!.stopped, true)
    assert.equal(players[0]!.stopped, true)
    assert.equal(watches.length, 2)
    assert.deepEqual(watches[1]!.params, { tab_id: "tab-2", generation: 1 })

    // 4. Same-machine local_audio allocates zero players and ignores any later frames.
    watches[1]!.watcher.snapshot({ kind: "local_audio", tab_id: "tab-2", generation: 1 }, "local:tab-2:1:0")
    watches[1]!.watcher.snapshot({ kind: "frame", seq: 1, timestamp_us: 0, duration_us: 20000, codec: "opus", sample_rate_hz: 48000, channels: 2, data_base64: payload }, "local:tab-2:1:1")
    assert.equal(players.length, 1, "local_audio must allocate no remote WebAudio/WebCodecs player")

    // 5. Muting the tab unsubscribes browser_audio immediately.
    controller.set({ tabId: "tab-2", generation: 1, muted: true })
    assert.equal(watches[1]!.stopped, true)
    assert.equal(watches.length, 2)

    // 6. Unmuting re-subscribes; `ended` tears down the player; generation bump re-subscribes cleanly.
    controller.set({ tabId: "tab-2", generation: 1, muted: false })
    assert.equal(watches.length, 3)
    watches[2]!.watcher.snapshot({ kind: "ready", tab_id: "tab-2", generation: 1, subscription_id: "host-audio-2", codec: "opus", sample_rate_hz: 48000, channels: 2, frame_duration_us: 20000 }, "host-audio-2:0")
    assert.equal(players.length, 2)
    watches[2]!.watcher.snapshot({ kind: "ended", reason: "browser_stopped" }, "host-audio-2:1")
    assert.equal(players[1]!.stopped, true)

    controller.set({ tabId: "tab-2", generation: 2, muted: false })
    assert.equal(watches[2]!.stopped, true)
    assert.equal(watches.length, 4)
    assert.deepEqual(watches[3]!.params, { tab_id: "tab-2", generation: 2 })
  } finally {
    audio.stop()
  }
  assert.equal(watches[3]!.stopped, true)
})

test("Row 1347 (c#1637 P2): multiple mounted Browser views on one kernel deduplicate to one watch and one player until the last ref unmounts", () => {
  const watches: Array<{ params: FeedParams; watcher: FeedWatcher; stopped: boolean }> = []
  const players: Array<{ frames: number; stopped: boolean }> = []
  const watchKernelFeed = (_kernelId: KernelId, _feed: string, params: FeedParams, watcher: FeedWatcher) => {
    const entry = { params, watcher, stopped: false }
    watches.push(entry)
    return () => { entry.stopped = true }
  }
  const createPlayer = (): RemoteBrowserAudioPlayer => {
    const rec = { frames: 0, stopped: false }
    players.push(rec)
    return {
      configure() {},
      playFrame() { rec.frames += 1 },
      stop() { rec.stopped = true },
    }
  }

  const kernelId = "kernel-dedupe" as KernelId
  const browserWindowCtrl = mockController({ tabId: "tab-shared", generation: 1, muted: false })
  const roomWindowCtrl = mockController({ tabId: "tab-shared", generation: 1, muted: false })

  const audio1 = attachRemoteBrowserAudio({ watchKernelFeed, kernelId, controller: browserWindowCtrl, focused: true, createPlayer })
  const audio2 = attachRemoteBrowserAudio({ watchKernelFeed, kernelId, controller: roomWindowCtrl, focused: false, createPlayer })
  try {
    // Only one feed watch and one player must exist while both views show the same tab.
    assert.equal(watches.length, 1, "two mounted views for the same tab must create only one feed watch")
    const payload = Buffer.from([0xfc, 0x09, 0x08]).toString("base64")
    watches[0]!.watcher.snapshot({ kind: "frame", seq: 1, timestamp_us: 0, duration_us: 20000, codec: "opus", sample_rate_hz: 48000, channels: 2, data_base64: payload }, "sub:1")
    assert.equal(players.length, 1, "must allocate only one audio player")
    assert.equal(players[0]!.frames, 1, "each Opus frame must be decoded once, never doubled")

    // Toggling focus on a view showing the same tab does not tear down or restart the active stream.
    audio1.setFocused(false)
    assert.equal(watches[0]!.stopped, false, "blurring focus must not drop the active watch")
    assert.equal(players[0]!.stopped, false, "blurring focus must not drop the active player")

    // Unmounting the first view keeps playback alive for the remaining mounted view.
    audio1.stop()
    assert.equal(watches[0]!.stopped, false, "watch must stay active while a second view still references it")
    assert.equal(players[0]!.stopped, false, "player must stay active while a second view still references it")

    // Mounting an unfocused view on another tab does NOT steal playback from a focused view,
    // and focusing that other view switches the single active watch (never exceeding 1 watch per kernel).
    audio2.setFocused(true)
    const focusedOtherCtrl = mockController({ tabId: "tab-focused", generation: 1, muted: false })
    const audio3 = attachRemoteBrowserAudio({ watchKernelFeed, kernelId, controller: focusedOtherCtrl, focused: false, createPlayer })
    assert.equal(watches.length, 1, "unfocused view on another tab must not steal from focused view")
    audio3.setFocused(true)
    assert.equal(watches[0]!.stopped, true)
    assert.equal(players[0]!.stopped, true)
    assert.equal(watches.length, 2)
    assert.deepEqual(watches[1]!.params, { tab_id: "tab-focused", generation: 1 })

    // Closing the focused view falls back cleanly to the remaining mounted view; closing the last ref tears everything down.
    audio3.stop()
    assert.equal(watches[1]!.stopped, true)
    assert.equal(watches.length, 3)
    assert.deepEqual(watches[2]!.params, { tab_id: "tab-shared", generation: 1 })

    audio2.stop()
    assert.equal(watches[2]!.stopped, true, "tearing down the last ref stops the feed watch")
  } finally {
    audio1.stop()
    audio2.stop()
  }
})

test("Row 1347: parseBrowserAudioFeedEvent validates wire shapes strictly", () => {
  assert.equal(parseBrowserAudioFeedEvent(null), null)
  assert.equal(parseBrowserAudioFeedEvent({ kind: "frame" }), null)
  assert.equal(parseBrowserAudioFeedEvent({ kind: "ready", tab_id: "t1", generation: 1 }), null)
  assert.deepEqual(parseBrowserAudioFeedEvent({ kind: "ended", reason: "browser_stopped" }), { kind: "ended", reason: "browser_stopped" })
  assert.deepEqual(parseBrowserAudioFeedEvent({ kind: "local_audio", tab_id: "t1", generation: 2 }), { kind: "local_audio", tab_id: "t1", generation: 2 })
})

test("Row 1347: createWebCodecsOpusAudioPlayer applies jitter lead on frame 1, drops suspended frames, guards constructor errors, and cleans up unlock listeners", async () => {
  const g = globalThis as Record<string, unknown>
  const origAudioCtx = g.AudioContext
  const origDecoder = g.AudioDecoder
  const origChunk = g.EncodedAudioChunk
  const origWindow = g.window
  let ctxState: "suspended" | "running" = "suspended"
  const startTimes: number[] = []
  let closedAudioData = 0
  let decoderOutput: ((data: unknown) => void) | null = null
  let decoderClosed = false
  let ctxClosed = false
  let throwOnConstruct = false
  const winListeners = new Map<string, Set<unknown>>()

  g.window = {
    addEventListener(type: string, fn: unknown) {
      let set = winListeners.get(type)
      if (!set) { set = new Set(); winListeners.set(type, set) }
      set.add(fn)
    },
    removeEventListener(type: string, fn: unknown) {
      winListeners.get(type)?.delete(fn)
    },
  }
  g.AudioContext = class FakeAudioContext {
    currentTime = 0
    sampleRate = 48000
    constructor() {
      if (throwOnConstruct) throw new Error("audio blocked")
    }
    get state() { return ctxState }
    resume() { return Promise.resolve() }
    createBuffer(channels: number, frames: number, rate: number) {
      return {
        duration: frames / rate,
        copyToChannel() {},
        numberOfChannels: channels,
      }
    }
    createBufferSource() {
      return {
        buffer: null,
        connect() {},
        start(when: number) { startTimes.push(when) },
      }
    }
    close() { ctxClosed = true; return Promise.resolve() }
    destination = {}
  }
  g.EncodedAudioChunk = class FakeChunk {
    constructor(public readonly init: Record<string, unknown>) {}
  }
  g.AudioDecoder = class FakeDecoder {
    state = "unconfigured"
    constructor(init: { output: (data: unknown) => void }) {
      decoderOutput = init.output
    }
    configure() { this.state = "configured" }
    decode() {
      decoderOutput?.({
        numberOfFrames: 960,
        numberOfChannels: 2,
        sampleRate: 48000,
        format: "f32-planar",
        copyTo() {},
        close() { closedAudioData += 1 },
      })
    }
    close() { this.state = "closed"; decoderClosed = true }
  }

  try {
    const frame: RemoteBrowserAudioFrame = {
      codec: "opus",
      sampleRateHz: 48000,
      channels: 2,
      timestampUs: 0,
      durationUs: 20000,
      data: new Uint8Array([1, 2, 3, 4]),
    }

    // 1. Guarded AudioContext constructor never throws out of playFrame/configure.
    throwOnConstruct = true
    const failingPlayer = createWebCodecsOpusAudioPlayer()
    assert.doesNotThrow(() => failingPlayer.playFrame(frame))
    failingPlayer.stop()
    throwOnConstruct = false

    // 2. Suspended AudioContext drops frames, attaches gesture unlock listeners, and closes AudioData.
    const player = createWebCodecsOpusAudioPlayer()
    player.playFrame(frame)
    assert.equal(startTimes.length, 0, "suspended AudioContext must not stack queued AudioBufferSourceNodes")
    assert.equal(closedAudioData, 1, "AudioData must be closed even when dropped while suspended")
    assert.equal(winListeners.get("pointerdown")?.size ?? 0, 1, "gesture unlock listener must be attached while suspended")

    // 3. Running AudioContext detaches unlock listeners and schedules frame 1 with JITTER_LEAD_SECS (> 0) at currentTime === 0.
    ctxState = "running"
    player.playFrame(frame)
    assert.equal(startTimes.length, 1, "running AudioContext schedules decoded Opus buffer")
    assert.ok(startTimes[0]! > 0, `frame 1 at currentTime=0 must include jitter lead, got ${startTimes[0]}`)
    assert.equal(winListeners.get("pointerdown")?.size ?? 0, 0, "unlock listeners must detach once AudioContext runs")
    assert.equal(closedAudioData, 2, "AudioData must be closed after scheduling")

    // 4. Re-suspending later re-attaches unlock listeners; stop() detaches and closes everything.
    ctxState = "suspended"
    player.playFrame(frame)
    assert.equal(winListeners.get("pointerdown")?.size ?? 0, 1, "re-suspended AudioContext must re-attach unlock listeners")
    player.stop()
    assert.equal(winListeners.get("pointerdown")?.size ?? 0, 0)
    assert.equal(decoderClosed, true)
    assert.equal(ctxClosed, true)
  } finally {
    g.AudioContext = origAudioCtx
    g.AudioDecoder = origDecoder
    g.EncodedAudioChunk = origChunk
    g.window = origWindow
  }
})

test("Row 1347 thermal gate: silent tabs (audible=false) do not subscribe browser_audio; becoming audible subscribes and silence unsubscribes", () => {
  const watches: Array<{ params: FeedParams; watcher: FeedWatcher; stopped: boolean }> = []
  const players: Array<{ stopped: boolean }> = []
  const watchKernelFeed = (_kernelId: KernelId, _feed: string, params: FeedParams, watcher: FeedWatcher) => {
    const entry = { params, watcher, stopped: false }
    watches.push(entry)
    return () => { entry.stopped = true }
  }
  const createPlayer = (): RemoteBrowserAudioPlayer => {
    const rec = { stopped: false }
    players.push(rec)
    return {
      configure() {},
      playFrame() {},
      stop() { rec.stopped = true },
    }
  }

  const kernelId = "kernel-audible-gate" as KernelId
  const ctrl = mockController({ tabId: "tab-silent", generation: 1, muted: false, audible: false })
  const audio = attachRemoteBrowserAudio({ watchKernelFeed, kernelId, controller: ctrl, focused: true, createPlayer })
  try {
    assert.equal(watches.length, 0, "silent tab (audible=false) must not subscribe browser_audio")

    // Tab starts playing audio -> subscribes immediately.
    ctrl.set({ tabId: "tab-silent", generation: 1, muted: false, audible: true })
    assert.equal(watches.length, 1, "audible=true must subscribe browser_audio")
    assert.deepEqual(watches[0]!.params, { tab_id: "tab-silent", generation: 1 })
    watches[0]!.watcher.snapshot({
      kind: "ready",
      tab_id: "tab-silent",
      generation: 1,
      subscription_id: "host-audio-audible",
      codec: "opus",
      sample_rate_hz: 48000,
      channels: 2,
      frame_duration_us: 20000,
    }, "host-audio-audible:0")
    assert.equal(players.length, 1)

    // Tab stops playing audio -> unsubscribes and closes player immediately so offscreen capture shuts down.
    ctrl.set({ tabId: "tab-silent", generation: 1, muted: false, audible: false })
    assert.equal(watches[0]!.stopped, true, "audible=false must immediately unsubscribe browser_audio")
    assert.equal(players[0]!.stopped, true, "audible=false must stop the remote audio player")
    assert.equal(watches.length, 1)
  } finally {
    audio.stop()
  }
})

test("L22 §3: browser_audio feed refused() tears down player, unsubscribes (async & sync), ignores stale refusals, and allows clean re-subscribe", () => {
  const watches: Array<{ params: FeedParams; watcher: FeedWatcher; stopCalls: number }> = []
  const players: Array<{ stopped: boolean; frames: number }> = []
  let refuseSyncNext = false

  const watchKernelFeed = (_kernelId: KernelId, _feed: string, params: FeedParams, watcher: FeedWatcher) => {
    const entry = { params, watcher, stopCalls: 0 }
    watches.push(entry)
    if (refuseSyncNext) {
      refuseSyncNext = false
      watcher.refused?.({ code: "device_locked", message: "Device is locked" })
    }
    return () => { entry.stopCalls += 1 }
  }
  const createPlayer = (): RemoteBrowserAudioPlayer => {
    const rec = { stopped: false, frames: 0 }
    players.push(rec)
    return {
      configure() {},
      playFrame() { rec.frames += 1 },
      stop() { rec.stopped = true },
    }
  }

  const kernelId = "kernel-refused-cleanup" as KernelId
  const ctrl = mockController({ tabId: "tab-1", generation: 1, muted: false, audible: true })
  const audio = attachRemoteBrowserAudio({ watchKernelFeed, kernelId, controller: ctrl, focused: true, createPlayer })
  try {
    assert.equal(watches.length, 1)
    assert.equal(typeof watches[0]!.watcher.refused, "function", "browser_audio watcher must wire refused()")

    // 1. Active session receiving ready + frame, then kernel refuses (e.g. device_locked).
    watches[0]!.watcher.snapshot({
      kind: "ready",
      tab_id: "tab-1",
      generation: 1,
      subscription_id: "sub-1",
      codec: "opus",
      sample_rate_hz: 48000,
      channels: 2,
      frame_duration_us: 20000,
    }, "sub-1:0")
    assert.equal(players.length, 1)
    assert.equal(players[0]!.stopped, false)

    watches[0]!.watcher.refused?.({ code: "device_locked", message: "Device is locked" })
    assert.equal(players[0]!.stopped, true, "refused() must stop active audio player")
    assert.equal(watches[0]!.stopCalls, 1, "refused() must unsubscribe the feed exactly once")

    // Late frames on the refused watch must be ignored (no new player allocated).
    const payload = Buffer.from([0xfc, 0x01, 0x02]).toString("base64")
    watches[0]!.watcher.snapshot({
      kind: "frame",
      seq: 1,
      timestamp_us: 0,
      duration_us: 20000,
      codec: "opus",
      sample_rate_hz: 48000,
      channels: 2,
      data_base64: payload,
    }, "sub-1:1")
    assert.equal(players.length, 1, "late frames after refused() must not allocate a new player")

    // 2. Synchronous refused() inside watchKernelFeed still calls returned unsubscribe immediately.
    refuseSyncNext = true
    ctrl.set({ tabId: "tab-2", generation: 1, muted: false, audible: true })
    assert.equal(watches.length, 2)
    assert.equal(watches[1]!.stopCalls, 1, "synchronous refused() must immediately call returned unsubscribe")

    // 3. Later controller update cleanly re-subscribes; stale refused() from earlier watch does not touch active watch.
    ctrl.set({ tabId: "tab-3", generation: 1, muted: false, audible: true })
    assert.equal(watches.length, 3)
    watches[2]!.watcher.snapshot({
      kind: "ready",
      tab_id: "tab-3",
      generation: 1,
      subscription_id: "sub-3",
      codec: "opus",
      sample_rate_hz: 48000,
      channels: 2,
      frame_duration_us: 20000,
    }, "sub-3:0")
    assert.equal(players.length, 2)
    watches[0]!.watcher.refused?.({ code: "stale", message: "stale" })
    assert.equal(watches[0]!.stopCalls, 1, "repeated/stale refused() must not double-unsubscribe")
    assert.equal(watches[2]!.stopCalls, 0, "stale refused() must not tear down the newer active watch")
    assert.equal(players[1]!.stopped, false, "stale refused() must not stop the newer active player")
  } finally {
    audio.stop()
  }
  assert.equal(watches[2]!.stopCalls, 1)
  assert.equal(players[1]!.stopped, true)
})

test("L22 §3: createWebCodecsOpusAudioPlayer cleans up AudioContext, AudioDecoder, AudioData, and unlock listeners on configure() throw and async error()", () => {
  const g = globalThis as Record<string, unknown>
  const origAudioCtx = g.AudioContext
  const origDecoder = g.AudioDecoder
  const origChunk = g.EncodedAudioChunk
  const origWindow = g.window

  const ctxs: Array<{ closed: boolean; state: "suspended" | "running" }> = []
  const decoders: Array<{
    state: string
    closed: boolean
    output: (data: unknown) => void
    error: (err: unknown) => void
  }> = []
  const winListeners = new Map<string, Set<unknown>>()
  let throwOnConfigure = false
  let throwOnDecoderCtor = false
  let scheduledCount = 0

  g.window = {
    addEventListener(type: string, fn: unknown) {
      let set = winListeners.get(type)
      if (!set) { set = new Set(); winListeners.set(type, set) }
      set.add(fn)
    },
    removeEventListener(type: string, fn: unknown) {
      winListeners.get(type)?.delete(fn)
    },
  }
  g.AudioContext = class FakeAudioContext {
    currentTime = 0
    sampleRate = 48000
    private readonly rec: { closed: boolean; state: "suspended" | "running" }
    constructor() {
      this.rec = { closed: false, state: "suspended" }
      ctxs.push(this.rec)
    }
    get state() { return this.rec.state }
    resume() { return Promise.resolve() }
    createBuffer(channels: number, frames: number, rate: number) {
      return { duration: frames / rate, copyToChannel() {}, numberOfChannels: channels }
    }
    createBufferSource() {
      return { buffer: null, connect() {}, start() { scheduledCount += 1 } }
    }
    close() { this.rec.closed = true; return Promise.resolve() }
    destination = {}
  }
  g.EncodedAudioChunk = class FakeChunk {
    constructor(public readonly init: Record<string, unknown>) {}
  }
  g.AudioDecoder = class FakeDecoder {
    state = "unconfigured"
    private readonly rec: (typeof decoders)[number]
    constructor(init: { output: (data: unknown) => void; error: (err: unknown) => void }) {
      if (throwOnDecoderCtor) throw new Error("AudioDecoder unsupported")
      this.rec = { state: "unconfigured", closed: false, output: init.output, error: init.error }
      decoders.push(this.rec)
    }
    configure() {
      if (throwOnConfigure) throw new Error("unsupported codec config")
      this.state = "configured"
      this.rec.state = "configured"
    }
    decode() {}
    close() {
      this.state = "closed"
      this.rec.state = "closed"
      this.rec.closed = true
    }
  }

  const listenerCount = () => (winListeners.get("pointerdown")?.size ?? 0) + (winListeners.get("keydown")?.size ?? 0)
  const makeAudioData = () => {
    const rec = { closed: false }
    return {
      rec,
      data: {
        numberOfFrames: 960,
        numberOfChannels: 2,
        sampleRate: 48000,
        format: "f32-planar",
        copyTo() {},
        close() { rec.closed = true },
      },
    }
  }

  try {
    const player = createWebCodecsOpusAudioPlayer()

    // 1. Throwing AudioDecoder constructor must not leak AudioContext or unlock listeners.
    throwOnDecoderCtor = true
    assert.doesNotThrow(() => player.configure({ codec: "opus", sampleRateHz: 48000, channels: 2 }))
    assert.equal(ctxs.length, 1)
    assert.equal(ctxs[0]!.closed, true, "AudioContext must be closed when AudioDecoder constructor throws")
    assert.equal(listenerCount(), 0, "unlock listeners must be detached when AudioDecoder constructor throws")
    throwOnDecoderCtor = false

    // 2. Throwing AudioDecoder.configure() must close decoder + AudioContext, detach unlock listeners, and reset configuredKey.
    throwOnConfigure = true
    assert.doesNotThrow(() => player.configure({ codec: "opus", sampleRateHz: 48000, channels: 2 }))
    assert.equal(decoders.length, 1)
    assert.equal(decoders[0]!.closed, true, "failed decoder must be closed")
    assert.equal(ctxs.length, 2)
    assert.equal(ctxs[1]!.closed, true, "AudioContext must be closed when decoder.configure() throws")
    assert.equal(listenerCount(), 0, "unlock listeners must be detached when decoder.configure() throws")
    throwOnConfigure = false

    // 3. Subsequent valid configure() recovers cleanly with a fresh AudioContext + AudioDecoder.
    player.configure({ codec: "opus", sampleRateHz: 48000, channels: 2 })
    assert.equal(decoders.length, 2)
    assert.equal(decoders[1]!.state, "configured")
    assert.equal(ctxs.length, 3)
    assert.equal(ctxs[2]!.closed, false)
    assert.equal(listenerCount(), 2, "suspended running attempt attaches pointerdown + keydown unlock listeners")

    // 4. Async decoder error() closes decoder + AudioContext and detaches unlock listeners.
    decoders[1]!.error(new Error("decode failure"))
    assert.equal(decoders[1]!.closed, true, "async error() must close decoder")
    assert.equal(ctxs[2]!.closed, true, "async error() must close AudioContext")
    assert.equal(listenerCount(), 0, "async error() must detach unlock listeners")

    // Late AudioData from the errored decoder must still be closed without scheduling or re-attaching listeners.
    const lateSample = makeAudioData()
    decoders[1]!.output(lateSample.data)
    assert.equal(lateSample.rec.closed, true, "late AudioData from errored decoder must be closed")
    assert.equal(scheduledCount, 0)
    assert.equal(listenerCount(), 0)

    // 5. Reconfigure after async error recovers; stale error/output from replaced decoder never disrupts the new active decoder.
    player.configure({ codec: "opus", sampleRateHz: 48000, channels: 2 })
    assert.equal(decoders.length, 3)
    assert.equal(ctxs.length, 4)
    ctxs[3]!.state = "running"

    // Replace decoder via config change (channels 2 -> 1), then fire stale error & output on decoder #3.
    player.configure({ codec: "opus", sampleRateHz: 48000, channels: 1 })
    assert.equal(decoders.length, 4)
    assert.equal(decoders[2]!.closed, true)
    assert.equal(decoders[3]!.closed, false)

    decoders[2]!.error(new Error("stale error"))
    assert.equal(decoders[3]!.closed, false, "stale decoder error must not close active replacement decoder")
    assert.equal(ctxs[3]!.closed, false, "stale decoder error must not close active AudioContext")

    const staleSample = makeAudioData()
    decoders[2]!.output(staleSample.data)
    assert.equal(staleSample.rec.closed, true, "stale decoder AudioData must be closed")
    assert.equal(scheduledCount, 0, "stale decoder AudioData must not be scheduled")

    // Active decoder still schedules cleanly.
    const liveSample = makeAudioData()
    decoders[3]!.output(liveSample.data)
    assert.equal(liveSample.rec.closed, true)
    assert.equal(scheduledCount, 1)

    player.stop()
    assert.equal(decoders[3]!.closed, true)
    assert.equal(ctxs[3]!.closed, true)
    assert.equal(listenerCount(), 0)
  } finally {
    g.AudioContext = origAudioCtx
    g.AudioDecoder = origDecoder
    g.EncodedAudioChunk = origChunk
    g.window = origWindow
  }
})
