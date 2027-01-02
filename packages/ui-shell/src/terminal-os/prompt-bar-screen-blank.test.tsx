// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { holdUnsentPrompt } from "@chariox/terminal-domain"
import { setPageScreenBlanked } from "./page-screen-blank.js"
import { memoryStorage, mount } from "./shell-test-support.js"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

async function flushMicrotasks(): Promise<void> {
  for (let i = 0; i < 10; i++) await Promise.resolve()
}

test("row 2717: PromptBar pauses note-link preparation retries while phone screen is blanked and resumes on wake", async t => {
  const prevHidden = Object.getOwnPropertyDescriptor(document, "hidden")
  Object.defineProperty(document, "hidden", { value: false, configurable: true })
  setPageScreenBlanked(false)
  t.after(() => {
    t.mock.timers.reset()
    setPageScreenBlanked(false)
    if (prevHidden) Object.defineProperty(document, "hidden", prevHidden)
    else delete (document as { hidden?: boolean }).hidden
  })

  let prepareCalls = 0
  let shouldFail = true
  let rejectInitial: ((err: Error) => void) | null = null
  const shell = await mount(t, {
    promptNotes: {
      mount: () => () => {},
      edit: () => {},
    } as NonNullable<Parameters<typeof mount>[1]>["promptNotes"],
    navigatorReady: navigator => {
      navigator.prompts.prepare = async () => {
        prepareCalls += 1
        if (prepareCalls === 1) {
          return await new Promise<null>((_resolve, reject) => { rejectInitial = reject })
        }
        if (shouldFail) throw new Error("machine unreachable")
        return null
      }
    },
  })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 25)) })
  assert.equal(prepareCalls, 1, "initial visible note-link preparation should be in flight")
  assert.ok(rejectInitial !== null, "initial preparation deferred handle captured")

  // Enable mock timers before rejecting the initial read so retry scheduling uses mocked setTimeout.
  t.mock.timers.enable({ apis: ["setTimeout"] })
  await act(async () => {
    rejectInitial!(new Error("machine unreachable"))
    await flushMicrotasks()
  })

  // Blank the phone screen while document.hidden stays false: pending retry timer must cancel and fire zero retries.
  await act(async () => {
    setPageScreenBlanked(true)
    await flushMicrotasks()
  })
  const whileBlankedStart = prepareCalls
  await act(async () => {
    t.mock.timers.tick(35_000)
    await flushMicrotasks()
  })
  assert.equal(prepareCalls - whileBlankedStart, 0, "blanked screen must pause PromptBar note-link preparation retries")

  // Wake the screen: note-link preparation resumes immediately and stops once it succeeds.
  shouldFail = false
  await act(async () => {
    setPageScreenBlanked(false)
    await flushMicrotasks()
  })
  assert.ok(prepareCalls > whileBlankedStart, "unblanking must resume PromptBar note-link preparation")
  const afterSuccess = prepareCalls
  await act(async () => {
    t.mock.timers.tick(35_000)
    await flushMicrotasks()
  })
  assert.equal(prepareCalls - afterSuccess, 0, "successful preparation must stop retrying")
  assert.ok(shell.doc.querySelector("[data-prompt-bar]"))
})

test("row 2717: PromptBar pauses 500 ms unsent-draft recovery retries while phone screen is blanked and resumes on wake", async t => {
  const prevHidden = Object.getOwnPropertyDescriptor(document, "hidden")
  Object.defineProperty(document, "hidden", { value: false, configurable: true })
  setPageScreenBlanked(false)
  t.after(() => {
    t.mock.timers.reset()
    setPageScreenBlanked(false)
    if (prevHidden) Object.defineProperty(document, "hidden", prevHidden)
    else delete (document as { hidden?: boolean }).hidden
  })

  const base = memoryStorage()
  const principal = "person-row2717"
  assert.equal(
    holdUnsentPrompt(base, principal, {
      sendId: "send-blank-1",
      draftId: "other-draft-id",
      draft: { text: "unsent message", attachments: [] },
    }).saved,
    true,
  )

  let blockWrites = true
  let recoveryReads = 0
  const storage: ReturnType<typeof memoryStorage> = {
    ...base,
    read: key => {
      if (key.name.startsWith("chariox.os.v1.prompt")) recoveryReads += 1
      return base.read(key)
    },
    write: (key, value) => {
      if (blockWrites && key.name.startsWith("chariox.os.v1.prompt")) return { saved: false, reason: "quota" }
      return base.write(key, value)
    },
  }

  t.mock.timers.enable({ apis: ["setInterval"] })
  await mount(t, { storage, principal })

  // Blank the phone screen while document.hidden stays false: 500 ms recovery interval must pause.
  await act(async () => {
    setPageScreenBlanked(true)
    await flushMicrotasks()
  })
  const readsWhenBlanked = recoveryReads
  await act(async () => {
    t.mock.timers.tick(5_000)
    await flushMicrotasks()
  })
  assert.equal(recoveryReads - readsWhenBlanked, 0, "blanked screen must pause PromptBar 500 ms recovery retries")

  // Wake the screen: recovery runs immediately.
  blockWrites = false
  await act(async () => {
    setPageScreenBlanked(false)
    await flushMicrotasks()
  })
  assert.ok(recoveryReads > readsWhenBlanked, "unblanking must resume PromptBar unsent-draft recovery")
})

test("row 2717: PromptBar flushes debounced phone draft writes immediately when the phone screen blanks", async t => {
  const prevHidden = Object.getOwnPropertyDescriptor(document, "hidden")
  Object.defineProperty(document, "hidden", { value: false, configurable: true })
  setPageScreenBlanked(false)
  t.after(() => {
    t.mock.timers.reset()
    setPageScreenBlanked(false)
    if (prevHidden) Object.defineProperty(document, "hidden", prevHidden)
    else delete (document as { hidden?: boolean }).hidden
  })

  const base = memoryStorage()
  const persistedTexts: string[] = []
  const storage: ReturnType<typeof memoryStorage> = {
    ...base,
    write: (key, value) => {
      if (key.name.startsWith("chariox.os.v1.prompt:") && value && typeof value === "object" && "draft" in value) {
        const draft = (value as { draft?: { text?: string } }).draft
        if (typeof draft?.text === "string") persistedTexts.push(draft.text)
      }
      return base.write(key, value)
    },
  }

  const shell = await mount(t, { compact: true, storage })
  const textarea = shell.doc.querySelector("[data-prompt-bar] textarea") as HTMLTextAreaElement | null
  assert.ok(textarea, "compact prompt textarea should render")

  const setTextareaValue = (text: string) => {
    const setter = Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, "value")?.set
    setter?.call(textarea, text)
    textarea.selectionStart = text.length
    textarea.selectionEnd = text.length
    textarea.dispatchEvent(new shell.doc.defaultView!.Event("input", { bubbles: true }))
  }

  // First non-empty edit persists synchronously (prevEmpty -> !nextEmpty).
  await act(async () => {
    setTextareaValue("hello")
    await flushMicrotasks()
  })
  assert.ok(persistedTexts.includes("hello"), "initial non-empty draft should persist synchronously")

  // Enable mock timers before mid-word typing so the 180 ms debounced write stays pending.
  t.mock.timers.enable({ apis: ["setTimeout"] })
  await act(async () => {
    setTextareaValue("hello world")
    await flushMicrotasks()
  })
  assert.equal(persistedTexts.includes("hello world"), false, "mid-word phone edit should be debounced before blanking")

  // Blanking the phone screen must flush the pending debounced draft immediately (before the 180 ms timer elapses).
  await act(async () => {
    setPageScreenBlanked(true)
    await flushMicrotasks()
  })
  assert.equal(persistedTexts.includes("hello world"), true, "blanking the phone screen must flush debounced draft writes immediately")
})
