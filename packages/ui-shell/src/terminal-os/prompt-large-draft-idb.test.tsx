// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 3024 (tracker#1970) + Row 3036: large pasted/attached draft files (> 2 MB inline or > 4 MB upload handles)
// survive page reload via IndexedDB, send cleanly (inline <= 4 MB, chunked WriteKernelFile > 4 MB),
// preserve concurrent typing and deduplicate double-Enter during delayed hydration, and clean up after send or remove.
import "./test-dom.js"
import assert from "node:assert/strict"
import { createHash } from "node:crypto"
import test from "node:test"
import { act } from "react"
import { fakeIndexedDb } from "@chariox/ui-web-platform/fake-indexeddb.testing"
import type { LocalUiStatePayload } from "@chariox/kernel-client/local-ui-state"
import type { KernelRequest } from "@chariox/terminal-domain"
import { FakeKernel as FakeFilesKernel } from "@chariox/terminal-domain/dist/files/fake-kernel.testing.js"
import { persistDraftWithBlobs, pruneDraftAttachmentBlobs, putDraftAttachmentBlobs, readDraftAttachmentBlobs } from "./prompt-draft-blobs.js"
import { FakeKernel, id, memoryStorage, mount } from "./shell-test-support.js"

const EIGHT_MB = 8 * 1024 * 1024
const ONE_AND_HALF_MB = 1_500_000
const REALISTIC_LOCAL_STORAGE_QUOTA = 5 * 1024 * 1024

function makePatternBytes(length: number, seed: number): Uint8Array<ArrayBuffer> {
  const bytes = new Uint8Array(new ArrayBuffer(length))
  bytes.fill(seed & 0xff)
  for (let i = 0; i < Math.min(64, length); i += 1) bytes[i] = (seed + i * 17) & 0xff
  const mid = Math.floor(length / 2)
  for (let i = 0; i < Math.min(64, length - mid); i += 1) bytes[mid + i] = (seed + 99 + i * 31) & 0xff
  for (let i = Math.max(0, length - 64); i < length; i += 1) bytes[i] = (seed + 211 + i * 13) & 0xff
  return bytes
}

function sha256Hex(bytes: Uint8Array): string {
  return createHash("sha256").update(bytes).digest("hex")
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

async function until(what: string, holds: () => boolean, attempts = 200) {
  for (let i = 0; i < attempts; i += 1) {
    if (holds()) return
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })
  }
  assert.fail(`not reached: ${what}`)
}

function patchFileReader(onRead?: () => void) {
  class BufferFileReader {
    result: string | null = null
    onload: (() => void) | null = null
    onerror: (() => void) | null = null
    readAsDataURL(blob: Blob) {
      onRead?.()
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
    readonly onFileReader?: () => void
  } = {},
) {
  const filesKernel = new FakeFilesKernel()
  const writes: { readonly path: string; readonly offset: number; readonly total_size: number; readonly bytes: number }[] = []
  const page = await mount(t, {
    storage,
    principal: options.principal ?? "person-1",
    ...(options.localKernelId ? { localKernelId: options.localKernelId } : {}),
    beforeStart: ({ kernel }: { readonly kernel: FakeKernel }) => {
      if (options.submitRefusal) kernel.submitRefusal = options.submitRefusal
      const answer = kernel.send.bind(kernel)
      kernel.send = async <T,>(request: KernelRequest): Promise<T> => {
        if ("StatKernelFile" in request || "ListKernelDirectory" in request || "ReadKernelFile" in request || "WriteKernelFile" in request) {
          kernel.requests.push(request)
          if ("WriteKernelFile" in request) {
            const params = request.WriteKernelFile as { path: string; offset: number; total_size: number; data_base64: string }
            const bytes = Buffer.from(params.data_base64, "base64").length
            assert.ok(bytes <= 64 * 1024, `WriteKernelFile chunk must be <= 64 KiB (got ${bytes})`)
            writes.push({ path: params.path, offset: params.offset, total_size: params.total_size, bytes })
          }
          return await filesKernel.send(request) as T
        }
        if (options.continuity) {
          const stored = options.continuity
          if ("ReadLocalUiState" in request) return { LocalUiStateSnapshot: structuredClone(stored) } as T
          if ("SaveLocalUiState" in request) {
            const save = request.SaveLocalUiState as { state: LocalUiStatePayload }
            stored.revision += 1
            stored.state = structuredClone(save.state)
            return { LocalUiStateSaved: { revision: stored.revision } } as T
          }
        }
        return answer<T>(request)
      }
    },
  })
  await act(async () => { page.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  patchFileReader(options.onFileReader)
  await page.openRoom()
  await until("room prompt input is mounted", () => page.doc.querySelector("[data-prompt-input]") !== null)
  return Object.assign(page, { filesKernel, writes })
}

function submittedPrompts(kernel: FakeKernel) {
  return kernel.requests
    .filter((request): request is { SubmitPrompt: { prompt: string; attachments?: readonly { url: string; mime: string; filename?: string | null; contents_base64?: string | null }[] } } => "SubmitPrompt" in request)
    .map(request => request.SubmitPrompt)
}

test("Row 3024 + Row 3036: reload, then send in pieces (8 MB pasted file survives reload without base64, uploads via <= 64 KiB WriteKernelFile chunks with exact checksum, and vanishes after send)", async t => {
  const idb = installFakeIndexedDb(t)
  const storage = quotaStorage()
  const payload = makePatternBytes(EIGHT_MB, 42)
  const expectedSha = sha256Hex(payload)
  const file = new File([payload], "report-8mb.bin", { type: "application/octet-stream" })
  let fileReaderCalls = 0

  // Page 1: paste 8 MB file and type accompanying text (zero FileReader/base64).
  const first = await openRoomPage(t, storage, { onFileReader: () => { fileReaderCalls += 1 } })
  await pasteFile(first.doc, file)
  await until("8 MB attachment tile renders on page 1", () => first.doc.querySelectorAll("[data-attachment-tile]").length === 1)
  await typeText(first.doc, "please inspect this 8 MB file")
  assert.equal(fileReaderCalls, 0, "8 MB file must stay off FileReader")
  assert.equal(first.doc.querySelector("[data-prompt-unsaved-note]"), null, "no replacement notice when IndexedDB keeps the file")
  await until("IndexedDB stores the 8 MB draft attachment", () => idb.rows("attachments").size === 1)
  await first.dispose()

  // Page 2 (reload): both text and 8 MB attachment survive, and Enter sends the file in <= 64 KiB pieces.
  const second = await openRoomPage(t, storage, { onFileReader: () => { fileReaderCalls += 1 } })
  second.kernel.startedPromptId = "prompt-8mb-1"
  await until("8 MB attachment tile restored after reload", () => second.doc.querySelectorAll("[data-attachment-tile]").length === 1)
  assert.equal(second.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!.value, "please inspect this 8 MB file")
  assert.match(second.doc.querySelector("[data-attachment-tile]")?.textContent ?? "", /report-8mb\.bin/)

  await second.press({ key: "Enter" }, "[data-prompt-input]")
  await until("SubmitPrompt completes after chunked file upload", () => submittedPrompts(second.kernel).length === 1)
  assert.equal(fileReaderCalls, 0, "hydrating and uploading an 8 MB file after reload must not invoke FileReader")
  const sent = submittedPrompts(second.kernel)[0]!
  assert.equal(sent.prompt, "please inspect this 8 MB file")
  assert.equal(sent.attachments?.length, 1)
  const attachment = sent.attachments![0]!
  assert.equal(attachment.filename, "report-8mb.bin")
  assert.equal(attachment.contents_base64, undefined, "large attachment must be sent via file:// reference, not inline base64")
  assert.match(attachment.url, /^file:\/\/\/home\/me\/\.cache\/chariox-prompt-attachments\//)
  assert.ok(second.writes.length >= 128, `expected 8 MB file to upload in <= 64 KiB pieces (got ${second.writes.length} writes)`)
  const uploadedBytes = second.filesKernel.bytes(decodeURIComponent(attachment.url.slice("file://".length)))
  assert.ok(uploadedBytes, "uploaded file exists on kernel")
  assert.equal(uploadedBytes.length, payload.length, "uploaded file length matches 8 MB exactly")
  assert.equal(sha256Hex(uploadedBytes), expectedSha, "uploaded file sha256 matches original 8 MB bytes exactly")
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

test("Row 3024 + Row 3036: double-Send and typing during delayed IndexedDB hydration never duplicate sends or wipe new typing, and still send in pieces", async t => {
  const idb = installFakeIndexedDb(t)
  const storage = quotaStorage()
  const payload = makePatternBytes(EIGHT_MB, 55)
  const expectedSha = sha256Hex(payload)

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

  // Release IndexedDB open: exactly ONE SubmitPrompt leaves (uploaded in pieces), and the newly typed text is preserved!
  releaseOpen!()
  await until("exactly one SubmitPrompt arrives after hydration and chunked upload finish", () => submittedPrompts(second.kernel).length === 1)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
  assert.equal(submittedPrompts(second.kernel).length, 1, "double-Enter while hydrating must never send twice")
  assert.equal(submittedPrompts(second.kernel)[0]?.prompt, "send once")
  const attachment = submittedPrompts(second.kernel)[0]!.attachments![0]!
  assert.match(attachment.url, /^file:\/\/\/home\/me\/\.cache\/chariox-prompt-attachments\//)
  const uploadedBytes = second.filesKernel.bytes(decodeURIComponent(attachment.url.slice("file://".length)))
  assert.ok(uploadedBytes, "uploaded file exists on kernel after delayed hydration")
  assert.equal(sha256Hex(uploadedBytes), expectedSha, "uploaded file sha256 matches exact 8 MB bytes")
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

test("Row 3024 P1: typing immediately after reload on an unhydrated 8 MB prompt-upload stub persists text without looping", async t => {
  const idb = installFakeIndexedDb(t)
  const storage = quotaStorage()
  const payload = makePatternBytes(EIGHT_MB, 71)
  const expectedSha = sha256Hex(payload)

  const first = await openRoomPage(t, storage)
  await pasteFile(first.doc, new File([payload], "unhydrated-8mb.bin", { type: "application/octet-stream" }))
  await until("8 MB tile renders on page 1", () => first.doc.querySelectorAll("[data-attachment-tile]").length === 1)
  await typeText(first.doc, "initial")
  await until("IndexedDB stores unhydrated-8mb.bin", () => idb.rows("attachments").size === 1)
  await first.dispose()

  const underlyingFactory = globalThis.indexedDB
  let releaseOpen: (() => void) | null = null
  const openPaused = new Promise<void>(resolve => { releaseOpen = resolve })
  Object.defineProperty(globalThis, "indexedDB", {
    value: {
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
    } as unknown as IDBFactory,
    configurable: true,
    writable: true,
  })

  // Directly verify fresh-owner persistDraftWithBlobs on an unhydrated prompt-upload stub saves immediately with zero recursion.
  const stubDraft = { text: "edited before hydrate", attachments: [{ url: "chariox-terminal://prompt-upload/unhydrated-1", filename: "big.bin", mime: "application/octet-stream" }] }
  const freshStorage = quotaStorage()
  const persisted = persistDraftWithBlobs({
    owner: {},
    storage: freshStorage,
    principal: "person-1",
    key: "draft-unhydrated",
    activeDraftId: "draft-unhydrated",
    drafts: new Map([["draft-unhydrated", stubDraft]]),
    uploadFiles: new Map(),
    restored: new Map(),
    redraw: () => {},
    put: () => {},
    notify: () => {},
  }, stubDraft)
  assert.equal(persisted, true)
  assert.ok([...freshStorage.values.values()].some(value => value.includes("edited before hydrate")), "unhydrated prompt-upload stub saves synchronously without looping")

  // Page 2: stub tile reserves its place immediately on reload before IDB opens; user edits text immediately.
  const second = await openRoomPage(t, storage)
  await until("8 MB stub tile reserves space immediately before IDB resolves", () => second.doc.querySelectorAll("[data-attachment-tile]").length === 1)
  await typeText(second.doc, "initial + edited before hydration")
  await until("edited text persists to localStorage while IDB is still paused", () =>
    [...storage.values.values()].some(value => value.includes("initial + edited before hydration")),
  )
  await second.dispose()

  // Page 3: release IDB and verify both edited text and 8 MB file survive and send cleanly.
  releaseOpen!()
  const third = await openRoomPage(t, storage)
  third.kernel.startedPromptId = "prompt-p1-unhydrated"
  await until("8 MB tile restored on page 3", () => third.doc.querySelectorAll("[data-attachment-tile]").length === 1)
  assert.equal(third.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!.value, "initial + edited before hydration")
  await third.press({ key: "Enter" }, "[data-prompt-input]")
  await until("SubmitPrompt completes with exact 8 MB bytes", () => submittedPrompts(third.kernel).length === 1)
  const attachment = submittedPrompts(third.kernel)[0]!.attachments![0]!
  const uploadedBytes = third.filesKernel.bytes(decodeURIComponent(attachment.url.slice("file://".length)))
  assert.ok(uploadedBytes, "uploaded file exists on kernel")
  assert.equal(sha256Hex(uploadedBytes), expectedSha)
})

test("Row 3024 P2: concurrent typing during delayed hydration when storage refuses hold keeps in-flight upload file intact", async t => {
  const idb = installFakeIndexedDb(t)
  const baseStorage = quotaStorage()
  let denyRecoveryAttachments = false
  const storage: ReturnType<typeof quotaStorage> = {
    ...baseStorage,
    write: (key, value) => {
      if (denyRecoveryAttachments && key.serialize(value).includes("\"recovery\":[{") && key.serialize(value).includes("prompt-upload/")) {
        return { saved: false, reason: "Quota exceeded for recovery attachments." }
      }
      return baseStorage.write(key, value)
    },
  }
  const payload = makePatternBytes(EIGHT_MB, 89)
  const expectedSha = sha256Hex(payload)

  const first = await openRoomPage(t, storage)
  await pasteFile(first.doc, new File([payload], "inflight-8mb.bin", { type: "application/octet-stream" }))
  await until("8 MB tile renders on page 1", () => first.doc.querySelectorAll("[data-attachment-tile]").length === 1)
  await typeText(first.doc, "send with text-only hold")
  await until("IndexedDB stores inflight-8mb.bin", () => idb.rows("attachments").size === 1)
  await first.dispose()

  const underlyingFactory = globalThis.indexedDB
  let releaseOpen: (() => void) | null = null
  const openPaused = new Promise<void>(resolve => { releaseOpen = resolve })
  Object.defineProperty(globalThis, "indexedDB", {
    value: {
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
    } as unknown as IDBFactory,
    configurable: true,
    writable: true,
  })

  // Page 2: holdUnsentPrompt falls back to textOnly (no attachment URL in recovery), user presses Enter then types while hydration is paused.
  const second = await openRoomPage(t, storage)
  second.kernel.startedPromptId = "prompt-p2-inflight"
  await until("8 MB stub tile shows immediately", () => second.doc.querySelectorAll("[data-attachment-tile]").length === 1)
  denyRecoveryAttachments = true
  await second.press({ key: "Enter" }, "[data-prompt-input]")
  await typeText(second.doc, "typed during text-only hold")

  // Wait for upload to complete: reconcileConcurrentDraft must NOT delete uploadFiles or IDB blob before uploadPromptAttachments reads it.
  releaseOpen!()
  await until("SubmitPrompt completes with exact 8 MB bytes despite concurrent typing and text-only hold", () => submittedPrompts(second.kernel).length === 1)
  const sent = submittedPrompts(second.kernel)[0]!
  assert.equal(sent.prompt, "send with text-only hold")
  const attachment = sent.attachments![0]!
  assert.match(attachment.url, /^file:\/\/\/home\/me\/\.cache\/chariox-prompt-attachments\//)
  const uploadedBytes = second.filesKernel.bytes(decodeURIComponent(attachment.url.slice("file://".length)))
  assert.ok(uploadedBytes, "uploaded file exists on kernel")
  assert.equal(sha256Hex(uploadedBytes), expectedSha)
  assert.equal(second.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!.value, "typed during text-only hold")
  await until("IndexedDB cleans up the sent 8 MB blob after upload succeeds", () => idb.rows("attachments").size === 0)
})

test("row 3107: the sweep leaves a file another tab may still name, and takes it after a week", async t => {
  installFakeIndexedDb(t)
  const url = "chariox-terminal://prompt-upload/other-tab"
  const attachment = { url, mime: "text/plain", filename: "other.txt" }
  await putDraftAttachmentBlobs("person-1", [{ attachment, blob: new Blob(["hello"]) }])
  await pruneDraftAttachmentBlobs("person-1", new Set())
  assert.equal((await readDraftAttachmentBlobs("person-1", [url])).size, 1)
  const now = Date.now()
  t.mock.method(Date, "now", () => now + 8 * 24 * 60 * 60 * 1000)
  await pruneDraftAttachmentBlobs("person-1", new Set([url]))
  assert.equal((await readDraftAttachmentBlobs("person-1", [url])).size, 1, "a file in use stays")
  await pruneDraftAttachmentBlobs("person-1", new Set())
  assert.equal((await readDraftAttachmentBlobs("person-1", [url])).size, 0)
})
