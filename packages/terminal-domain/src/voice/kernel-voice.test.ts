// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { KernelEventRecord, KernelId, KernelLink, KernelLinkStatus, KernelRequest } from "../platform/kernel-link.js"
import type { AgentsState } from "../navigator/agents-store.js"
import type { KernelsState } from "../navigator/kernels-store.js"
import { createStore } from "../store.js"
import { followVoiceModel, isVoiceAbortError, kernelVoiceFor, startKernelVoice, voiceCalls, VoiceServiceError } from "./kernel-voice.js"

const kernel = "kernel-a" as KernelId

function encodeBase64(bytes: Uint8Array): string {
  let binary = ""
  for (let index = 0; index < bytes.length; index++) binary += String.fromCharCode(bytes[index]!)
  return btoa(binary)
}

function voiceLink(answer: (command: Record<string, unknown>, request: KernelRequest) => unknown): { link: KernelLink; commands: Record<string, unknown>[]; requests: KernelRequest[]; closed: () => boolean } {
  const commands: Record<string, unknown>[] = []
  const requests: KernelRequest[] = []
  let closed = false
  const link: KernelLink = {
    kernelId: kernel,
    async send<T>(request: KernelRequest) {
      requests.push(request)
      const command = (request.Voice as { command: Record<string, unknown> } | undefined)?.command ?? {}
      if ("Voice" in request) commands.push(command)
      return answer(command, request) as T
    },
    onEvent: () => () => {},
    async watchRoomList() {},
    async watchResources() { return [] },
    async watchSession() {},
    async unwatchSession() {},
    status: () => ({ state: "ready", protocol: 1033 }),
    onStatus: () => () => {},
    async close() { closed = true },
  }
  return { link, commands, requests, closed: () => closed }
}

const statusReply = (model: Record<string, unknown>, overrides: Record<string, unknown> = {}) => ({
  Voice: {
    result: {
      event: "status",
      status: {
        configured: true,
        key_state: "not_required",
        service: "local",
        vault_key: null,
        model_id: "en_US-ljspeech-medium",
        model_size_bytes: 90_177_536,
        model,
        voice: "en_US-ljspeech-medium",
        language: "en",
        ...overrides,
      },
    },
  },
})

test("voice status maps all kernel model states and metadata", async () => {
  const states = [
    [{ state: "not_downloaded" }, { state: "notDownloaded" }],
    [{ state: "downloading", received_bytes: 20, total_bytes: 100 }, { state: "downloading", receivedBytes: 20, totalBytes: 100 }],
    [{ state: "ready" }, { state: "ready" }],
    [{ state: "failed", reason: "checksum mismatch" }, { state: "failed", reason: "checksum mismatch" }],
  ] as const
  for (const [wire, expected] of states) {
    const { link } = voiceLink(() => statusReply(wire))
    const voice = startKernelVoice(() => link)
    const status = await voice.status(kernel)
    assert.deepEqual(status.model, expected)
    assert.equal(status.modelId, "en_US-ljspeech-medium")
    assert.equal(status.voice, "en_US-ljspeech-medium")
    assert.equal(status.language, "en")
  }
})

test("voice configuration commands send exact wire shapes", async () => {
  const { link, commands } = voiceLink(command => {
    if (command.op === "clear_service") return statusReply({ state: "ready" }, { configured: false })
    if (command.op === "set_service") return statusReply({ state: "not_downloaded" }, { service: command.service, vault_key: command.service === "local" ? null : `voice-u-${command.service}`, key_state: command.service === "local" ? "not_required" : "missing" })
    if (command.op === "set_voice") return statusReply({ state: "ready" }, { voice: command.voice })
    if (command.op === "set_language") return statusReply({ state: "ready" }, { language: command.language })
    if (command.op === "download_model") return statusReply({ state: "downloading", received_bytes: 0, total_bytes: 90_177_536 })
    return statusReply({ state: "not_downloaded" })
  })
  const calls = voiceCalls((request, options) => link.send(request, options))
  await calls.status()
  await calls.downloadModel()
  const cloud = await calls.setService("openai")
  assert.equal(cloud.service, "openai")
  assert.equal(cloud.vaultKey, "voice-u-openai")
  await calls.setVoice("alloy")
  await calls.setLanguage("es")
  const cleared = await calls.setService(null)
  assert.equal(cleared.configured, false)
  assert.deepEqual(commands, [
    { op: "status" },
    { op: "download_model" },
    { op: "set_service", service: "openai" },
    { op: "set_voice", voice: "alloy" },
    { op: "set_language", language: "es" },
    { op: "clear_service" },
  ])
})

test("speak_text, speak_agent_answer, and read_audio_chunk assemble multi-chunk PCM until eof", async () => {
  const partA = new Uint8Array([1, 2, 3, 4])
  const partB = new Uint8Array([5, 6, 7, 8, 9, 10])
  const { link, commands } = voiceLink(command => {
    if (command.op === "speak_text") {
      return { Voice: { result: { event: "utterance_ready", utterance_id: "utt-1", spoken_text: "Hello", sample_rate_hz: 22050, total_bytes: 10, truncated: false } } }
    }
    if (command.op === "speak_agent_answer") {
      return { Voice: { result: { event: "utterance_ready", utterance_id: "utt-2", spoken_text: "Build passed.", sample_rate_hz: 24000, total_bytes: 10, truncated: true } } }
    }
    if (command.op === "read_audio_chunk") {
      if (command.offset === 0) return { Voice: { result: { event: "audio_chunk", utterance_id: command.utterance_id, offset: 0, pcm_base64: encodeBase64(partA), eof: false } } }
      return { Voice: { result: { event: "audio_chunk", utterance_id: command.utterance_id, offset: 4, pcm_base64: encodeBase64(partB), eof: true } } }
    }
    throw new Error(`unexpected op ${String(command.op)}`)
  })
  const voice = startKernelVoice(() => link)
  const seenOffsets: number[] = []
  const spoken = await voice.speakAgentAnswerAudio(kernel, "room-1", "agent-1", {
    promptId: "prompt-9",
    onChunk: chunk => { seenOffsets.push(chunk.offset) },
  })
  assert.equal(spoken.utterance.utteranceId, "utt-2")
  assert.equal(spoken.utterance.sampleRateHz, 24000)
  assert.equal(spoken.utterance.truncated, true)
  assert.deepEqual(seenOffsets, [0, 4])
  assert.deepEqual([...spoken.pcm], [1, 2, 3, 4, 5, 6, 7, 8, 9, 10])

  const uttText = await voice.speakText(kernel, "Hi", { raw: true, context: { sessionId: "room-1", agentId: "agent-1" } })
  assert.equal(uttText.utteranceId, "utt-1")
  assert.deepEqual(commands, [
    { op: "speak_agent_answer", session_id: "room-1", agent_id: "agent-1", prompt_id: "prompt-9" },
    { op: "read_audio_chunk", utterance_id: "utt-2", offset: 0 },
    { op: "read_audio_chunk", utterance_id: "utt-2", offset: 4 },
    { op: "speak_text", text: "Hi", raw: true, context: { session_id: "room-1", agent_id: "agent-1" } },
  ])
})

test("aborting audio chunk fetch sends cancel_speak and stops immediately", async () => {
  const controller = new AbortController()
  const { link, commands } = voiceLink(command => {
    if (command.op === "speak_agent_answer") {
      return { Voice: { result: { event: "utterance_ready", utterance_id: "utt-abort", spoken_text: "Long reply", sample_rate_hz: 22050, total_bytes: 100, truncated: false } } }
    }
    if (command.op === "read_audio_chunk") {
      if (command.offset === 0) {
        return { Voice: { result: { event: "audio_chunk", utterance_id: "utt-abort", offset: 0, pcm_base64: encodeBase64(new Uint8Array([1, 2])), eof: false } } }
      }
      throw new Error("should not read second chunk after abort")
    }
    if (command.op === "cancel_speak") {
      return { Voice: { result: { event: "cancelled", utterance_id: command.utterance_id } } }
    }
    throw new Error(`unexpected op ${String(command.op)}`)
  })
  const calls = voiceCalls(request => link.send(request))
  await assert.rejects(
    calls.speakAgentAnswerAudio("room-1", "agent-1", {
      signal: controller.signal,
      onChunk: () => { controller.abort() },
    }),
    error => isVoiceAbortError(error),
  )
  assert.deepEqual(commands, [
    { op: "speak_agent_answer", session_id: "room-1", agent_id: "agent-1" },
    { op: "read_audio_chunk", utterance_id: "utt-abort", offset: 0 },
    { op: "cancel_speak", utterance_id: "utt-abort" },
  ])
})

test("voice errors map every kernel failure kind cleanly", async () => {
  const cases = [
    ["kernel error (code=voice_model_missing retryable=false)", "modelNeeded"],
    ["kernel error (code=voice_vault_locked retryable=false)", "vaultLocked"],
    ["kernel error (code=voice_no_key retryable=false)", "noKey"],
    ["kernel error (code=voice_bad_key retryable=false)", "badKey"],
    ["kernel error (code=voice_quota retryable=true)", "quota"],
    ["kernel error (code=voice_network retryable=true)", "network"],
    ["kernel error (code=voice_piper_failed retryable=false)", "synthesisFailed"],
    ["unknown variant `Voice`, expected one of", "kernelOutdated"],
    ["request timed out", "kernelUnreachable"],
  ] as const
  for (const [message, expected] of cases) {
    const calls = voiceCalls(async () => { throw new Error(message) })
    await assert.rejects(
      calls.speakText("hello"),
      error => error instanceof VoiceServiceError && error.failure === expected,
      `expected ${expected} for "${message}"`,
    )
  }
})

test("saveKey writes to the Vault handle when unlocked and refuses when locked", async () => {
  let unlocked = true
  let saved = false
  const requests: KernelRequest[] = []
  const calls = voiceCalls(async request => {
    requests.push(request)
    if ("GetCredentialVaultStatus" in request) return { CredentialVaultStatus: { status: { unlocked } } }
    if ("SetCredentialSecret" in request) { saved = true; return { CredentialSecretStored: { key: "voice-u-openai" } } }
    return statusReply({ state: "not_downloaded" }, { service: "openai", vault_key: "voice-u-openai", key_state: saved ? "saved" : "missing" })
  })
  const status = await calls.saveKey("voice-u-openai", "synthetic-voice-key")
  assert.equal(status.keyState, "saved")
  assert.equal(JSON.stringify(status).includes("synthetic-voice-key"), false)
  assert.deepEqual(requests.find(r => "SetCredentialSecret" in r), { SetCredentialSecret: { key: "voice-u-openai", value: "synthetic-voice-key" } })

  unlocked = false
  requests.length = 0
  await assert.rejects(
    calls.saveKey("voice-u-openai", "synthetic-voice-key"),
    error => error instanceof VoiceServiceError && error.failure === "vaultLocked",
  )
  assert.equal(requests.some(r => "SetCredentialSecret" in r), false)
})

test("closing KernelVoice closes links and rejects subsequent calls", async () => {
  const { link, closed } = voiceLink(() => statusReply({ state: "ready" }))
  const voice = startKernelVoice(() => link)
  await voice.status(kernel)
  await voice.close()
  assert.equal(closed(), true)
  await assert.rejects(voice.status(kernel), error => error instanceof VoiceServiceError && error.failure === "kernelUnreachable")
})

test("followVoiceModel polls while downloading and stops when ready", async () => {
  let state: "not_downloaded" | "downloading" | "ready" = "not_downloaded"
  let received = 0
  const scheduled: (() => void)[] = []
  const views: string[] = []
  const calls = voiceCalls(async request => {
    const op = (request.Voice as { command: { op: string } }).command.op
    if (op === "download_model") state = "downloading"
    return statusReply(state === "downloading" ? { state: "downloading", received_bytes: received, total_bytes: 100 } : { state })
  })
  const watcher = followVoiceModel({
    calls,
    onView: view => { views.push(view.kind === "downloading" ? `downloading:${view.percent}` : view.kind) },
    onError: error => { throw error },
    schedule: run => { scheduled.push(run); return () => {} },
  })
  await new Promise(resolve => setTimeout(resolve, 0))
  assert.deepEqual(views, ["checking", "ask"])
  watcher.agree()
  await new Promise(resolve => setTimeout(resolve, 0))
  assert.deepEqual(views, ["checking", "ask", "downloading:0"])
  received = 50
  scheduled.shift()!()
  await new Promise(resolve => setTimeout(resolve, 0))
  assert.deepEqual(views, ["checking", "ask", "downloading:0", "downloading:50"])
  state = "ready"
  scheduled.shift()!()
  await new Promise(resolve => setTimeout(resolve, 0))
  assert.deepEqual(views, ["checking", "ask", "downloading:0", "downloading:50", "ready"])
  watcher.stop()
})

test("speakWithAbort cancels returned utteranceId even if aborted while start() was in flight", async () => {
  const controller = new AbortController()
  let releaseStart = () => {}
  const startGate = new Promise<void>(resolve => { releaseStart = resolve })
  const { link, commands } = voiceLink(async command => {
    if (command.op === "speak_agent_answer") {
      await startGate
      return { Voice: { result: { event: "utterance_ready", utterance_id: "utt-late", spoken_text: "Late", sample_rate_hz: 22050, total_bytes: 10, truncated: false } } }
    }
    if (command.op === "cancel_speak") {
      return { Voice: { result: { event: "cancelled", utterance_id: command.utterance_id } } }
    }
    throw new Error(`unexpected op ${String(command.op)}`)
  })
  const calls = voiceCalls(request => link.send(request))
  const pending = calls.speakAgentAnswerAudio("room-1", "agent-1", { signal: controller.signal })
  await new Promise(resolve => setTimeout(resolve, 0))
  controller.abort()
  releaseStart()
  await assert.rejects(pending, error => isVoiceAbortError(error))
  assert.deepEqual(commands.filter(c => c.op === "cancel_speak"), [
    { op: "cancel_speak", utterance_id: null },
    { op: "cancel_speak", utterance_id: "utt-late" },
  ])
})

test("statusOf preserves local_supported and kernelVoiceFor closes when navigator onClose fires", async () => {
  const { link, closed } = voiceLink(() => statusReply({ state: "not_downloaded" }, { local_supported: false }))
  const closeHooks: (() => void | Promise<void>)[] = []
  const nav = {
    openViewLink: () => link,
    onClose: (listener: () => void | Promise<void>) => {
      closeHooks.push(listener)
      return () => {}
    },
  }
  const voice = kernelVoiceFor(nav)
  const status = await voice.status(kernel)
  assert.equal(status.localSupported, false)
  assert.equal(closeHooks.length, 1, "kernelVoiceFor registered a close hook on navigator")
  await closeHooks[0]!()
  assert.equal(closed(), true, "closing navigator closes KernelVoice links")
})

test("a recording of one's own voice goes up in parts and is recorded by its id; the machine's reasons stay apart", async () => {
  let refusal: string | null = null
  const { link, commands, requests } = voiceLink((command, request) => {
    if ("Dictation" in request) return { Dictation: { result: { event: "audio_appended" } } }
    if (command.op === "record_owner_voice" && refusal) throw new Error(`refused (code=${refusal})`)
    return statusReply({ state: "ready" }, { owner_voice: { recorded_at_ms: command.op === "record_owner_voice" ? 7 : null } })
  })
  const calls = voiceCalls((request, options) => link.send(request, options))
  assert.deepEqual((await calls.status()).ownerVoice, { recordedAtMs: null })
  assert.deepEqual((await calls.recordOwnerVoice(new Uint8Array(300 * 1024))).ownerVoice, { recordedAtMs: 7 })
  const parts = requests.flatMap(request => "Dictation" in request ? [(request.Dictation as { command: { upload_id: string; offset: number } }).command] : [])
  assert.deepEqual(parts.map(part => part.offset), [0, 256 * 1024])
  assert.deepEqual(commands.at(-1), { op: "record_owner_voice", upload_id: parts[0]!.upload_id })
  assert.deepEqual((await calls.deleteOwnerVoice()).ownerVoice, { recordedAtMs: null })
  for (const [code, failure] of [["owner_voice_too_short", "ownVoiceTooShort"], ["owner_voice_unclear", "ownVoiceUnclear"], ["owner_voice_not_saved", "ownVoiceFailed"]]) {
    refusal = code!
    await assert.rejects(calls.recordOwnerVoice(new Uint8Array(2)), (error: unknown) => error instanceof VoiceServiceError && error.failure === failure)
  }
})

test("a machine that cannot check a voice says so by leaving it out", async () => {
  const { link } = voiceLink(() => statusReply({ state: "ready" }))
  assert.equal((await voiceCalls(request => link.send(request)).status()).ownerVoice, null)
})
