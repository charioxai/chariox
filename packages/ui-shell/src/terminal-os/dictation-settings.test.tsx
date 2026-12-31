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

test("Row 2567: Interrupt while speaking switch defaults OFF even with stale v1 enabled and persists explicit opt-in", async t => {
  const { clientStorageChoiceKey } = await import("@chariox/terminal-domain")
  const { readVoiceBargeInEnabled } = await import("@chariox/terminal-domain/voice")
  const shell = await mount(t)
  // Seed stale v1 "enabled" before opening Settings -> Voice.
  const staleV1Key = clientStorageChoiceKey("chariox.os.v1.voice-barge-in.person-1", ["enabled", "disabled"] as const)
  shell.storage.write(staleV1Key, "enabled")
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1082 }) })
  await settle()
  await shell.click("[data-dock-item='settings']")
  await shell.click("[data-settings-section='dictation']")
  await settle()

  const toggle = () => shell.doc.querySelector<HTMLInputElement>("[data-voice-barge-in]")
  assert.ok(toggle(), "Interrupt while speaking switch renders in Settings -> Voice")
  assert.equal(toggle()!.checked, false, "switch starts OFF by default even if stale v1 enabled was saved")
  assert.equal(readVoiceBargeInEnabled(shell.storage, "person-1"), false)

  await shell.click("[data-voice-barge-in]")
  await settle()
  assert.equal(toggle()!.checked, true, "explicit toggle turns Interrupt while speaking ON")
  assert.equal(readVoiceBargeInEnabled(shell.storage, "person-1"), true)

  await shell.click("[data-voice-barge-in]")
  await settle()
  assert.equal(toggle()!.checked, false, "toggling again turns Interrupt while speaking OFF")
  assert.equal(readVoiceBargeInEnabled(shell.storage, "person-1"), false)
})

test("Row 1814: Settings -> Voice shows one-line computer-entry hint beside API key fields on phone", async t => {
  const phoneShell = await mount(t, { compact: true })
  phoneShell.kernel.dictation.configured = true
  phoneShell.kernel.dictation.service = "openai"
  phoneShell.kernel.dictation.keyState = "missing"
  phoneShell.kernel.voice.configured = true
  phoneShell.kernel.voice.service = "openai"
  phoneShell.kernel.voice.keyState = "missing"
  await act(async () => { phoneShell.kernel.setStatus({ state: "ready", protocol: 1082 }) })
  await settle()
  await phoneShell.click("[data-dock-item='settings']")
  await phoneShell.click("[data-settings-section='dictation']")
  await settle()

  const phoneHints = Array.from(phoneShell.doc.querySelectorAll<HTMLElement>("[data-secret-key-remote-hint]"))
  assert.equal(phoneHints.length, 2, "shows one computer-entry hint line for Dictation API key and one for Speech output API key on phone")
  for (const hint of phoneHints) {
    const text = hint.textContent?.trim() ?? ""
    assert.ok(text.length <= 60, `phone hint must be at most 60 chars, got ${text.length}: ${text}`)
    assert.match(text, /computer/i)
    assert.match(text, /Voice\.$/)
    assert.doesNotMatch(text, /\bkernel\b/i, "plain words only — never expose 'kernel'")
    assert.equal(hint.querySelector("button"), null, "hint is a single calm line, not an extra button or card")
  }
  const dictationInput = phoneShell.doc.querySelector<HTMLInputElement>("[data-dictation-key]")
  const voiceInput = phoneShell.doc.querySelector<HTMLInputElement>("[data-voice-key]")
  assert.ok(dictationInput?.getAttribute("aria-describedby"), "Dictation API key input links to the hint")
  assert.ok(voiceInput?.getAttribute("aria-describedby"), "Speech output API key input links to the hint")
})

test("Row 1814: Settings -> Voice hides the computer-entry hint beside API key fields on desktop", async t => {
  const desktopShell = await mount(t, { compact: false })
  desktopShell.kernel.dictation.configured = true
  desktopShell.kernel.dictation.service = "openai"
  desktopShell.kernel.dictation.keyState = "missing"
  desktopShell.kernel.voice.configured = true
  desktopShell.kernel.voice.service = "openai"
  desktopShell.kernel.voice.keyState = "missing"
  await act(async () => { desktopShell.kernel.setStatus({ state: "ready", protocol: 1082 }) })
  await settle()
  await desktopShell.click("[data-dock-item='settings']")
  await desktopShell.click("[data-settings-section='dictation']")
  await settle()

  assert.ok(desktopShell.doc.querySelector("[data-dictation-key]"), "Dictation API key input renders on desktop")
  assert.ok(desktopShell.doc.querySelector("[data-voice-key]"), "Speech output API key input renders on desktop")
  assert.equal(desktopShell.doc.querySelectorAll("[data-secret-key-remote-hint]").length, 0, "computer-entry hint is hidden on desktop")
})
