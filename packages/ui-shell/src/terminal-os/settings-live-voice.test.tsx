// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { mount } from "./shell-test-support.js"

const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })
type Shell = Awaited<ReturnType<typeof mount>>
const openVoice = async (shell: Shell) => {
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1042 }) })
  await settle()
  await shell.click("[data-dock-item='settings']")
  await shell.click("[data-settings-section='dictation']")
  await settle()
}
const theRow = (shell: Shell) => shell.doc.querySelector<HTMLButtonElement>("[data-settings-window] [data-live-voice-mode]")
const choose = async (shell: Shell, label: string) => {
  await shell.click("[data-settings-window] [data-live-voice-mode]")
  const choice = [...shell.doc.querySelectorAll<HTMLButtonElement>("[role='menuitemradio']")].find(entry => entry.textContent?.includes(label))
  assert.ok(choice, `no choice "${label}"`)
  await act(async () => { choice.click() })
  await settle()
}
const sent = (shell: Shell) => shell.kernel.requests.flatMap(request => {
  const command = (request as { readonly Voice?: { readonly command: Record<string, unknown> } }).Voice?.command
  return command?.op === "set_live_voice" ? [command.live_voice] : []
})

test("Settings > Voice chooses the voice for calls and Talk, and keeps the chosen service and voice", async t => {
  const shell = await mount(t)
  shell.kernel.voice.liveVoice = { mode: "auto", provider: "openai", voice: "marin" }
  await openVoice(shell)
  assert.equal(theRow(shell)?.dataset.value, "auto")
  assert.match(theRow(shell)!.textContent!, /Calls and Talk.*Live voice, with a saved key/)
  await choose(shell, "Step by step")
  assert.deepEqual(sent(shell), [{ mode: "off", provider: "openai", voice: "marin" }])
  assert.equal(theRow(shell)?.dataset.value, "off")
  await choose(shell, "Live voice")
  assert.deepEqual(sent(shell).at(-1), { mode: "auto", provider: "openai", voice: "marin" })
  assert.equal(theRow(shell)?.dataset.value, "auto")
})

test("a refused change shows the voice that still counts", async t => {
  const shell = await mount(t)
  shell.kernel.voice.liveVoice = { mode: "auto", provider: null, voice: null }
  await openVoice(shell)
  shell.kernel.voice.failure = "storage_failed"
  await choose(shell, "Step by step")
  assert.equal(sent(shell).length, 1)
  assert.equal(theRow(shell)?.dataset.value, "auto")
  assert.match(shell.doc.body.textContent!, /Couldn’t change the voice for calls/)
})

test("a machine that does not report the voice for calls has no row", async t => {
  const shell = await mount(t)
  await openVoice(shell)
  assert.ok(shell.doc.querySelector("[data-settings-window] [data-voice-service]"))
  assert.equal(theRow(shell), null)
})
