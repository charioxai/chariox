// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 3107: typing never assigns or changes the focus. With nobody in focus, the unsent text is remembered apart from it,
// only to show it again after a reload while the machine's lists load.
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import type { KernelEntry, KernelId } from "@chariox/terminal-domain"

import { appears } from "./appears-test-support.js"
import { preparePageReloadEvent } from "./page-update.js"
import { focusKey } from "./prompt-focus.js"
import { FakeKernel, memoryStorage, mount } from "./shell-test-support.js"

const id = (name: string) => name as KernelId
const connected = { state: "ready", protocol: 1051 } as const
const settle = (ms = 60) => act(async () => { await new Promise(resolve => setTimeout(resolve, ms)) })
const entries: KernelEntry[] = [{ kernelId: id("chariox-a"), displayName: "chariox-a", machineId: "chariox-a", issuer: "cloud", presence: "online" }]

const assistant = (n: number, isDefault: boolean, since: number) => ({
  assistant_id: `asst-${n}`,
  name: `Assistant ${n}`,
  provider: "codex" as const,
  is_default: isDefault,
  default_since_ms: since,
  thread: { session_id: `sess-asst-${n}`, agent_id: `agent-asst-${n}` },
  created_at_ms: 1000 + n,
})

type Shell = Awaited<ReturnType<typeof mount>>

async function page(t: Parameters<typeof mount>[0], storage: ReturnType<typeof memoryStorage>, assistants: ReturnType<typeof assistant>[], options: { readonly connect?: boolean } = {}) {
  const kernel = new FakeKernel(id("chariox-a"))
  kernel.assistants = assistants
  kernel.startedPromptId = "prompt-1"
  const shell = await mount(t, { storage, kernels: [kernel], entries })
  if (options.connect !== false) await act(async () => { kernel.setStatus(connected) })
  await settle()
  return { shell, kernel }
}

const field = (shell: Shell) => appears(() => shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]"), "prompt textarea")

async function type(shell: Shell, text: string) {
  const area = await field(shell)
  const setter = Object.getOwnPropertyDescriptor(globalThis.window.HTMLTextAreaElement.prototype, "value")!.set!
  await act(async () => {
    area.focus()
    setter.call(area, text)
    area.dispatchEvent(new globalThis.window.Event("input", { bubbles: true }))
  })
}

async function reload(shell: Shell) {
  await act(async () => {
    shell.doc.defaultView!.dispatchEvent(new shell.doc.defaultView!.CustomEvent(preparePageReloadEvent, { detail: { build: "next", waitUntil() {} } }))
  })
  await shell.dispose()
}

async function send(shell: Shell) {
  const area = await field(shell)
  await act(async () => { area.dispatchEvent(new globalThis.window.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true })) })
  await settle(120)
}

const sentTo = (kernel: FakeKernel) => kernel.requests.flatMap(request => "SubmitPrompt" in request
  ? [(request as unknown as { SubmitPrompt: { session_id: string } }).SubmitPrompt.session_id] : [])

const noFocus = (storage: ReturnType<typeof memoryStorage>) => assert.ok(!storage.read(focusKey("person-1")), "typing leaves the focus unset")

test("3107: typing and deleting with nobody in focus sets no focus; the next prompt goes to the new default", async t => {
  const storage = memoryStorage()
  const first = await page(t, storage, [assistant(1, true, 1000), assistant(2, false, 0)])
  await type(first.shell, "abc")
  await settle(300)
  noFocus(storage)
  await type(first.shell, "")
  await settle(300)
  noFocus(storage)
  await reload(first.shell)

  const second = await page(t, storage, [assistant(1, false, 1000), assistant(2, true, 2000)])
  await type(second.shell, "hello")
  await send(second.shell)
  assert.deepEqual(sentTo(second.kernel), ["sess-asst-2"])
})

test("3107: with nobody in focus, unsent text is there from the first picture while the machine loads, and goes to its assistant", async t => {
  const storage = memoryStorage()
  const first = await page(t, storage, [assistant(1, true, 1000)])
  await type(first.shell, "kept words")
  await reload(first.shell)
  noFocus(storage)

  const second = await page(t, storage, [assistant(1, true, 1000)], { connect: false })
  assert.equal((await field(second.shell)).value, "kept words", "shown before the machine has answered")
  const waiting = await field(second.shell)
  await act(async () => { waiting.focus() })
  await send(second.shell)
  assert.deepEqual(sentTo(second.kernel), [], "Send waits for the list")
  await act(async () => { second.kernel.setStatus(connected) })
  await settle(120)
  assert.equal((await field(second.shell)).value, "kept words")
  noFocus(storage)
  await send(second.shell)
  assert.deepEqual(sentTo(second.kernel), ["sess-asst-1"])
})

test("3107: text typed while the list loads stays with the same draft", async t => {
  const storage = memoryStorage()
  const first = await page(t, storage, [assistant(1, true, 1000)])
  await type(first.shell, "kept")
  await reload(first.shell)

  const second = await page(t, storage, [assistant(1, true, 1000)], { connect: false })
  await type(second.shell, "")
  await settle(300)
  await type(second.shell, "written again")
  await settle(300)
  await act(async () => { second.kernel.setStatus(connected) })
  await settle(120)
  assert.equal((await field(second.shell)).value, "written again")
  noFocus(storage)
})

test("3107: emptied and written again while the list loads, the text is there at once after one more reload", async t => {
  const storage = memoryStorage()
  const first = await page(t, storage, [assistant(1, true, 1000)])
  await type(first.shell, "kept")
  await reload(first.shell)

  const second = await page(t, storage, [assistant(1, true, 1000)], { connect: false })
  await type(second.shell, "")
  await settle(300)
  await type(second.shell, "written again")
  await settle(300)
  await reload(second.shell)

  const third = await page(t, storage, [assistant(1, true, 1000)], { connect: false })
  assert.equal((await field(third.shell)).value, "written again", "shown before the machine has answered")
  await act(async () => { third.kernel.setStatus(connected) })
  await settle(120)
  await send(third.shell)
  assert.deepEqual(sentTo(third.kernel), ["sess-asst-1"])
})

test("3107: sent or emptied text is forgotten: a later reload waits for nobody", async t => {
  const storage = memoryStorage()
  const remembered = () => [...storage.values].filter(([name, value]) => name.startsWith("chariox.os.v1.unsent-place.") && value !== "null")
  const first = await page(t, storage, [assistant(1, true, 1000)])
  await type(first.shell, "abc")
  await settle(300)
  assert.equal(remembered().length, 1)
  await type(first.shell, "")
  await settle(300)
  assert.equal(remembered().length, 0, "emptied")
  await type(first.shell, "abc")
  await settle(300)
  await send(first.shell)
  assert.deepEqual(sentTo(first.kernel), ["sess-asst-1"])
  assert.equal(remembered().length, 0, "sent")
})

test("3107: a Room's agent in focus keeps focus and unsent text across a reload", async t => {
  const storage = memoryStorage()
  const room = async () => {
    const shell = await mount(t, { storage })
    await act(async () => { shell.kernel.setStatus(connected) })
    await shell.openRoom()
    await settle(120)
    return shell
  }
  const first = await room()
  const focus = storage.read(focusKey("person-1"))
  assert.equal(focus?.kind, "room")
  await type(first, "for the room")
  await settle(300)
  assert.deepEqual(storage.read(focusKey("person-1")), focus, "typing leaves the focus as it was")
  await reload(first)

  const second = await room()
  assert.equal((await field(second)).value, "for the room")
  assert.deepEqual(storage.read(focusKey("person-1")), focus)
})
