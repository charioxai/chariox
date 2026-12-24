// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { KernelId } from "../platform/kernel-link.js"
import type { DictationStatus, KernelDictation } from "./kernel-dictation.js"
import { followDictationModel, type DictationModelView } from "./model-download.js"

const kernelId = "kernel-a" as KernelId
const settle = () => new Promise(resolve => setTimeout(resolve, 0))

test("the first use asks, downloads only after agreeing and follows the progress to ready", async () => {
  let status: DictationStatus["model"] = { state: "notDownloaded" }
  const calls: string[] = []
  const dictation: Pick<KernelDictation, "status" | "downloadModel" | "transcribe" | "close"> = {
    async status() { calls.push("status"); return { configured: true, keyState: "notRequired", service: "local", vaultKey: null, modelId: "m", languages: ["en"], autoDetect: false, languagesChosen: false, modelSizeBytes: 100, better: null, model: status } },
    async downloadModel() { calls.push("download"); status = { state: "downloading", receivedBytes: 0, totalBytes: 100 }; return { configured: true, keyState: "notRequired", service: "local", vaultKey: null, modelId: "m", languages: ["en"], autoDetect: false, languagesChosen: false, modelSizeBytes: 100, better: null, model: status } },
    async transcribe() { return "" },
    async close() {},
  }
  const scheduled: (() => void)[] = []
  const views: DictationModelView[] = []
  const follow = followDictationModel({ calls: { status: () => dictation.status(kernelId), downloadModel: () => dictation.downloadModel(kernelId) }, onView: view => views.push(view), onError: () => assert.fail("no error"), schedule: run => { scheduled.push(run); return () => {} } })
  await settle()
  assert.deepEqual(views, [{ kind: "checking" }, { kind: "ask", sizeBytes: 100 }])
  assert.ok(!calls.includes("download"), "nothing downloads before the person agrees")
  follow.agree(); await settle()
  assert.deepEqual(views.at(-1), { kind: "downloading", percent: 0 })
  status = { state: "downloading", receivedBytes: 42, totalBytes: 100 }
  scheduled.shift()!(); await settle()
  assert.deepEqual(views.at(-1), { kind: "downloading", percent: 42 })
  status = { state: "ready" }
  scheduled.shift()!(); await settle()
  assert.deepEqual(views.at(-1), { kind: "ready" })
  assert.equal(scheduled.length, 0, "polling stops once the model is ready")
})

test("a failed download is shown with its reason, and stopping ends the polling", async () => {
  const dictation: Pick<KernelDictation, "status" | "downloadModel" | "transcribe" | "close"> = {
    async status() { return { configured: true, keyState: "notRequired", service: "local", vaultKey: null, modelId: "m", languages: ["en"], autoDetect: false, languagesChosen: false, modelSizeBytes: 100, better: null, model: { state: "failed", reason: "offline" } } },
    async downloadModel() { throw new Error("unused") },
    async transcribe() { return "" },
    async close() {},
  }
  const views: DictationModelView[] = []
  const follow = followDictationModel({ calls: { status: () => dictation.status(kernelId), downloadModel: () => dictation.downloadModel(kernelId) }, onView: view => views.push(view), onError: () => assert.fail("no error"), schedule: () => () => {} })
  await settle()
  assert.deepEqual(views.at(-1), { kind: "failed", reason: "offline" })
  follow.stop()
  follow.agree(); await settle()
  assert.equal(views.length, 2)
})
