// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { holdUnsentPrompt, readPromptDraft, readUnacceptedPrompt, recoverUnsentPrompts, releaseUnsentPrompt, savePromptDraft } from "@chariox/terminal-domain"
import { emitHydratedPromptDrafts } from "./data/prompt-draft-events.js"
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

const target = JSON.stringify(["k1", "room-1", "agent", "agent-1"])
const person = "person-1"
const draft = { text: "ready to send", attachments: [] }
async function openDraft(t: test.TestContext, compact = false) {
  const storage = memoryStorage()
  assert.ok(savePromptDraft(storage, person, target, draft).saved)
  const shell = await mount(t, { storage, compact })
  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: null }))
  await shell.openRoom()
  const field = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  assert.equal(field.value, draft.text)
  const view = shell.doc.defaultView!
  const key = [...storage.values.keys()].find(name => name.startsWith("chariox.os.v1.prompt:"))!
  const changed = async () => {
    await act(async () => { view.dispatchEvent(new view.StorageEvent("storage", { key, newValue: storage.values.get(key) })) })
  }
  return { shell, storage, field, view, changed }
}

test("row 2991: page B sends, untouched page A closes and nothing comes back", async t => {
  const { storage, field, view, changed } = await openDraft(t)
  const entry = { sendId: "outgoing", draftId: target, draft }
  assert.ok(holdUnsentPrompt(storage, person, entry).saved)
  await changed()
  assert.ok(releaseUnsentPrompt(storage, person, entry.sendId).saved)
  await changed()
  assert.equal(field.value, "")
  await act(async () => { view.dispatchEvent(new view.Event("pagehide")) })
  assert.equal(readUnacceptedPrompt(storage, person, target).text, "")
})

test("row 2991: a phone closes after the other page cleared the draft, without saving it again", async t => {
  const { storage, field, view, changed } = await openDraft(t, true)
  await act(async () => {
    field.focus()
    field.value = "still editing"
    field.dispatchEvent(new view.Event("input", { bubbles: true }))
  })
  assert.ok(savePromptDraft(storage, person, target, { text: "", attachments: [] }).saved)
  await changed()
  assert.equal(field.value, "still editing")
  await act(async () => { view.dispatchEvent(new view.Event("pagehide")) })
  assert.equal(readUnacceptedPrompt(storage, person, target).text, "")
})

test("row 2991: a second Send cannot race the storage event from a popup", async t => {
  const { shell, storage, field, view } = await openDraft(t)
  await act(async () => field.focus())
  const entry = { sendId: "popup", draftId: target, draft }
  assert.ok(holdUnsentPrompt(storage, person, entry).saved)
  assert.ok(releaseUnsentPrompt(storage, person, entry.sendId).saved)
  await act(async () => {
    field.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Enter", ctrlKey: true, bubbles: true, cancelable: true }))
  })
  assert.equal(shell.kernel.requests.some(request => "SubmitPrompt" in request), false)
  assert.equal(field.value, "")
})

test("row 2991: pagehide before the storage event cannot reinstate the phone's earlier edit", async t => {
  const { storage, field, view } = await openDraft(t, true)
  await act(async () => {
    field.focus()
    field.value = "phone edit"
    field.dispatchEvent(new view.Event("input", { bubbles: true }))
    assert.ok(savePromptDraft(storage, person, target, { text: "", attachments: [] }).saved)
    view.dispatchEvent(new view.Event("pagehide"))
  })
  assert.equal(readUnacceptedPrompt(storage, person, target).text, "")
})

test("row 2991: sending in a window opened from the Room leaves the parent's own words on screen only", async t => {
  const storage = memoryStorage()
  const shell = await mount(t, { storage, beforeStart: ({ doc }) => Object.assign(doc.defaultView!, { BroadcastChannel: globalThis.BroadcastChannel }) })
  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: null }))
  await shell.openRoom()
  const view = shell.doc.defaultView!
  const field = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  await act(async () => {
    field.focus()
    field.value = draft.text
    field.dispatchEvent(new view.Event("input", { bubbles: true }))
    field.blur()
  })
  let url = ""
  view.open = target => { url = String(target); return { closed: false, focus() {}, close() {} } as unknown as Window }
  await shell.click('[data-window-id] [aria-label="Open window in another browser tab"]')
  assert.ok(new URL(url).searchParams.has("popout"))
  const child = readPromptDraft(storage, person, target)
  assert.equal(child.text, draft.text)
  assert.ok(holdUnsentPrompt(storage, person, { sendId: "child", draftId: target, draft: child }).saved)
  assert.ok(releaseUnsentPrompt(storage, person, "child").saved)
  await act(async () => shell.kernel.emit({ event: "room_list_rows_changed" }))
  assert.equal(field.value, draft.text)
  await act(async () => { view.dispatchEvent(new view.Event("pagehide")) })
  assert.equal(readUnacceptedPrompt(storage, person, target).text, "")
})

test("row 2991: a second page editing during Send recovers only the later edit", () => {
  const storage = memoryStorage()
  assert.ok(holdUnsentPrompt(storage, person, { sendId: "pending", draftId: target, draft }).saved)
  assert.equal(readPromptDraft(storage, person, target).text, "")
  assert.ok(savePromptDraft(storage, person, target, { text: "later edit", attachments: [] }).saved)
  assert.ok(releaseUnsentPrompt(storage, person, "pending").saved)
  assert.deepEqual(recoverUnsentPrompts(storage, person), [])
  assert.equal(readUnacceptedPrompt(storage, person, target).text, "later edit")
})

test("row 2991: the phone's next keystroke after a clear is the latest edit", async t => {
  const { storage, field, view, changed } = await openDraft(t, true)
  const type = (text: string) => {
    field.value = text
    field.dispatchEvent(new view.Event("input", { bubbles: true }))
  }
  await act(async () => { field.focus(); type("still editing") })
  assert.ok(savePromptDraft(storage, person, target, { text: "", attachments: [] }).saved)
  await changed()
  await act(async () => { type("still editing!"); field.blur() })
  assert.equal(readPromptDraft(storage, person, target).text, "still editing!")
})

test("row 2991: clicking Send on an untouched draft cannot race a clear from another page", async t => {
  const { shell, storage } = await openDraft(t)
  assert.ok(savePromptDraft(storage, person, target, { text: "", attachments: [] }).saved)
  await shell.click('[data-action="send-prompt"]')
  assert.equal(shell.kernel.requests.some(request => "SubmitPrompt" in request), false)
})

test("row 2991: hydrated unsent draft is not shadowed by an empty focused or cleared local cache entry", async t => {
  const storage = memoryStorage()
  const shell = await mount(t, { storage })
  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: null }))
  await shell.openRoom()
  const view = shell.doc.defaultView!
  const field = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!

  // Case 1: composer focused while still empty before continuity hydration writes storage.
  await act(async () => field.focus())
  assert.equal(field.value, "")
  assert.ok(savePromptDraft(storage, person, target, { text: "hydrated while focused", attachments: [] }).saved)
  await act(async () => { emitHydratedPromptDrafts(person, [target]) })
  assert.equal(field.value, "hydrated while focused", "empty held focus draft must not hide a hydrated unsent draft")

  // Case 2: after typing and clearing locally (leaving an empty entry in drafts.current), a later hydrated draft must appear.
  await act(async () => {
    field.value = "a"
    field.dispatchEvent(new view.Event("input", { bubbles: true }))
    field.value = ""
    field.dispatchEvent(new view.Event("input", { bubbles: true }))
    field.blur()
  })
  assert.equal(field.value, "")
  assert.ok(savePromptDraft(storage, person, target, { text: "hydrated after clear", attachments: [] }).saved)
  await act(async () => { emitHydratedPromptDrafts(person, [target]) })
  assert.equal(field.value, "hydrated after clear", "empty cached draft entry must not shadow a hydrated unsent draft")
})

test("row 2991: phone debounced local edit is still saved when another window writes a different non-empty draft", async t => {
  const { storage, field, view, changed } = await openDraft(t, true)
  await act(async () => {
    field.focus()
    field.value = "phone latest edit"
    field.dispatchEvent(new view.Event("input", { bubbles: true }))
  })
  // Another window saves a different non-empty draft (not a send/clear) before the 180 ms phone persist fires.
  assert.ok(savePromptDraft(storage, person, target, { text: "other window edit", attachments: [] }).saved)
  await changed()
  await act(async () => { view.dispatchEvent(new view.Event("pagehide")) })
  assert.equal(readPromptDraft(storage, person, target).text, "phone latest edit", "phone unsent edit must not be discarded by another window's non-empty save")
})
