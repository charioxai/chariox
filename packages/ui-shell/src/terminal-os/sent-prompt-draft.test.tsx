// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1900: a prompt that was sent is no unsent draft any more, also not in the drafts the kernel keeps for this machine.
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { LOCAL_UI_STATE_CONFLICT, type LocalUiStatePayload } from "@chariox/kernel-client/local-ui-state"
import { announceStoredDraftsAdded } from "./data/prompt-draft-events.js"
import { FakeKernel, id, mount } from "./shell-test-support.js"

async function until(what: string, holds: () => boolean) {
  for (let i = 0; i < 100; i += 1) {
    if (holds()) return
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })
  }
  assert.fail(`not reached: ${what}`)
}

/** The whole shell on the kernel's own page, whose kernel keeps drafts as the real one does. */
async function openPage(t: Parameters<typeof mount>[0]) {
  const stored: { revision: number; state: LocalUiStatePayload | null } = { revision: 0, state: null }
  let reads = 0
  const page = await mount(t, {
    localKernelId: id("k1"),
    beforeStart: ({ kernel }: { readonly kernel: FakeKernel }) => {
      const answer = kernel.send.bind(kernel)
      kernel.send = async <T,>(request: Parameters<typeof answer>[0]): Promise<T> => {
        if ("ReadLocalUiState" in request) { reads += 1; return { LocalUiStateSnapshot: structuredClone(stored) } as T }
        if ("SaveLocalUiState" in request) {
          const save = request.SaveLocalUiState as { expected_revision: number; state: LocalUiStatePayload }
          if (save.expected_revision !== stored.revision) throw Object.assign(new Error("conflict"), { code: LOCAL_UI_STATE_CONFLICT })
          stored.revision += 1
          stored.state = structuredClone(save.state)
          return { LocalUiStateSaved: { revision: stored.revision } } as T
        }
        return answer<T>(request)
      }
    },
  })
  await act(async () => { page.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await until("the page has read the drafts", () => reads > 0)
  await page.openRoom()
  await until("the Room's prompt bar shows", () => page.doc.querySelector("[data-prompt-input]") !== null)
  const input = () => page.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  return {
    ...page, input,
    texts: () => (stored.state?.drafts ?? []).map(draft => draft.text),
    type: async (text: string, kept = text) => {
      const view = page.doc.defaultView!
      await act(async () => {
        Object.getOwnPropertyDescriptor(view.HTMLTextAreaElement.prototype, "value")!.set!.call(input(), text)
        input().selectionStart = input().selectionEnd = text.length
        input().dispatchEvent(new view.Event("input", { bubbles: true }))
      })
      await until("the kernel keeps the draft", () => stored.state?.drafts.some(draft => draft.text === kept) ?? false)
    },
    /** The page saves at once, as it does when it closes. */
    leave: async () => {
      const view = page.doc.defaultView!
      await act(async () => { view.dispatchEvent(new view.Event("pagehide")); await new Promise(resolve => setTimeout(resolve, 50)) })
    },
    send: async () => { await page.press({ key: "Enter" }, "[data-prompt-input]") },
    /** As a join does, or another window of this machine. */
    gain: (text: string) => {
      const known = stored.state!
      stored.state = { ...known, drafts: [...known.drafts, { draft_id: JSON.stringify(["k1", "room-9", "agent-9"]), text, attachments: [] }] }
      stored.revision += 1
    },
    readAgain: async () => { const before = reads; announceStoredDraftsAdded(); await until("the page has read again", () => reads > before); await act(async () => { await new Promise(resolve => setTimeout(resolve, 50)) }) },
  }
}

const submitted = (kernel: FakeKernel) => kernel.requests.filter(request => "SubmitPrompt" in request).length

test("Row 1900: a sent prompt does not come back as a draft when the kernel's drafts are read again", async t => {
  const page = await openPage(t)
  page.kernel.startedPromptId = "prompt-sent"
  await page.type("sent once")
  await page.send()
  await until("the prompt is sent", () => submitted(page.kernel) === 1)
  await until("the kernel lets go of the draft", () => page.texts().length === 0)
  page.gain("typed with the earlier account")
  await page.readAgain()
  assert.equal(page.input().value, "", "nothing to send a second time")
  await page.type("typed afterwards")
  assert.deepEqual(page.texts().sort(), ["typed afterwards", "typed with the earlier account"])
  assert.equal(submitted(page.kernel), 1)
})

test("Row 1900: a sent prompt does not come back while it is still on its way", async t => {
  const page = await openPage(t)
  let admit!: () => void
  page.kernel.startedPromptId = "prompt-sent"
  page.kernel.submitGate = new Promise(resolve => { admit = resolve })
  await page.type("on its way")
  await page.send()
  await until("the prompt is on its way", () => page.input().value === "")
  assert.deepEqual(page.texts(), ["on its way"], "until the kernel has accepted it, a crash must not lose it")
  await page.readAgain()
  assert.equal(page.input().value, "")
  await act(async () => { admit() })
  await until("the kernel lets go of the draft", () => page.texts().length === 0)
  assert.equal(page.input().value, "")
})

test("Row 1786: whatever else is saved, the machine keeps the words of a send until it is accepted, and then only what was written since", async t => {
  const page = await openPage(t)
  let admit!: () => void
  page.kernel.startedPromptId = "prompt-sent"
  page.kernel.submitGate = new Promise(resolve => { admit = resolve })
  await page.type("on its way")
  await page.send()
  await until("the prompt is on its way", () => page.input().value === "")
  await page.leave()
  assert.deepEqual(page.texts(), ["on its way"])
  await page.type("written since", "on its way\n\nwritten since")
  await act(async () => { admit() })
  await until("the kernel keeps only the new words", () => page.texts().join() === "written since")
  assert.equal(page.input().value, "written since")
  assert.equal(submitted(page.kernel), 1)
})

test("Row 1900: a refused send is an unsent draft again, on the page and in the kernel", async t => {
  const page = await openPage(t)
  page.kernel.submitRefusal = "The Room is closed (code=session_closed retryable=false)"
  await page.type("refused")
  await page.send()
  await until("the text is back", () => page.input().value === "refused")
  await until("the kernel keeps it again", () => page.texts().includes("refused"))
})
