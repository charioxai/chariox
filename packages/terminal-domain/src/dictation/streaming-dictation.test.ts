// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { DictationServiceError } from "./kernel-dictation.js"
import {
  VAD_FRAME_BYTES,
  createBargeInDetector,
  createConversationBargeInController,
  createStreamingDictationSession,
  pcm16RmsDbfs,
  type PartialTranscriptUpdate,
} from "./streaming-dictation.js"

function pcmTone(frameCount: number, amplitude: number): Uint8Array {
  const bytes = new Uint8Array(frameCount * VAD_FRAME_BYTES)
  const view = new DataView(bytes.buffer)
  const totalSamples = bytes.byteLength / 2
  for (let i = 0; i < totalSamples; i += 1) {
    const sample = Math.round(Math.sin((2 * Math.PI * 440 * i) / 16_000) * amplitude)
    view.setInt16(i * 2, sample, true)
  }
  return bytes
}

test("pcm16RmsDbfs distinguishes silence from speech-level audio", () => {
  assert.equal(pcm16RmsDbfs(new Uint8Array(VAD_FRAME_BYTES)), -96)
  const speech = pcmTone(1, 10_000)
  const db = pcm16RmsDbfs(speech)
  assert.ok(db > -16 && db < -10, `expected around -13 dBFS, got ${db}`)
})

test("BargeInDetector ignores a single 20 ms click and triggers SpeechOnset on sustained speech", () => {
  const vad = createBargeInDetector()
  assert.equal(vad.feedPcm(new Uint8Array(VAD_FRAME_BYTES)), "silent")
  // Single transient click does not trigger barge-in.
  assert.equal(vad.feedPcm(pcmTone(1, 16_000)), "silent")
  assert.equal(vad.feedPcm(new Uint8Array(VAD_FRAME_BYTES)), "silent")
  // 3 consecutive 20 ms frames (60 ms) trigger speechOnset.
  assert.equal(vad.feedPcm(pcmTone(1, 12_000)), "silent")
  assert.equal(vad.feedPcm(pcmTone(1, 12_000)), "silent")
  assert.equal(vad.feedPcm(pcmTone(1, 12_000)), "speechOnset")
  // Hangover keeps speaking across a short pause, then ends after 15 silent frames.
  assert.equal(vad.feedPcm(new Uint8Array(VAD_FRAME_BYTES * 5)), "speaking")
  assert.equal(vad.feedPcm(new Uint8Array(VAD_FRAME_BYTES * 10)), "speechEnded")
})

test("ConversationBargeInController interrupts playback immediately on speech onset", () => {
  let speaking = true
  let stops = 0
  let latencyMs = -1
  const controller = createConversationBargeInController({
    isSpeaking: () => speaking,
    stopPlayback: () => {
      stops += 1
      speaking = false
    },
    onBargeIn: measurement => {
      latencyMs = measurement.stopLatencyMs
    },
  })
  assert.equal(controller.feedPcm(new Uint8Array(VAD_FRAME_BYTES * 4)), "silent")
  assert.equal(stops, 0)
  assert.equal(controller.feedPcm(pcmTone(3, 12_000)), "speechOnset")
  assert.equal(stops, 1)
  assert.equal(speaking, false)
  assert.ok(latencyMs >= 0 && latencyMs < 50, `barge-in stop latency should be < 50 ms, got ${latencyMs}`)
})

test("StreamingDictationSession uploads incremental chunks, emits partials, and finalizes", async () => {
  const sent: Array<{ op: string; offset?: number }> = []
  const partials: PartialTranscriptUpdate[] = []
  let partialCount = 0
  const session = createStreamingDictationSession(
    async request => {
      const cmd = (request as { Dictation: { command: { op: string; offset?: number } } }).Dictation.command
      sent.push({ op: cmd.op, offset: cmd.offset })
      if (cmd.op === "append_audio") {
        return { Dictation: { result: { event: "audio_accepted", upload_id: "u", received_bytes: (cmd.offset ?? 0) + 16_000 } } }
      }
      if (cmd.op === "transcribe_partial") {
        partialCount += 1
        return {
          Dictation: {
            result: {
              event: "partial_transcript",
              text: partialCount === 1 ? "hello world" : "hello world from chariox",
              stable_prefix: partialCount === 1 ? "" : "hello world",
              language: "en",
              processed_bytes: partialCount * 16_000,
            },
          },
        }
      }
      return { Dictation: { result: { event: "transcript", text: "hello world from chariox", language: "en" } } }
    },
    { onPartial: update => partials.push(update) },
  )

  // First 0.25 s (8,000 B): uploaded, below 0.5 s delta so no partial yet.
  await session.pushPcm(new Uint8Array(8_000))
  assert.equal(partials.length, 0)
  // Next 0.25 s (8,000 B): reaches 16,000 B -> triggers first partial.
  await session.pushPcm(new Uint8Array(8_000))
  assert.equal(partials.length, 1)
  assert.equal(partials[0]!.text, "hello world")
  // Next 0.5 s (16,000 B): triggers second partial with growing stablePrefix.
  await session.pushPcm(new Uint8Array(16_000))
  assert.equal(partials.length, 2)
  assert.equal(partials[1]!.stablePrefix, "hello world")

  const finalText = await session.finish()
  assert.equal(finalText, "hello world from chariox")
  assert.deepEqual(sent.map(item => item.op), [
    "append_audio",
    "append_audio",
    "transcribe_partial",
    "append_audio",
    "transcribe_partial",
    "transcribe",
  ])
})

test("StreamingDictationSession runs transcribe_partial out-of-band without blocking append_audio or finish", async () => {
  const ops: string[] = []
  let releaseSlowPartial = () => {}
  const slowPartialGate = new Promise<void>(resolve => { releaseSlowPartial = resolve })
  const partials: PartialTranscriptUpdate[] = []
  const session = createStreamingDictationSession(
    async request => {
      const cmd = (request as { Dictation: { command: { op: string; offset?: number } } }).Dictation.command
      ops.push(cmd.op)
      if (cmd.op === "append_audio") {
        return { Dictation: { result: { event: "audio_accepted", upload_id: "u", received_bytes: (cmd.offset ?? 0) + 16_000 } } }
      }
      if (cmd.op === "transcribe_partial") {
        await slowPartialGate
        return { Dictation: { result: { event: "partial_transcript", text: "stale partial", stable_prefix: "", language: "en", processed_bytes: 16_000 } } }
      }
      return { Dictation: { result: { event: "transcript", text: "fast final transcript", language: "en" } } }
    },
    { onPartial: update => partials.push(update) },
  )

  const firstPush = session.pushPcm(new Uint8Array(16_000))
  await new Promise(resolve => setTimeout(resolve, 10))
  const secondPush = session.pushPcm(new Uint8Array(16_000))
  const finalText = await session.finish()
  assert.equal(finalText, "fast final transcript")
  assert.deepEqual(ops, ["append_audio", "transcribe_partial", "append_audio", "transcribe"])

  releaseSlowPartial()
  await Promise.all([firstPush, secondPush])
  assert.equal(partials.length, 0, "stale partial settling after finish() must not emit")
})

test("StreamingDictationSession rejects malformed final replies, duplicate finish, and late chunks", async () => {
  const ops: string[] = []
  const badReplySession = createStreamingDictationSession(async request => {
    const cmd = (request as { Dictation: { command: { op: string } } }).Dictation.command
    ops.push(cmd.op)
    if (cmd.op === "append_audio") {
      return { Dictation: { result: { event: "audio_accepted", upload_id: "u", received_bytes: 8_000 } } }
    }
    return { Dictation: { result: { event: "unexpected" } } }
  })
  await badReplySession.pushPcm(new Uint8Array(8_000))
  await assert.rejects(
    () => badReplySession.finish(),
    error => error instanceof DictationServiceError && error.failure === "transcriptionFailed",
  )
  // Late pushPcm after finish() is ignored and duplicate finish() rejects without hitting the kernel.
  assert.equal(await badReplySession.pushPcm(new Uint8Array(8_000)), null)
  await assert.rejects(
    () => badReplySession.finish(),
    error => error instanceof DictationServiceError && error.failure === "transcriptionFailed",
  )
  assert.deepEqual(ops, ["append_audio", "transcribe"])
})

test("StreamingDictationSession aborts cleanly when append_audio fails", async () => {
  const ops: string[] = []
  const session = createStreamingDictationSession(async request => {
    const cmd = (request as { Dictation: { command: { op: string } } }).Dictation.command
    ops.push(cmd.op)
    if (cmd.op === "append_audio") throw new Error("upload chunk failed")
    return { Dictation: { result: { event: "transcript", text: "should never run" } } }
  })
  await assert.rejects(() => session.pushPcm(new Uint8Array(8_000)), /upload chunk failed/)
  assert.equal(await session.pushPcm(new Uint8Array(8_000)), null)
  await assert.rejects(() => session.finish(), /upload chunk failed/)
  assert.deepEqual(ops, ["append_audio"])
})

test("StreamingDictationSession throttles transient partial errors, disables on unsupported, and honors enablePartials: false", async () => {
  // 1. Transient partial error advances watermark so subsequent sub-delta pushes do not storm.
  let partialCalls = 0
  const transient = createStreamingDictationSession(async request => {
    const cmd = (request as { Dictation: { command: { op: string } } }).Dictation.command
    if (cmd.op === "append_audio") return { Dictation: { result: { event: "audio_accepted" } } }
    if (cmd.op === "transcribe_partial") {
      partialCalls += 1
      throw new Error("temporary busy")
    }
    return { Dictation: { result: { event: "transcript", text: "ok" } } }
  })
  await transient.pushPcm(new Uint8Array(16_000))
  assert.equal(partialCalls, 1)
  await transient.pushPcm(new Uint8Array(4_000))
  await transient.pushPcm(new Uint8Array(4_000))
  assert.equal(partialCalls, 1, "sub-delta pushes after a failed partial must not re-fire transcribe_partial")
  await transient.pushPcm(new Uint8Array(8_000))
  assert.equal(partialCalls, 2, "next partial fires only once minDelta is reached again")
  assert.equal(await transient.finish(), "ok")

  // 2. Permanent refusal disables partials for the rest of the session.
  let unsupportedCalls = 0
  const unsupported = createStreamingDictationSession(async request => {
    const cmd = (request as { Dictation: { command: { op: string } } }).Dictation.command
    if (cmd.op === "append_audio") return { Dictation: { result: { event: "audio_accepted" } } }
    if (cmd.op === "transcribe_partial") {
      unsupportedCalls += 1
      throw new Error("dictation_partial_unsupported")
    }
    return { Dictation: { result: { event: "transcript", text: "cloud final" } } }
  })
  await unsupported.pushPcm(new Uint8Array(16_000))
  await unsupported.pushPcm(new Uint8Array(16_000))
  assert.equal(unsupportedCalls, 1)
  assert.equal(await unsupported.finish(), "cloud final")

  // 3. enablePartials: false never sends transcribe_partial.
  const disabledOps: string[] = []
  const disabled = createStreamingDictationSession(
    async request => {
      const cmd = (request as { Dictation: { command: { op: string } } }).Dictation.command
      disabledOps.push(cmd.op)
      if (cmd.op === "append_audio") return { Dictation: { result: { event: "audio_accepted" } } }
      return { Dictation: { result: { event: "transcript", text: "no partials" } } }
    },
    { enablePartials: false },
  )
  await disabled.pushPcm(new Uint8Array(32_000))
  assert.equal(await disabled.finish(), "no partials")
  assert.deepEqual(disabledOps, ["append_audio", "transcribe"])
})

test("BargeInDetector preserves speechOnset when a single buffer spans both onset and end", () => {
  const vad = createBargeInDetector()
  const speechAndSilence = new Uint8Array(VAD_FRAME_BYTES * 20)
  speechAndSilence.set(pcmTone(4, 12_000), 0)
  assert.equal(vad.feedPcm(speechAndSilence), "speechOnset")
})

test("StreamingDictationSession batches microphone frames queued during a relay round trip before finish", async () => {
  const blocks: Buffer[] = []
  let resume = () => {}
  const delayed = new Promise<void>(resolve => { resume = resolve })
  const session = createStreamingDictationSession(async request => {
    const cmd = (request as { Dictation: { command: { op: string; offset: number; pcm_base64: string } } }).Dictation.command
    if (cmd.op === "append_audio") {
      assert.equal(cmd.offset, blocks.reduce((sum, block) => sum + block.length, 0))
      blocks.push(Buffer.from(cmd.pcm_base64, "base64"))
      if (blocks.length === 1) await delayed
      return { Dictation: { result: { event: "audio_accepted" } } }
    }
    assert.equal(cmd.op, "transcribe")
    return { Dictation: { result: { event: "transcript", text: "done" } } }
  })
  const frames = Array.from({ length: 10 }, (_, index) => new Uint8Array(1364).fill(index))
  const first = session.pushPcm(frames[0])
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(blocks.length, 1)
  const rest = frames.slice(1).map(frame => session.pushPcm(frame))
  const final = session.finish()
  resume()
  await Promise.all([first, ...rest])
  assert.equal(await final, "done")
  assert.deepEqual(Buffer.concat(blocks), Buffer.concat(frames))
  assert.equal(blocks.length, 2)
})

test("StreamingDictationSession respects the upload limit when a burst spans chunks", async () => {
  const lengths: number[] = []
  const session = createStreamingDictationSession(async request => {
    const cmd = (request as { Dictation: { command: { op: string; offset: number; pcm_base64: string } } }).Dictation.command
    assert.equal(cmd.op, "append_audio")
    assert.equal(cmd.offset, lengths.reduce((sum, length) => sum + length, 0))
    lengths.push(Buffer.from(cmd.pcm_base64, "base64").length)
    return { Dictation: { result: { event: "audio_accepted" } } }
  }, { enablePartials: false })
  await Promise.all([session.pushPcm(new Uint8Array(200_001)), session.pushPcm(new Uint8Array(100_001))])
  assert.deepEqual(lengths, [262_144, 37_856])
})

test("row 1397: dictation_quota disables further partials for the active utterance while finish still surfaces the error", async () => {
  let partialCalls = 0
  const session = createStreamingDictationSession(async request => {
    const cmd = (request as { Dictation: { command: { op: string } } }).Dictation.command
    if (cmd.op === "append_audio") return { Dictation: { result: { event: "audio_accepted" } } }
    if (cmd.op === "transcribe_partial") {
      partialCalls += 1
      throw new Error("code=dictation_quota")
    }
    throw new Error("code=dictation_quota")
  })
  await session.pushPcm(new Uint8Array(16_000))
  await session.pushPcm(new Uint8Array(16_000))
  await session.pushPcm(new Uint8Array(16_000))
  assert.equal(partialCalls, 1, "dictation_quota must permanently disable partials for this utterance")
  await assert.rejects(() => session.finish(), /dictation_quota/)
})

test("row 1422: streaming session clamps at maxAudioBytes, signals onLimitReached, and transcribes captured speech", async () => {
  const appended: number[] = []
  let limitNotified = 0
  const session = createStreamingDictationSession(
    async request => {
      const cmd = (request as { Dictation: { command: { op: string; offset?: number; pcm_base64?: string } } }).Dictation.command
      if (cmd.op === "append_audio") {
        appended.push(Buffer.from(cmd.pcm_base64!, "base64").length)
        return { Dictation: { result: { event: "audio_accepted" } } }
      }
      assert.equal(cmd.op, "transcribe")
      return { Dictation: { result: { event: "transcript", text: "kept all speech up to limit" } } }
    },
    { enablePartials: false, maxAudioBytes: 10_000, onLimitReached: () => { limitNotified += 1 } },
  )
  await session.pushPcm(new Uint8Array(6_000))
  assert.equal(session.limitReached, false)
  assert.equal(limitNotified, 0)
  await session.pushPcm(new Uint8Array(8_000))
  assert.equal(session.limitReached, true)
  assert.equal(limitNotified, 1)
  await session.pushPcm(new Uint8Array(4_000))
  assert.equal(limitNotified, 1, "onLimitReached fires once")
  assert.deepEqual(appended, [6_000, 4_000], "audio is clamped cleanly at maxAudioBytes")
  assert.equal(await session.finish(), "kept all speech up to limit")
})

test("row 1422: kernel dictation_audio_too_long after partial upload preserves speech and transcribes cleanly on finish", async () => {
  let limitNotified = 0
  let transcribeCalls = 0
  const session = createStreamingDictationSession(
    async request => {
      const cmd = (request as { Dictation: { command: { op: string; offset?: number } } }).Dictation.command
      if (cmd.op === "append_audio") {
        if ((cmd.offset ?? 0) > 0) {
          throw Object.assign(new Error("The recording reached the two-minute limit. (code=dictation_audio_too_long retryable=false)"), { code: "dictation_audio_too_long" })
        }
        return { Dictation: { result: { event: "audio_accepted" } } }
      }
      if (cmd.op === "transcribe") {
        transcribeCalls += 1
        return { Dictation: { result: { event: "transcript", text: "preserved from kernel buffer" } } }
      }
      throw new Error(`unexpected op ${cmd.op}`)
    },
    { enablePartials: false, onLimitReached: () => { limitNotified += 1 } },
  )
  await session.pushPcm(new Uint8Array(16_000))
  await session.pushPcm(new Uint8Array(16_000))
  assert.equal(session.limitReached, true)
  assert.equal(limitNotified, 1)
  assert.equal(await session.finish(), "preserved from kernel buffer")
  assert.equal(transcribeCalls, 1)
})

test("row 1397 r2: stopPartials prevents large post-Stop tail pushPcm from launching or awaiting transcribe_partial", async () => {
  const ops: string[] = []
  const partials: string[] = []
  let releasePartial = () => {}
  const session = createStreamingDictationSession(
    async request => {
      const cmd = (request as { Dictation: { command: { op: string } } }).Dictation.command
      ops.push(cmd.op)
      if (cmd.op === "append_audio") return { Dictation: { result: { event: "audio_accepted" } } }
      if (cmd.op === "transcribe_partial") {
        await new Promise<void>(resolve => { releasePartial = resolve })
        return { Dictation: { result: { event: "partial_transcript", text: "late partial", stable_prefix: "", language: "en", processed_bytes: 16_000 } } }
      }
      return { Dictation: { result: { event: "transcript", text: "final words" } } }
    },
    { onPartial: update => partials.push(update.text) },
  )

  // Start one partial in flight, then call stopPartials() before pushing a large >= 32 KB Stop tail.
  const firstPartial = session.pushPcm(new Uint8Array(16_000))
  await new Promise(resolve => setTimeout(resolve, 10))
  assert.deepEqual(ops, ["append_audio", "transcribe_partial"])

  session.stopPartials()
  // Large 64 KB tail pushed after stopPartials() must NOT launch another transcribe_partial.
  const tailResult = await session.pushPcm(new Uint8Array(64_000))
  assert.equal(tailResult, null)
  assert.equal(ops.filter(op => op === "transcribe_partial").length, 1, "no post-Stop transcribe_partial launched for large tail")

  releasePartial()
  await firstPartial
  assert.deepEqual(partials, [], "in-flight partial resolving after stopPartials() is suppressed")
  assert.equal(await session.finish(), "final words")
  assert.deepEqual(ops, ["append_audio", "transcribe_partial", "append_audio", "transcribe"])
})

test("row 1430: streaming dictation bounds append_audio/partial timeouts, maps transport failures to kernelUnreachable, and replaces reconnecting links", async () => {
  const { dictationLink } = await import("./fake-link.test-support.js")
  const { startKernelStreamingDictation } = await import("./streaming-dictation.js")
  const seenTimeouts: Record<string, number | undefined> = {}
  const session = createStreamingDictationSession(
    async (request, options) => {
      const cmd = (request as { Dictation: { command: { op: string } } }).Dictation.command
      seenTimeouts[cmd.op] = options?.timeoutMs
      if (cmd.op === "append_audio") return { Dictation: { result: { event: "audio_accepted" } } }
      if (cmd.op === "transcribe_partial") return { Dictation: { result: { event: "partial_transcript", text: "hi", stable_prefix: "", language: "en", processed_bytes: 16_000 } } }
      throw new Error("relay socket closed before response")
    },
    { enablePartials: true },
  )
  await session.pushPcm(new Uint8Array(16_000))
  assert.ok(typeof seenTimeouts.append_audio === "number" && seenTimeouts.append_audio > 0 && seenTimeouts.append_audio <= 30_000, `append_audio timeout must be bounded, got ${seenTimeouts.append_audio}`)
  assert.ok(typeof seenTimeouts.transcribe_partial === "number" && seenTimeouts.transcribe_partial > 0 && seenTimeouts.transcribe_partial <= 30_000, `transcribe_partial timeout must be bounded, got ${seenTimeouts.transcribe_partial}`)
  await assert.rejects(
    () => session.finish(),
    error => error instanceof DictationServiceError && error.failure === "kernelUnreachable",
  )

  let opens = 0
  const k = "kernel-phone" as import("../platform/kernel-link.js").KernelId
  const l1 = dictationLink(() => ({ Dictation: { result: { event: "audio_accepted" } } }))
  const l2 = dictationLink(() => { throw new Error("relay socket disconnected") })
  const l3 = dictationLink(cmd => cmd.op === "transcribe" ? { Dictation: { result: { event: "transcript", text: "recovered" } } } : { Dictation: { result: { event: "audio_accepted" } } })
  const links = [l1, l2, l3]
  const streaming = startKernelStreamingDictation(() => links[opens++]!.link)
  const s1 = streaming.openSession(k, { enablePartials: false })
  await s1.pushPcm(new Uint8Array(3200))
  assert.equal(opens, 1)

  l1.link.status = () => ({ state: "reconnecting", reason: "network changed" })
  const s2 = streaming.openSession(k, { enablePartials: false })
  await assert.rejects(() => s2.pushPcm(new Uint8Array(3200)), error => error instanceof DictationServiceError && error.failure === "kernelUnreachable")
  assert.equal(opens, 2, "reconnecting cached streaming link must be replaced")
  assert.equal(l1.closed(), true)

  const s3 = streaming.openSession(k, { enablePartials: false })
  await s3.pushPcm(new Uint8Array(3200))
  assert.equal(await s3.finish(), "recovered")
  assert.equal(opens, 3, "unreachable streaming link must be dropped for next session")
  assert.equal(l2.closed(), true)
})

test("row 1397: trailing audio uploaded during an in-flight partial immediately triggers one catch-up partial on completion", async () => {
  const ops: string[] = []
  const partials: string[] = []
  let partialCalls = 0
  let releaseFirstPartial = () => {}
  const firstPartialGate = new Promise<void>(resolve => { releaseFirstPartial = resolve })
  const session = createStreamingDictationSession(
    async request => {
      const cmd = (request as { Dictation: { command: { op: string } } }).Dictation.command
      ops.push(cmd.op)
      if (cmd.op === "append_audio") return { Dictation: { result: { event: "audio_accepted" } } }
      if (cmd.op === "transcribe_partial") {
        partialCalls += 1
        if (partialCalls === 1) {
          await firstPartialGate
          return { Dictation: { result: { event: "partial_transcript", text: "Check the build", stable_prefix: "", language: "en", processed_bytes: 16_000 } } }
        }
        return { Dictation: { result: { event: "partial_transcript", text: "Check the build status", stable_prefix: "Check the build", language: "en", processed_bytes: 32_000 } } }
      }
      return { Dictation: { result: { event: "transcript", text: "Check the build status.", language: "en" } } }
    },
    { onPartial: update => partials.push(update.text) },
  )

  const firstPush = session.pushPcm(new Uint8Array(16_000))
  await new Promise(resolve => setTimeout(resolve, 10))
  assert.equal(partialCalls, 1)

  // Another full delta uploads while partial #1 is still in flight; then speech pauses with no more pushPcm calls.
  await session.pushPcm(new Uint8Array(16_000))
  assert.equal(partialCalls, 1, "does not launch overlapping transcribe_partial while #1 is in flight")

  releaseFirstPartial()
  await firstPush
  await new Promise(resolve => setTimeout(resolve, 10))

  assert.equal(partialCalls, 2, "fires one immediate catch-up transcribe_partial for trailing audio already uploaded")
  assert.deepEqual(partials, ["Check the build", "Check the build status"])
  assert.equal(await session.finish(), "Check the build status.")
  assert.deepEqual(ops, ["append_audio", "transcribe_partial", "append_audio", "transcribe_partial", "transcribe"])
})

test("row 1397: transient partial failure does not auto-storm a catch-up partial for audio uploaded while failing", async () => {
  let partialCalls = 0
  let releaseFailure = () => {}
  const failGate = new Promise<void>(resolve => { releaseFailure = resolve })
  const session = createStreamingDictationSession(async request => {
    const cmd = (request as { Dictation: { command: { op: string } } }).Dictation.command
    if (cmd.op === "append_audio") return { Dictation: { result: { event: "audio_accepted" } } }
    if (cmd.op === "transcribe_partial") {
      partialCalls += 1
      await failGate
      throw new Error("temporary busy")
    }
    return { Dictation: { result: { event: "transcript", text: "final ok" } } }
  })

  const firstPush = session.pushPcm(new Uint8Array(16_000))
  await new Promise(resolve => setTimeout(resolve, 10))
  await session.pushPcm(new Uint8Array(16_000))
  releaseFailure()
  await firstPush
  await new Promise(resolve => setTimeout(resolve, 10))

  assert.equal(partialCalls, 1, "failed partial must not immediately re-fire a catch-up partial")
  assert.equal(await session.finish(), "final ok")
})

test("row 2441: abort discards uploaded audio immediately (ten X-cancels in a row plus a good recording never hit dictation_busy)", async () => {
  const held = new Set<string>()
  const discarded: string[] = []
  const send = async (request: unknown) => {
    const cmd = (request as { Dictation: { command: { op: string; upload_id: string } } }).Dictation.command
    if (cmd.op === "append_audio") {
      if (!held.has(cmd.upload_id) && held.size >= 4) {
        throw Object.assign(new Error("Too many recordings are in progress. Try again in a moment. (code=dictation_busy)"), { code: "dictation_busy" })
      }
      held.add(cmd.upload_id)
      return { Dictation: { result: { event: "audio_accepted", upload_id: cmd.upload_id, received_bytes: 3200 } } }
    }
    if (cmd.op === "discard_audio") {
      held.delete(cmd.upload_id)
      discarded.push(cmd.upload_id)
      return { Dictation: { result: { event: "audio_discarded", upload_id: cmd.upload_id } } }
    }
    if (cmd.op === "transcribe") {
      held.delete(cmd.upload_id)
      return { Dictation: { result: { event: "transcript", text: "Eleventh recording succeeded" } } }
    }
    return { Dictation: { result: { event: "partial_transcript", text: "" } } }
  }

  // Ten cancelled recordings in a row must each send discard_audio and free their slot at once.
  for (let i = 0; i < 10; i += 1) {
    const session = createStreamingDictationSession(send, { enablePartials: false })
    await session.pushPcm(new Uint8Array(3200).fill(1))
    session.abort()
    await new Promise(resolve => setTimeout(resolve, 5))
  }
  assert.equal(discarded.length, 10, "each cancelled upload must send discard_audio")
  assert.equal(held.size, 0, "no upload slot may remain held after X-cancel")

  // Eleventh (good) recording succeeds cleanly.
  const good = createStreamingDictationSession(send, { enablePartials: false })
  await good.pushPcm(new Uint8Array(16_000).fill(2))
  assert.equal(await good.finish(), "Eleventh recording succeeded")
  assert.equal(held.size, 0)
})

test("row 2441: abort while first append_audio is still in flight still sends discard_audio after it settles", async () => {
  let releaseAppend!: () => void
  const ops: string[] = []
  const session = createStreamingDictationSession(async request => {
    const cmd = (request as { Dictation: { command: { op: string } } }).Dictation.command
    ops.push(cmd.op)
    if (cmd.op === "append_audio") {
      await new Promise<void>(resolve => { releaseAppend = resolve })
      return { Dictation: { result: { event: "audio_accepted" } } }
    }
    return { Dictation: { result: { event: "audio_discarded" } } }
  }, { enablePartials: false })

  const pushing = session.pushPcm(new Uint8Array(3200).fill(1))
  await new Promise(resolve => setTimeout(resolve, 5))
  session.abort()
  releaseAppend()
  await pushing
  await new Promise(resolve => setTimeout(resolve, 10))
  assert.deepEqual(ops, ["append_audio", "discard_audio"])
})
