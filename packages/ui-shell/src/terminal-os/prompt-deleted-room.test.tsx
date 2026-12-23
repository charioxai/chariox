// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { fireEvent } from "@testing-library/react"
import { mount } from "./shell-test-support.js"

const settle = async () => {
  for (let i = 0; i < 6; i++) {
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })
  }
}

test("Row 1657: deleting an open Room elsewhere releases an empty Prompt bar back to the Desktop", async t => {
  const shell = await mount(t)
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: null }) })
  await settle()

  await shell.openRoom()
  await settle()

  const bar = shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
  const input = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  assert.equal(bar.dataset.composerRecipient, "room")
  assert.equal(input.value, "")

  // Another page deletes room-1 while this page has no unsent draft.
  shell.kernel.ended = true
  await act(async () => { shell.kernel.emit({ event: "room_list_rows_changed" }) })
  await settle()

  assert.equal(shell.doc.querySelector("[data-window-id] [data-room-view]"), null, "deleted Room window should close")
  assert.notEqual(bar.dataset.composerRecipient, "room-removed", "empty Prompt bar must not stay pinned to a deleted Room")
  assert.equal(shell.doc.querySelector("[data-recipient-removed]"), null, "empty Prompt bar must not show 'This Room was removed'")
  assert.equal(input.disabled, false, "empty Prompt bar must stay usable on Desktop")
})

test("Row 1657 / Row 1135: deleting an open Room elsewhere still holds an unsent draft", async t => {
  const shell = await mount(t)
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: null }) })
  await settle()

  await shell.openRoom()
  await settle()

  const bar = shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
  const input = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  assert.equal(bar.dataset.composerRecipient, "room")

  await act(async () => {
    fireEvent.focus(input)
    input.value = "unsent draft words"
    fireEvent.input(input)
  })
  await settle()
  assert.equal(input.value, "unsent draft words")

  // Another page deletes room-1 while this page has an unsent draft.
  shell.kernel.ended = true
  await act(async () => { shell.kernel.emit({ event: "room_list_rows_changed" }) })
  await settle()

  assert.equal(bar.dataset.composerRecipient, "room-removed", "unsent draft must hold on the removed Room")
  assert.ok(shell.doc.querySelector("[data-recipient-removed]"), "unsent draft must show the removed Room note")
  assert.equal(input.value, "unsent draft words", "unsent draft text must be preserved")
})

test("Row 1657 / Row 1135: deleting an open Room elsewhere still holds a file that is being read", async t => {
  const shell = await mount(t)
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: null }) })
  await settle()

  await shell.openRoom()
  await settle()

  const RealReader = globalThis.FileReader
  let finish: (() => void) | null = null
  class SlowReader {
    result: string | null = null
    onload: (() => void) | null = null
    onerror: (() => void) | null = null
    readAsDataURL() { finish = () => { this.result = "data:text/plain;base64,aGk="; this.onload?.() } }
  }
  globalThis.FileReader = SlowReader as unknown as typeof FileReader
  t.after(() => { globalThis.FileReader = RealReader })

  const bar = shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
  const picker = shell.doc.querySelector<HTMLInputElement>("[data-prompt-bar] input[type=file]") ?? shell.doc.querySelector<HTMLInputElement>("input[type=file]")!
  await act(async () => { fireEvent.change(picker, { target: { files: [new File(["hi"], "notes.txt", { type: "text/plain" })] } }) })
  assert.ok(finish, "the file is being read")

  shell.kernel.ended = true
  await act(async () => { shell.kernel.emit({ event: "room_list_rows_changed" }) })
  await settle()
  await act(async () => { finish!() })
  await settle()

  assert.equal(bar.dataset.composerRecipient, "room-removed", "the file must stay with the draft it was added to")
  assert.match(bar.textContent ?? "", /notes\.txt/, "the file must still show in the Prompt bar")
})
