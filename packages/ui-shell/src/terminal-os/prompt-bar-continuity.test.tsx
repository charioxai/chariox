// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { codexConfigured, id, mount } from "./shell-test-support.js"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

type StoredDraft = { readonly draft_id: string; readonly text: string }
type LocalUiStore = { revision: number; state: Record<string, unknown> | null; saves: Record<string, unknown>[] }

function draftsOf(store: LocalUiStore): readonly StoredDraft[] {
  const drafts = store.state?.drafts
  return Array.isArray(drafts) ? (drafts as StoredDraft[]) : []
}

async function waitMs(ms: number): Promise<void> {
  await act(async () => { await new Promise(resolve => setTimeout(resolve, ms)) })
}

async function mountWithContinuity(t: test.TestContext, store: LocalUiStore) {
  const shell = await mount(t, {
    compact: true,
    url: "https://app.test/terminal?kiosk=1&top_inset=32&machine=k1",
    entries: [{ kernelId: id("k1"), machineId: "machine-1", displayName: "Machine", issuer: "cloud", presence: "online" } as const],
    beforeStart: shell => {
      codexConfigured(shell)
      shell.kernel.localUiState = store
    },
  })
  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1042 }))
  await shell.openRoom()
  // Allow lazy LocalUiContinuity chunk to mount and finish initial ReadLocalUiState hydration.
  await waitMs(80)
  return shell
}

async function typeIntoPrompt(doc: Document, value: string): Promise<HTMLTextAreaElement> {
  const field = doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  await act(async () => {
    field.focus()
    field.value = value
    field.setSelectionRange(value.length, value.length)
    field.dispatchEvent(new doc.defaultView!.Event("input", { bubbles: true }))
  })
  return field
}

async function pressSend(doc: Document, field: HTMLTextAreaElement): Promise<void> {
  await act(async () => {
    field.dispatchEvent(new doc.defaultView!.KeyboardEvent("keydown", { key: "Enter", ctrlKey: true, bubbles: true, cancelable: true }))
  })
}

test("Row 1786 (a): accepted queued message clears machine-local draft immediately so fresh and open browsers stay empty after restart", async t => {
  const store: LocalUiStore = { revision: 0, state: null, saves: [] }
  const first = await mountWithContinuity(t, store)
  first.kernel.queuedPromptId = "queued-turn-2"

  const field = await typeIntoPrompt(first.doc, "second message while working")
  // Wait past LocalUiContinuity's 200 ms debounce so the unsent draft is persisted on the machine.
  await waitMs(280)
  assert.equal(draftsOf(store).some(d => d.text === "second message while working"), true, "draft must be saved on machine before Enter")

  await pressSend(first.doc, field)
  // Immediate flush after acceptance: well before 100 ms (0.1 s hard restart window).
  await waitMs(40)
  assert.equal(field.value, "")
  assert.deepEqual(draftsOf(store), [], "accepted send must clear the machine-local draft immediately")

  // Still-open browser survives a reconnect without putting the sent text back.
  await act(async () => first.kernel.setStatus({ state: "connecting" }))
  await waitMs(20)
  await act(async () => first.kernel.setStatus({ state: "ready", protocol: 1042 }))
  await waitMs(60)
  assert.equal(first.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!.value, "")

  // Fresh browser (empty localStorage) opening after restart sees an empty Prompt bar.
  const fresh = await mountWithContinuity(t, store)
  assert.equal(fresh.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!.value, "")
})

test("Row 1786 (b): outage between Enter and acceptance keeps the draft on the machine and restores it exactly once; unsent drafts still survive", async t => {
  const store: LocalUiStore = { revision: 0, state: null, saves: [] }
  const first = await mountWithContinuity(t, store)

  // First verify an unsent draft (no Enter) comes back in a fresh browser.
  const unsentField = await typeIntoPrompt(first.doc, "draft never sent")
  await waitMs(280)
  assert.equal(draftsOf(store).some(d => d.text === "draft never sent"), true)
  const freshUnsent = await mountWithContinuity(t, store)
  assert.equal(freshUnsent.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!.value, "draft never sent")

  // Now type a message to send, hold SubmitPrompt before acceptance, and press Enter.
  // Replacing non-empty phone draft waits 180 ms phone typing debounce + 200 ms continuity debounce.
  await typeIntoPrompt(first.doc, "needs acceptance first")
  await waitMs(480)
  assert.equal(draftsOf(store).some(d => d.text === "needs acceptance first"), true)

  let releaseSubmit!: () => void
  first.kernel.submitGate = new Promise<void>(resolve => { releaseSubmit = resolve })
  first.kernel.submitRefusal = "websocket closed before acceptance"

  await pressSend(first.doc, unsentField)
  await waitMs(40)
  assert.equal(unsentField.value, "", "Prompt bar clears visually on Enter")
  // Machine has NOT accepted yet: machine-local draft must still hold the text so a crash cannot lose it.
  assert.deepEqual(
    draftsOf(store).map(d => d.text),
    ["needs acceptance first"],
    "machine-local draft must remain until the machine accepts the send",
  )

  // Fresh browser after crash before acceptance gets the text back exactly once.
  const freshAfterCrash = await mountWithContinuity(t, store)
  assert.equal(freshAfterCrash.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!.value, "needs acceptance first")

  // Still-open browser receives the send failure and restores the text exactly once (no duplication on reconnect).
  releaseSubmit()
  await waitMs(60)
  assert.equal(first.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!.value, "needs acceptance first")
  await act(async () => first.kernel.setStatus({ state: "connecting" }))
  await waitMs(20)
  await act(async () => first.kernel.setStatus({ state: "ready", protocol: 1042 }))
  await waitMs(60)
  assert.equal(first.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!.value, "needs acceptance first")
})

test("Row 1786 (c): text typed after Enter survives a fast restart and the accepted old message does not return", async t => {
  const store: LocalUiStore = { revision: 0, state: null, saves: [] }
  const first = await mountWithContinuity(t, store)
  first.kernel.queuedPromptId = "queued-turn-3"

  const field = await typeIntoPrompt(first.doc, "old queued message")
  await waitMs(280)
  assert.deepEqual(draftsOf(store).map(d => d.text), ["old queued message"])

  // Hold acceptance briefly while the person starts typing a new draft right after Enter.
  let releaseSubmit!: () => void
  first.kernel.submitGate = new Promise<void>(resolve => { releaseSubmit = resolve })
  await pressSend(first.doc, field)
  await waitMs(10)
  await typeIntoPrompt(first.doc, "fresh follow-up")

  // Machine accepts the old message: continuity must immediately replace it with "fresh follow-up" (<100 ms, before 200 ms debounce).
  releaseSubmit()
  await waitMs(40)
  assert.equal(field.value, "fresh follow-up")
  assert.deepEqual(
    draftsOf(store).map(d => d.text),
    ["fresh follow-up"],
    "new text typed after Enter must overwrite the accepted draft on the machine immediately",
  )

  // Fresh browser after a fast restart sees only "fresh follow-up" and never "old queued message".
  const fresh = await mountWithContinuity(t, store)
  assert.equal(fresh.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!.value, "fresh follow-up")
})
