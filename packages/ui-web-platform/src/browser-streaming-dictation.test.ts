// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { beginBrowserBatchDictation, computeNormalizedLevel, downsampleFloat32ToPcm16, startBrowserLivePcmCapture } from "./browser-streaming-dictation.js"

test("downsampleFloat32ToPcm16 converts 48 kHz mono float32 to 16 kHz s16le PCM", () => {
  const input = new Float32Array(4800) // 100 ms at 48 kHz -> 1600 samples at 16 kHz
  input.fill(0.5)
  const pcm = downsampleFloat32ToPcm16(input, 48_000)
  assert.equal(pcm.byteLength, 1600 * 2)
  const view = new DataView(pcm.buffer, pcm.byteOffset, pcm.byteLength)
  const first = view.getInt16(0, true)
  assert.ok(Math.abs(first - 16384) <= 2, `expected ~16384, got ${first}`)
})

test("downsampleFloat32ToPcm16 clamps out-of-range samples safely", () => {
  const input = new Float32Array([2.5, -2.5])
  const pcm = downsampleFloat32ToPcm16(input, 16_000)
  const view = new DataView(pcm.buffer, pcm.byteOffset, pcm.byteLength)
  assert.equal(view.getInt16(0, true), 32767)
  assert.equal(view.getInt16(2, true), -32767)
})

test("startBrowserLivePcmCapture resumes suspended AudioContext and stops tracks if setup throws", async () => {
  let resumed = 0
  let tracksStopped = 0
  const stream = {
    getTracks: () => [{ stop: () => { tracksStopped += 1 } }],
  } as unknown as MediaStream

  class SuspendedAudioContext {
    state = "suspended"
    sampleRate = 16_000
    destination = {}
    async resume() { resumed += 1; this.state = "running" }
    createMediaStreamSource() { return { connect() {}, disconnect() {} } }
    createScriptProcessor() { return { onaudioprocess: null, connect() {}, disconnect() {} } }
    async close() {}
  }

  const live = await startBrowserLivePcmCapture(() => {}, {
    getUserMedia: async () => stream,
    AudioContext: SuspendedAudioContext as unknown as new () => AudioContext,
  })
  assert.equal(resumed, 1, "suspended AudioContext must be resumed")
  await live.stop()
  assert.equal(tracksStopped, 1)

  let leakedStopped = 0
  const failingStream = {
    getTracks: () => [{ stop: () => { leakedStopped += 1 } }],
  } as unknown as MediaStream
  class ThrowingAudioContext {
    state = "running"
    createMediaStreamSource() { throw new Error("node failure") }
    async close() {}
  }
  await assert.rejects(
    startBrowserLivePcmCapture(() => {}, {
      getUserMedia: async () => failingStream,
      AudioContext: ThrowingAudioContext as unknown as new () => AudioContext,
    }),
    /node failure/,
  )
  assert.equal(leakedStopped, 1, "MediaStream tracks must be stopped when Web Audio setup throws")

  let resumeFailStopped = 0
  const resumeFailStream = {
    getTracks: () => [{ stop: () => { resumeFailStopped += 1 } }],
  } as unknown as MediaStream
  class RejectedResumeContext {
    state = "suspended"
    async resume() { throw new Error("autoplay denied") }
    async close() {}
  }
  await assert.rejects(
    startBrowserLivePcmCapture(() => {}, {
      getUserMedia: async () => resumeFailStream,
      AudioContext: RejectedResumeContext as unknown as new () => AudioContext,
    }),
    /autoplay denied/,
  )
  assert.equal(resumeFailStopped, 1, "MediaStream tracks must be stopped when AudioContext.resume rejects")
})

test("downsampleFloat32ToPcm16 guards non-finite rates/samples and batch abort settles stop() cleanly", async () => {
  assert.equal(downsampleFloat32ToPcm16(new Float32Array([0.5, 0.5]), Number.NaN).byteLength, 0)
  assert.equal(downsampleFloat32ToPcm16(new Float32Array([0.5, 0.5]), Number.POSITIVE_INFINITY).byteLength, 0)
  const mixed = downsampleFloat32ToPcm16(new Float32Array([Number.NaN, 1, 1]), 48_000)
  assert.equal(mixed.byteLength, 2)
  const sample = new DataView(mixed.buffer, mixed.byteOffset, mixed.byteLength).getInt16(0, true)
  assert.ok(sample > 20000, `expected finite average (~21845), got ${sample}`)

  let stoppedTracks = 0
  class FakeRecorder {
    state: "inactive" | "recording" | "paused" = "inactive"
    ondataavailable: ((event: { readonly data: Blob }) => void) | null = null
    onstop: (() => void) | null = null
    onerror: (() => void) | null = null
    start() { this.state = "recording" }
    stop() { this.state = "inactive" }
  }
  const recording = await beginBrowserBatchDictation({
    getUserMedia: async () => ({ getTracks: () => [{ stop: () => { stoppedTracks += 1 } }] }) as unknown as MediaStream,
    MediaRecorder: FakeRecorder as unknown as Parameters<typeof beginBrowserBatchDictation>[0]["MediaRecorder"],
    AudioContext: (class {}) as unknown as new () => AudioContext,
    OfflineAudioContext: (class {}) as unknown as new (c: number, l: number, r: number) => OfflineAudioContext,
  })
  recording.abort()
  assert.equal(stoppedTracks, 1)
  await assert.rejects(() => recording.stop(), /stopped|Dictation/)
})

test("row 1360: startBrowserLivePcmCapture omits autoGainControl and routes processor through a zero-gain sink node", async () => {
  let seenConstraints: MediaStreamConstraints | null = null
  const connections: string[] = []
  let sinkDisconnected = 0
  const gainNode = {
    gain: { value: 1 },
    connect(target: unknown) { if (target === dest) connections.push("gain->dest") },
    disconnect() { sinkDisconnected += 1 },
  }
  const dest = { kind: "destination" }
  const stream = { getTracks: () => [{ stop() {} }] } as unknown as MediaStream
  class GainAudioContext {
    state = "running"
    sampleRate = 16_000
    destination = dest
    createMediaStreamSource() { return { connect() { connections.push("source->processor") }, disconnect() {} } }
    createScriptProcessor() {
      return {
        onaudioprocess: null,
        connect(target: unknown) {
          if (target === gainNode) connections.push("processor->gain")
          if (target === dest) connections.push("processor->dest")
        },
        disconnect() {},
      }
    }
    createGain() { return gainNode }
    async close() {}
  }

  const live = await startBrowserLivePcmCapture(() => {}, {
    getUserMedia: async constraints => { seenConstraints = constraints; return stream },
    AudioContext: GainAudioContext as unknown as new () => AudioContext,
  })
  const audio = (seenConstraints as MediaStreamConstraints | null)?.audio as MediaTrackConstraints
  assert.equal(audio.autoGainControl, undefined, "must not force WebRTC autoGainControl on live PCM capture")
  assert.equal(gainNode.gain.value, 0, "sink GainNode must be muted (gain = 0)")
  assert.deepEqual(connections, ["source->processor", "processor->gain", "gain->dest"])
  await live.stop()
  assert.equal(sinkDisconnected, 1, "zero-gain sink must disconnect on stop()")
})

test("startBrowserLivePcmCapture rejects with micMuted and releases track when browser audio track is muted", async () => {
  let stopped = 0
  const track = { muted: true, enabled: true, stop() { stopped += 1 } }
  const stream = { getTracks: () => [track], getAudioTracks: () => [track] } as unknown as MediaStream
  class UnusedAudioContext {}
  await assert.rejects(
    () => startBrowserLivePcmCapture(() => {}, {
      getUserMedia: async () => stream,
      AudioContext: UnusedAudioContext as unknown as new () => AudioContext,
    }),
    (error: unknown) => error instanceof Error && (error as { failure?: string }).failure === "micMuted",
  )
  assert.equal(stopped, 1, "muted capture track is released immediately")
})

test("computeNormalizedLevel maps silence to 0 and speech amplitude smoothly into (0, 1]", () => {
  const silence = new Float32Array(512)
  assert.equal(computeNormalizedLevel(silence), 0)
  const faintNoise = new Float32Array(512).fill(0.001)
  assert.equal(computeNormalizedLevel(faintNoise), 0)
  const speech = new Float32Array(512)
  for (let i = 0; i < speech.length; i++) speech[i] = 0.2 * Math.sin(i * 0.25)
  const level = computeNormalizedLevel(speech)
  assert.ok(level > 0.2 && level <= 1, `expected speech level in (0.2, 1], got ${level}`)
})

test("beginBrowserBatchDictation releases mic tracks and level meter on rapid stop even if Chromium drops onstop or recorder is inactive", async () => {
  const makeFakeAudioContext = (onClose: () => void) =>
    class FakeAudioContext {
      state = "running"
      sampleRate = 16_000
      createMediaStreamSource() { return { connect() {}, disconnect() {} } }
      createAnalyser() {
        return {
          fftSize: 512,
          smoothingTimeConstant: 0.4,
          getFloatTimeDomainData() {},
          disconnect() {},
        }
      }
      async decodeAudioData() {
        return { duration: 0.1, sampleRate: 16_000, getChannelData: () => new Float32Array(160) }
      }
      async close() { onClose() }
    }

  // Case 1: Recorder drops onstop after rapid start/stop (stays silent).
  let tracksStopped1 = 0
  let meterClosed1 = 0
  class SilentStopRecorder {
    state: "inactive" | "recording" | "paused" = "inactive"
    ondataavailable: ((event: { readonly data: Blob }) => void) | null = null
    onstop: (() => void) | null = null
    onerror: (() => void) | null = null
    start() { this.state = "recording" }
    stop() { this.state = "inactive" /* intentionally drops onstop */ }
  }
  const rec1 = await beginBrowserBatchDictation(
    {
      getUserMedia: async () => ({ getTracks: () => [{ stop: () => { tracksStopped1 += 1 } }] }) as unknown as MediaStream,
      MediaRecorder: SilentStopRecorder as unknown as Parameters<typeof beginBrowserBatchDictation>[0]["MediaRecorder"],
      AudioContext: makeFakeAudioContext(() => { meterClosed1 += 1 }) as unknown as new () => AudioContext,
      OfflineAudioContext: (class {}) as unknown as new (c: number, l: number, r: number) => OfflineAudioContext,
      stopFallbackMs: 25,
    },
    undefined,
    () => {},
  )
  await rec1.stop().catch(() => {})
  assert.equal(tracksStopped1, 1, "mic track must stop when MediaRecorder drops onstop")
  assert.ok(meterClosed1 >= 1, "level meter AudioContext must close when MediaRecorder drops onstop")

  // Case 2: Recorder is already inactive when stop() runs without having fired onstop.
  let tracksStopped2 = 0
  let meterClosed2 = 0
  class AlreadyInactiveRecorder {
    state: "inactive" | "recording" | "paused" = "inactive"
    ondataavailable: ((event: { readonly data: Blob }) => void) | null = null
    onstop: (() => void) | null = null
    onerror: (() => void) | null = null
    start() { /* stays inactive */ }
    stop() {}
  }
  const rec2 = await beginBrowserBatchDictation(
    {
      getUserMedia: async () => ({ getTracks: () => [{ stop: () => { tracksStopped2 += 1 } }] }) as unknown as MediaStream,
      MediaRecorder: AlreadyInactiveRecorder as unknown as Parameters<typeof beginBrowserBatchDictation>[0]["MediaRecorder"],
      AudioContext: makeFakeAudioContext(() => { meterClosed2 += 1 }) as unknown as new () => AudioContext,
      OfflineAudioContext: (class {}) as unknown as new (c: number, l: number, r: number) => OfflineAudioContext,
      stopFallbackMs: 25,
    },
    undefined,
    () => {},
  )
  await rec2.stop().catch(() => {})
  assert.equal(tracksStopped2, 1, "mic track must stop when recorder is already inactive on stop()")
  assert.ok(meterClosed2 >= 1, "level meter AudioContext must close when recorder is already inactive on stop()")
})

test("row 1430: batch and live capture tolerate transient PipeWire track.muted=true when track unmutes within grace window", async () => {
  const makeTransientMutedTrack = (unmuteDelayMs: number) => {
    const listeners = new Set<() => void>()
    const track = {
      muted: true,
      enabled: true,
      stopped: 0,
      stop() { this.stopped += 1 },
      addEventListener(type: string, fn: () => void) { if (type === "unmute") listeners.add(fn) },
      removeEventListener(type: string, fn: () => void) { if (type === "unmute") listeners.delete(fn) },
    }
    setTimeout(() => {
      track.muted = false
      for (const fn of [...listeners]) fn()
    }, unmuteDelayMs)
    return track
  }

  class QuickRecorder {
    state: "inactive" | "recording" | "paused" = "inactive"
    ondataavailable: ((event: { readonly data: Blob }) => void) | null = null
    onstop: (() => void) | null = null
    onerror: (() => void) | null = null
    start() { this.state = "recording" }
    stop() { this.state = "inactive"; this.onstop?.() }
  }
  const batchTrack = makeTransientMutedTrack(20)
  const batchRec = await beginBrowserBatchDictation({
    getUserMedia: async () => ({ getTracks: () => [batchTrack], getAudioTracks: () => [batchTrack] }) as unknown as MediaStream,
    MediaRecorder: QuickRecorder as unknown as Parameters<typeof beginBrowserBatchDictation>[0]["MediaRecorder"],
    AudioContext: (class {
      state = "running"
      async decodeAudioData() { return { duration: 0.5, sampleRate: 16_000, getChannelData: () => new Float32Array(8000).fill(0.1) } }
      async close() {}
    }) as unknown as new () => AudioContext,
    OfflineAudioContext: (class {}) as unknown as new (c: number, l: number, r: number) => OfflineAudioContext,
  })
  const pcm = await batchRec.stop()
  assert.ok(pcm.byteLength > 0, "transiently muted PipeWire track must record after unmuting within grace")
  assert.equal(batchTrack.stopped, 1)

  const liveTrack = makeTransientMutedTrack(20)
  const liveRec = await startBrowserLivePcmCapture(() => {}, {
    getUserMedia: async () => ({ getTracks: () => [liveTrack], getAudioTracks: () => [liveTrack] }) as unknown as MediaStream,
    AudioContext: (class {
      state = "running"
      sampleRate = 16_000
      destination = {}
      createMediaStreamSource() { return { connect() {}, disconnect() {} } }
      createScriptProcessor() { return { onaudioprocess: null, connect() {}, disconnect() {} } }
      async close() {}
    }) as unknown as new () => AudioContext,
  })
  await liveRec.stop()
  assert.equal(liveTrack.stopped, 1)
})

test("row 1430: toKernelPcm falls back to AudioContext.decodeAudioData with intact bytes when OfflineAudioContext.decodeAudioData detaches and rejects", async () => {
  let audioContextDecodes = 0
  let audioContextClosed = 0
  let fallbackBytes: number[] = []
  class FailingOfflineContext {
    decodeAudioData(buf: ArrayBuffer) {
      // Real Web Audio decodeAudioData detaches its input ArrayBuffer even when decoding rejects.
      structuredClone(buf, { transfer: [buf] })
      return Promise.reject(new Error("Unable to decode audio data"))
    }
  }
  class FallbackAudioContext {
    state = "running"
    async decodeAudioData(buf: ArrayBuffer) {
      if (buf.byteLength === 0) throw new Error("Cannot decode detached ArrayBuffer")
      fallbackBytes = Array.from(new Uint8Array(buf))
      audioContextDecodes += 1
      return { duration: 0.5, sampleRate: 16_000, numberOfChannels: 1, getChannelData: () => new Float32Array(8000).fill(0.25) }
    }
    async close() { audioContextClosed += 1 }
  }
  class SimpleRecorder {
    state: "inactive" | "recording" | "paused" = "inactive"
    ondataavailable: ((event: { readonly data: Blob }) => void) | null = null
    onstop: (() => void) | null = null
    onerror: (() => void) | null = null
    start() {
      this.state = "recording"
      this.ondataavailable?.({ data: new Blob([new Uint8Array([1, 2, 3, 4])], { type: "audio/webm;codecs=opus" }) })
    }
    stop() { this.state = "inactive"; this.onstop?.() }
  }
  const rec = await beginBrowserBatchDictation({
    getUserMedia: async () => ({ getTracks: () => [{ stop() {} }] }) as unknown as MediaStream,
    MediaRecorder: SimpleRecorder as unknown as Parameters<typeof beginBrowserBatchDictation>[0]["MediaRecorder"],
    AudioContext: FallbackAudioContext as unknown as new () => AudioContext,
    OfflineAudioContext: FailingOfflineContext as unknown as new (c: number, l: number, r: number) => OfflineAudioContext,
  })
  const pcm = await rec.stop()
  assert.equal(audioContextDecodes, 1, "must fall back to AudioContext.decodeAudioData when OfflineAudioContext rejects")
  assert.deepEqual(fallbackBytes, [1, 2, 3, 4], "fallback decodeAudioData must receive an un-detached copy of the encoded audio")
  assert.equal(audioContextClosed, 1, "fallback AudioContext must close cleanly")
  assert.equal(pcm.byteLength, 16_000)
})

test("row 2449: batch capture starts MediaRecorder before transient PipeWire unmute fires and cleans up if permanently muted", async () => {
  const events: string[] = []
  const listeners = new Set<() => void>()
  const transientTrack = {
    muted: true,
    enabled: true,
    stopped: 0,
    stop() { this.stopped += 1 },
    addEventListener(type: string, fn: () => void) { if (type === "unmute") listeners.add(fn) },
    removeEventListener(type: string, fn: () => void) { if (type === "unmute") listeners.delete(fn) },
  }
  setTimeout(() => {
    events.push("unmute")
    transientTrack.muted = false
    for (const fn of [...listeners]) fn()
  }, 40)

  class OrderRecorder {
    state: "inactive" | "recording" | "paused" = "inactive"
    ondataavailable: ((event: { readonly data: Blob }) => void) | null = null
    onstop: (() => void) | null = null
    onerror: (() => void) | null = null
    start() {
      events.push("recorder.start")
      this.state = "recording"
    }
    stop() {
      this.state = "inactive"
      this.onstop?.()
    }
  }

  const rec = await beginBrowserBatchDictation({
    getUserMedia: async () => ({ getTracks: () => [transientTrack], getAudioTracks: () => [transientTrack] }) as unknown as MediaStream,
    MediaRecorder: OrderRecorder as unknown as Parameters<typeof beginBrowserBatchDictation>[0]["MediaRecorder"],
    AudioContext: (class {
      state = "running"
      async decodeAudioData() { return { duration: 0.5, sampleRate: 16_000, getChannelData: () => new Float32Array(8000).fill(0.1) } }
      async close() {}
    }) as unknown as new () => AudioContext,
    OfflineAudioContext: (class {}) as unknown as new (c: number, l: number, r: number) => OfflineAudioContext,
  })
  assert.deepEqual(events, ["recorder.start", "unmute"], "MediaRecorder must start immediately before waiting for PipeWire track unmute")
  await rec.stop()
  assert.equal(transientTrack.stopped, 1)

  // Permanently muted track must still stop MediaRecorder, release track, and reject with micMuted.
  let mutedRecStops = 0
  const stuckTrack = {
    muted: true,
    enabled: true,
    stopped: 0,
    stop() { this.stopped += 1 },
    addEventListener() {},
    removeEventListener() {},
  }
  class StuckRecorder {
    state: "inactive" | "recording" | "paused" = "inactive"
    ondataavailable: ((event: { readonly data: Blob }) => void) | null = null
    onstop: (() => void) | null = null
    onerror: (() => void) | null = null
    start() { this.state = "recording" }
    stop() { mutedRecStops += 1; this.state = "inactive"; this.onstop?.() }
  }
  await assert.rejects(
    () => beginBrowserBatchDictation({
      getUserMedia: async () => ({ getTracks: () => [stuckTrack], getAudioTracks: () => [stuckTrack] }) as unknown as MediaStream,
      MediaRecorder: StuckRecorder as unknown as Parameters<typeof beginBrowserBatchDictation>[0]["MediaRecorder"],
      AudioContext: (class {}) as unknown as new () => AudioContext,
      OfflineAudioContext: (class {}) as unknown as new (c: number, l: number, r: number) => OfflineAudioContext,
    }),
    (err: unknown) => (err as { failure?: string })?.failure === "micMuted",
  )
  assert.equal(mutedRecStops, 1, "permanently muted track must stop MediaRecorder on rejection")
  assert.equal(stuckTrack.stopped, 1, "permanently muted track must stop MediaStream track on rejection")
})

test("row 2530: live dictation keeps opaque Linux default when real audio flows, and hot-swaps to concrete[0] when Chrome AUDIO_FAKE 500ms beep arrives", async () => {
  const sampleRate = 16_000
  const makeChromeBeepSignal = (totalMs: number): Float32Array => {
    const out = new Float32Array(Math.round((sampleRate * totalMs) / 1000))
    for (const startMs of [480, 980, 1480]) {
      const s0 = Math.round((sampleRate * startMs) / 1000)
      const s1 = Math.min(out.length, Math.round((sampleRate * (startMs + 100)) / 1000))
      for (let i = s0; i < s1; i++) {
        out[i] = 0.55 * Math.sin((2 * Math.PI * 325 * (i - s0)) / sampleRate)
      }
    }
    return out
  }
  const makeRealTone = (totalMs: number, freqHz = 880): Float32Array => {
    const out = new Float32Array(Math.round((sampleRate * totalMs) / 1000))
    for (let i = 0; i < out.length; i++) out[i] = 0.25 * Math.sin((2 * Math.PI * freqHz * i) / sampleRate)
    return out
  }

  const linuxDevices = [
    { kind: "audioinput", deviceId: "default", groupId: "grp-default-hash", label: "Default" },
    { kind: "audioinput", deviceId: "hw-first", groupId: "grp-first", label: "First Mic" },
    { kind: "audioinput", deviceId: "hw-second", groupId: "grp-second", label: "Second Mic" },
  ]

  // Case A: Chrome AUDIO_FAKE 500ms 325Hz beep on opaque "Default" while real mics exist ->
  // discards fake beep PCM, stops fake "default" stream, opens hw-first, and streams real audio from hw-first!
  {
    let defaultStopped = 0
    let concreteStopped = 0
    const gumRequests: unknown[] = []
    const defaultStream = {
      id: "default-fake-beep",
      getTracks: () => [{ label: "Default", readyState: "live", getSettings: () => ({ deviceId: "default" }), stop: () => { defaultStopped += 1 }, addEventListener() {}, removeEventListener() {} }],
      getAudioTracks: () => [{ label: "Default", readyState: "live", getSettings: () => ({ deviceId: "default" }), stop: () => { defaultStopped += 1 }, addEventListener() {}, removeEventListener() {} }],
    } as unknown as MediaStream
    const concreteStream = {
      id: "concrete-hw-first",
      getTracks: () => [{ label: "First Mic", readyState: "live", getSettings: () => ({ deviceId: "hw-first" }), stop: () => { concreteStopped += 1 }, addEventListener() {}, removeEventListener() {} }],
      getAudioTracks: () => [{ label: "First Mic", readyState: "live", getSettings: () => ({ deviceId: "hw-first" }), stop: () => { concreteStopped += 1 }, addEventListener() {}, removeEventListener() {} }],
    } as unknown as MediaStream

    const attachedStreams: string[] = []
    let processor: { onaudioprocess: ((ev: { inputBuffer: { getChannelData: (c: number) => Float32Array } }) => void) | null } | null = null
    class FakeCtx {
      state = "running"
      sampleRate = sampleRate
      destination = {}
      createMediaStreamSource(stream: MediaStream) {
        attachedStreams.push((stream as unknown as { id: string }).id)
        return { connect() {}, disconnect() {} }
      }
      createScriptProcessor() {
        processor = { onaudioprocess: null }
        return Object.assign(processor, { connect() {}, disconnect() {} })
      }
      createGain() { return { gain: { value: 1 }, connect() {}, disconnect() {} } }
      async close() {}
    }

    const emitted: Uint8Array[] = []
    const live = await startBrowserLivePcmCapture(
      pcm => emitted.push(pcm),
      {
        enumerateDevices: async () => linuxDevices,
        getUserMedia: async constraints => {
          const id = (constraints.audio as MediaTrackConstraints).deviceId ?? null
          gumRequests.push(id)
          return id === null ? defaultStream : concreteStream
        },
        AudioContext: FakeCtx as unknown as new () => AudioContext,
      },
    )

    // Feed 1300ms of Chrome AUDIO_FAKE 500ms 325Hz beep in 320-sample (20ms) chunks.
    const fakeAudio = makeChromeBeepSignal(1300)
    for (let off = 0; off + 320 <= fakeAudio.length; off += 320) {
      processor!.onaudioprocess!({ inputBuffer: { getChannelData: () => fakeAudio.subarray(off, off + 320) } })
    }
    await new Promise(resolve => setTimeout(resolve, 20))

    assert.equal(defaultStopped, 1, "fake beep default stream must be stopped")
    assert.deepEqual(gumRequests, [null, { exact: "hw-first" }], "must fall back to first concrete mic hw-first")
    assert.deepEqual(attachedStreams, ["default-fake-beep", "concrete-hw-first"], "AudioContext must hot-swap to concrete mic")
    assert.equal(emitted.length, 0, "fake beep audio must never be emitted to onPcm")

    // Now feed real audio from hw-first -> must flow cleanly to onPcm.
    const realAudio = makeRealTone(100, 880)
    processor!.onaudioprocess!({ inputBuffer: { getChannelData: () => realAudio } })
    assert.ok(emitted.length >= 1 && emitted[0]!.byteLength === realAudio.length * 2, "real mic audio must flow after fallback")

    await live.stop()
    assert.equal(concreteStopped, 1, "concrete fallback stream must be stopped on stop()")
  }

  // Case B: Opaque Linux "Default" carrying real microphone audio -> keeps default open from first sound, zero fallback!
  {
    let defaultStopped = 0
    const gumRequests: unknown[] = []
    const defaultStream = {
      id: "default-real-mic",
      getTracks: () => [{ label: "Default", readyState: "live", getSettings: () => ({ deviceId: "default" }), stop: () => { defaultStopped += 1 }, addEventListener() {}, removeEventListener() {} }],
      getAudioTracks: () => [{ label: "Default", readyState: "live", getSettings: () => ({ deviceId: "default" }), stop: () => { defaultStopped += 1 }, addEventListener() {}, removeEventListener() {} }],
    } as unknown as MediaStream

    let processor: { onaudioprocess: ((ev: { inputBuffer: { getChannelData: (c: number) => Float32Array } }) => void) | null } | null = null
    class FakeCtx {
      state = "running"
      sampleRate = sampleRate
      destination = {}
      createMediaStreamSource() { return { connect() {}, disconnect() {} } }
      createScriptProcessor() {
        processor = { onaudioprocess: null }
        return Object.assign(processor, { connect() {}, disconnect() {} })
      }
      createGain() { return { gain: { value: 1 }, connect() {}, disconnect() {} } }
      async close() {}
    }

    const emitted: Uint8Array[] = []
    const live = await startBrowserLivePcmCapture(
      pcm => emitted.push(pcm),
      {
        enumerateDevices: async () => linuxDevices,
        getUserMedia: async constraints => {
          gumRequests.push((constraints.audio as MediaTrackConstraints).deviceId ?? null)
          return defaultStream
        },
        AudioContext: FakeCtx as unknown as new () => AudioContext,
      },
    )

    const realAudio = makeRealTone(120, 880)
    for (let off = 0; off + 320 <= realAudio.length; off += 320) {
      processor!.onaudioprocess!({ inputBuffer: { getChannelData: () => realAudio.subarray(off, off + 320) } })
    }
    const totalBytes = emitted.reduce((sum, buf) => sum + buf.byteLength, 0)
    assert.equal(totalBytes, realAudio.length * 2, "must deliver real audio from the very first sample with zero loss")
    assert.deepEqual(gumRequests, [null], "must keep system default open without falling back")
    assert.equal(defaultStopped, 0, "real default stream must stay open while listening")
    await live.stop()
    assert.equal(defaultStopped, 1)
  }

  // Case C: Compact/batch MediaRecorder dictation holds progressive onPcm uploads while classifying opaque default,
  // discards fake beep prefixes on fallback to hw-first, and releases buffered real audio once classified.
  {
    let defaultStopped = 0
    let concreteStopped = 0
    const recorderStreams: string[] = []
    const recorders: FakeBatchRecorder[] = []
    const defaultStream = {
      id: "batch-default-fake",
      getTracks: () => [{ label: "Default", readyState: "live", muted: false, getSettings: () => ({ deviceId: "default" }), stop: () => { defaultStopped += 1 }, addEventListener() {}, removeEventListener() {} }],
      getAudioTracks: () => [{ label: "Default", readyState: "live", muted: false, getSettings: () => ({ deviceId: "default" }), stop: () => { defaultStopped += 1 }, addEventListener() {}, removeEventListener() {} }],
    } as unknown as MediaStream
    const concreteStream = {
      id: "batch-concrete-first",
      getTracks: () => [{ label: "First Mic", readyState: "live", muted: false, getSettings: () => ({ deviceId: "hw-first" }), stop: () => { concreteStopped += 1 }, addEventListener() {}, removeEventListener() {} }],
      getAudioTracks: () => [{ label: "First Mic", readyState: "live", muted: false, getSettings: () => ({ deviceId: "hw-first" }), stop: () => { concreteStopped += 1 }, addEventListener() {}, removeEventListener() {} }],
    } as unknown as MediaStream

    let probeProc: { onaudioprocess: ((ev: { inputBuffer: { getChannelData: (c: number) => Float32Array } }) => void) | null } | null = null
    class ProbeCtx {
      state = "running"
      sampleRate = sampleRate
      destination = {}
      createMediaStreamSource() { return { connect() {}, disconnect() {} } }
      createScriptProcessor() {
        probeProc = { onaudioprocess: null }
        return Object.assign(probeProc, { connect() {}, disconnect() {} })
      }
      createGain() { return { gain: { value: 1 }, connect() {}, disconnect() {} } }
      async decodeAudioData() { return { duration: 1.0, sampleRate, getChannelData: () => new Float32Array(sampleRate).fill(0.25) } }
      async close() {}
    }
    class OfflineDec {
      async decodeAudioData() { return { duration: 1.0, sampleRate, getChannelData: () => new Float32Array(sampleRate).fill(0.25) } }
    }
    class FakeBatchRecorder {
      state: "inactive" | "recording" | "paused" = "inactive"
      ondataavailable: ((event: { readonly data: Blob }) => void) | null = null
      onstop: (() => void) | null = null
      onerror: (() => void) | null = null
      constructor(stream: MediaStream) {
        recorderStreams.push((stream as unknown as { id: string }).id)
        recorders.push(this)
      }
      start() { this.state = "recording" }
      stop() { this.state = "inactive"; this.onstop?.() }
    }

    const uploadedPcm: Uint8Array[] = []
    const batch = await beginBrowserBatchDictation(
      {
        enumerateDevices: async () => linuxDevices,
        getUserMedia: async c => ((c.audio as MediaTrackConstraints).deviceId ? concreteStream : defaultStream),
        MediaRecorder: FakeBatchRecorder as unknown as Parameters<typeof beginBrowserBatchDictation>[0]["MediaRecorder"],
        AudioContext: ProbeCtx as unknown as new () => AudioContext,
        OfflineAudioContext: OfflineDec as unknown as new (c: number, l: number, r: number) => OfflineAudioContext,
      },
      pcm => uploadedPcm.push(pcm),
    )

    // Emit MediaRecorder data chunks while fake beep classification is still pending: 0 bytes may upload!
    recorders[0]!.ondataavailable?.({ data: new Blob([new Uint8Array(4096)]) })
    await new Promise(resolve => setTimeout(resolve, 20))
    assert.equal(uploadedPcm.length, 0, "must hold progressive batch uploads while opaque default classification is pending")

    // Feed Chrome AUDIO_FAKE 500ms 325Hz beep -> switches to hw-first and discards fake prefix without uploading.
    const fakeAudio = makeChromeBeepSignal(1300)
    for (let off = 0; off + 320 <= fakeAudio.length; off += 320) {
      probeProc!.onaudioprocess?.({ inputBuffer: { getChannelData: () => fakeAudio.subarray(off, off + 320) } })
    }
    await new Promise(resolve => setTimeout(resolve, 30))

    assert.equal(defaultStopped, 1, "batch dictation must stop fake default stream on Chrome beep")
    assert.deepEqual(recorderStreams, ["batch-default-fake", "batch-concrete-first"], "batch dictation must restart MediaRecorder on concrete[0]")
    assert.equal(uploadedPcm.length, 0, "fake beep chunks must never reach onPcm")

    // Now the replacement concrete recorder emits real audio -> progressive upload delivers it cleanly!
    recorders[1]!.ondataavailable?.({ data: new Blob([new Uint8Array(4096)]) })
    await new Promise(resolve => setTimeout(resolve, 30))
    assert.ok(uploadedPcm.length >= 1 && uploadedPcm[0]!.byteLength > 0, "replacement concrete batch recorder must upload real audio")

    batch.abort()
    assert.equal(concreteStopped, 1)
  }

  // Case D: Compact/batch MediaRecorder dictation on real opaque Linux default releases buffered progressive upload as soon as classified real.
  {
    const recorders: Array<{ ondataavailable: ((ev: { readonly data: Blob }) => void) | null; onstop: (() => void) | null; stop(): void }> = []
    const defaultStream = {
      id: "batch-default-real",
      getTracks: () => [{ label: "Default", readyState: "live", muted: false, getSettings: () => ({ deviceId: "default" }), stop: () => {}, addEventListener() {}, removeEventListener() {} }],
      getAudioTracks: () => [{ label: "Default", readyState: "live", muted: false, getSettings: () => ({ deviceId: "default" }), stop: () => {}, addEventListener() {}, removeEventListener() {} }],
    } as unknown as MediaStream
    let probeProc: { onaudioprocess: ((ev: { inputBuffer: { getChannelData: (c: number) => Float32Array } }) => void) | null } | null = null
    class ProbeCtx {
      state = "running"
      sampleRate = sampleRate
      destination = {}
      createMediaStreamSource() { return { connect() {}, disconnect() {} } }
      createScriptProcessor() {
        probeProc = { onaudioprocess: null }
        return Object.assign(probeProc, { connect() {}, disconnect() {} })
      }
      createGain() { return { gain: { value: 1 }, connect() {}, disconnect() {} } }
      async close() {}
    }
    class OfflineDec {
      async decodeAudioData() { return { duration: 1.0, sampleRate, getChannelData: () => new Float32Array(sampleRate).fill(0.25) } }
    }
    class FakeBatchRecorder {
      state: "inactive" | "recording" | "paused" = "inactive"
      ondataavailable: ((event: { readonly data: Blob }) => void) | null = null
      onstop: (() => void) | null = null
      onerror: (() => void) | null = null
      constructor() { recorders.push(this) }
      start() { this.state = "recording" }
      stop() { this.state = "inactive"; this.onstop?.() }
    }
    const uploadedPcm: Uint8Array[] = []
    const batch = await beginBrowserBatchDictation(
      {
        enumerateDevices: async () => linuxDevices,
        getUserMedia: async () => defaultStream,
        MediaRecorder: FakeBatchRecorder as unknown as Parameters<typeof beginBrowserBatchDictation>[0]["MediaRecorder"],
        AudioContext: ProbeCtx as unknown as new () => AudioContext,
        OfflineAudioContext: OfflineDec as unknown as new (c: number, l: number, r: number) => OfflineAudioContext,
      },
      pcm => uploadedPcm.push(pcm),
    )
    recorders[0]!.ondataavailable?.({ data: new Blob([new Uint8Array(4096)]) })
    await new Promise(resolve => setTimeout(resolve, 20))
    assert.equal(uploadedPcm.length, 0, "buffered while pending")
    probeProc!.onaudioprocess?.({ inputBuffer: { getChannelData: () => makeRealTone(40, 880) } })
    await new Promise(resolve => setTimeout(resolve, 30))
    assert.ok(uploadedPcm.length >= 1 && uploadedPcm[0]!.byteLength > 0, "buffered real batch audio releases immediately once classified real")
    batch.abort()
  }
})

test("row 2530: Stop between first and second Chrome AUDIO_FAKE beep discards undecided beep while keeping real short speech", async () => {
  const sampleRate = 16_000
  const makeSingleBeep = (totalMs: number, startMs = 480, durationMs = 100, freqHz = 325): Float32Array => {
    const out = new Float32Array(Math.round((sampleRate * totalMs) / 1000))
    const s0 = Math.round((sampleRate * startMs) / 1000)
    const s1 = Math.min(out.length, Math.round((sampleRate * (startMs + durationMs)) / 1000))
    for (let i = s0; i < s1; i++) {
      out[i] = 0.55 * Math.sin((2 * Math.PI * freqHz * (i - s0)) / sampleRate)
    }
    return out
  }
  const makeShortRealSpeech = (totalMs: number, startMs = 150, durationMs = 160): Float32Array => {
    const out = new Float32Array(Math.round((sampleRate * totalMs) / 1000))
    const s0 = Math.round((sampleRate * startMs) / 1000)
    const s1 = Math.min(out.length, Math.round((sampleRate * (startMs + durationMs)) / 1000))
    for (let i = s0; i < s1; i++) {
      const t = (i - s0) / sampleRate
      const env = Math.sin((Math.PI * (i - s0)) / Math.max(1, s1 - s0))
      // Voiced syllable with pitch glide + formants (irregular zero-crossings, unlike pure sine beep).
      const f0 = 210 + 70 * (t / (durationMs / 1000))
      out[i] = env * (
        0.24 * Math.sin(2 * Math.PI * f0 * t)
        + 0.18 * Math.sin(2 * Math.PI * (f0 * 2.7) * t + 0.4)
        + 0.14 * Math.sin(2 * Math.PI * 1650 * t + 1.1)
      )
    }
    return out
  }
  const makeSoftShortSpeech = (totalMs: number, startMs = 120, durationMs = 180): Float32Array => {
    const out = new Float32Array(Math.round((sampleRate * totalMs) / 1000))
    const s0 = Math.round((sampleRate * startMs) / 1000)
    const s1 = Math.min(out.length, Math.round((sampleRate * (startMs + durationMs)) / 1000))
    for (let i = s0; i < s1; i++) {
      const t = (i - s0) / sampleRate
      out[i] = 0.018 * Math.sin(2 * Math.PI * 260 * t) + 0.012 * Math.sin(2 * Math.PI * 520 * t)
    }
    return out
  }
  const makeVoicedNo = (rate = sampleRate): Float32Array => {
    const out = new Float32Array(Math.round(rate * 0.7))
    for (let i = 0; i < out.length; i++) out[i] = 0.0005 * Math.sin(i * 1.73205)
    const s0 = Math.round(rate * 0.2)
    const s1 = Math.round(rate * 0.39)
    let phase = 0
    for (let i = s0; i < s1; i++) {
      const frac = (i - s0) / Math.max(1, s1 - s0)
      const f0 = 225 + 25 * frac
      phase += (2 * Math.PI * f0) / rate
      const env = Math.sin(Math.PI * frac)
      out[i] += env * (
        0.22 * Math.sin(phase)
        + 0.14 * Math.sin(2 * phase + 0.3)
        + 0.09 * Math.sin((2 * Math.PI * 1150 * (i - s0)) / rate)
      )
    }
    return out
  }
  const makeHum260 = (rate = sampleRate): Float32Array => {
    const out = new Float32Array(Math.round(rate * 0.65))
    for (let i = 0; i < out.length; i++) out[i] = 0.001 * Math.sin(i * 1.41421)
    const s0 = Math.round(rate * 0.2)
    const s1 = Math.round(rate * 0.38)
    for (let i = s0; i < s1; i++) {
      out[i] += 0.25 * Math.sin((2 * Math.PI * 260 * (i - s0)) / rate)
    }
    return out
  }
  const makeWhistle500 = (rate = sampleRate): Float32Array => {
    const out = new Float32Array(Math.round(rate * 0.65))
    const s0 = Math.round(rate * 0.2)
    const s1 = Math.round(rate * 0.35)
    for (let i = s0; i < s1; i++) {
      const frac = (i - s0) / Math.max(1, s1 - s0)
      out[i] = Math.sin(Math.PI * frac) * 0.25 * Math.sin((2 * Math.PI * 500 * (i - s0)) / rate)
    }
    return out
  }

  const linuxDevices = [
    { kind: "audioinput", deviceId: "default", groupId: "grp-default-hash", label: "Default" },
    { kind: "audioinput", deviceId: "hw-first", groupId: "grp-first", label: "First Mic" },
    { kind: "audioinput", deviceId: "hw-second", groupId: "grp-second", label: "Second Mic" },
  ]

  // 1. Live dictation: Stop between 1st and 2nd simulated beep (750 ms total, 1st beep at 480 ms) -> 0 bytes emitted!
  for (const durationMs of [100, 25]) {
    let defaultStopped = 0
    const gumRequests: unknown[] = []
    const defaultStream = {
      id: `live-single-beep-${durationMs}`,
      getTracks: () => [{ label: "Default", readyState: "live", getSettings: () => ({ deviceId: "default" }), stop: () => { defaultStopped += 1 }, addEventListener() {}, removeEventListener() {} }],
      getAudioTracks: () => [{ label: "Default", readyState: "live", getSettings: () => ({ deviceId: "default" }), stop: () => { defaultStopped += 1 }, addEventListener() {}, removeEventListener() {} }],
    } as unknown as MediaStream

    let processor: { onaudioprocess: ((ev: { inputBuffer: { getChannelData: (c: number) => Float32Array } }) => void) | null } | null = null
    class FakeCtx {
      state = "running"
      sampleRate = sampleRate
      destination = {}
      createMediaStreamSource() { return { connect() {}, disconnect() {} } }
      createScriptProcessor() {
        processor = { onaudioprocess: null }
        return Object.assign(processor, { connect() {}, disconnect() {} })
      }
      createGain() { return { gain: { value: 1 }, connect() {}, disconnect() {} } }
      async close() {}
    }

    const emitted: Uint8Array[] = []
    const live = await startBrowserLivePcmCapture(
      pcm => emitted.push(pcm),
      {
        enumerateDevices: async () => linuxDevices,
        getUserMedia: async constraints => {
          gumRequests.push((constraints.audio as MediaTrackConstraints).deviceId ?? null)
          return defaultStream
        },
        AudioContext: FakeCtx as unknown as new () => AudioContext,
      },
    )

    const singleBeep = makeSingleBeep(750, 480, durationMs, 325)
    for (let off = 0; off + 320 <= singleBeep.length; off += 320) {
      processor!.onaudioprocess!({ inputBuffer: { getChannelData: () => singleBeep.subarray(off, off + 320) } })
    }
    await live.stop()

    assert.equal(emitted.length, 0, `live Stop between 1st and 2nd beep (${durationMs}ms) must not emit undecided beep PCM`)
    assert.equal(defaultStopped, 1, "default stream must be stopped on Stop")
    assert.deepEqual(gumRequests, [null], "Stop before 2nd beep must not open fallback mic after stopping")
  }

  // 2. Batch dictation: Stop between 1st and 2nd simulated beep -> 0 progressive bytes and 0 tail bytes!
  {
    let defaultStopped = 0
    let decodeCalls = 0
    const recorders: Array<{ state: "inactive" | "recording" | "paused"; ondataavailable: ((ev: { readonly data: Blob }) => void) | null; onstop: (() => void) | null; onerror: (() => void) | null; stop(): void }> = []
    const defaultStream = {
      id: "batch-single-beep",
      getTracks: () => [{ label: "Default", readyState: "live", muted: false, getSettings: () => ({ deviceId: "default" }), stop: () => { defaultStopped += 1 }, addEventListener() {}, removeEventListener() {} }],
      getAudioTracks: () => [{ label: "Default", readyState: "live", muted: false, getSettings: () => ({ deviceId: "default" }), stop: () => { defaultStopped += 1 }, addEventListener() {}, removeEventListener() {} }],
    } as unknown as MediaStream

    let probeProc: { onaudioprocess: ((ev: { inputBuffer: { getChannelData: (c: number) => Float32Array } }) => void) | null } | null = null
    class ProbeCtx {
      state = "running"
      sampleRate = sampleRate
      destination = {}
      createMediaStreamSource() { return { connect() {}, disconnect() {} } }
      createScriptProcessor() {
        probeProc = { onaudioprocess: null }
        return Object.assign(probeProc, { connect() {}, disconnect() {} })
      }
      createGain() { return { gain: { value: 1 }, connect() {}, disconnect() {} } }
      async decodeAudioData() {
        decodeCalls += 1
        return { duration: 0.75, sampleRate, getChannelData: () => new Float32Array(Math.round(sampleRate * 0.75)).fill(0.25) }
      }
      async close() {}
    }
    class OfflineDec {
      async decodeAudioData() {
        decodeCalls += 1
        return { duration: 0.75, sampleRate, getChannelData: () => new Float32Array(Math.round(sampleRate * 0.75)).fill(0.25) }
      }
    }
    class FakeBatchRecorder {
      state: "inactive" | "recording" | "paused" = "inactive"
      ondataavailable: ((event: { readonly data: Blob }) => void) | null = null
      onstop: (() => void) | null = null
      onerror: (() => void) | null = null
      constructor() { recorders.push(this) }
      start() { this.state = "recording" }
      stop() { this.state = "inactive"; this.onstop?.() }
    }

    const uploadedPcm: Uint8Array[] = []
    const batch = await beginBrowserBatchDictation(
      {
        enumerateDevices: async () => linuxDevices,
        getUserMedia: async () => defaultStream,
        MediaRecorder: FakeBatchRecorder as unknown as Parameters<typeof beginBrowserBatchDictation>[0]["MediaRecorder"],
        AudioContext: ProbeCtx as unknown as new () => AudioContext,
        OfflineAudioContext: OfflineDec as unknown as new (c: number, l: number, r: number) => OfflineAudioContext,
      },
      pcm => uploadedPcm.push(pcm),
    )

    recorders[0]!.ondataavailable?.({ data: new Blob([new Uint8Array(4096)]) })
    const singleBeep = makeSingleBeep(750, 480, 100, 325)
    for (let off = 0; off + 320 <= singleBeep.length; off += 320) {
      probeProc!.onaudioprocess?.({ inputBuffer: { getChannelData: () => singleBeep.subarray(off, off + 320) } })
    }
    const tail = await batch.stop()

    assert.equal(uploadedPcm.length, 0, "batch progressive upload must stay empty for undecided beep")
    assert.equal(tail.byteLength, 0, "batch Stop between 1st and 2nd beep must return 0 PCM bytes")
    assert.equal(decodeCalls, 0, "batch Stop must not decode an undecided beep recording")
    assert.equal(defaultStopped, 1, "default stream must be stopped on batch Stop")
  }

  // 3. Live dictation: genuinely short real speech (voiced "no" 190ms, 260Hz hum 180ms, 500Hz whistle 150ms, formant syllable, soft speech) stopped quickly (< 700 ms) IS KEPT!
  for (const [label, speech] of [
    ["voiced-no-190ms", makeVoicedNo(sampleRate)],
    ["hum-260hz-180ms", makeHum260(sampleRate)],
    ["whistle-500hz-150ms", makeWhistle500(sampleRate)],
    ["voiced-formant-160ms", makeShortRealSpeech(550, 150, 160)],
    ["soft-speech-180ms", makeSoftShortSpeech(500, 120, 180)],
  ] as const) {
    let defaultStopped = 0
    const defaultStream = {
      id: `live-short-${label}`,
      getTracks: () => [{ label: "Default", readyState: "live", getSettings: () => ({ deviceId: "default" }), stop: () => { defaultStopped += 1 }, addEventListener() {}, removeEventListener() {} }],
      getAudioTracks: () => [{ label: "Default", readyState: "live", getSettings: () => ({ deviceId: "default" }), stop: () => { defaultStopped += 1 }, addEventListener() {}, removeEventListener() {} }],
    } as unknown as MediaStream

    let processor: { onaudioprocess: ((ev: { inputBuffer: { getChannelData: (c: number) => Float32Array } }) => void) | null } | null = null
    class FakeCtx {
      state = "running"
      sampleRate = sampleRate
      destination = {}
      createMediaStreamSource() { return { connect() {}, disconnect() {} } }
      createScriptProcessor() {
        processor = { onaudioprocess: null }
        return Object.assign(processor, { connect() {}, disconnect() {} })
      }
      createGain() { return { gain: { value: 1 }, connect() {}, disconnect() {} } }
      async close() {}
    }

    const emitted: Uint8Array[] = []
    const live = await startBrowserLivePcmCapture(
      pcm => emitted.push(pcm),
      {
        enumerateDevices: async () => linuxDevices,
        getUserMedia: async () => defaultStream,
        AudioContext: FakeCtx as unknown as new () => AudioContext,
      },
    )

    let fedSamples = 0
    for (let off = 0; off + 320 <= speech.length; off += 320) {
      processor!.onaudioprocess!({ inputBuffer: { getChannelData: () => speech.subarray(off, off + 320) } })
      fedSamples += 320
    }
    await live.stop()

    const totalBytes = emitted.reduce((sum, buf) => sum + buf.byteLength, 0)
    assert.equal(totalBytes, fedSamples * 2, `live Stop must preserve all short real speech (${label})`)
    assert.equal(defaultStopped, 1)
  }

  // 4. Batch dictation: genuinely short real speech (voiced "no" 190ms, 260Hz hum 180ms, 500Hz whistle 150ms, formant syllable, soft speech) stopped quickly (< 700 ms) IS KEPT!
  for (const [label, speech] of [
    ["voiced-no-190ms", makeVoicedNo(sampleRate)],
    ["hum-260hz-180ms", makeHum260(sampleRate)],
    ["whistle-500hz-150ms", makeWhistle500(sampleRate)],
    ["voiced-formant-160ms", makeShortRealSpeech(550, 150, 160)],
    ["soft-speech-180ms", makeSoftShortSpeech(500, 120, 180)],
  ] as const) {
    let defaultStopped = 0
    const recorders: Array<{ state: "inactive" | "recording" | "paused"; ondataavailable: ((ev: { readonly data: Blob }) => void) | null; onstop: (() => void) | null; onerror: (() => void) | null; stop(): void }> = []
    const defaultStream = {
      id: `batch-short-${label}`,
      getTracks: () => [{ label: "Default", readyState: "live", muted: false, getSettings: () => ({ deviceId: "default" }), stop: () => { defaultStopped += 1 }, addEventListener() {}, removeEventListener() {} }],
      getAudioTracks: () => [{ label: "Default", readyState: "live", muted: false, getSettings: () => ({ deviceId: "default" }), stop: () => { defaultStopped += 1 }, addEventListener() {}, removeEventListener() {} }],
    } as unknown as MediaStream

    let probeProc: { onaudioprocess: ((ev: { inputBuffer: { getChannelData: (c: number) => Float32Array } }) => void) | null } | null = null
    class ProbeCtx {
      state = "running"
      sampleRate = sampleRate
      destination = {}
      createMediaStreamSource() { return { connect() {}, disconnect() {} } }
      createScriptProcessor() {
        probeProc = { onaudioprocess: null }
        return Object.assign(probeProc, { connect() {}, disconnect() {} })
      }
      createGain() { return { gain: { value: 1 }, connect() {}, disconnect() {} } }
      async close() {}
    }
    class OfflineDec {
      async decodeAudioData() {
        return { duration: speech.length / sampleRate, sampleRate, getChannelData: () => speech }
      }
    }
    class FakeBatchRecorder {
      state: "inactive" | "recording" | "paused" = "inactive"
      ondataavailable: ((event: { readonly data: Blob }) => void) | null = null
      onstop: (() => void) | null = null
      onerror: (() => void) | null = null
      constructor() { recorders.push(this) }
      start() { this.state = "recording" }
      stop() { this.state = "inactive"; this.onstop?.() }
    }

    const uploadedPcm: Uint8Array[] = []
    const batch = await beginBrowserBatchDictation(
      {
        enumerateDevices: async () => linuxDevices,
        getUserMedia: async () => defaultStream,
        MediaRecorder: FakeBatchRecorder as unknown as Parameters<typeof beginBrowserBatchDictation>[0]["MediaRecorder"],
        AudioContext: ProbeCtx as unknown as new () => AudioContext,
        OfflineAudioContext: OfflineDec as unknown as new (c: number, l: number, r: number) => OfflineAudioContext,
      },
      pcm => uploadedPcm.push(pcm),
    )

    recorders[0]!.ondataavailable?.({ data: new Blob([new Uint8Array(4096)]) })
    for (let off = 0; off + 320 <= speech.length; off += 320) {
      probeProc!.onaudioprocess?.({ inputBuffer: { getChannelData: () => speech.subarray(off, off + 320) } })
    }
    const tail = await batch.stop()
    const totalBytes = uploadedPcm.reduce((sum, buf) => sum + buf.byteLength, 0) + tail.byteLength
    assert.equal(totalBytes, speech.length * 2, `batch Stop must preserve all short real speech (${label})`)
    assert.equal(defaultStopped, 1)
  }

  // 5. Batch dictation: Stop while fallbackToConcrete is in flight after 2nd beep returns 0 bytes and stops late replacement stream!
  {
    let defaultStopped = 0
    let replacementStopped = 0
    let decodeCalls = 0
    let resolveFallback!: (stream: MediaStream) => void
    const defaultStream = {
      id: "batch-inflight-default",
      getTracks: () => [{ label: "Default", readyState: "live", muted: false, getSettings: () => ({ deviceId: "default" }), stop: () => { defaultStopped += 1 }, addEventListener() {}, removeEventListener() {} }],
      getAudioTracks: () => [{ label: "Default", readyState: "live", muted: false, getSettings: () => ({ deviceId: "default" }), stop: () => { defaultStopped += 1 }, addEventListener() {}, removeEventListener() {} }],
    } as unknown as MediaStream
    const replacementStream = {
      id: "batch-inflight-concrete",
      getTracks: () => [{ label: "First Mic", readyState: "live", muted: false, getSettings: () => ({ deviceId: "hw-first" }), stop: () => { replacementStopped += 1 }, addEventListener() {}, removeEventListener() {} }],
      getAudioTracks: () => [{ label: "First Mic", readyState: "live", muted: false, getSettings: () => ({ deviceId: "hw-first" }), stop: () => { replacementStopped += 1 }, addEventListener() {}, removeEventListener() {} }],
    } as unknown as MediaStream

    let probeProc: { onaudioprocess: ((ev: { inputBuffer: { getChannelData: (c: number) => Float32Array } }) => void) | null } | null = null
    class ProbeCtx {
      state = "running"
      sampleRate = sampleRate
      destination = {}
      createMediaStreamSource() { return { connect() {}, disconnect() {} } }
      createScriptProcessor() {
        probeProc = { onaudioprocess: null }
        return Object.assign(probeProc, { connect() {}, disconnect() {} })
      }
      createGain() { return { gain: { value: 1 }, connect() {}, disconnect() {} } }
      async close() {}
    }
    class OfflineDec {
      async decodeAudioData() {
        decodeCalls += 1
        return { duration: 1.0, sampleRate, getChannelData: () => new Float32Array(sampleRate).fill(0.25) }
      }
    }
    class FakeBatchRecorder {
      state: "inactive" | "recording" | "paused" = "inactive"
      ondataavailable: ((event: { readonly data: Blob }) => void) | null = null
      onstop: (() => void) | null = null
      onerror: (() => void) | null = null
      start() { this.state = "recording" }
      stop() { this.state = "inactive"; this.onstop?.() }
    }

    const uploadedPcm: Uint8Array[] = []
    const batch = await beginBrowserBatchDictation(
      {
        enumerateDevices: async () => linuxDevices,
        getUserMedia: async c => (
          (c.audio as MediaTrackConstraints).deviceId
            ? new Promise<MediaStream>(resolve => { resolveFallback = resolve })
            : defaultStream
        ),
        MediaRecorder: FakeBatchRecorder as unknown as Parameters<typeof beginBrowserBatchDictation>[0]["MediaRecorder"],
        AudioContext: ProbeCtx as unknown as new () => AudioContext,
        OfflineAudioContext: OfflineDec as unknown as new (c: number, l: number, r: number) => OfflineAudioContext,
      },
      pcm => uploadedPcm.push(pcm),
    )

    // Feed 2 beeps so fallback starts and stays pending in flight, then Stop before fallback resolves.
    const twoBeeps = new Float32Array(Math.round((sampleRate * 1300) / 1000))
    for (const startMs of [480, 980]) {
      const s0 = Math.round((sampleRate * startMs) / 1000)
      const s1 = Math.round((sampleRate * (startMs + 100)) / 1000)
      for (let i = s0; i < s1; i++) twoBeeps[i] = 0.55 * Math.sin((2 * Math.PI * 325 * (i - s0)) / sampleRate)
    }
    for (let off = 0; off + 320 <= twoBeeps.length; off += 320) {
      probeProc!.onaudioprocess?.({ inputBuffer: { getChannelData: () => twoBeeps.subarray(off, off + 320) } })
    }
    const tail = await batch.stop()
    resolveFallback(replacementStream)
    await new Promise(resolve => setTimeout(resolve, 20))

    assert.equal(uploadedPcm.length, 0)
    assert.equal(tail.byteLength, 0, "batch Stop while fallback is in flight must return 0 bytes")
    assert.equal(decodeCalls, 0)
    assert.equal(defaultStopped, 1)
    assert.equal(replacementStopped, 1, "late fallback stream resolving after Stop must be stopped immediately")
  }

  // 6. Batch dictation: throwing MediaRecorder constructor must stop the opened mic stream and preserve microphoneUnavailable (no TDZ ReferenceError).
  {
    let streamStopped = 0
    const openedStream = {
      id: "batch-throwing-ctor",
      getTracks: () => [{ label: "Default", readyState: "live", muted: false, getSettings: () => ({ deviceId: "default" }), stop: () => { streamStopped += 1 }, addEventListener() {}, removeEventListener() {} }],
      getAudioTracks: () => [{ label: "Default", readyState: "live", muted: false, getSettings: () => ({ deviceId: "default" }), stop: () => { streamStopped += 1 }, addEventListener() {}, removeEventListener() {} }],
    } as unknown as MediaStream
    class ThrowingRecorder {
      constructor() {
        throw new Error("encoder init failed")
      }
    }
    await assert.rejects(
      () => beginBrowserBatchDictation({
        enumerateDevices: async () => linuxDevices,
        getUserMedia: async () => openedStream,
        MediaRecorder: ThrowingRecorder as unknown as Parameters<typeof beginBrowserBatchDictation>[0]["MediaRecorder"],
        AudioContext: (class {}) as unknown as new () => AudioContext,
        OfflineAudioContext: (class {}) as unknown as new (c: number, l: number, r: number) => OfflineAudioContext,
      }),
      (err: unknown) => (err as { failure?: string })?.failure === "microphoneUnavailable",
      "throwing MediaRecorder constructor must still reject with DictationRecorderError('microphoneUnavailable')",
    )
    assert.equal(streamStopped, 1, "throwing MediaRecorder constructor must stop already-opened microphone tracks")
  }
})
