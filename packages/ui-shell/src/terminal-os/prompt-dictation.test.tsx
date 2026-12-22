// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import { captureUiErrors } from "./test-ui-errors.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import type { DictationRecorder } from "@chariox/terminal-domain"
import { mount } from "./shell-test-support.js"

const speech = new Uint8Array(16_000 * 2).fill(7)

type Shell = Awaited<ReturnType<typeof mount>>
const mic = "[data-action='toggle-microphone']"
const toast = (shell: Shell) => shell.doc.querySelector("[data-dictation-problem]")?.textContent ?? ""
const pressed = (shell: Shell) => shell.doc.querySelector(mic)?.getAttribute("aria-pressed")

test("row 1430: phone dictation surfaces a clear notice when stopped while status is still pending or transport fails", async t => {
  const logged = captureUiErrors(t)
  const recorder: DictationRecorder = {
    async begin() { return { stop: async () => speech, abort() {} } },
    async beginLive() { return { stop: async () => {}, abort() {} } },
  }
  const shell = await mount(t, { compact: true, dictation: recorder })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1041 }) })
  await shell.openRoom()

  // Simulate slow relay status check: user taps mic, speaks, and taps stop before status returns.
  let releaseStatus!: () => void
  const origSend = shell.kernel.send.bind(shell.kernel)
  let statusHeld = true
  shell.kernel.send = (async <T,>(request: Record<string, unknown>): Promise<T> => {
    if ("Dictation" in request && (request.Dictation as { command?: { op?: string } }).command?.op === "status" && statusHeld) {
      statusHeld = false
      await new Promise<void>(resolve => { releaseStatus = resolve })
    }
    return origSend(request as never) as Promise<T>
  }) as typeof shell.kernel.send

  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 1050)) })
  assert.equal(pressed(shell), "true")

  // User taps Stop after status has stalled >1s on the relay -> must surface kernelUnreachable instead of silently dropping!
  await shell.click(mic)
  await act(async () => {
    releaseStatus()
    await new Promise(resolve => setTimeout(resolve, 30))
  })
  assert.equal(pressed(shell), "false")
  assert.match(toast(shell), /could not reach your machine/i, "stopping after dictation status stalled must show kernelUnreachable instead of silently dropping")
  assert.ok(logged.text().length > 0)
})
