// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { DictationRecorderError } from "@chariox/terminal-domain"
import { browserDictationRecorder } from "./browser-dictation.js"

class FakeRecorder {
  static types: string[] = []
  static last: FakeRecorder | null = null
  ondataavailable: ((event: { data: Blob }) => void) | null = null
  onstop: (() => void) | null = null
  onerror: (() => void) | null = null
  started = 0; stopped = 0
  state: "inactive" | "recording" | "paused" = "inactive"
  constructor(readonly stream: unknown, readonly options?: { mimeType?: string }) { FakeRecorder.last = this }
  static isTypeSupported(type: string) { return FakeRecorder.types.includes(type) }
  start() { this.started++; this.state = "recording"; this.ondataavailable?.({ data: new Blob([new Uint8Array([1, 2, 3])], { type: "audio/webm" }) }) }
  stop() { this.stopped++; if (this.state === "inactive") throw new Error("InvalidStateError"); this.state = "inactive"; queueMicrotask(() => this.onstop?.()) }
  end() { this.state = "inactive"; this.onstop?.() }
}

function environment(options: { seconds?: number; samples?: number[]; getUserMedia?: () => Promise<unknown> } = {}) {
  const tracks = { stopped: 0 }
  const rendered = Float32Array.from(options.samples ?? [0, 0.5, -0.5, 1, -1, 2])
  const offlineArguments: number[][] = []
  FakeRecorder.last = null
  return {
    tracks, offlineArguments,
    env: {
      getUserMedia: options.getUserMedia ?? (async () => ({ getTracks: () => [{ stop: () => { tracks.stopped++ } }] })),
      MediaRecorder: FakeRecorder as never,
      AudioContext: class { async decodeAudioData() { return { duration: options.seconds ?? 1 } } async close() {} } as never,
      OfflineAudioContext: class {
        destination = {}
        constructor(...args: number[]) { offlineArguments.push(args) }
        createBufferSource() { return { connect() {}, start() {} } }
        async startRendering() { return { getChannelData: () => rendered } }
      } as never,
    } as Parameters<typeof browserDictationRecorder>[0],
  }
}

test("a browser without recording or audio decoding has no recorder", () => {
  assert.equal(browserDictationRecorder({}), undefined)
  assert.equal(browserDictationRecorder({ ...environment().env, MediaRecorder: undefined }), undefined)
})

test("a recording becomes 16 kHz mono signed 16-bit little-endian PCM", async () => {
  FakeRecorder.types = ["audio/mp4"]
  const { env, tracks, offlineArguments } = environment({ seconds: 2 })
  const recording = await browserDictationRecorder(env)!.begin()
  assert.equal(FakeRecorder.last!.options?.mimeType, "audio/mp4", "the first supported type is requested")
  const pcm = await recording.stop()
  assert.deepEqual(offlineArguments, [[1, 32_000, 16_000]])
  const view = new DataView(pcm.buffer, pcm.byteOffset, pcm.byteLength)
  assert.deepEqual([0, 1, 2, 3, 4, 5].map(index => view.getInt16(index * 2, true)), [0, 16384, -16383, 32767, -32767, 32767])
  assert.equal(tracks.stopped, 1, "the microphone is released after the recording")
})

test("the microphone failures map to the explanations the Prompt bar shows", async () => {
  for (const [name, failure] of [["NotAllowedError", "denied"], ["SecurityError", "denied"], ["NotFoundError", "microphoneUnavailable"], ["NotReadableError", "microphoneUnavailable"], ["Surprise", "stopped"]]) {
    const { env } = environment({ getUserMedia: () => Promise.reject(Object.assign(new Error("x"), { name })) })
    await assert.rejects(browserDictationRecorder(env)!.begin(), (error: DictationRecorderError) => error.failure === failure, name)
  }
})

test("row 1422: a recording longer than the two-minute kernel cap is clamped cleanly instead of discarding speech", async () => {
  FakeRecorder.types = []
  const { env, offlineArguments } = environment({ seconds: 121 })
  const recording = await browserDictationRecorder(env)!.begin()
  const pcm = await recording.stop()
  assert.ok(pcm.byteLength > 0, "captured audio is preserved instead of refused")
  assert.deepEqual(offlineArguments, [[1, 120 * 16_000, 16_000]], "offline render clamps to two minutes")

  // Fast decodeAudioData + direct downsampling path also clamps >120 s buffers cleanly to exact 2:00 PCM.
  const longSamples = new Float32Array(121 * 16_000)
  longSamples.fill(0.25)
  class FastOffline {
    async decodeAudioData() {
      return { duration: 121, numberOfChannels: 1, sampleRate: 16_000, getChannelData: () => longSamples }
    }
  }
  const fastRecording = await browserDictationRecorder({ ...env, OfflineAudioContext: FastOffline as never })!.begin()
  const fastPcm = await fastRecording.stop()
  assert.equal(fastPcm.byteLength, 120 * 16_000 * 2, "direct decode path clamps to exact 120 s (3,840,000 bytes)")
})

test("aborting stops the recorder and releases the microphone without a result", async () => {
  const { env, tracks } = environment()
  const recording = await browserDictationRecorder(env)!.begin()
  recording.abort()
  assert.equal(FakeRecorder.last!.stopped, 1)
  assert.equal(tracks.stopped, 1)
})

test("a recorder that ended on its own still yields what it recorded when the person stops", async () => {
  FakeRecorder.types = []
  const { env, tracks } = environment({ seconds: 1 })
  const recording = await browserDictationRecorder(env)!.begin()
  FakeRecorder.last!.end()
  assert.equal(tracks.stopped, 1)
  const pcm = await recording.stop()
  assert.ok(pcm.length > 0)
  assert.equal(FakeRecorder.last!.stopped, 0, "an inactive recorder is not stopped again")
})

test("row 1360: batch dictation uses OfflineAudioContext.decodeAudioData + direct downsampling without opening AudioContext, and streams pre-stop prefixes", async () => {
  FakeRecorder.types = ["audio/webm;codecs=opus"]
  let acCreated = 0
  let renderCalls = 0
  let startedTimeslice = 0
  let currentDuration = 2 // 2 s during recording, grows to 3 s by stop
  class FastRecorder {
    static last: FastRecorder | null = null
    ondataavailable: ((event: { data: Blob }) => void) | null = null
    onstop: (() => void) | null = null
    onerror: (() => void) | null = null
    state: "inactive" | "recording" | "paused" = "inactive"
    constructor() { FastRecorder.last = this }
    static isTypeSupported(type: string) { return type === "audio/webm;codecs=opus" }
    start(timesliceMs: number) { startedTimeslice = timesliceMs; this.state = "recording" }
    emitChunk(bytes: Uint8Array) { this.ondataavailable?.({ data: new Blob([bytes.buffer as ArrayBuffer], { type: "audio/webm;codecs=opus" }) }) }
    stop() { this.state = "inactive"; queueMicrotask(() => this.onstop?.()) }
  }
  const makeBuffer = (seconds: number) => {
    const sampleRate = 48_000
    const data = new Float32Array(sampleRate * seconds)
    for (let i = 0; i < data.length; i += 1) data[i] = Math.sin(i * 0.01) * 0.5
    return { duration: seconds, sampleRate, numberOfChannels: 1, getChannelData: () => data }
  }
  class FastOfflineAudioContext {
    destination = {}
    async decodeAudioData() { return makeBuffer(currentDuration) }
    createBufferSource() { renderCalls += 1; return { connect() {}, start() {} } }
    async startRendering() { renderCalls += 1; return makeBuffer(currentDuration) }
  }
  const env = {
    getUserMedia: async () => ({ getTracks: () => [{ stop() {} }] }),
    MediaRecorder: FastRecorder as never,
    AudioContext: class { constructor() { acCreated += 1 } async decodeAudioData() { return makeBuffer(currentDuration) } async close() {} } as never,
    OfflineAudioContext: FastOfflineAudioContext as never,
  } as unknown as Parameters<typeof browserDictationRecorder>[0]

  const preUploaded: Uint8Array[] = []
  const recording = await browserDictationRecorder(env)!.begin(chunk => preUploaded.push(new Uint8Array(chunk)))
  assert.equal(startedTimeslice, 100, "uses 100 ms timeslice so piece #1 arrives quickly within 1 s on slow hardware")

  // Emit data while speaking -> background decode streams pre-stop PCM holding back 100 ms (3200 B) margin
  FastRecorder.last!.emitChunk(new Uint8Array([1, 2, 3, 4]))
  await new Promise(resolve => setTimeout(resolve, 15))
  assert.equal(preUploaded.length, 1, "streams pre-stop PCM chunk while recording")
  assert.equal(preUploaded[0]!.byteLength, 2 * 16_000 * 2 - 3200, "holds back 100 ms Opus overlap tail margin")

  // Stop at 3 s -> returns only the remaining tail, and concat(preUploaded, tail) equals full 3 s PCM byte-for-byte
  currentDuration = 3
  FastRecorder.last!.emitChunk(new Uint8Array([5, 6, 7, 8]))
  const tail = await recording.stop()
  assert.equal(acCreated, 0, "never opens hardware AudioContext when OfflineAudioContext.decodeAudioData is available")
  assert.equal(renderCalls, 0, "never runs second OfflineAudioContext render pass")
  assert.equal(preUploaded[0]!.byteLength + tail.byteLength, 3 * 16_000 * 2, "pre-uploaded prefix + stop tail equals full recording")
})

test("row 1360: non-streamable prefix decode failures fall back cleanly to full upload on stop()", async () => {
  let decodeAttempts = 0
  class FallbackRecorder {
    static last: FallbackRecorder | null = null
    ondataavailable: ((event: { data: Blob }) => void) | null = null
    onstop: (() => void) | null = null
    onerror: (() => void) | null = null
    state: "inactive" | "recording" | "paused" = "inactive"
    constructor() { FallbackRecorder.last = this }
    static isTypeSupported() { return true }
    start() { this.state = "recording" }
    emitChunk() { this.ondataavailable?.({ data: new Blob([new Uint8Array([1, 2])], { type: "audio/mp4" }) }) }
    stop() { this.state = "inactive"; queueMicrotask(() => this.onstop?.()) }
  }
  class PartialFailOfflineAudioContext {
    async decodeAudioData() {
      decodeAttempts += 1
      if (decodeAttempts === 1) throw new Error("EncodingError: incomplete mp4 moov atom")
      return { duration: 1, sampleRate: 16_000, numberOfChannels: 1, getChannelData: () => new Float32Array(16_000).fill(0.25) }
    }
  }
  const env = {
    getUserMedia: async () => ({ getTracks: () => [{ stop() {} }] }),
    MediaRecorder: FallbackRecorder as never,
    AudioContext: class { async close() {} } as never,
    OfflineAudioContext: PartialFailOfflineAudioContext as never,
  } as unknown as Parameters<typeof browserDictationRecorder>[0]

  const preUploaded: Uint8Array[] = []
  const recording = await browserDictationRecorder(env)!.begin(chunk => preUploaded.push(chunk))
  FallbackRecorder.last!.emitChunk()
  await new Promise(resolve => setTimeout(resolve, 15))
  assert.equal(preUploaded.length, 0, "failed prefix decode does not emit partial chunks")
  const full = await recording.stop()
  assert.equal(full.byteLength, 16_000 * 2, "stop() cleanly decodes and returns the full recording")
})

test("row 1397: progressive batch pre-upload emits 0.5 s (16 KB) steps every 500 ms while keeping 100 ms Opus splice margin", async () => {
  let durationSec = 0.65
  class PacedRecorder {
    static last: PacedRecorder | null = null
    ondataavailable: ((event: { data: Blob }) => void) | null = null
    onstop: (() => void) | null = null
    onerror: (() => void) | null = null
    state: "inactive" | "recording" | "paused" = "inactive"
    constructor() { PacedRecorder.last = this }
    static isTypeSupported() { return true }
    start() { this.state = "recording" }
    emitChunk(tag: number) { this.ondataavailable?.({ data: new Blob([new Uint8Array([tag])], { type: "audio/webm;codecs=opus" }) }) }
    stop() { this.state = "inactive"; queueMicrotask(() => this.onstop?.()) }
  }
  class PacedOfflineAudioContext {
    async decodeAudioData() {
      const sampleRate = 16_000
      return { duration: durationSec, sampleRate, numberOfChannels: 1, getChannelData: () => new Float32Array(Math.round(sampleRate * durationSec)).fill(0.2) }
    }
  }
  const env = {
    getUserMedia: async () => ({ getTracks: () => [{ stop() {} }] }),
    MediaRecorder: PacedRecorder as never,
    AudioContext: class { async close() {} } as never,
    OfflineAudioContext: PacedOfflineAudioContext as never,
  } as unknown as Parameters<typeof browserDictationRecorder>[0]

  const preUploaded: Uint8Array[] = []
  const recording = await browserDictationRecorder(env)!.begin(chunk => preUploaded.push(new Uint8Array(chunk)))
  // 0.65 s decoded - 0.10 s tail margin = 0.55 s (17,600 B >= 16,000 B threshold) -> must stream immediately!
  PacedRecorder.last!.emitChunk(1)
  await new Promise(resolve => setTimeout(resolve, 15))
  assert.equal(preUploaded.length, 1, "0.65 s recording emits first pre-stop chunk once safe prefix >= 16 KB (0.5 s)")
  assert.equal(preUploaded[0]!.byteLength, Math.round(0.65 * 16_000) * 2 - 3200)

  durationSec = 1.25
  await new Promise(resolve => setTimeout(resolve, 520))
  PacedRecorder.last!.emitChunk(2)
  await new Promise(resolve => setTimeout(resolve, 15))
  assert.equal(preUploaded.length, 2, "second pre-stop chunk emits after 500 ms interval with >= 16 KB new safe audio")

  const tail = await recording.stop()
  assert.equal(preUploaded[0]!.byteLength + preUploaded[1]!.byteLength + tail.byteLength, Math.round(1.25 * 16_000) * 2)
})

test("row 2440: progressive batch pre-upload stops full-recording re-decodes after 2.5 s so long recordings do not grow O(N^2)", async () => {
  let durationSec = 3.0
  let decodeCalls = 0
  class LongRecorder {
    static last: LongRecorder | null = null
    ondataavailable: ((event: { data: Blob }) => void) | null = null
    onstop: (() => void) | null = null
    onerror: (() => void) | null = null
    state: "inactive" | "recording" | "paused" = "inactive"
    constructor() { LongRecorder.last = this }
    static isTypeSupported() { return true }
    start() { this.state = "recording" }
    emitChunk(tag: number) { this.ondataavailable?.({ data: new Blob([new Uint8Array([tag])], { type: "audio/webm;codecs=opus" }) }) }
    stop() { this.state = "inactive"; queueMicrotask(() => this.onstop?.()) }
  }
  class CountingOfflineAudioContext {
    async decodeAudioData() {
      decodeCalls += 1
      const sampleRate = 16_000
      return { duration: durationSec, sampleRate, numberOfChannels: 1, getChannelData: () => new Float32Array(Math.round(sampleRate * durationSec)).fill(0.2) }
    }
  }
  const env = {
    getUserMedia: async () => ({ getTracks: () => [{ stop() {} }] }),
    MediaRecorder: LongRecorder as never,
    AudioContext: class { async close() {} } as never,
    OfflineAudioContext: CountingOfflineAudioContext as never,
  } as unknown as Parameters<typeof browserDictationRecorder>[0]

  const preUploaded: Uint8Array[] = []
  const recording = await browserDictationRecorder(env)!.begin(chunk => preUploaded.push(new Uint8Array(chunk)))
  // First prefix crosses 2.5 s -> decodes once and disables further full-recording re-decodes.
  LongRecorder.last!.emitChunk(1)
  await new Promise(resolve => setTimeout(resolve, 20))
  assert.equal(decodeCalls, 1)
  assert.equal(preUploaded.length, 1)

  // Later chunks across a long recording must NOT trigger repeated full-Blob decodes.
  durationSec = 10.0
  await new Promise(resolve => setTimeout(resolve, 520))
  LongRecorder.last!.emitChunk(2)
  await new Promise(resolve => setTimeout(resolve, 20))
  assert.equal(decodeCalls, 1, "must not keep re-decoding the entire growing recording every 500 ms")

  // stop() decodes the full recording once and returns the exact remaining tail.
  const tail = await recording.stop()
  assert.equal(decodeCalls, 2, "stop() decodes the final recording once")
  assert.equal(preUploaded[0]!.byteLength + tail.byteLength, Math.round(10.0 * 16_000) * 2)
})

test("row 2441: hanging getUserMedia times out when granted and stops late-resolving tracks, but waits indefinitely during permission prompt", async () => {
  let lateStopped = 0
  let resolveLate!: (stream: unknown) => void
  const grantedEnv = {
    ...environment({
      getUserMedia: () => new Promise(resolve => { resolveLate = resolve }),
    }).env,
    permissionsQuery: async () => ({ state: "granted" as PermissionState }),
    startTimeoutMs: 60,
  }
  await assert.rejects(
    browserDictationRecorder(grantedEnv)!.begin(),
    (err: DictationRecorderError) => err.failure === "noAudio",
    "hanging getUserMedia after permission granted must fail with noAudio",
  )
  resolveLate({ getTracks: () => [{ stop: () => { lateStopped += 1 } }] })
  await new Promise(resolve => setTimeout(resolve, 15))
  assert.equal(lateStopped, 1, "late-resolving getUserMedia after timeout must immediately stop its tracks")

  // While browser permission prompt is open, getUserMedia must NOT time out even past startTimeoutMs.
  const promptEvents: boolean[] = []
  let resolvePrompt!: (stream: unknown) => void
  const promptEnv = {
    ...environment({
      getUserMedia: () => new Promise(resolve => { resolvePrompt = resolve }),
    }).env,
    permissionsQuery: async () => ({ state: "prompt" as PermissionState }),
    startTimeoutMs: 50,
  }
  const pending = browserDictationRecorder(promptEnv)!.begin(undefined, undefined, {
    onPermissionPrompt: waiting => promptEvents.push(waiting),
  })
  await new Promise(resolve => setTimeout(resolve, 100))
  assert.deepEqual(promptEvents, [true], "notified that browser permission prompt is open")
  resolvePrompt({ getTracks: () => [{ stop() {} }] })
  const recording = await pending
  assert.deepEqual(promptEvents, [true, false], "notified when browser permission prompt settled")
  recording.abort()
})

test("row 2441: mid-sentence stall without track ended fires onStreamEnded after pieceStallTimeoutMs", async () => {
  let pieces = 0
  let ended = 0
  const { env } = environment()
  const recording = await browserDictationRecorder({ ...env, pieceStallTimeoutMs: 70 })!.begin(undefined, undefined, {
    onAudioPiece: () => { pieces += 1 },
    onStreamEnded: () => { ended += 1 },
  })
  assert.equal(pieces, 1, "initial piece reported")
  await new Promise(resolve => setTimeout(resolve, 110))
  assert.equal(ended, 1, "mid-sentence stall must fire onStreamEnded so runner keeps and transcribes captured speech")
  const pcm = await recording.stop()
  assert.ok(pcm.byteLength > 0)
})

test("row 2441: an undecodable initial 100 ms header chunk does not disable progressive pre-upload", async () => {
  let decodeAttempts = 0
  class HeaderFirstRecorder {
    static last: HeaderFirstRecorder | null = null
    ondataavailable: ((event: { data: Blob }) => void) | null = null
    onstop: (() => void) | null = null
    onerror: (() => void) | null = null
    state: "inactive" | "recording" | "paused" = "inactive"
    constructor() { HeaderFirstRecorder.last = this }
    static isTypeSupported() { return true }
    start() { this.state = "recording" }
    emitChunk(tag: number) { this.ondataavailable?.({ data: new Blob([new Uint8Array([tag])], { type: "audio/webm;codecs=opus" }) }) }
    stop() { this.state = "inactive"; queueMicrotask(() => this.onstop?.()) }
  }
  class HeaderFirstOfflineAudioContext {
    async decodeAudioData() {
      decodeAttempts += 1
      if (decodeAttempts === 1) throw new Error("EncodingError: header-only initial chunk")
      return { duration: 0.7, sampleRate: 16_000, numberOfChannels: 1, getChannelData: () => new Float32Array(Math.round(16_000 * 0.7)).fill(0.2) }
    }
  }
  const env = {
    getUserMedia: async () => ({ getTracks: () => [{ stop() {} }] }),
    MediaRecorder: HeaderFirstRecorder as never,
    AudioContext: class { async close() {} } as never,
    OfflineAudioContext: HeaderFirstOfflineAudioContext as never,
  } as unknown as Parameters<typeof browserDictationRecorder>[0]

  const preUploaded: Uint8Array[] = []
  const recording = await browserDictationRecorder(env)!.begin(chunk => preUploaded.push(new Uint8Array(chunk)))
  HeaderFirstRecorder.last!.emitChunk(1)
  await new Promise(resolve => setTimeout(resolve, 520))
  HeaderFirstRecorder.last!.emitChunk(2)
  await new Promise(resolve => setTimeout(resolve, 20))
  assert.equal(preUploaded.length, 1, "progressive pre-upload recovers on the next decodable prefix chunk")
  recording.abort()
})
