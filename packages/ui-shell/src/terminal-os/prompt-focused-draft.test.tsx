// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { savePromptDraft } from "@chariox/terminal-domain"
import { memoryStorage, mount } from "./shell-test-support.js"

for (const compact of [false, true]) {
  test(`row 2991: a busy agent must not replace the focused ${compact ? "phone" : "desktop"} draft from another page`, async t => {
    const storage = memoryStorage()
    const key = JSON.stringify(["k1", "room-1", "agent", "agent-1"])
    const otherPage = (text: string) => {
      assert.ok(savePromptDraft(storage, "person-1", key, { text, attachments: [] }).saved)
    }
    otherPage("alphaw")
    const shell = await mount(t, { storage, compact })
    await act(async () => shell.kernel.setStatus({ state: "ready", protocol: null }))
    await shell.openRoom()
    const field = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
    assert.equal(field.value, "alphaw")
    await act(async () => field.focus())
    const refresh = async (working: boolean) => {
      shell.kernel.working = working
      await act(async () => shell.kernel.emit({ event: "room_list_rows_changed" }))
    }
    otherPage("alpha")
    await refresh(true)
    const during = field.value
    otherPage("alphaw")
    await refresh(false)
    assert.equal(shell.doc.activeElement, field)
    assert.deepEqual([during, field.value], ["alphaw", "alphaw"])

    // A field with no local edits may take the other page's draft after blur.
    otherPage("alpha")
    await act(async () => field.blur())
    await refresh(true)
    assert.equal(field.value, "alpha")
    await act(async () => {
      field.focus()
      field.value = "alphax"
      field.dispatchEvent(new shell.doc.defaultView!.Event("input", { bubbles: true }))
      field.blur()
    })
    otherPage("alphaw")
    await refresh(false)
    assert.equal(field.value, "alphax")
  })
}

test("row 2991: moving focus to Send keeps the words the person is about to send", async t => {
  const storage = memoryStorage()
  const key = JSON.stringify(["k1", "room-1", "agent", "agent-1"])
  const save = (text: string) => savePromptDraft(storage, "person-1", key, { text, attachments: [] })
  assert.ok(save("alphaw").saved)
  const shell = await mount(t, { storage })
  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: null }))
  await shell.openRoom()
  const field = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  await act(async () => field.focus())
  assert.ok(save("alpha").saved)
  const send = shell.doc.querySelector<HTMLButtonElement>('[data-action="send-prompt"]')!
  await act(async () => send.focus())
  shell.kernel.renamedTo = "New name"
  await act(async () => shell.kernel.emit({ event: "room_list_rows_changed" }))
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 0)) })
  assert.equal(shell.doc.activeElement, send)
  assert.equal(field.value, "alphaw")
})
