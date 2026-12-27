// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import type { DictationRecorder } from "@chariox/terminal-domain"
import { mount } from "./shell-test-support.js"

const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })
type Shell = Awaited<ReturnType<typeof mount>>

async function openVoice(t: TestContext, ownerVoice: Shell["kernel"]["ownerVoice"], slowMicrophone = false) {
  const sound = { stopped: 0, aborted: 0 }
  let microphoneReady = () => {}
  const dictation: DictationRecorder = {
    begin: async () => (slowMicrophone ? await new Promise<void>(resolve => { microphoneReady = resolve }) : undefined, { stop: async () => { sound.stopped += 1; return new Uint8Array(64) }, abort: () => { sound.aborted += 1 } }),
  }
  const shell = await mount(t, { dictation })
  shell.kernel.ownerVoice = ownerVoice
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await settle()
  await shell.click("[data-dock-item='settings']")
  await shell.click("[data-settings-section='dictation']")
  await settle()
  const section = () => shell.doc.querySelector("[data-owner-voice]")
  const sent = () => shell.kernel.requests.flatMap(request => "Voice" in request ? [(request.Voice as { command: { op: string } }).command.op] : []).filter(op => op.endsWith("owner_voice"))
  const act_ = async (action: string) => { await shell.click(`[data-action='${action}']`); await settle() }
  return { shell, microphoneReady: () => microphoneReady(), sound, section, sent, press: act_ }
}

/** Lets the shown seconds run without waiting for them. */
const talk = async (t: TestContext, seconds: number) => { for (let at = 0; at < seconds; at++) await act(async () => { t.mock.timers.tick(1000) }) }

test("the voice check is off until the person records 30 seconds, and Delete turns it off again", async t => {
  const { shell, sound, section, sent, press } = await openVoice(t, { recorded_at_ms: null })
  assert.match(section()!.textContent!, /Off/)
  assert.match(section()!.textContent!, /Your voice never unlocks anything/)
  t.mock.timers.enable({ apis: ["setInterval"] })
  await press("record-owner-voice")
  await talk(t, 29)
  assert.equal(shell.doc.querySelector<HTMLButtonElement>("[data-action='save-owner-voice']")!.disabled, true)
  await talk(t, 1)
  await press("save-owner-voice")
  assert.equal(sound.stopped, 1)
  assert.deepEqual(sent(), ["record_owner_voice"])
  assert.match(section()!.textContent!, /On since/)
  await press("delete-owner-voice")
  assert.deepEqual(sent(), ["record_owner_voice", "delete_owner_voice"])
  assert.match(section()!.textContent!, /Off/)
})

test("Cancel sends nothing, and a recording the machine refuses says what to do", async t => {
  const { sound, section, sent, press } = await openVoice(t, { recorded_at_ms: null, failure: "owner_voice_unclear" })
  t.mock.timers.enable({ apis: ["setInterval"] })
  await press("record-owner-voice")
  await press("cancel-owner-voice")
  assert.deepEqual([sound.aborted, sound.stopped, sent().length], [1, 0, 0])
  await press("record-owner-voice")
  await talk(t, 30)
  await press("save-owner-voice")
  assert.match(section()!.querySelector("[role='status']")!.textContent!, /alone, in a quiet place/)
  assert.ok(section()!.querySelector("[data-action='record-owner-voice']"))
})

test("every state says what happens in the same place, from the first press on, and no row comes or goes", async t => {
  const { microphoneReady, section, press } = await openVoice(t, { recorded_at_ms: null, failure: "owner_voice_too_short" }, true)
  const rows = () => [...section()!.children].map(row => row.className || row.tagName)
  const said = () => section()!.querySelector("[role='status']")!.textContent!
  const idle = rows()
  t.mock.timers.enable({ apis: ["setInterval"] })
  await press("record-owner-voice")
  assert.match(said(), /Turning on the microphone/)
  assert.deepEqual(rows(), idle)
  await act(async () => { microphoneReady() })
  assert.match(said(), /30 seconds to go/)
  assert.deepEqual(rows(), idle)
  await talk(t, 30)
  await press("save-owner-voice")
  assert.match(said(), /Too little speech/)
  assert.deepEqual(rows(), idle)
})

test("a machine that cannot check a voice shows nothing about it", async t => {
  const { section } = await openVoice(t, undefined)
  assert.equal(section(), null)
})

test("row 1825: Recognize my voice explains the https requirement on an insecure LAN page without fabricating a link", async t => {
  const prevSecure = Object.getOwnPropertyDescriptor(globalThis, "isSecureContext")
  t.after(() => {
    if (prevSecure) Object.defineProperty(globalThis, "isSecureContext", prevSecure)
    else Reflect.deleteProperty(globalThis, "isSecureContext")
  })
  Object.defineProperty(globalThis, "isSecureContext", { value: false, configurable: true })
  const shell = await mount(t, { url: "http://192.168.1.20:43118/terminal", dictation: undefined })
  shell.kernel.ownerVoice = { recorded_at_ms: null }
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await settle()
  await shell.click("[data-dock-item='settings']")
  await shell.click("[data-settings-section='dictation']")
  await settle()
  const section = shell.doc.querySelector("[data-owner-voice]")!
  assert.equal(
    section.querySelector("[role='status']")!.textContent,
    "The microphone needs an https address. Open this page at its https address and try again.",
  )
  assert.equal(section.querySelector<HTMLButtonElement>("[data-action='record-owner-voice']")!.disabled, true)
})

test("row 1825: Recognize my voice offers the https address on an insecure named domain", async t => {
  const prevSecure = Object.getOwnPropertyDescriptor(globalThis, "isSecureContext")
  t.after(() => {
    if (prevSecure) Object.defineProperty(globalThis, "isSecureContext", prevSecure)
    else Reflect.deleteProperty(globalThis, "isSecureContext")
  })
  Object.defineProperty(globalThis, "isSecureContext", { value: false, configurable: true })
  const shell = await mount(t, { url: "http://staging.chariox.com/terminal", dictation: undefined })
  shell.kernel.ownerVoice = { recorded_at_ms: null }
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await settle()
  await shell.click("[data-dock-item='settings']")
  await shell.click("[data-settings-section='dictation']")
  await settle()
  const section = shell.doc.querySelector("[data-owner-voice]")!
  assert.equal(
    section.querySelector("[role='status']")!.textContent,
    "The microphone needs an https address. Open https://staging.chariox.com/terminal and try again.",
  )
  assert.equal(section.querySelector<HTMLButtonElement>("[data-action='record-owner-voice']")!.disabled, true)
})
