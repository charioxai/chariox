// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { KernelId } from "../platform/kernel-link.js"
import { dictationLink, statusReply } from "./fake-link.test-support.js"
import { dictationCalls } from "./dictation-requests.js"
import { DictationServiceError, startKernelDictation } from "./kernel-dictation.js"

const kernel = "kernel-a" as KernelId

test("the model status maps the kernel's states", async () => {
  const states = [
    [{ state: "not_downloaded" }, { state: "notDownloaded" }],
    [{ state: "downloading", received_bytes: 10, total_bytes: 40 }, { state: "downloading", receivedBytes: 10, totalBytes: 40 }],
    [{ state: "ready" }, { state: "ready" }],
    [{ state: "failed", reason: "offline" }, { state: "failed", reason: "offline" }],
  ] as const
  for (const [wire, expected] of states) {
    const { link } = dictationLink(() => statusReply(wire))
    const dictation = startKernelDictation(() => link)
    assert.deepEqual((await dictation.status(kernel)).model, expected)
  }
})

test("the download starts only when asked for", async () => {
  const { link, commands } = dictationLink(command => statusReply(command.op === "download_model" ? { state: "downloading", received_bytes: 0, total_bytes: 5 } : { state: "not_downloaded" }))
  const dictation = startKernelDictation(() => link)
  await dictation.status(kernel)
  assert.deepEqual(commands.map(command => command.op), ["status"])
  await dictation.downloadModel(kernel)
  assert.deepEqual(commands.map(command => command.op), ["status", "download_model"])
})

test("a recording is uploaded in order in bounded chunks and then transcribed", async () => {
  const { link, commands } = dictationLink(command => command.op === "transcribe" ? { Dictation: { result: { event: "transcript", text: "hola", language: "es" } } } : { Dictation: { result: { event: "audio_accepted" } } })
  const dictation = startKernelDictation(() => link)
  const pcm = new Uint8Array(600 * 1024).fill(1)
  assert.equal(await dictation.transcribe(kernel, pcm), "hola")
  assert.deepEqual(commands.map(command => [command.op, command.offset ?? null]), [["append_audio", 0], ["append_audio", 262144], ["append_audio", 524288], ["transcribe", null]])
  assert.equal(new Set(commands.map(command => command.upload_id)).size, 1)
  const first = commands[0]!.pcm_base64 as string
  assert.equal(atob(first).length, 262144)
})

test("kernel refusals become the failure the Prompt bar explains", async () => {
  const refuse = (message: string) => startKernelDictation(() => dictationLink(() => { throw new Error(message) }).link)
  await assert.rejects(refuse("kernel error (code=dictation_model_missing retryable=false)").transcribe(kernel, new Uint8Array(4)), (error: DictationServiceError) => error.failure === "modelNeeded")
  await assert.rejects(refuse("kernel error (code=dictation_audio_too_long retryable=false)").transcribe(kernel, new Uint8Array(4)), (error: DictationServiceError) => error.failure === "tooLong")
  await assert.rejects(refuse("unknown variant `Dictation`, expected one of").status(kernel), (error: DictationServiceError) => error.failure === "kernelOutdated")
  await assert.rejects(refuse("request timed out").status(kernel), (error: DictationServiceError) => error.failure === "kernelUnreachable")
})

test("closing during first use prevents a late connection", async () => {
  let opened = false
  const dictation = startKernelDictation(() => { opened = true; throw new Error("unexpected connection") })
  const pending = dictation.status(kernel)
  await dictation.close()
  await assert.rejects(pending, (error: DictationServiceError) => error.failure === "kernelUnreachable")
  assert.equal(opened, false)
})

test("closing releases the kernel links", async () => {
  const { link, closed } = dictationLink(() => statusReply({ state: "ready" }))
  const dictation = startKernelDictation(() => link)
  await dictation.status(kernel)
  await dictation.close()
  assert.equal(closed(), true)
  await assert.rejects(dictation.status(kernel), (error: DictationServiceError) => error.failure === "kernelUnreachable")
})

test("the person's languages are sent and read back with the model id (row 1246)", async () => {
  const { link, commands } = dictationLink(command => ({ Dictation: { result: { event: "status", status: { configured: true, key_state: "not_required", service: "local", vault_key: null, model_id: "whisper-base-q5_1", model_size_bytes: 5, languages: command.languages, auto_detect: command.auto_detect, languages_chosen: true, model: { state: "ready" } } } } }))
  const calls = dictationCalls((request, options) => link.send(request, options))
  const status = await calls.setLanguages(["es", "en"], false)
  assert.deepEqual(commands, [{ op: "set_languages", languages: ["es", "en"], auto_detect: false }])
  assert.deepEqual([status.languages, status.autoDetect, status.languagesChosen], [["es", "en"], false, true])
  assert.equal(status.modelId, "whisper-base-q5_1")
})

test("a machine without the languages setting is reported as outdated", async () => {
  const { link } = dictationLink(() => ({ Dictation: { result: { event: "status", status: { configured: true, key_state: "not_required", service: "local", vault_key: null, model_id: "m", model_size_bytes: 5, language: "es", model: { state: "ready" } } } } }))
  const calls = dictationCalls((request, options) => link.send(request, options))
  await assert.rejects(calls.status(), (error: DictationServiceError) => error.failure === "kernelOutdated")
})

test("a remote speech service is preserved in the kernel status without a downloaded local model", async () => {
  const remote = { Dictation: { result: { event: "status", status: { configured: true, key_state: "saved", model_id: "m", model_size_bytes: 10, model: { state: "not_downloaded" }, languages: ["en"], auto_detect: false, languages_chosen: false, service: "openai", vault_key: "dictation-user-openai" } } } }
  const calls = dictationCalls(async () => remote)
  const status = await calls.status()
  assert.equal((status as unknown as Record<string, unknown>).service, "openai")
  assert.equal((status as unknown as Record<string, unknown>).vaultKey, "dictation-user-openai")
})

test("speech errors retain the kernel's error kind", async () => {
  for (const [code, failure] of [["service_changed", "serviceChanged"], ["no_key", "noKey"], ["vault_locked", "vaultLocked"], ["bad_key", "badKey"], ["quota", "quota"], ["network", "network"]] as const) {
    const calls = dictationCalls(async () => { throw new Error(`speech failed (code=dictation_${code} retryable=false)`) })
    await assert.rejects(calls.transcribe(new Uint8Array(2)), error => error instanceof DictationServiceError && error.failure === failure)
  }
})

test("dictation status carries explicit setup and can clear the kernel's service", async () => {
  const fake = dictationLink(command => ({ Dictation: { result: { event: "status", status: { key_state: "not_required", model_id: "m", model_size_bytes: 10, model: { state: "ready" }, languages: ["en"], auto_detect: false, languages_chosen: false, service: "local", vault_key: null, configured: command.op !== "clear_service" } } } }))
  const calls = dictationCalls(request => fake.link.send(request))
  assert.equal((await calls.status()).configured, true)
  assert.equal((await calls.setService(null)).configured, false)
  assert.deepEqual(fake.commands, [{ op: "status" }, { op: "clear_service" }])
})

test("saving a speech key sends it straight to the selected owner's Vault handle and returns metadata only", async () => {
  const requests: Record<string, unknown>[] = []
  let saved = false
  const calls = dictationCalls(async request => {
    requests.push(request)
    if ("GetCredentialVaultStatus" in request) return { CredentialVaultStatus: { status: { unlocked: true } } }
    if ("SetCredentialSecret" in request) { saved = true; return { CredentialSecretStored: { key: "owner-speech-handle" } } }
    return { Dictation: { result: { event: "status", status: { configured: true, service: "openai", vault_key: "owner-speech-handle", key_state: saved ? "saved" : "missing", model_id: "m", model_size_bytes: 10, languages: ["en"], auto_detect: false, languages_chosen: false, model: { state: "not_downloaded" } } } } }
  })
  const status = await calls.saveKey("owner-speech-handle", "synthetic-speech-key")
  assert.equal(status.keyState, "saved")
  assert.deepEqual(requests.find(request => "GetCredentialVaultStatus" in request), { GetCredentialVaultStatus: null })
  assert.deepEqual(requests.find(request => "SetCredentialSecret" in request), { SetCredentialSecret: { key: "owner-speech-handle", value: "synthetic-speech-key" } })
  assert.equal(JSON.stringify(status).includes("synthetic-speech-key"), false)
})

test("a locked Vault refuses key submission without starting an unlock interaction", async () => {
  const requests: Record<string, unknown>[] = []
  const calls = dictationCalls(async request => {
    requests.push(request)
    if ("GetCredentialVaultStatus" in request) return { CredentialVaultStatus: { status: { unlocked: false } } }
    return { Dictation: { result: { event: "status", status: { configured: true, service: "openai", vault_key: "owner-speech-handle", key_state: "locked", model_id: "m", model_size_bytes: 10, languages: ["en"], auto_detect: false, languages_chosen: false, model: { state: "not_downloaded" } } } } }
  })
  await assert.rejects(calls.saveKey("owner-speech-handle", "synthetic-speech-key"), error => error instanceof DictationServiceError && error.failure === "vaultLocked")
  assert.equal(requests.some(request => "SetCredentialSecret" in request || "ManageCredentialVault" in request), false)
})

test("the expanded dictation contract refuses a known594 kernel before sending requests", async () => {
  const fake = dictationLink(() => statusReply({ state: "ready" }))
  fake.link.status = () => ({ state: "ready", protocol: 594 })
  const dictation = startKernelDictation(() => fake.link)
  await assert.rejects(dictation.status(kernel), error => error instanceof DictationServiceError && error.failure === "kernelOutdated")
  assert.deepEqual(fake.commands, [])
})


test("saving a speech key stays bound to its form handle when another client switches service", async () => {
  const requests: Record<string, unknown>[] = []
  const calls = dictationCalls(async request => {
    requests.push(request)
    if ("GetCredentialVaultStatus" in request) return { CredentialVaultStatus: { status: { unlocked: true } } }
    if ("SetCredentialSecret" in request) return { CredentialSecretStored: { key: "openai-form-handle" } }
    return { Dictation: { result: { event: "status", status: { configured: true, service: "elevenlabs", vault_key: "new-elevenlabs-handle", key_state: "missing", model_id: "m", model_size_bytes: 10, languages: ["en"], auto_detect: false, languages_chosen: false, model: { state: "not_downloaded" } } } } }
  })
  await calls.saveKey("openai-form-handle", "synthetic-speech-key")
  assert.deepEqual(requests.find(request => "SetCredentialSecret" in request), { SetCredentialSecret: { key: "openai-form-handle", value: "synthetic-speech-key" } })
})

test("the speech request leaves time for both kernel Vault prompts before transcription", async () => {
  let timeout = 0
  const calls = dictationCalls(async (request, options) => {
    if ((request.Dictation as { command: { op: string } }).command.op === "transcribe") {
      timeout = options?.timeoutMs ?? 0
      return { Dictation: { result: { event: "transcript", text: "after unlocking" } } }
    }
    return { Dictation: { result: { event: "audio_accepted" } } }
  })
  assert.equal(await calls.transcribe(new Uint8Array(16_000), { sessionId: "r", agentId: "a" }), "after unlocking")
  assert.ok(timeout >= 2 * 60_000 + 120_000, "two 60-second unlock prompts must not consume the speech request's 120-second budget")
})

test("row 1430: status and append_audio pass bounded timeouts, replace reconnecting links, and drop links after unreachable failure", async () => {
  const timeouts: Record<string, number | undefined> = {}
  const calls = dictationCalls(async (request, options) => {
    const op = (request.Dictation as { command: { op: string } }).command.op
    timeouts[op] = options?.timeoutMs
    if (op === "status") return statusReply({ state: "ready" })
    if (op === "append_audio") return { Dictation: { result: { event: "audio_accepted" } } }
    return { Dictation: { result: { event: "transcript", text: "ok" } } }
  })
  await calls.status()
  await calls.transcribe(new Uint8Array(3200))
  assert.ok(typeof timeouts.status === "number" && timeouts.status > 0 && timeouts.status <= 15_000, `status must use bounded timeout, got ${timeouts.status}`)
  assert.ok(typeof timeouts.append_audio === "number" && timeouts.append_audio > 0 && timeouts.append_audio <= 30_000, `append_audio must use bounded timeout, got ${timeouts.append_audio}`)

  // Reconnecting link must be replaced instead of reused when starting dictation.
  let opens = 0
  const link1 = dictationLink(() => statusReply({ state: "ready" }))
  const link2 = dictationLink(() => { throw new Error("relay socket disconnected") })
  const link3 = dictationLink(() => statusReply({ state: "ready" }))
  const links = [link1, link2, link3]
  const dictation = startKernelDictation(() => links[opens++]!.link)
  await dictation.status(kernel)
  assert.equal(opens, 1)

  link1.link.status = () => ({ state: "reconnecting", reason: "relay dropped" })
  await assert.rejects(dictation.status(kernel), (error: DictationServiceError) => error.failure === "kernelUnreachable")
  assert.equal(opens, 2, "reconnecting cached link must be replaced")
  assert.equal(link1.closed(), true, "replaced reconnecting link must be closed")

  // After link2 failed with kernelUnreachable, link2 must be dropped so the next tap opens link3.
  const recovered = await dictation.status(kernel)
  assert.equal(recovered.model.state, "ready")
  assert.equal(opens, 3, "link that failed with kernelUnreachable must be dropped for next attempt")
  assert.equal(link2.closed(), true)
})

test("KernelDictation.setLanguages sends bilingual EN/ES selection and clears stale problems", async () => {
  const { link, commands } = dictationLink(command => ({
    Dictation: {
      result: {
        event: "status",
        status: {
          configured: true,
          key_state: "not_required",
          service: "local",
          vault_key: null,
          model_id: "parakeet-tdt-0.6b-v3-int8",
          model_size_bytes: 5,
          languages: command.languages ?? ["en"],
          auto_detect: command.auto_detect ?? false,
          languages_chosen: true,
          model: { state: "ready" },
        },
      },
    },
  }))
  const dictation = startKernelDictation(() => link)
  dictation.setProblem("prompt", "previous dictation issue")
  const updated = await dictation.setLanguages(kernel, ["en", "es"], false)
  assert.deepEqual(commands, [{ op: "set_languages", languages: ["en", "es"], auto_detect: false }])
  assert.deepEqual(updated.languages, ["en", "es"])
  assert.equal(updated.autoDetect, false)
  assert.equal(updated.languagesChosen, true)
  assert.deepEqual(dictation.problems.get(), {})
})
