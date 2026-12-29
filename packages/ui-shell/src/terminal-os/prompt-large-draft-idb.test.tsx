// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 3024 (tracker#1970): large pasted/attached draft files (> 2 MB, e.g. 8 MB) survive page reload via IndexedDB and vanish after send or remove.
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { fakeIndexedDb } from "@chariox/ui-web-platform/fake-indexeddb.testing"
import type { LocalUiStatePayload } from "@chariox/kernel-client/local-ui-state"
import { FakeKernel, id, memoryStorage, mount } from "./shell-test-support.js"

const EIGHT_MB = 8 * 1024 * 1024
const ONE_AND_HALF_MB = 1_500_000
const REALISTIC_LOCAL_STORAGE_QUOTA = 5 * 1024 * 1024

function makePatternBytes(length: number, seed: number): Uint8Array<ArrayBuffer> {
  const bytes = new Uint8Array(new ArrayBuffer(length))
  // Deterministic non-trivial head, middle, and tail markers so truncation/corruption is caught.
  bytes.fill(seed & 0xff)
  for (let i = 0; i < Math.min(64, length); i += 1) bytes[i] = (seed + i * 17) & 0xff
  const mid = Math.floor(length / 2)
  for (let i = 0; i < Math.min(64, length - mid); i += 1) bytes[mid + i] = (seed + 99 + i * 31) & 0xff
  for (let i = Math.max(0, length - 64); i < length; i += 1) bytes[i] = (seed + 211 + i * 13) & 0xff
  return bytes
}

function quotaStorage(quotaBytes = REALISTIC_LOCAL_STORAGE_QUOTA) {
  const base = memoryStorage()
  return {
    ...base,
    write: ((key, value) => {
      const serialized = key.serialize(value)
      let total = serialized.length
      for (const [existingKey, existingValue] of base.values) {
        if (existingKey !== key.name) total += existingValue.length
      }
      if (total > quotaBytes) return { saved: false as const, reason: "QuotaExceededError" }
      return base.write(key, value)
    }) as typeof base.write,
  }
}

async function until(what: string, holds: () => boolean, attempts = 150) {
  for (let i = 0; i < attempts; i += 1) {
    if (holds()) return
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })
  }
  assert.fail(`not reached: ${what}`)
}

function patchFileReader() {
  class BufferFileReader {
    result: string | null = null
    onload: (() => void) | null = null
    onerror: (() => void) | null = null
    readAsDataURL(blob: Blob) {
      void blob.arrayBuffer().then(buf => {
        const mime = blob.type || "application/octet-stream"
        this.result = `data:${mime};base64,${Buffer.from(buf).toString("base64")}`
        this.onload?.()
      }, () => {
        this.onerror?.()
      })
    }
  }
  globalThis.FileReader = BufferFileReader as unknown as typeof FileReader
}

function installFakeIndexedDb(t: test.TestContext) {
  const idb = fakeIndexedDb()
  const hadOwn = Object.prototype.hasOwnProperty.call(globalThis, "indexedDB")
  const prev = globalThis.indexedDB
  Object.defineProperty(globalThis, "indexedDB", { value: idb.factory, configurable: true, writable: true })
  t.after(() => {
    if (hadOwn) Object.defineProperty(globalThis, "indexedDB", { value: prev, configurable: true, writable: true })
    else Reflect.deleteProperty(globalThis, "indexedDB")
  })
  return idb
}

async function pasteFile(doc: Document, file: File) {
  const field = doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  const event = new doc.defaultView!.Event("paste", { bubbles: true, cancelable: true })
  Object.defineProperty(event, "clipboardData", { value: { files: [file] } })
  await act(async () => { field.dispatchEvent(event) })
}

async function typeText(doc: Document, value: string) {
  const field = doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  const view = doc.defaultView!
  await act(async () => {
    Object.getOwnPropertyDescriptor(view.HTMLTextAreaElement.prototype, "value")!.set!.call(field, value)
    field.selectionStart = field.selectionEnd = value.length
    field.dispatchEvent(new view.Event("input", { bubbles: true }))
  })
}

async function openRoomPage(
  t: test.TestContext,
  storage: ReturnType<typeof quotaStorage>,
  options: {
    readonly principal?: string
    readonly localKernelId?: ReturnType<typeof id>
    readonly continuity?: { revision: number; state: LocalUiStatePayload | null }
    readonly submitRefusal?: string | null
  } = {},
) {
  const page = await mount(t, {
    storage,
    principal: options.principal ?? "person-1",
    ...(options.localKernelId ? { localKernelId: options.localKernelId } : {}),
    beforeStart: ({ kernel }: { readonly kernel: FakeKernel }) => {
      if (options.submitRefusal) kernel.submitRefusal = options.submitRefusal
      if (options.continuity) {
        const stored = options.continuity
        const answer = kernel.send.bind(kernel)
        kernel.send = async <T,>(request: Parameters<typeof answer>[0]): Promise<T> => {
          if ("ReadLocalUiState" in request) return { LocalUiStateSnapshot: structuredClone(stored) } as T
          if ("SaveLocalUiState" in request) {
            const save = request.SaveLocalUiState as { state: LocalUiStatePayload }
            stored.revision += 1
            stored.state = structuredClone(save.state)
            return { LocalUiStateSaved: { revision: stored.revision } } as T
          }
          return answer<T>(request)
        }
      }
    },
  })
  await act(async () => { page.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  patchFileReader()
  await page.openRoom()
  await until("room prompt input is mounted", () => page.doc.querySelector("[data-prompt-input]") !== null)
  return page
}

function submittedPrompts(kernel: FakeKernel) {
  return kernel.requests
    .filter((request): request is { SubmitPrompt: { prompt: string; attachments?: readonly { url: string; mime: string; filename?: string | null; contents_base64?: string | null }[] } } => "SubmitPrompt" in request)
    .map(request => request.SubmitPrompt)
}

test("Row 3024: an 8 MB pasted file survives page reload with exact bytes, sends cleanly, and vanishes after send", async t => {
  const idb = installFakeIndexedDb(t)
  const storage = quotaStorage()
  const payload = makePatternBytes(EIGHT_MB, 42)
  const expectedBase64 = Buffer.from(payload).toString("base64")
  const file = new File([payload], "report-8mb.bin", { type: "application/octet-stream" })

  // Page 1: paste 8 MB file and type accompanying text.
  const first = await openRoomPage(t, storage)
  await pasteFile(first.doc, file)
  await until("8 MB attachment tile renders on page 1", () => first.doc.querySelectorAll("[data-attachment-tile]").length === 1)
  await typeText(first.doc, "please inspect this 8 MB file")
  assert.equal(first.doc.querySelector("[data-prompt-unsaved-note]"), null, "no replacement notice when IndexedDB keeps the file")
  await until("IndexedDB stores the 8 MB draft attachment", () => idb.rows("attachments").size === 1)
  await first.dispose()

  // Page 2 (reload): both text and 8 MB attachment survive, and sending delivers the exact 8 MB bytes.
  const second = await openRoomPage(t, storage)
  second.kernel.startedPromptId = "prompt-8mb-1"
  await until("8 MB attachment tile restored after reload", () => second.doc.querySelectorAll("[data-attachment-tile]").length === 1)
  assert.equal(second.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!.value, "please inspect this 8 MB file")
  assert.match(second.doc.querySelector("[data-attachment-tile]")?.textContent ?? "", /report-8mb\.bin/)

  await second.press({ key: "Enter" }, "[data-prompt-input]")
  await until("SubmitPrompt receives the full 8 MB attachment", () => submittedPrompts(second.kernel).length === 1)
  const sent = submittedPrompts(second.kernel)[0]!
  assert.equal(sent.prompt, "please inspect this 8 MB file")
  assert.equal(sent.attachments?.length, 1)
  assert.equal(sent.attachments?.[0]?.filename, "report-8mb.bin")
  assert.equal(sent.attachments?.[0]?.contents_base64, expectedBase64)
  await until("IndexedDB removes the attachment once sent", () => idb.rows("attachments").size === 0)
  await second.dispose()

  // Page 3 (reload after send): prompt bar is empty and nothing returns.
  const third = await openRoomPage(t, storage)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
  assert.equal(third.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!.value, "")
  assert.equal(third.doc.querySelectorAll("[data-attachment-tile]").length, 0)
  assert.equal(idb.rows("attachments").size, 0)
})

test("Row 3024: removing an 8 MB attachment after reload deletes it from both UI and IndexedDB", async t => {
  const idb = installFakeIndexedDb(t)
  const storage = quotaStorage()
  const payload = makePatternBytes(EIGHT_MB, 7)
  const file = new File([payload], "remove-me-8mb.bin", { type: "application/octet-stream" })

  const first = await openRoomPage(t, storage)
  await pasteFile(first.doc, file)
  await until("8 MB attachment tile renders", () => first.doc.querySelectorAll("[data-attachment-tile]").length === 1)
  await until("IndexedDB holds the 8 MB blob", () => idb.rows("attachments").size === 1)
  await first.dispose()

  const second = await openRoomPage(t, storage)
  await until("8 MB attachment tile returns after reload", () => second.doc.querySelectorAll("[data-attachment-tile]").length === 1)
  await second.click("[data-action='remove-attachment']")
  assert.equal(second.doc.querySelectorAll("[data-attachment-tile]").length, 0)
  await until("IndexedDB deletes the removed attachment", () => idb.rows("attachments").size === 0)
  await second.dispose()

  const third = await openRoomPage(t, storage)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
  assert.equal(third.doc.querySelectorAll("[data-attachment-tile]").length, 0)
  assert.equal(idb.rows("attachments").size, 0)
})

test("Row 3024: a refused send with an 8 MB file still survives page reload with exact bytes", async t => {
  const idb = installFakeIndexedDb(t)
  const storage = quotaStorage()
  const payload = makePatternBytes(EIGHT_MB, 91)
  const expectedBase64 = Buffer.from(payload).toString("base64")
  const file = new File([payload], "refused-8mb.bin", { type: "application/octet-stream" })

  const first = await openRoomPage(t, storage, { submitRefusal: "The Room is closed (code=session_closed retryable=false)" })
  await pasteFile(first.doc, file)
  await until("8 MB attachment renders before refused send", () => first.doc.querySelectorAll("[data-attachment-tile]").length === 1)
  await typeText(first.doc, "retry after refusal")
  await first.press({ key: "Enter" }, "[data-prompt-input]")
  await until("refused send returns draft to composer", () =>
    first.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!.value === "retry after refusal"
    && first.doc.querySelectorAll("[data-attachment-tile]").length === 1,
  )
  await first.dispose()

  const second = await openRoomPage(t, storage)
  second.kernel.startedPromptId = "prompt-retry-ok"
  await until("refused 8 MB draft restored after reload", () => second.doc.querySelectorAll("[data-attachment-tile]").length === 1)
  assert.equal(second.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!.value, "retry after refusal")
  await second.press({ key: "Enter" }, "[data-prompt-input]")
  await until("retried SubmitPrompt delivers exact 8 MB bytes", () => submittedPrompts(second.kernel).length === 1)
  assert.equal(submittedPrompts(second.kernel)[0]?.attachments?.[0]?.contents_base64, expectedBase64)
  await until("IndexedDB clears after retry succeeds", () => idb.rows("attachments").size === 0)
})

test("Row 3024: multiple files exceeding 2 MB survive reload, isolate by principal, and never leak stubs to kernel continuity", async t => {
  const idb = installFakeIndexedDb(t)
  const storage = quotaStorage()
  const continuity: { revision: number; state: LocalUiStatePayload | null } = { revision: 0, state: null }
  const firstBytes = makePatternBytes(ONE_AND_HALF_MB, 11)
  const secondBytes = makePatternBytes(ONE_AND_HALF_MB, 23)

  const page1 = await openRoomPage(t, storage, { localKernelId: id("k1"), continuity })
  await pasteFile(page1.doc, new File([firstBytes], "part-1.bin", { type: "application/octet-stream" }))
  await until("first 1.5 MB tile appears", () => page1.doc.querySelectorAll("[data-attachment-tile]").length === 1)
  await pasteFile(page1.doc, new File([secondBytes], "part-2.bin", { type: "application/octet-stream" }))
  await until("second 1.5 MB tile appears", () => page1.doc.querySelectorAll("[data-attachment-tile]").length === 2)
  await typeText(page1.doc, "two parts over 2 MB")
  await until("kernel continuity saves text without unresolved local stubs", () =>
    continuity.state?.drafts.some(draft => draft.text === "two parts over 2 MB") ?? false,
  )
  const syncedDraft = continuity.state!.drafts.find(draft => draft.text === "two parts over 2 MB")!
  for (const attachment of syncedDraft.attachments) {
    assert.equal(typeof attachment.contents_base64, "string", "continuity payload must never carry a local stub without bytes")
  }
  await page1.dispose()

  // Another principal must not see person-1's draft or blobs.
  const otherPerson = await openRoomPage(t, storage, { principal: "person-2" })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
  assert.equal(otherPerson.doc.querySelectorAll("[data-attachment-tile]").length, 0)
  assert.equal(otherPerson.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!.value, "")
  await otherPerson.dispose()

  // Reloading as person-1 restores both files and lets the user edit text without losing either file.
  const page2 = await openRoomPage(t, storage, { principal: "person-1" })
  await until("both attachments restore after reload", () => page2.doc.querySelectorAll("[data-attachment-tile]").length === 2)
  await typeText(page2.doc, "two parts over 2 MB + edited")
  await page2.dispose()

  const page3 = await openRoomPage(t, storage, { principal: "person-1" })
  page3.kernel.startedPromptId = "prompt-two-parts"
  await until("both attachments survive a second reload after text edit", () => page3.doc.querySelectorAll("[data-attachment-tile]").length === 2)
  assert.equal(page3.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!.value, "two parts over 2 MB + edited")
  await page3.press({ key: "Enter" }, "[data-prompt-input]")
  await until("SubmitPrompt receives both files intact", () => submittedPrompts(page3.kernel).length === 1)
  const attachments = submittedPrompts(page3.kernel)[0]!.attachments ?? []
  assert.deepEqual(attachments.map(a => a.filename), ["part-1.bin", "part-2.bin"])
  assert.equal(attachments[0]?.contents_base64, Buffer.from(firstBytes).toString("base64"))
  assert.equal(attachments[1]?.contents_base64, Buffer.from(secondBytes).toString("base64"))
  await until("IndexedDB cleans up all offloaded blobs", () => idb.rows("attachments").size === 0)
})

test("Row 3024: double-Send and typing during delayed IndexedDB hydration never duplicate sends or wipe new typing", async t => {
  const idb = installFakeIndexedDb(t)
  const storage = quotaStorage()
  const payload = makePatternBytes(EIGHT_MB, 55)
  const expectedBase64 = Buffer.from(payload).toString("base64")

  // Seed page 1 with an 8 MB draft and dispose (simulating reload).
  const first = await openRoomPage(t, storage)
  await pasteFile(first.doc, new File([payload], "slow-idb-8mb.bin", { type: "application/octet-stream" }))
  await until("8 MB tile renders on page 1", () => first.doc.querySelectorAll("[data-attachment-tile]").length === 1)
  await typeText(first.doc, "send once")
  await until("IndexedDB stores slow-idb-8mb.bin", () => idb.rows("attachments").size === 1)
  await first.dispose()

  // Wrap globalThis.indexedDB so open() pauses until explicitly released, simulating slow hydration on reload.
  const underlyingFactory = globalThis.indexedDB
  let releaseOpen: (() => void) | null = null
  const openPaused = new Promise<void>(resolve => { releaseOpen = resolve })
  const gatedFactory = {
    open(name: string, version?: number) {
      const proxy: { result?: IDBDatabase; error?: unknown; onupgradeneeded?: () => void; onsuccess?: () => void; onerror?: () => void; onblocked?: () => void } = {}
      void openPaused.then(() => {
        const real = underlyingFactory.open(name, version)
        real.onupgradeneeded = () => { proxy.result = real.result; proxy.onupgradeneeded?.() }
        real.onsuccess = () => { proxy.result = real.result; proxy.onsuccess?.() }
        real.onerror = () => { proxy.error = real.error; proxy.onerror?.() }
        real.onblocked = () => { proxy.onblocked?.() }
      })
      return proxy as unknown as IDBOpenDBRequest
    },
  } as unknown as IDBFactory
  Object.defineProperty(globalThis, "indexedDB", { value: gatedFactory, configurable: true, writable: true })

  // Page 2 (reload): hydration is paused; press Enter twice AND start typing new text while paused.
  const second = await openRoomPage(t, storage)
  second.kernel.startedPromptId = "prompt-slow-idb"
  await until("8 MB stub tile shows immediately before hydration completes", () => second.doc.querySelectorAll("[data-attachment-tile]").length === 1)
  await second.press({ key: "Enter" }, "[data-prompt-input]")
  await second.press({ key: "Enter" }, "[data-prompt-input]")
  await typeText(second.doc, "typed during hydration")

  // Release IndexedDB open: exactly ONE SubmitPrompt leaves, and the newly typed text is preserved!
  releaseOpen!()
  await until("exactly one SubmitPrompt arrives after hydration finishes", () => submittedPrompts(second.kernel).length === 1)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
  assert.equal(submittedPrompts(second.kernel).length, 1, "double-Enter while hydrating must never send twice")
  assert.equal(submittedPrompts(second.kernel)[0]?.prompt, "send once")
  assert.equal(submittedPrompts(second.kernel)[0]?.attachments?.[0]?.contents_base64, expectedBase64)
  assert.equal(
    second.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!.value,
    "typed during hydration",
    "typing during hydration must not be wiped when the pending send clears",
  )

  // Reload after the successful send: edits typed while hydration was in flight must still be persisted,
  // while the already-sent 8 MB attachment is gone from both the composer and IndexedDB.
  await until("IndexedDB cleans up the sent 8 MB blob after send", () => idb.rows("attachments").size === 0)
  await second.dispose()
  const third = await openRoomPage(t, storage)
  assert.equal(
    third.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!.value,
    "typed during hydration",
    "edits typed during delayed attachment hydration must survive a reload after send succeeds",
  )
  assert.equal(third.doc.querySelectorAll("[data-attachment-tile]").length, 0)
})

