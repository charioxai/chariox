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

test("row 2447: batch and live dictation explicitly disable browser autoGainControl so sound is raised once in the kernel", async () => {
  let batchConstraints: MediaStreamConstraints | null = null
  class FakeRecorder {
    state: "inactive" | "recording" | "paused" = "inactive"
    ondataavailable: ((event: { readonly data: Blob }) => void) | null = null
    onstop: (() => void) | null = null
    onerror: (() => void) | null = null
    start() { this.state = "recording" }
    stop() { this.state = "inactive" }
  }
  const batch = await beginBrowserBatchDictation({
    getUserMedia: async constraints => {
      batchConstraints = constraints
      return { getTracks: () => [{ stop() {} }] } as unknown as MediaStream
    },
    MediaRecorder: FakeRecorder as unknown as Parameters<typeof beginBrowserBatchDictation>[0]["MediaRecorder"],
    AudioContext: (class {}) as unknown as new () => AudioContext,
    OfflineAudioContext: (class {}) as unknown as new (c: number, l: number, r: number) => OfflineAudioContext,
  })
  const batchAudio = (batchConstraints as MediaStreamConstraints | null)?.audio as MediaTrackConstraints
  assert.equal(batchAudio.autoGainControl, false, "batch dictation must set autoGainControl: false (omitting it lets Chromium default it to true)")
  batch.abort()
  await assert.rejects(() => batch.stop(), /stopped|Dictation/)
})

test("row 1360/2447: startBrowserLivePcmCapture disables autoGainControl and routes processor through a zero-gain sink node", async () => {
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
  assert.equal(audio.autoGainControl, false, "must explicitly disable WebRTC autoGainControl on live PCM capture")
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
