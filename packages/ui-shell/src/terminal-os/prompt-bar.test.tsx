// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import type { CaptureDeps } from "../screenshot/overlay.js"
import { originalImage } from "../screenshot/editor/version.js"
import { mount } from "./shell-test-support.js"

type Shell = Awaited<ReturnType<typeof mount>>
const input = (shell: Shell) => shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!

test("WT-07 the Prompt bar has a field with plus, mute, microphone and Send icons", async t => {
  const shell = await mount(t)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 0)) })
  assert.ok(shell.doc.querySelector("[data-prompt-bar]"))
  assert.equal(input(shell).placeholder, "Ask to start a new Room…")
  assert.deepEqual([...shell.doc.querySelectorAll("[data-prompt-bar] .prompt-plus, [data-prompt-bar] .prompt-toolbar button")].map(button => button.getAttribute("aria-label")), ["Add to the prompt", "Unmute", "Talk", "Use microphone", "Send prompt"])
  assert.ok(shell.doc.querySelector(".prompt-toolbar [data-action='attach-files']") === null, "files are added through plus")
  assert.ok(shell.doc.querySelector("[data-prompt-target], [data-action='capture-prompt'], [data-action='prompt-queue'], [data-action='prompt-commands'], [data-action='new-room']") === null)
})

test("row 1739: cancelling a pending capture while FileReader reads the PNG prevents committing it to the draft", async t => {
  let mounted: CaptureDeps | null = null
  const shell = await mount(t, {
    promptCapture: {
      mount: deps => { mounted = deps; return () => { mounted = null } },
      start: () => false,
      edit: async () => {},
      original: originalImage,
    },
  })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 0)) })
  const capture = mounted as CaptureDeps | null
  assert.ok(capture?.begin, "PromptBar must register CaptureDeps.begin")

  const OriginalFileReader = globalThis.FileReader
  let completeRead: (() => void) | null = null
  let startedRead: (() => void) | null = null
  const readStarted = new Promise<void>(resolve => { startedRead = resolve })
  class DelayedFileReader {
    result: string | null = null
    onload: (() => void) | null = null
    onerror: (() => void) | null = null
    readAsDataURL(_file: Blob) {
      startedRead?.()
      completeRead = () => {
        this.result = "data:image/png;base64,iVBORw0KGgo="
        this.onload?.()
      }
    }
  }
  globalThis.FileReader = DelayedFileReader as unknown as typeof FileReader
  try {
    let aborted = 0
    const pending = capture.begin({ width: 240, height: 120 }, () => { aborted += 1 })
    const tile = shell.doc.querySelector<HTMLElement>("[data-attachment-tile][data-kind='capturing']")
    assert.ok(tile, "pending capturing tile appears synchronously")
    const cancelBtn = tile.querySelector<HTMLButtonElement>("[data-action='cancel-capture']")
    assert.ok(cancelBtn, "pending capturing tile exposes a cancel button")

    const file = new File([new Uint8Array([137, 80, 78, 71])], "capture.png", { type: "image/png" })
    let finished: boolean | void | undefined
    const finishPromise = pending.finish(file, "chariox-terminal://screenshot/1", () => {}).then(result => { finished = result })
    await readStarted

    // User clicks × while FileReader.readAsDataURL is still in flight.
    await act(async () => { cancelBtn.click() })
    assert.equal(aborted, 1, "cancel click invokes capture abort callback")
    assert.equal(shell.doc.querySelector("[data-attachment-tile][data-kind='capturing']"), null, "pending tile disappears immediately on cancel")

    // FileReader finishes afterwards; the cancelled capture must NOT be committed to the draft.
    await act(async () => {
      completeRead?.()
      await finishPromise
    })
    assert.equal(finished, false, "finish returns false once cancelled before commit")
    assert.equal(shell.doc.querySelectorAll("[data-attachment-tile]").length, 0, "cancelled capture must not appear as an attachment")
  } finally {
    globalThis.FileReader = OriginalFileReader
  }
})
