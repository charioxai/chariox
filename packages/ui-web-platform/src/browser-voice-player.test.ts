// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import {
  browserVoicePlayer,
  pcm16LeToFloat32,
  type VoiceAudioBuffer,
  type VoiceAudioBufferSourceNode,
  type VoiceAudioContext,
  type VoicePlayer,
} from "./browser-voice-player.js"

function pcm16(samples: readonly number[]): Uint8Array {
  const view = new DataView(new ArrayBuffer(samples.length * 2))
  samples.forEach((value, index) => view.setInt16(index * 2, value, true))
  return new Uint8Array(view.buffer)
}

class FakeAudioContext implements VoiceAudioContext {
  currentTime = 1.0
  destination = { kind: "destination" }
  state: "running" | "suspended" | "closed" = "running"
  resumed = 0
  suspended = 0
  closed = 0
  resumeGate: Promise<void> | null = null
  suspendGate: Promise<void> | null = null
  readonly buffers: { channels: number; length: number; sampleRate: number; data: Float32Array; duration: number }[] = []
  readonly sources: {
    buffer: VoiceAudioBuffer | null
    onended: (() => void) | null
    startedAt: number | null
    stoppedAt: number | null
    disconnected: boolean
    connected: boolean
  }[] = []

  async resume(): Promise<void> {
    this.resumed++
    if (this.resumeGate) await this.resumeGate
    this.state = "running"
  }

  async suspend(): Promise<void> {
    this.suspended++
    if (this.suspendGate) await this.suspendGate
    this.state = "suspended"
  }

  async close(): Promise<void> {
    this.closed++
    this.state = "closed"
  }

  createBuffer(channels: number, length: number, sampleRate: number): VoiceAudioBuffer {
    const data = new Float32Array(length)
    const duration = length / sampleRate
    const record = { channels, length, sampleRate, data, duration }
    this.buffers.push(record)
    return { duration, getChannelData: () => data }
  }

  createBufferSource(): VoiceAudioBufferSourceNode {
    const record = {
      buffer: null as VoiceAudioBuffer | null,
      onended: null as (() => void) | null,
      startedAt: null as number | null,
      stoppedAt: null as number | null,
      disconnected: false,
      connected: false,
    }
    this.sources.push(record)
    return {
      get buffer() { return record.buffer },
      set buffer(value) { record.buffer = value },
      get onended() { return record.onended },
      set onended(value) { record.onended = value },
      connect() { record.connected = true },
      disconnect() { record.disconnected = true },
      start(when = 0) { record.startedAt = when },
      stop(when = 0) { record.stoppedAt = when },
    }
  }
}

test("pcm16LeToFloat32 converts signed 16-bit LE samples accurately including non-zero byteOffset", () => {
  const full = new Uint8Array(10)
  full.set(pcm16([-32768, 0, 16384, 32767]), 2)
  const slice = full.subarray(2, 10)
  const out = pcm16LeToFloat32(slice)
  assert.equal(out.length, 4)
  assert.equal(out[0], -1)
  assert.equal(out[1], 0)
  assert.equal(out[2], 0.5)
  assert.ok(Math.abs(out[3]! - 32767 / 32768) < 1e-6)
  // Odd trailing byte is ignored safely.
  assert.equal(pcm16LeToFloat32(new Uint8Array([0, 0, 255])).length, 1)
})

test("browserVoicePlayer schedules mono PCM buffers back-to-back and resolves when ended", async () => {
  let ctx!: FakeAudioContext
  const player = browserVoicePlayer({
    AudioContext: class extends FakeAudioContext {
      constructor() { super(); ctx = this }
    },
  })!
  assert.ok(player)
  const chunk1 = pcm16(new Array(2205).fill(16384)) // 0.1s at 22050 Hz
  const chunk2 = pcm16(new Array(2205).fill(-16384))

  const p1 = player.play(chunk1, 22050)
  const p2 = player.play(chunk2, 22050)
  await Promise.resolve()

  assert.equal(ctx.buffers.length, 2)
  assert.equal(ctx.buffers[0]!.channels, 1)
  assert.equal(ctx.buffers[0]!.sampleRate, 22050)
  assert.equal(ctx.buffers[0]!.data[0], 0.5)
  assert.equal(ctx.buffers[1]!.data[0], -0.5)
  assert.equal(ctx.sources[0]!.startedAt, 1.0)
  assert.ok(Math.abs(ctx.sources[1]!.startedAt! - 1.1) < 1e-6)

  ctx.sources[0]!.onended?.()
  ctx.sources[1]!.onended?.()
  await Promise.all([p1, p2])
  await player.close()
  assert.equal(ctx.closed, 1)
})

test("stop() halts active playback immediately and cancels playback waiting on resume()", async () => {
  let ctx!: FakeAudioContext
  const player = browserVoicePlayer({
    AudioContext: class extends FakeAudioContext {
      constructor() { super(); ctx = this }
    },
  })!
  const p1 = player.play(pcm16([1000, 2000, 3000, 4000]), 24000)
  await Promise.resolve()
  const t0 = performance.now()
  player.stop()
  await p1
  const elapsedMs = performance.now() - t0
  assert.ok(elapsedMs < 20, `stop took ${elapsedMs}ms`)
  assert.equal(ctx.sources[0]!.stoppedAt, 0)
  assert.equal(ctx.sources[0]!.disconnected, true)
  assert.equal(ctx.suspended, 1, "stop() suspends running AudioContext so PipeWire sink-input corks immediately")

  // If stop() runs while waiting for a suspended AudioContext to resume, no source starts.
  let releaseResume = () => {}
  ctx.state = "suspended"
  ctx.resumeGate = new Promise<void>(resolve => { releaseResume = resolve })
  const p2 = player.play(pcm16([500, 500]), 24000)
  await Promise.resolve()
  player.stop()
  releaseResume()
  await p2
  assert.equal(ctx.sources.length, 1, "stopped playback does not create a new source after resume")

  // If play() runs while stop()'s async suspend() is still in flight, play() waits for suspend() and resumes before starting.
  ctx.state = "running"
  ctx.resumeGate = null
  let releaseSuspend = () => {}
  ctx.suspendGate = new Promise<void>(resolve => { releaseSuspend = resolve })
  player.stop()
  assert.equal(ctx.state, "running", "suspend() is still in flight")
  const p3 = player.play(pcm16([900, 900]), 24000)
  await Promise.resolve()
  assert.equal(ctx.sources.length, 1, "source must not start until in-flight suspend settles and resumes")
  releaseSuspend()
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(ctx.state, "running")
  assert.equal(ctx.sources.length, 2)
  ctx.sources[1]!.onended?.()
  await p3
  await player.close()
})

test("browserVoicePlayer uses an injected override player and returns undefined without AudioContext", async () => {
  const captured: { pcm: Uint8Array; sampleRateHz: number }[] = []
  const injected: VoicePlayer = {
    async play(pcm, sampleRateHz) { captured.push({ pcm, sampleRateHz }) },
    stop() {},
    async close() {},
  }
  const player = browserVoicePlayer({ override: injected })!
  const bytes = pcm16([123, -456])
  await player.play(bytes, 22050)
  assert.equal(captured.length, 1)
  assert.deepEqual([...captured[0]!.pcm], [...bytes])
  assert.equal(captured[0]!.sampleRateHz, 22050)

  assert.equal(browserVoicePlayer({}), undefined)
})

test("browserVoicePlayer cleans up when source.start throws, ignores invalid sample rates, and recovers from closed AudioContext", async () => {
  const contexts: FakeAudioContext[] = []
  let failStart = true
  const player = browserVoicePlayer({
    AudioContext: class extends FakeAudioContext {
      constructor() { super(); contexts.push(this) }
      override createBufferSource(): VoiceAudioBufferSourceNode {
        const node = super.createBufferSource()
        const origStart = node.start.bind(node)
        node.start = (when?: number) => {
          if (failStart) throw new Error("start failed")
          origStart(when)
        }
        return node
      }
    },
  })!

  await player.play(pcm16([100, 200]), 0)
  await player.play(pcm16([100, 200]), Number.NaN)
  assert.equal(contexts.length, 0, "invalid sampleRateHz never creates an AudioContext")

  await assert.rejects(player.play(pcm16([1000, 2000]), 22050), /start failed/)
  assert.equal(contexts[0]!.sources[0]!.disconnected, true, "failed start disconnects source")
  assert.equal(contexts[0]!.sources[0]!.onended, null, "failed start detaches onended")

  failStart = false
  contexts[0]!.state = "closed"
  const next = player.play(pcm16([1000, 2000]), 22050)
  await Promise.resolve()
  assert.equal(contexts.length, 2, "closed AudioContext is replaced on next play")
  contexts[1]!.sources[0]!.onended?.()
  await next
  await player.close()
})
