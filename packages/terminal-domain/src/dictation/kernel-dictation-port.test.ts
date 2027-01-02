// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { KernelId } from "../platform/kernel-link.js"
import { DictationRecorderError, type DictationFailure, type DictationRecorder } from "../platform/dictation.js"
import type { KernelDictation } from "./kernel-dictation.js"
import { createKernelDictationPort } from "./kernel-dictation-port.js"

const kernelId = "kernel-a" as KernelId
const speech = new Uint8Array(16_000 * 2).fill(3)
const settle = () => new Promise(resolve => setTimeout(resolve, 0))

function harness(options: { model?: "ready" | "notDownloaded"; text?: string; pcm?: Uint8Array; begin?: () => Promise<never>; statusGate?: Promise<void> } = {}) {
  const calls: string[] = []
  const dictation: Pick<KernelDictation, "status" | "downloadModel" | "transcribe" | "close"> = {
    async status() { calls.push("status"); await options.statusGate; return { configured: true, keyState: "notRequired", service: "local", vaultKey: null, modelId: "m", languages: ["en"], autoDetect: false, languagesChosen: false, modelSizeBytes: 5, better: null, model: { state: options.model ?? "ready" } } },
    async downloadModel() { throw new Error("never without consent") },
    async transcribe(_, pcm) { calls.push(`transcribe:${pcm.length}`); return options.text ?? "hello there" },
    async close() {},
  }
  const recorder: DictationRecorder = {
    async begin() {
      if (options.begin) return options.begin()
      calls.push("record")
      return { stop: async () => { calls.push("stop"); return options.pcm ?? speech }, abort: () => { calls.push("abort") } }
    },
  }
  const events: string[] = []
  const port = createKernelDictationPort({ recorder, dictation, kernelId })
  assert.equal(port.createCapture({ onWords: () => {}, onError: () => {}, onEnd: () => {} }).kind, "ready")
  const created = port.createCapture({ onWords: words => events.push(`words:${words}`), onError: (error: DictationFailure) => events.push(`error:${error}`), onEnd: () => events.push("end") })
  if (created.kind !== "ready") throw new Error("unsupported")
  return { capture: created.capture, calls, events }
}

test("a ready model records, transcribes on stop and hands back the words", async () => {
  const { capture, calls, events } = harness()
  capture.start(); await settle()
  capture.stop(); await settle()
  assert.deepEqual(calls, ["status", "record", "stop", `transcribe:${speech.length}`])
  assert.deepEqual(events, ["words:hello there", "end"])
})

test("the microphone is not touched until the model is ready", async () => {
  const { capture, calls, events } = harness({ model: "notDownloaded" })
  capture.start(); await settle()
  assert.deepEqual(calls, ["status"])
  assert.deepEqual(events, ["error:modelNeeded"])
})

test("silence and too-short recordings report no speech without calling the kernel", async () => {
  const short = harness({ pcm: new Uint8Array(100) })
  short.capture.start(); await settle(); short.capture.stop(); await settle()
  assert.deepEqual(short.events, ["error:noSpeech"])
  assert.ok(!short.calls.some(call => call.startsWith("transcribe")))
  const silent = harness({ text: "" })
  silent.capture.start(); await settle(); silent.capture.stop(); await settle()
  assert.deepEqual(silent.events, ["error:noSpeech"])
})

test("a denied microphone is reported and an aborted capture stays quiet", async () => {
  const denied = harness({ begin: () => Promise.reject(new DictationRecorderError("denied")) })
  denied.capture.start(); await settle()
  assert.deepEqual(denied.events, ["error:denied"])
  const aborted = harness()
  aborted.capture.start(); await settle(); aborted.capture.abort(); aborted.capture.stop(); await settle()
  assert.deepEqual(aborted.events, [])
  assert.ok(aborted.calls.includes("abort"))
})

test("without a recorder the browser is unsupported", () => {
  const dictation = { status: async () => { throw new Error("unused") } } as unknown as KernelDictation
  assert.equal(createKernelDictationPort({ recorder: undefined, dictation, kernelId }).createCapture({ onWords: () => {}, onError: () => {}, onEnd: () => {} }).kind, "unsupported")
})

test("leaving before the status answers never asks for the microphone", async () => {
  let open = () => {}
  const { capture, calls, events } = harness({ statusGate: new Promise<void>(resolve => { open = resolve }) })
  capture.start(); await settle()
  capture.abort()
  open(); await settle()
  assert.deepEqual(calls, ["status"])
  assert.deepEqual(events, [])
})

test("the selected service and Vault failures are independent of the local model", async () => {
  for (const service of ["openai", "elevenlabs"] as const) {
    const events: string[] = []
    let recorded = false
    const port = createKernelDictationPort({ kernelId, recorder: { async begin() { recorded = true; return { stop: async () => speech, abort() {} } } }, dictation: {
      async status() { return { configured: true, keyState: "saved", service, vaultKey: "only-a-handle", modelId: "m", modelSizeBytes: 10, better: null, languages: ["en"], autoDetect: false, languagesChosen: false, model: { state: "notDownloaded" } } },
      async transcribe() { throw new (await import("./kernel-dictation.js")).DictationServiceError("badKey", "The API key was rejected") },
    } })
    const prepared = port.createCapture({ onWords: words => events.push(words), onError: error => events.push(error), onEnd() {} })
    assert.equal(prepared.kind, "ready")
    if (prepared.kind !== "ready") throw new Error("no capture")
    prepared.capture.start(); await settle()
    assert.equal(recorded, true)
    prepared.capture.stop(); await settle()
    assert.deepEqual(events, ["badKey"])
  }
})

test("a missing speech key opens recovery before requesting the microphone only when explicitly chosen with an origin", async () => {
  for (const keyState of ["missing"] as const) {
    let begins = 0
    const errors: string[] = []
    const port = createKernelDictationPort({ kernelId, recorder: { async begin() { begins++; return { async stop() { return speech }, abort() {} } } }, dictation: {
      async status() { return { configured: true, keyState, service: "openai", vaultKey: "owner-handle", modelId: "m", modelSizeBytes: 10, better: null, languages: ["en"], autoDetect: false, languagesChosen: false, serviceOrigin: { by: "settings", atMs: 1700000000000 }, model: { state: "notDownloaded" } } },
      async transcribe() { throw new Error("must not send audio") },
    } })
    const prepared = port.createCapture({ onWords() {}, onError: error => errors.push(error), onEnd() {} })
    assert.equal(prepared.kind, "ready")
    if (prepared.kind !== "ready") throw new Error("unsupported")
    prepared.capture.start(); await settle(); prepared.capture.abort()
    assert.equal(begins, 0)
    assert.deepEqual(errors, ["noKey"])
  }
})

test("row 3424: an unattributed remote mark without serviceOrigin never asks for an API key", async () => {
  let begins = 0
  const errors: string[] = []
  const port = createKernelDictationPort({ kernelId, recorder: { async begin() { begins++; return { async stop() { return speech }, abort() {} } } }, dictation: {
    async status() { return { configured: true, keyState: "missing", service: "openai", vaultKey: "owner-handle", modelId: "m", modelSizeBytes: 10, better: null, languages: ["en"], autoDetect: false, languagesChosen: false, serviceOrigin: null, model: { state: "ready" } } },
    async transcribe() { return "local words" },
  } })
  const prepared = port.createCapture({ onWords() {}, onError: error => errors.push(error), onEnd() {} })
  assert.equal(prepared.kind, "ready")
  if (prepared.kind !== "ready") throw new Error("unsupported")
  prepared.capture.start(); await settle(); prepared.capture.abort()
  assert.equal(begins, 1)
  assert.deepEqual(errors, [])
})


test("a locked speech Vault reaches the kernel unlock interaction and resumes the pending transcript", async () => {
  const events: string[] = []
  let begins = 0, transcribes = 0, unlock = (_: string) => {}
  const pending = new Promise<string>(resolve => { unlock = resolve })
  const context = { sessionId: "room", agentId: "agent" }
  const port = createKernelDictationPort({ kernelId, context, recorder: {
    async begin() { begins++; return { async stop() { return speech }, abort() {} } },
  }, dictation: {
    async status() { return { configured: true, keyState: "locked", service: "openai", vaultKey: "owner-handle", modelId: "m", modelSizeBytes: 10, better: null, languages: ["en"], autoDetect: false, languagesChosen: false, model: { state: "notDownloaded" } } },
    async transcribe(target, pcm, receivedContext) {
      transcribes++
      assert.equal(target, kernelId)
      assert.equal(pcm, speech)
      assert.deepEqual(receivedContext, context)
      return pending
    },
  } })
  const prepared = port.createCapture({ onWords: words => events.push(words), onError: error => events.push(error), onEnd: () => events.push("end") })
  if (prepared.kind !== "ready") throw new Error("unsupported")
  prepared.capture.start(); await settle()
  assert.equal(begins, 1)
  prepared.capture.stop(); await settle()
  assert.equal(transcribes, 1)
  assert.deepEqual(events, [], "the capture remains pending while the kernel asks for unlock")
  unlock("after unlocking"); await settle()
  assert.deepEqual(events, ["after unlocking", "end"])
})

test("a locked Vault without a Room asks for one before touching the microphone", async () => {
  let begins = 0
  const errors: string[] = []
  const port = createKernelDictationPort({ kernelId, recorder: { async begin() { begins++; return { async stop() { return speech }, abort() {} } } }, dictation: {
    async status() { return { configured: true, keyState: "locked", service: "openai", vaultKey: "owner-handle", modelId: "m", modelSizeBytes: 10, better: null, languages: ["en"], autoDetect: false, languagesChosen: false, model: { state: "notDownloaded" } } },
    async transcribe() { throw new Error("no unlock context") },
  } })
  const prepared = port.createCapture({ onWords() {}, onEnd() {}, onError: error => errors.push(error) })
  if (prepared.kind !== "ready") throw new Error("unsupported")
  prepared.capture.start(); await settle()
  assert.equal(begins, 0)
  assert.deepEqual(errors, ["roomNeeded"])
})

test("a device_locked refusal aborts active capture quietly without surfacing an error toast failure", async () => {
  let aborts = 0
  const errors: string[] = []
  const port = createKernelDictationPort({ kernelId, recorder: {
    async begin() { return { async stop() { return speech }, abort() { aborts++ } } },
  }, dictation: {
    async status() { return { configured: true, keyState: "notRequired", service: "local", vaultKey: null, modelId: "m", modelSizeBytes: 10, better: null, languages: ["en"], autoDetect: false, languagesChosen: false, model: { state: "ready" } } },
    async transcribe() { throw Object.assign(new Error("This device is locked. Enter your PIN to unlock."), { code: "device_locked" }) },
  } })
  const prepared = port.createCapture({ onWords() {}, onEnd() {}, onError: error => errors.push(error) })
  if (prepared.kind !== "ready") throw new Error("unsupported")
  prepared.capture.start(); await settle()
  prepared.capture.stop(); await settle()
  assert.equal(aborts, 1)
  assert.deepEqual(errors, ["aborted"])
})

test("row 1422: non-streaming port auto-stops at maxDurationMs, clamps to maxAudioBytes, transcribes, and reports limitReached", async () => {
  const events: string[] = []
  let transcribedBytes = 0
  const oversized = new Uint8Array(20_000).fill(3)
  const port = createKernelDictationPort({
    kernelId,
    maxDurationMs: 25,
    maxAudioBytes: 12_000,
    recorder: {
      async begin() {
        return { async stop() { return oversized }, abort() {} }
      },
    },
    dictation: {
      async status() {
        return { configured: true, keyState: "notRequired", service: "local", vaultKey: null, modelId: "m", modelSizeBytes: 10, better: null, languages: ["en"], autoDetect: false, languagesChosen: false, model: { state: "ready" } }
      },
      async transcribe(_id, pcm) {
        transcribedBytes = pcm.byteLength
        return "captured before two minute limit"
      },
    },
  })
  const prepared = port.createCapture({
    onStopping: () => events.push("stopping"),
    onWords: words => events.push(`words:${words}`),
    onNotice: notice => events.push(`notice:${notice}`),
    onError: error => events.push(`error:${error}`),
    onEnd: () => events.push("end"),
  })
  if (prepared.kind !== "ready") throw new Error("unsupported")
  prepared.capture.start()
  await new Promise(resolve => setTimeout(resolve, 60))
  assert.equal(transcribedBytes, 12_000, "oversized recording is clamped cleanly instead of dropped")
  assert.deepEqual(events, ["stopping", "words:captured before two minute limit", "notice:limitReached", "end"])
})
