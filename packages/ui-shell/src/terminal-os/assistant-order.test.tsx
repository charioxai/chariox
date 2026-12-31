// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { fireEvent } from "@testing-library/react"
import type { KernelRequest } from "@chariox/terminal-domain"
import { FakeKernel as FakeFilesKernel } from "@chariox/terminal-domain/dist/files/fake-kernel.testing.js"
import { FakeKernel, mount } from "./shell-test-support.js"

type Shell = Awaited<ReturnType<typeof mount>>

const inputOf = (shell: Shell) => shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
const fileInputOf = (shell: Shell) => shell.doc.querySelector<HTMLInputElement>("input.prompt-file-input")!
const settle = async (rounds = 8) => {
  for (let i = 0; i < rounds; i++) {
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 15)) })
  }
}

function attachFiles(shell: Shell, files: readonly File[]) {
  const input = fileInputOf(shell)
  Object.defineProperty(input, "files", { value: files, configurable: true })
  fireEvent.change(input)
}

function pressEnter(area: HTMLTextAreaElement) {
  const ViewKey = area.ownerDocument.defaultView!.KeyboardEvent
  area.dispatchEvent(new ViewKey("keydown", { key: "Enter", bubbles: true, cancelable: true }))
}

function submitRequests(kernel: FakeKernel) {
  return kernel.requests
    .filter((req): req is { SubmitPrompt: { session_id: string; target_agent_id: string; prompt: string; attachments?: readonly { url: string; filename?: string | null; mime: string }[] } } => "SubmitPrompt" in req)
    .map(req => req.SubmitPrompt)
}

function patternedBytes(size: number, seed: number): Uint8Array<ArrayBuffer> {
  const out = new Uint8Array(size)
  for (let i = 0; i < size; i += 4096) out[i] = (seed + (i >>> 12)) & 0xff
  out[size - 1] = seed & 0xff
  return out
}

test("new phone Assistant refused plain send stays on Desk without opening an empty window, including after an earlier send settles", async t => {
  const shell = await mount(t, { compact: true })
  shell.kernel.assistants = []
  shell.kernel.startedPromptId = "p-asst-1"
  let refuseSubmit = true
  const baseSend = shell.kernel.send.bind(shell.kernel)
  shell.kernel.send = (async <T,>(request: KernelRequest): Promise<T> => {
    if ("SubmitPrompt" in request && refuseSubmit) {
      throw new Error("local transport `prompt.submit` failed: agent `Assistant` needs claude account `claude-1`: not authenticated (code=provider_profile_unauthenticated retryable=false)")
    }
    return await baseSend<T>(request)
  }) as typeof shell.kernel.send

  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await settle()

  const area = inputOf(shell)
  await act(async () => {
    fireEvent.focus(area)
    area.value = "reply OK"
    fireEvent.input(area)
  })
  await act(async () => { pressEnter(area) })
  await settle(10)

  assert.ok(!shell.doc.querySelector(".phone-assistant"), "refused plain send to a new Assistant must not open an empty window")
  assert.match(shell.doc.body.textContent ?? "", /needs claude account `claude-1`: not authenticated/, "plain refusal is visible")
  assert.equal(inputOf(shell).value, "reply OK", "refused words remain in the composer")

  // Once the first prompt succeeds and finishes, the machine's order slot is cleared so a later refused send on that machine also stays closed.
  refuseSubmit = false
  await act(async () => { pressEnter(inputOf(shell)) })
  await settle(10)
  assert.ok(shell.doc.querySelector(".phone-assistant"), "accepted send opens the Assistant")

  await shell.click('.phone-assistant button[aria-label="Close assistant"]')
  await settle(6)
  assert.ok(!shell.doc.querySelector(".phone-assistant"), "Assistant closed back to Desk")

  refuseSubmit = true
  const afterArea = inputOf(shell)
  await act(async () => {
    fireEvent.focus(afterArea)
    afterArea.value = "second refused"
    fireEvent.input(afterArea)
  })
  await act(async () => { pressEnter(afterArea) })
  await settle(10)

  assert.ok(!shell.doc.querySelector(".phone-assistant"), "a later refused plain send after an earlier send settled must not open an empty window")
  assert.equal(inputOf(shell).value, "second refused", "later refused words remain in the composer")
})

test("two quick prompts to an Assistant keep their order and show the queued prompt bubble at once", async t => {
  const shell = await mount(t, { compact: true })
  shell.kernel.assistants = []
  shell.kernel.startedPromptId = "p-first-1"
  let releaseFirst!: () => void
  shell.kernel.submitGate = new Promise<void>(resolve => { releaseFirst = resolve })

  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await settle()

  const area = inputOf(shell)
  await act(async () => {
    fireEvent.focus(area)
    area.value = "first quick prompt"
    fireEvent.input(area)
  })
  await act(async () => { pressEnter(area) })
  await settle(6)
  assert.equal(submitRequests(shell.kernel).length, 1, "first prompt is in flight on the machine")

  // Send a second prompt while the first prompt is still running.
  const secondArea = inputOf(shell)
  await act(async () => {
    fireEvent.focus(secondArea)
    secondArea.value = "second quick prompt"
    fireEvent.input(secondArea)
  })
  await act(async () => { pressEnter(secondArea) })
  await settle(6)

  assert.equal(submitRequests(shell.kernel).length, 1, "second prompt must wait behind the running first prompt")
  assert.ok(shell.doc.querySelector(".phone-assistant"), "phone Assistant sheet opens at once for the prompt queued behind a running send")
  assert.match(shell.doc.querySelector(".phone-assistant")?.textContent ?? "", /second quick prompt/, "queued prompt behind a running send is visible at once")
  assert.ok(
    shell.navigator.prompts.pending.get().some(item => item.text === "second quick prompt" && item.state === "waiting"),
    "queued prompt behind a running send is staged as waiting at once",
  )

  shell.kernel.submitGate = null
  releaseFirst()
  await settle(10)

  assert.deepEqual(
    submitRequests(shell.kernel).map(item => item.prompt),
    ["first quick prompt", "second quick prompt"],
    "two quick prompts submit strictly in order",
  )
})

test("uploading a file to a new phone Assistant shows the pending bubble at once before the upload finishes", async t => {
  const shell = await mount(t, { compact: true })
  shell.kernel.assistants = []
  shell.kernel.startedPromptId = "p-upload-1"
  const filesKernel = new FakeFilesKernel()
  let releaseUpload!: () => void
  let paused = false
  const uploadGate = new Promise<void>(resolve => { releaseUpload = resolve })
  const baseSend = shell.kernel.send.bind(shell.kernel)
  shell.kernel.send = (async <T,>(request: KernelRequest): Promise<T> => {
    if ("StatKernelFile" in request || "ListKernelDirectory" in request || "ReadKernelFile" in request || "WriteKernelFile" in request) {
      shell.kernel.requests.push(request)
      if ("WriteKernelFile" in request) {
        const params = request.WriteKernelFile as { offset: number; total_size: number }
        if (!paused && params.offset + 65536 >= params.total_size) {
          paused = true
          await uploadGate
        }
      }
      return await filesKernel.send(request) as T
    }
    return await baseSend<T>(request)
  }) as typeof shell.kernel.send

  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await settle()

  const file = new File([patternedBytes(5 * 1024 * 1024, 0x42)], "new-asst-5mb.bin", { type: "application/octet-stream" })
  await act(async () => { attachFiles(shell, [file]) })
  await settle()

  const area = inputOf(shell)
  await act(async () => {
    fireEvent.focus(area)
    area.value = "upload to new assistant"
    fireEvent.input(area)
  })
  await act(async () => { pressEnter(area) })
  await settle(8)

  assert.equal(submitRequests(shell.kernel).length, 0, "SubmitPrompt waits for file upload")
  const pendingRow = shell.doc.querySelector("[data-pending-prompt]")
  assert.ok(pendingRow, "new phone Assistant opens and shows the uploading bubble at once")
  assert.match(pendingRow.textContent ?? "", /new-asst-5mb\.bin/)
  assert.match(pendingRow.textContent ?? "", /sending…/i)

  releaseUpload()
  await settle(12)
  assert.equal(submitRequests(shell.kernel).length, 1, "prompt submits once upload finishes")
})
