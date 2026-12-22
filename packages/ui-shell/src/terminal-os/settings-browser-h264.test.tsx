// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { browserH264MinimumProtocolVersion } from "@chariox/terminal-domain"
import { mount } from "./shell-test-support.js"

const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })
type Shell = Awaited<ReturnType<typeof mount>>
const connect = async (shell: Shell, protocol: number) => { await act(async () => { shell.kernel.setStatus({ state: "ready", protocol }) }); await settle() }
const openApps = async (shell: Shell) => { await shell.click("[data-dock-item='settings']"); await shell.click("[data-settings-section='apps']"); await settle() }
const theSwitch = (shell: Shell) => shell.doc.querySelector<HTMLInputElement>("[data-settings-window] input[data-setting='browser-h264']")

test("Settings > Apps has the machine's H.264 switch with Cisco's line, on by default, and it writes and shows the kernel's value", async t => {
  const shell = await mount(t)
  await connect(shell, browserH264MinimumProtocolVersion)
  await openApps(shell)
  assert.equal(theSwitch(shell)?.checked, true)
  const notes = [...shell.doc.querySelectorAll("[data-settings-browser-video] p")].map(note => note.textContent)
  assert.equal(notes[0], "OpenH264 Video Codec provided by Cisco Systems, Inc.")
  assert.match(notes[1]!, /also stops hardware H\.264/)
  await shell.click("[data-settings-window] input[data-setting='browser-h264']")
  await settle()
  assert.deepEqual(shell.kernel.requests.filter(request => "SetUserConfigValue" in request), [{ SetUserConfigValue: { path: "browser.h264", value: "false" } }])
  assert.equal(theSwitch(shell)?.checked, false)
})

test("the switch shows off when another client turned it off, and is absent on a machine that does not have it", async t => {
  const shell = await mount(t)
  shell.kernel.browserH264 = false
  await connect(shell, browserH264MinimumProtocolVersion)
  await openApps(shell)
  assert.equal(theSwitch(shell)?.checked, false)
  await connect(shell, browserH264MinimumProtocolVersion - 1)
  assert.equal(theSwitch(shell), null)
})
