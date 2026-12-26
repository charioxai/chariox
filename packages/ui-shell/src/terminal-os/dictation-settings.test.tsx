// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import { mount } from "./shell-test-support.js"

const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })

async function openDictationSettings(t: TestContext) {
  const shell = await mount(t)
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1082 }) })
  await settle()
  await shell.click("[data-dock-item='settings']")
  await shell.click("[data-settings-section='dictation']")
  await settle()
  return shell
}

test("Row 2446: unset phone dictation defaults to Detect any language and never injects English", async t => {
  const shell = await openDictationSettings(t)
  const langRow = () => shell.doc.querySelector<HTMLButtonElement>("[data-dictation-languages]")
  assert.ok(langRow(), "Dictation languages row renders when dictation is configured")
  assert.equal(langRow()!.dataset.value, "auto", "unset device defaults to auto-detect")
  assert.match(langRow()!.textContent ?? "", /Detect any language/)
  assert.doesNotMatch(langRow()!.textContent ?? "", /device default/i)

  // Selecting Detect any language explicitly while languages is empty must send languages: [] (never ["en"]).
  await shell.click("[data-dictation-languages]")
  await settle()
  await shell.click("[data-choice='auto']")
  await settle()
  const langCommands = () => shell.kernel.requests
    .flatMap(request => "Dictation" in request ? [(request.Dictation as { command: Record<string, unknown> }).command] : [])
    .filter(command => command.op === "set_languages")
  assert.deepEqual(
    langCommands(),
    [{ op: "set_languages", languages: [], auto_detect: true }],
    "explicit Detect any language on an unset phone must keep languages empty instead of injecting English",
  )

  // Choosing English + Spanish sends the explicit choice; a failed change rolls back cleanly to Detect any language.
  shell.kernel.dictation.languages = []
  shell.kernel.dictation.autoDetect = true
  shell.kernel.dictation.languagesChosen = false
  shell.kernel.dictation.setLanguagesFailure = "could not save"
  await shell.click("[data-dictation-languages]")
  await settle()
  await shell.click("[data-choice='en,es']")
  await settle()
  assert.equal(langRow()!.dataset.value, "auto", "failed change rolls back to auto-detect")
  assert.equal(langCommands().length, 2)
  assert.deepEqual(langCommands()[1], { op: "set_languages", languages: ["en", "es"], auto_detect: false })
})
