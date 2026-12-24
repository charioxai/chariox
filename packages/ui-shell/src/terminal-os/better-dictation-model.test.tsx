// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import { mount } from "./shell-test-support.js"

const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })
type Shell = Awaited<ReturnType<typeof mount>>

async function openDictation(t: TestContext, better: Shell["kernel"]["betterDictation"]) {
  const shell = await mount(t)
  shell.kernel.betterDictation = better
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1082 }) })
  await settle()
  await shell.click("[data-dock-item='settings']")
  await shell.click("[data-settings-section='dictation']")
  await settle()
  const sent = () => shell.kernel.requests.flatMap(request => "Dictation" in request ? [(request.Dictation as { command: Record<string, unknown> }).command] : []).filter(command => String(command.op).includes("better"))
  const text = () => shell.doc.body.textContent!
  const press = async (action: string) => { await shell.click(`[data-action='${action}']`); await settle() }
  const button = (action: string) => shell.doc.querySelector(`[data-action='${action}']`)
  return { sent, text, press, button }
}

test("Row 1974: a phone offers the better model with its size, space and memory, and fetches nothing unasked", async t => {
  const { sent, text, press } = await openDictation(t, { state: "not_downloaded", inUse: false, smallReady: true, onWifi: true })
  assert.match(text(), /2\.5 GB of free space, and 1\.2 GB of memory/)
  assert.match(text(), /Parakeet v3 by NVIDIA, licence CC BY 4\.0/)
  assert.match(text(), /Download the better model \(499 MiB\)/)
  assert.deepEqual(sent(), [])
  await press("download-better-dictation-model")
  assert.deepEqual(sent(), [{ op: "download_better_model", mobile_data: false }])
  assert.match(text(), /Downloading the better model — 25%\. The small one works until then\./)
})

test("Row 1974: off Wi-Fi the phone asks before it uses mobile data", async t => {
  const { sent, text, press } = await openDictation(t, { state: "not_downloaded", inUse: false, smallReady: true, onWifi: false })
  await press("download-better-dictation-model")
  assert.match(text(), /This phone is not on Wi-Fi\./)
  assert.match(text(), /Download over mobile data \(499 MiB\)/)
  assert.doesNotMatch(text(), /Couldn’t download/)
  await press("download-better-dictation-model")
  assert.deepEqual(sent().map(command => command.mobile_data), [false, true])
  assert.match(text(), /25%/)
})

test("Row 1974: Settings says which model is used, and changes it both ways", async t => {
  const { sent, text, press } = await openDictation(t, { state: "ready", inUse: true, smallReady: true, onWifi: true })
  assert.match(text(), /Using the better model/)
  await press("change-dictation-model")
  assert.match(text(), /Using the small model/)
  await press("change-dictation-model")
  assert.match(text(), /Using the better model/)
  assert.deepEqual(sent(), [{ op: "use_better_model", on: false }, { op: "use_better_model", on: true }])
})

test("Row 1974: without the small model there is no way back to it", async t => {
  const alone = await openDictation(t, { state: "ready", inUse: true, smallReady: false, onWifi: true })
  assert.match(alone.text(), /Using the better model/)
  assert.equal(alone.button("change-dictation-model"), null)
})

test("Row 1974: a stopped download says why and can be started again", async t => {
  const { text, button } = await openDictation(t, { state: "failed", inUse: false, smallReady: true, onWifi: true })
  assert.match(text(), /The download stopped for a call\. Start it again to go on\./)
  assert.ok(button("download-better-dictation-model"))
})

test("Row 1974: when everything is fetched, the phone says that it unpacks", async t => {
  const { text, button } = await openDictation(t, { state: "unpacking", inUse: false, smallReady: true, onWifi: true })
  assert.match(text(), /Unpacking the better model, this takes a few minutes\. The small one works until then\./)
  assert.equal(button("download-better-dictation-model"), null)
})

test("Row 1974: a machine with one model offers nothing", async t => {
  const { text, button } = await openDictation(t, null)
  assert.doesNotMatch(text(), /better model/)
  assert.equal(button("download-better-dictation-model"), null)
})
