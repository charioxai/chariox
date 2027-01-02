// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { copyDictation } from "./transfer.js"
import type { DictationCalls, DictationModelState, DictationStatus } from "./kernel-dictation.js"

/** `language` null: the person never chose, so the machine uses its own language. */
function kernel(model: DictationModelState["state"], language: string | null) {
  const calls: string[] = []
  let languages = language === null ? ["en"] : [language], autoDetect = false, languagesChosen = language !== null
  const status = (): DictationStatus => ({ configured: true, keyState: "notRequired", service: "local", vaultKey: null, modelId: "m", modelSizeBytes: 10, better: null, languages, autoDetect, languagesChosen, model: model === "failed" ? { state: "failed", reason: "x" } : model === "downloading" ? { state: "downloading", receivedBytes: 1, totalBytes: 10 } : { state: model } })
  const side: DictationCalls = {
    async saveKey() { throw new Error("unused") },
    async setService() { throw new Error("unused") },
    async downloadBetterModel() { throw new Error("unused") },
    async useBetterModel() { throw new Error("unused") },
    async status() { return status() },
    async downloadModel() { calls.push("download"); model = "downloading"; return status() },
    async setLanguages(next, auto) { calls.push(`languages:${next.join(",")}${auto ? "+auto" : ""}`); languages = [...next]; autoDetect = auto; languagesChosen = true; return status() },
    async transcribe() { throw new Error("unused") },
  }
  return { side, calls }
}

test("settings and the downloaded model move to the target, which downloads the pinned model itself", async () => {
  const source = kernel("ready", "es"), target = kernel("notDownloaded", null)
  assert.deepEqual(await copyDictation(source.side, target.side), { settings: "copied", model: "downloading" })
  assert.deepEqual(target.calls, ["languages:es", "download"])
  assert.deepEqual(source.calls, [], "the source is only read")
})

test("a target that already has the model and the settings is left alone", async () => {
  const source = kernel("ready", "es"), target = kernel("ready", "es")
  assert.deepEqual(await copyDictation(source.side, target.side), { settings: "unchanged", model: "ready" })
  assert.deepEqual(target.calls, [])
})

test("a source that never downloaded the model starts no download on the target", async () => {
  const source = kernel("notDownloaded", "en"), target = kernel("notDownloaded", null)
  assert.deepEqual(await copyDictation(source.side, target.side), { settings: "copied", model: "none" })
  assert.deepEqual(target.calls, ["languages:en"])
})

test("copying a remote dictation choice sends only the setting and never downloads a local model or copies a key", async () => {
  const calls: Array<{ service: unknown; origin: unknown }> = []
  const source = kernel("ready", null), target = kernel("notDownloaded", null)
  const status = await source.side.status()
  source.side.status = async () => ({ ...status, service: "elevenlabs", vaultKey: "source-only-handle", serviceOrigin: { by: "settings", atMs: 1700000000000 } })
  target.side.setService = async (service, origin) => { calls.push({ service, origin }); return { ...await target.side.status(), service: service!, vaultKey: "target-only-handle", serviceOrigin: origin ?? null } }
  assert.deepEqual(await copyDictation(source.side, target.side), { settings: "copied", model: "none" })
  assert.deepEqual(calls, [{ service: "elevenlabs", origin: { by: "transfer", atMs: 1700000000000 } }])
  assert.deepEqual(target.calls, [])
})

test("opt-in transfer carries the explicit setup state, including resetting a configured target", async () => {
  const source = kernel("ready", null), target = kernel("ready", null)
  const current = await source.side.status()
  source.side.status = async () => ({ ...current, configured: false })
  const choices: unknown[] = []
  target.side.setService = async service => { choices.push(service); return { ...current, configured: service !== null } }
  assert.deepEqual(await copyDictation(source.side, target.side), { settings: "copied", model: "none" })
  assert.deepEqual(choices, [null])
})

test("row 3142: copying a machine never copies a remote dictation service unless the source has an explicit dictation choice", async () => {
  const source = kernel("notDownloaded", null), target = kernel("notDownloaded", null)
  const current = await source.side.status()
  source.side.status = async () => ({ ...current, configured: false, service: "openai", keyState: "saved" })
  target.side.status = async () => ({ ...current, configured: false, service: "local", keyState: "notRequired" })
  const choices: unknown[] = []
  target.side.setService = async service => { choices.push(service); return { ...current, configured: service !== null, service: service ?? "local" } }
  assert.deepEqual(await copyDictation(source.side, target.side), { settings: "unchanged", model: "none" })
  assert.deepEqual(choices, [])
})

test("row 3142: transfer from an old source with OpenAI and no origin never marks OpenAI on the target", async () => {
  const source = kernel("ready", null), target = kernel("ready", null)
  const current = await source.side.status()
  // Old source: configured=true, service="openai", NO serviceOrigin.
  source.side.status = async () => ({ ...current, configured: true, service: "openai", keyState: "saved" })
  target.side.status = async () => ({ ...current, configured: true, service: "local", keyState: "notRequired" })
  const choices: unknown[] = []
  target.side.setService = async service => { choices.push(service); return { ...current, configured: service !== null, service: service ?? "local" } }
  assert.deepEqual(await copyDictation(source.side, target.side), { settings: "unchanged", model: "ready" })
  assert.deepEqual(choices, [])
})
