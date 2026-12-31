// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import { createHash } from "node:crypto"
import test from "node:test"
import { act } from "react"
import { fireEvent } from "@testing-library/react"
import type { AssistantView, KernelRequest } from "@chariox/terminal-domain"
import { FakeKernel as FakeFilesKernel } from "@chariox/terminal-domain/dist/files/fake-kernel.testing.js"
import { FakeKernel, id, memoryStorage, mount } from "./shell-test-support.js"
import { focusKey } from "./prompt-focus.js"

type Shell = Awaited<ReturnType<typeof mount>>

const inputOf = (shell: Shell) => shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
const fileInputOf = (shell: Shell) => shell.doc.querySelector<HTMLInputElement>("input.prompt-file-input")!
const settle = async (rounds = 6) => {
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

function patternedBytes(size: number, seed: number): Uint8Array<ArrayBuffer> {
  const out = new Uint8Array(size)
  for (let i = 0; i < size; i += 4096) {
    out[i] = (seed + (i >>> 12)) & 0xff
    if (i + 1 < size) out[i + 1] = ((i >>> 16) ^ seed) & 0xff
  }
  out[size - 1] = seed & 0xff
  return out
}

function sha256Hex(bytes: Uint8Array): string {
  return createHash("sha256").update(bytes).digest("hex")
}

function submitRequests(kernel: FakeKernel) {
  return kernel.requests
    .filter((req): req is { SubmitPrompt: { session_id: string; target_agent_id: string; prompt: string; attachments?: readonly { url: string; filename?: string | null; mime: string; contents_base64?: string | null }[] } } => "SubmitPrompt" in req)
    .map(req => req.SubmitPrompt)
}

/** Wires a real in-memory kernel file server + Protocol 627 12 MiB SubmitPrompt ceiling onto a FakeKernel. */
function attachKernelFileServer(
  kernel: FakeKernel,
  options: {
    readonly pauseWrite?: (params: { readonly offset: number; readonly total_size: number; readonly path: string }) => Promise<void> | void
    readonly failWrite?: (params: { readonly offset: number; readonly total_size: number; readonly path: string }) => string | null
  } = {},
) {
  const filesKernel = new FakeFilesKernel()
  const writes: { readonly path: string; readonly offset: number; readonly total_size: number; readonly bytes: number }[] = []
  const originalSend = kernel.send.bind(kernel)
  kernel.send = (async <T,>(request: KernelRequest): Promise<T> => {
    if ("SubmitPrompt" in request) {
      const encodedBytes = Buffer.byteLength(JSON.stringify(request), "utf8") + 16
      if (encodedBytes > 12 * 1024 * 1024) {
        kernel.requests.push(request)
        throw new Error("Prompt and attachments exceed the 12 MiB relay request limit. Attach smaller files or use file.transfer.")
      }
    }
    if ("StatKernelFile" in request || "ListKernelDirectory" in request || "ReadKernelFile" in request || "WriteKernelFile" in request) {
      kernel.requests.push(request)
      if ("WriteKernelFile" in request) {
        const params = request.WriteKernelFile as { path: string; offset: number; total_size: number; data_base64: string }
        const bytes = Buffer.from(params.data_base64, "base64").length
        assert.ok(bytes <= 64 * 1024, `WriteKernelFile chunk must be <= 64 KiB (got ${bytes})`)
        writes.push({ path: params.path, offset: params.offset, total_size: params.total_size, bytes })
        const failure = options.failWrite?.(params)
        if (failure) throw new Error(failure)
        await options.pauseWrite?.(params)
      }
      return await filesKernel.send(request) as T
    }
    return await originalSend<T>(request)
  }) as typeof kernel.send
  return { filesKernel, writes }
}

test("row 3036: attaching a 20 MB file avoids FileReader, shows tile and sending while uploading via WriteKernelFile, and submits a small file:// reference with matching checksum", async t => {
  const shell = await mount(t)
  shell.kernel.startedPromptId = "p-20mb"
  let releaseFinalChunk!: () => void
  let pausedOnFinalChunk = false
  const finalChunkGate = new Promise<void>(resolve => { releaseFinalChunk = resolve })
  const { filesKernel, writes } = attachKernelFileServer(shell.kernel, {
    pauseWrite: async params => {
      if (!pausedOnFinalChunk && params.offset + 65536 >= params.total_size) {
        pausedOnFinalChunk = true
        await finalChunkGate
      }
    },
  })

  const OriginalFileReader = globalThis.FileReader
  let fileReaderCalls = 0
  class SpyFileReader extends OriginalFileReader {
    override readAsDataURL(blob: Blob): void {
      fileReaderCalls += 1
      super.readAsDataURL(blob)
    }
  }
  globalThis.FileReader = SpyFileReader
  t.after(() => { globalThis.FileReader = OriginalFileReader })

  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()
  await settle()

  const payload = patternedBytes(20 * 1024 * 1024, 0x36)
  const expectedSha = sha256Hex(payload)
  const bigFile = new File([payload], "archive 20mb.bin", { type: "application/octet-stream" })

  await act(async () => { attachFiles(shell, [bigFile]) })
  await settle()

  assert.equal(fileReaderCalls, 0, "large file must not be read into base64 via FileReader")
  const composerTile = shell.doc.querySelector("[data-attachment-tile]")
  assert.ok(composerTile, "composer shows the attachment tile before sending")
  assert.match(composerTile.textContent ?? "", /archive 20mb\.bin/)

  const area = inputOf(shell)
  await act(async () => {
    fireEvent.focus(area)
    area.value = "check this 20mb archive"
    fireEvent.input(area)
  })
  await act(async () => { pressEnter(area) })
  await settle(8)

  // While the chunked upload is still in flight: composer is clear, pending turn shows tile + 20 MB + sending…
  assert.equal(area.value, "", "composer clears immediately on Enter")
  const pendingRow = shell.doc.querySelector("[data-pending-prompt]")
  assert.ok(pendingRow, "pending turn stands in transcript during file transfer")
  assert.match(pendingRow.textContent ?? "", /check this 20mb archive/)
  assert.match(pendingRow.textContent ?? "", /archive 20mb\.bin/)
  assert.match(pendingRow.textContent ?? "", /20 MB/)
  assert.match(pendingRow.textContent ?? "", /sending…/i)
  assert.equal(submitRequests(shell.kernel).length, 0, "SubmitPrompt waits until file transfer finishes")

  releaseFinalChunk()
  await settle(10)

  const submits = submitRequests(shell.kernel)
  assert.equal(submits.length, 1, "SubmitPrompt sent exactly once after upload")
  const sent = submits[0]!
  assert.equal(sent.prompt, "check this 20mb archive")
  assert.equal(sent.attachments?.length, 1)
  const attachment = sent.attachments![0]!
  assert.equal(attachment.filename, "archive 20mb.bin")
  assert.equal(attachment.mime, "application/octet-stream")
  assert.equal(attachment.contents_base64, undefined, "uploaded attachment must not inline contents_base64")
  assert.match(attachment.url, /^file:\/\/\/home\/me\/\.cache\/chariox-prompt-attachments\//)
  assert.ok(Buffer.byteLength(JSON.stringify(sent), "utf8") < 4096, "SubmitPrompt request stays tiny")

  const kernelPath = decodeURIComponent(attachment.url.slice("file://".length))
  const stored = filesKernel.bytes(kernelPath)
  assert.ok(stored, `uploaded file exists on kernel at ${kernelPath}`)
  assert.equal(stored.length, payload.length, "uploaded byte length matches 20 MB exactly")
  assert.equal(sha256Hex(stored), expectedSha, "uploaded file sha256 matches source exactly")
  assert.ok(writes.length >= 320, `expected chunked 64 KiB writes (got ${writes.length})`)

  assert.equal(shell.doc.querySelector(".toast"), null, "no error toast on successful large upload")
  assert.equal(shell.doc.querySelector("[data-pane-status='error']"), null, "no red Error in pane header")
})

test("row 3036: multiple medium files exceeding the 12 MiB relay limit combined automatically transfer via WriteKernelFile", async t => {
  const shell = await mount(t)
  shell.kernel.startedPromptId = "p-multi"
  const { filesKernel } = attachKernelFileServer(shell.kernel)

  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()
  await settle()

  // Four 3 MiB files = 12 MiB raw (~16 MiB base64 > 12 MiB relay request limit), each <= 4 MiB individually.
  const ViewFile = shell.doc.defaultView!.File
  const files = [0, 1, 2, 3].map(index => {
    const bytes = patternedBytes(3 * 1024 * 1024, 0x50 + index)
    return { bytes, sha: sha256Hex(bytes), file: new ViewFile([bytes], `part-${index}.bin`, { type: "application/octet-stream" }) }
  })

  await act(async () => { attachFiles(shell, files.map(item => item.file)) })
  await settle(10)

  const area = inputOf(shell)
  await act(async () => {
    fireEvent.focus(area)
    area.value = "four medium files"
    fireEvent.input(area)
  })
  await act(async () => { pressEnter(area) })
  await settle(20)

  const submits = submitRequests(shell.kernel)
  assert.equal(submits.length, 1, "combined oversized prompt still submits once under 12 MiB")
  const attachments = submits[0]!.attachments ?? []
  assert.equal(attachments.length, 4, "all four attachments are delivered")
  const uploaded = attachments.filter(item => item.url.startsWith("file://"))
  assert.ok(uploaded.length >= 2, "at least two medium files were offloaded via file transfer")
  for (const item of uploaded) {
    const expected = files.find(candidate => candidate.file.name === item.filename)!
    const stored = filesKernel.bytes(decodeURIComponent(item.url.slice("file://".length)))
    assert.ok(stored, `offloaded file ${item.filename} exists on kernel`)
    assert.equal(sha256Hex(stored), expected.sha)
  }
})

test("row 3036: upload failure restores draft and file for retry with plain words and no red pane Error, then retry succeeds", async t => {
  const shell = await mount(t)
  shell.kernel.startedPromptId = "p-retry"
  let shouldFail = true
  const { filesKernel } = attachKernelFileServer(shell.kernel, {
    failWrite: params => (shouldFail && params.offset > 0 ? "disk temporarily busy" : null),
  })

  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()
  await settle()

  const payload = patternedBytes(5 * 1024 * 1024, 0x77)
  const expectedSha = sha256Hex(payload)
  const file = new File([payload], "retry-5mb.bin", { type: "application/octet-stream" })

  await act(async () => { attachFiles(shell, [file]) })
  await settle()

  const area = inputOf(shell)
  await act(async () => {
    fireEvent.focus(area)
    area.value = "retry me"
    fireEvent.input(area)
  })
  await act(async () => { pressEnter(area) })
  await settle(10)

  assert.equal(submitRequests(shell.kernel).length, 0, "SubmitPrompt not sent when upload fails")
  assert.equal(area.value, "retry me", "typed text restored after upload failure")
  assert.ok(shell.doc.querySelector("[data-attachment-tile]"), "attachment tile restored after upload failure")
  const toast = shell.doc.querySelector(".toast")?.textContent ?? ""
  assert.ok(toast.length > 0, "plain failure notice shown")
  assert.doesNotMatch(toast, /file\.transfer|WriteKernelFile/i, "no internal command names in notice")
  assert.equal(shell.doc.querySelector("[data-pane-status='error']"), null, "healthy agent header stays free of red Error")

  // Second attempt succeeds without re-selecting the file.
  shouldFail = false
  await act(async () => { pressEnter(area) })
  await settle(12)

  const submits = submitRequests(shell.kernel)
  assert.equal(submits.length, 1, "retry sends SubmitPrompt once")
  const attachment = submits[0]!.attachments![0]!
  const stored = filesKernel.bytes(decodeURIComponent(attachment.url.slice("file://".length)))
  assert.ok(stored)
  assert.equal(sha256Hex(stored), expectedSha)
})

test("row 3036: large attachment uploads to the target machine's kernel, not another machine", async t => {
  const k1 = new FakeKernel(id("k1"))
  const k2 = new FakeKernel(id("k2"))
  k2.startedPromptId = "p-remote"
  const localFiles = attachKernelFileServer(k1)
  const remoteFiles = attachKernelFileServer(k2)

  const shell = await mount(t, {
    kernels: [k1, k2],
    entries: [
      { kernelId: k1.kernelId, displayName: "This computer", issuer: "cloud", machineName: "This computer", machineId: "m1", presence: "online" },
      { kernelId: k2.kernelId, displayName: "Remote box", issuer: "cloud", machineName: "Remote box", machineId: "m2", presence: "online" },
    ],
  })
  await act(async () => {
    k1.setStatus({ state: "ready", protocol: 1051 })
    k2.setStatus({ state: "ready", protocol: 1051 })
  })
  await shell.openRoom("room-1", k2.kernelId)
  await settle()

  const payload = patternedBytes(6 * 1024 * 1024, 0x99)
  const expectedSha = sha256Hex(payload)
  const file = new File([payload], "remote-6mb.bin", { type: "application/octet-stream" })

  await act(async () => { attachFiles(shell, [file]) })
  await settle()

  const area = inputOf(shell)
  await act(async () => {
    fireEvent.focus(area)
    area.value = "on remote box"
    fireEvent.input(area)
  })
  await act(async () => { pressEnter(area) })
  await settle(12)

  assert.equal(localFiles.writes.length, 0, "no WriteKernelFile sent to local machine")
  assert.ok(remoteFiles.writes.length > 0, "WriteKernelFile sent to target remote machine")
  const submits = submitRequests(k2)
  assert.equal(submits.length, 1)
  const url = submits[0]!.attachments![0]!.url
  assert.match(url, /^file:\/\/\/home\/me\/\.cache\/chariox-prompt-attachments\//)
  const stored = remoteFiles.filesKernel.bytes(decodeURIComponent(url.slice("file://".length)))
  assert.ok(stored)
  assert.equal(sha256Hex(stored), expectedSha)
})

test("row 3036: FIFO order is preserved when a follow-up prompt is sent while a large file is uploading", async t => {
  const shell = await mount(t)
  shell.kernel.startedPromptId = "p-first"
  let releaseUpload!: () => void
  let paused = false
  const gate = new Promise<void>(resolve => { releaseUpload = resolve })
  attachKernelFileServer(shell.kernel, {
    pauseWrite: async params => {
      if (!paused && params.offset + 65536 >= params.total_size) {
        paused = true
        await gate
      }
    },
  })

  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()
  await settle()

  const file = new File([patternedBytes(5 * 1024 * 1024, 0x12)], "first-5mb.bin", { type: "application/octet-stream" })
  await act(async () => { attachFiles(shell, [file]) })
  await settle()

  const area = inputOf(shell)
  await act(async () => {
    fireEvent.focus(area)
    area.value = "first with large file"
    fireEvent.input(area)
  })
  await act(async () => { pressEnter(area) })
  await settle(4)

  // Type and send a follow-up prompt while the 5 MB upload is paused.
  await act(async () => {
    area.value = "second follow-up"
    fireEvent.input(area)
  })
  await act(async () => { pressEnter(area) })
  await settle(4)

  assert.equal(submitRequests(shell.kernel).length, 0, "follow-up must wait behind the uploading large prompt")

  releaseUpload()
  await settle(12)

  const submits = submitRequests(shell.kernel)
  assert.deepEqual(submits.map(item => item.prompt), ["first with large file", "second follow-up"])
  assert.equal(submits[0]!.attachments?.length, 1)
  assert.equal(submits[1]!.attachments?.length ?? 0, 0)
})

test("row 3036: client-only pending upload handles are stripped from localStorage drafts while keeping typed text, and large images render as tiles while sending", async t => {
  const shell = await mount(t)
  shell.kernel.startedPromptId = "p-img"
  let releaseUpload!: () => void
  let paused = false
  const gate = new Promise<void>(resolve => { releaseUpload = resolve })
  attachKernelFileServer(shell.kernel, {
    pauseWrite: async params => {
      if (!paused && params.offset + 65536 >= params.total_size) {
        paused = true
        await gate
      }
    },
  })

  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()
  await settle()

  const bigPng = new File([patternedBytes(5 * 1024 * 1024, 0x88)], "huge-photo.png", { type: "image/png" })
  await act(async () => { attachFiles(shell, [bigPng]) })
  await settle()

  const area = inputOf(shell)
  await act(async () => {
    fireEvent.focus(area)
    area.value = "look at this huge png"
    fireEvent.input(area)
  })
  await settle()

  // Check localStorage: typed text persists, pending upload handle does not leak into storage.
  const storedDrafts = [...shell.storage.values.entries()].filter(([key]) => key.startsWith("chariox.os.v1.prompt:"))
  assert.ok(storedDrafts.some(([, raw]) => raw.includes("look at this huge png")), "typed text saved to storage")
  assert.ok(storedDrafts.every(([, raw]) => !raw.includes("prompt-upload/")), "pending upload handles must not persist in localStorage")

  await act(async () => { pressEnter(area) })
  await settle(4)

  const pendingRow = shell.doc.querySelector("[data-pending-prompt]")
  assert.ok(pendingRow, "pending turn visible while large image uploads")
  assert.ok(pendingRow.querySelector(".freeform-attachment-chip"), "large image without inline base64 renders as a crisp file tile")
  assert.match(pendingRow.textContent ?? "", /huge-photo\.png/)
  assert.match(pendingRow.textContent ?? "", /5\.0 MB/)
  assert.equal(pendingRow.querySelector(".ap-prompt-images img"), null, "no broken empty PaneImage rendered")

  releaseUpload()
  await settle(10)
  assert.equal(submitRequests(shell.kernel).length, 1)
})

const defaultAssistantView = (): AssistantView => ({
  assistant_id: "asst-1",
  name: "Assistant",
  provider: "claude",
  model: "claude-sonnet-4-6",
  is_default: true,
  default_since_ms: 1_700_000_000_001,
  thread: { session_id: "room-1", agent_id: "agent-1" },
  created_at_ms: 1_700_000_000_001,
  activity: "idle",
})

test("row 3036: on phone with Assistant closed, a large-file upload opens the Assistant at ms 0 while a refused plain send does not", async t => {
  // Part A: large file upload from closed phone Assistant desk
  await t.test("large file upload opens phone Assistant at ms 0 with tile, sending and Cancel", async st => {
    const shell = await mount(st, { compact: true })
    shell.kernel.assistants = [defaultAssistantView()]
    shell.kernel.startedPromptId = "p-phone-large"
    let releaseUpload!: () => void
    let paused = false
    const gate = new Promise<void>(resolve => { releaseUpload = resolve })
    attachKernelFileServer(shell.kernel, {
      pauseWrite: async params => {
        if (!paused && params.offset + 65536 >= params.total_size) {
          paused = true
          await gate
        }
      },
    })
    await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
    await settle()

    assert.equal(shell.doc.querySelector("[data-pending-prompt]"), null, "sheet starts closed on phone Desk")
    const file = new File([patternedBytes(5 * 1024 * 1024, 0x31)], "phone-5mb.bin", { type: "application/octet-stream" })
    await act(async () => { attachFiles(shell, [file]) })
    await settle()

    const area = inputOf(shell)
    await act(async () => {
      fireEvent.focus(area)
      area.value = "phone upload from closed desk"
      fireEvent.input(area)
    })
    await act(async () => { pressEnter(area) })
    await settle(6)

    const pendingRow = shell.doc.querySelector("[data-pending-prompt]")
    assert.ok(pendingRow, "phone Assistant sheet must open immediately and show the sending prompt")
    assert.match(pendingRow.textContent ?? "", /phone-5mb\.bin/)
    assert.match(pendingRow.textContent ?? "", /sending…/i)
    assert.ok(pendingRow.querySelector("[data-action='cancel-pending-upload']"), "Cancel button shown while uploading")

    releaseUpload()
    await settle(12)
    assert.equal(submitRequests(shell.kernel).length, 1)
  })

  // Part B: a refused plain non-upload send must NOT open an empty phone Assistant or persist focus (row 1353 / row 1135)
  await t.test("refused plain non-upload send does not open empty phone Assistant or persist desktop focus", async st => {
    const phoneShell = await mount(st, { compact: true })
    phoneShell.kernel.assistants = [defaultAssistantView()]
    const origPhoneSend = phoneShell.kernel.send.bind(phoneShell.kernel)
    phoneShell.kernel.send = (async <T,>(request: KernelRequest): Promise<T> => {
      if ("SubmitPrompt" in request) throw new Error("provider_profile_unauthenticated")
      return await origPhoneSend<T>(request)
    }) as typeof phoneShell.kernel.send

    await act(async () => { phoneShell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
    await settle()

    const phoneArea = inputOf(phoneShell)
    await act(async () => {
      fireEvent.focus(phoneArea)
      phoneArea.value = "refused plain phone prompt"
      fireEvent.input(phoneArea)
    })
    await act(async () => { pressEnter(phoneArea) })
    await settle(8)

    assert.equal(phoneShell.doc.querySelector(".phone-assistant"), null, "refused plain send must not open an empty phone Assistant")
    assert.equal(inputOf(phoneShell).value, "refused plain phone prompt", "refused plain prompt stays in the composer")

    const deskShell = await mount(st, { storage: memoryStorage({ freshPanel: false }) })
    deskShell.kernel.assistants = [defaultAssistantView()]
    const origDeskSend = deskShell.kernel.send.bind(deskShell.kernel)
    deskShell.kernel.send = (async <T,>(request: KernelRequest): Promise<T> => {
      if ("SubmitPrompt" in request) throw new Error("The machine did not confirm this prompt.")
      return await origDeskSend<T>(request)
    }) as typeof deskShell.kernel.send

    await act(async () => { deskShell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
    await settle()

    const deskArea = inputOf(deskShell)
    await act(async () => {
      fireEvent.focus(deskArea)
      deskArea.value = "unconfirmed desktop default prompt"
      fireEvent.input(deskArea)
    })
    await act(async () => { pressEnter(deskArea) })
    await settle(8)

    assert.equal(deskShell.storage.read(focusKey("person-1")), undefined, "unconfirmed unfocused default send leaves focus unset")
  })
})

test("row 3036: taking back an uploading prompt cancels the transfer, leaves zero half-uploaded bytes on the machine, and lets the user resend", async t => {
  const shell = await mount(t)
  shell.kernel.startedPromptId = "p-cancel-resend"
  let paused = false
  let releaseChunk!: () => void
  const chunkGate = new Promise<void>(resolve => { releaseChunk = resolve })
  const { filesKernel } = attachKernelFileServer(shell.kernel, {
    pauseWrite: async params => {
      if (!paused && params.offset >= 256 * 1024 && params.offset + 65536 < params.total_size) {
        paused = true
        await chunkGate
      }
    },
  })

  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()
  await settle()

  const payload = patternedBytes(5 * 1024 * 1024, 0x44)
  const expectedSha = sha256Hex(payload)
  const file = new File([payload], "takeback-5mb.bin", { type: "application/octet-stream" })
  await act(async () => { attachFiles(shell, [file]) })
  await settle()

  const area = inputOf(shell)
  await act(async () => {
    fireEvent.focus(area)
    area.value = "cancel this upload"
    fireEvent.input(area)
  })
  await act(async () => { pressEnter(area) })
  await settle(6)

  const cancelBtn = shell.doc.querySelector<HTMLButtonElement>("[data-pending-prompt] [data-action='cancel-pending-upload']")
  assert.ok(cancelBtn, "Cancel button must appear while the file uploads")
  assert.ok(filesKernel.partials.size > 0, "half-uploaded bytes exist on the machine before cancel")

  await act(async () => { fireEvent.click(cancelBtn) })
  releaseChunk()
  await settle(10)

  assert.equal(shell.doc.querySelector("[data-pending-prompt]"), null, "pending row removed after taking back")
  assert.equal(submitRequests(shell.kernel).length, 0, "SubmitPrompt must never be sent for a taken-back prompt")
  assert.equal(area.value, "cancel this upload", "text restored into composer after take-back")
  assert.ok(shell.doc.querySelector("[data-attachment-tile]"), "file tile restored into composer after take-back")
  assert.equal(shell.doc.querySelector(".toast"), null, "taking back by choice shows no error toast")
  assert.equal(filesKernel.partials.size, 0, "no half-uploaded partial files may remain on the machine after cancel")

  // Re-sending the taken-back prompt succeeds cleanly with a fresh upload and exact checksum.
  await act(async () => { pressEnter(area) })
  await settle(15)
  const submits = submitRequests(shell.kernel)
  assert.equal(submits.length, 1, "resending taken-back prompt submits once")
  const stored = filesKernel.bytes(decodeURIComponent(submits[0]!.attachments![0]!.url.slice("file://".length)))
  assert.ok(stored)
  assert.equal(sha256Hex(stored), expectedSha)
})

test("row 3036: reloading the page halfway through an upload restores text and shows a plain note naming the file (including file-only prompts)", async t => {
  for (const mode of ["text-and-file", "file-only"] as const) {
    await t.test(mode, async st => {
      const sharedStorage = memoryStorage()
      const first = await mount(st, { storage: sharedStorage })
      let releaseChunk!: () => void
      const chunkGate = new Promise<void>(resolve => { releaseChunk = resolve })
      let paused = false
      attachKernelFileServer(first.kernel, {
        pauseWrite: async params => {
          if (!paused && params.offset > 0 && params.offset + 65536 < params.total_size) {
            paused = true
            await chunkGate
          }
        },
      })
      await act(async () => { first.kernel.setStatus({ state: "ready", protocol: 1051 }) })
      await first.openRoom()
      await settle()

      const file = new File([patternedBytes(5 * 1024 * 1024, 0x55)], "reload-5mb.bin", { type: "application/octet-stream" })
      await act(async () => { attachFiles(first, [file]) })
      await settle()

      const area = inputOf(first)
      if (mode === "text-and-file") {
        await act(async () => {
          fireEvent.focus(area)
          area.value = "keep these words after reload"
          fireEvent.input(area)
        })
      }
      await act(async () => { pressEnter(area) })
      await settle(6)

      // Live tab must not flash the reload note while still uploading.
      assert.equal(first.doc.querySelector("[data-interrupted-draft-note]"), null)

      // Simulate hard page reload mid-upload: dispose first shell, mount a fresh one on the same storage.
      await first.dispose()
      releaseChunk()

      const reloaded = await mount(st, { storage: sharedStorage })
      await act(async () => { reloaded.kernel.setStatus({ state: "ready", protocol: 1051 }) })
      await reloaded.openRoom()
      await settle(8)

      if (mode === "text-and-file") {
        assert.equal(inputOf(reloaded).value, "keep these words after reload", "typed text survives mid-upload reload")
      }
      const note = reloaded.doc.querySelector<HTMLElement>("[data-interrupted-draft-note]")
      assert.ok(note, `reloaded page must plainly state that the file did not finish sending (${mode})`)
      assert.match(note.textContent ?? "", /reload-5mb\.bin/)
      assert.match(note.textContent ?? "", /did not finish sending/i)
    })
  }
})

test("row 3036: line lost halfway through upload keeps text and file, shows plain notice with no red Error, and succeeds when retried", async t => {
  const shell = await mount(t)
  shell.kernel.startedPromptId = "p-offline-retry"
  let dropLine = true
  const { filesKernel } = attachKernelFileServer(shell.kernel, {
    failWrite: params => (dropLine && params.offset > 0
      ? "relay transport `WriteKernelFile` failed with code `target_not_connected` (retryable=true): WebSocket closed"
      : null),
  })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()
  await settle()

  const payload = patternedBytes(5 * 1024 * 1024, 0x61)
  const expectedSha = sha256Hex(payload)
  const file = new File([payload], "lineloss-5mb.bin", { type: "application/octet-stream" })
  await act(async () => { attachFiles(shell, [file]) })
  await settle()

  const area = inputOf(shell)
  await act(async () => {
    fireEvent.focus(area)
    area.value = "send after reconnect"
    fireEvent.input(area)
  })
  await act(async () => { pressEnter(area) })
  await settle(10)

  assert.equal(submitRequests(shell.kernel).length, 0)
  assert.equal(area.value, "send after reconnect", "typed text kept after line loss")
  assert.ok(shell.doc.querySelector("[data-attachment-tile]"), "file tile kept after line loss")
  const toast = shell.doc.querySelector(".toast")?.textContent ?? ""
  assert.equal(toast.trim(), "The file was not sent because the connection was lost.", "one plain connection-lost sentence shown")
  assert.doesNotMatch(toast, /WebSocket|target_not_connected|WriteKernelFile/i, "no internal transport words in toast")
  assert.equal(shell.doc.querySelector("[data-pane-status='error']"), null)

  dropLine = false
  await act(async () => { pressEnter(area) })
  await settle(15)
  const submits = submitRequests(shell.kernel)
  assert.equal(submits.length, 1)
  const stored = filesKernel.bytes(decodeURIComponent(submits[0]!.attachments![0]!.url.slice("file://".length)))
  assert.ok(stored)
  assert.equal(sha256Hex(stored), expectedSha)
})

test("row 3036: two large files in one message upload both and arrive in order with exact checksums", async t => {
  const shell = await mount(t)
  shell.kernel.startedPromptId = "p-two-files"
  const { filesKernel } = attachKernelFileServer(shell.kernel)
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()
  await settle()

  const aBytes = patternedBytes(5 * 1024 * 1024, 0x21)
  const bBytes = patternedBytes(6 * 1024 * 1024, 0x22)
  const fileA = new File([aBytes], "alpha-5mb.bin", { type: "application/octet-stream" })
  const fileB = new File([bBytes], "beta-6mb.bin", { type: "application/octet-stream" })

  await act(async () => { attachFiles(shell, [fileA, fileB]) })
  await settle()
  assert.equal(shell.doc.querySelectorAll("[data-attachment-tile]").length, 2, "both files shown as tiles")

  const area = inputOf(shell)
  await act(async () => {
    fireEvent.focus(area)
    area.value = "two large files together"
    fireEvent.input(area)
  })
  await act(async () => { pressEnter(area) })
  await settle(20)

  const submits = submitRequests(shell.kernel)
  assert.equal(submits.length, 1)
  const atts = submits[0]!.attachments ?? []
  assert.equal(atts.length, 2)
  assert.deepEqual(atts.map(a => a.filename), ["alpha-5mb.bin", "beta-6mb.bin"])
  assert.equal(sha256Hex(filesKernel.bytes(decodeURIComponent(atts[0]!.url.slice("file://".length)))!), sha256Hex(aBytes))
  assert.equal(sha256Hex(filesKernel.bytes(decodeURIComponent(atts[1]!.url.slice("file://".length)))!), sha256Hex(bBytes))
})

test("row 3036: file larger than free disk (ENOSPC) shows one plain sentence with no path or os error, discards partial, and keeps draft", async t => {
  const shell = await mount(t)
  shell.kernel.startedPromptId = "p-enospc"
  const { filesKernel } = attachKernelFileServer(shell.kernel, {
    failWrite: params => (params.offset > 0
      ? "local transport `WriteKernelFile` failed: Could not access /home/me/.cache/chariox-prompt-attachments/u1/huge.bin: No space left on device (os error 28). (code=file_io_failed retryable=false)"
      : null),
  })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()
  await settle()

  const file = new File([patternedBytes(5 * 1024 * 1024, 0x91)], "huge.bin", { type: "application/octet-stream" })
  await act(async () => { attachFiles(shell, [file]) })
  await settle()

  const area = inputOf(shell)
  await act(async () => {
    fireEvent.focus(area)
    area.value = "too big for disk"
    fireEvent.input(area)
  })
  await act(async () => { pressEnter(area) })
  await settle(10)

  assert.equal(submitRequests(shell.kernel).length, 0)
  assert.equal(area.value, "too big for disk", "draft text kept on ENOSPC")
  assert.ok(shell.doc.querySelector("[data-attachment-tile]"), "file tile kept on ENOSPC")
  assert.equal(shell.doc.querySelector("[data-pane-status='error']"), null, "no red Error in pane header")
  assert.equal(filesKernel.partials.size, 0, "half-uploaded partial cleaned up after ENOSPC")

  const toast = shell.doc.querySelector(".toast")?.textContent ?? ""
  assert.match(toast, /free disk space/i, "plain disk-space sentence shown")
  assert.doesNotMatch(toast, /os error|\/home\/me|file_io_failed|WriteKernelFile|ENOSPC/i, "no OS path, errno, or internal error code")
})

test("row 3036: kernelPathToFileUrl preserves Windows drive letters while encoding spaces and special segments", async () => {
  const { kernelPathToFileUrl, uploadFailureMessage } = await import("./prompt-file-upload.js")
  assert.equal(kernelPathToFileUrl("/home/alice/.cache/chariox-prompt-attachments/u1/report 1.bin"), "file:///home/alice/.cache/chariox-prompt-attachments/u1/report%201.bin")
  assert.equal(kernelPathToFileUrl("C:\\Users\\alice\\report 1.bin"), "file:///C:/Users/alice/report%201.bin")
  assert.equal(uploadFailureMessage(new Error("kernel client closed")), "The file was not sent because the connection was lost.")
  assert.equal(uploadFailureMessage(Object.assign(new Error("socket dropped"), { code: "connection_closed" })), "The file was not sent because the connection was lost.")
})

test("row 3036: an uploading large-file prompt stays in turn view with file tile, sending…, and Cancel even when the agent is busy", async () => {
  const { placePendingPrompts } = await import("./pending-prompts.js")
  const seen = new Map()
  const uploadRow = {
    id: "pending-upload-1",
    agent: { kernelId: id("k1"), sessionId: "r1", agentId: "a1" },
    text: "Cancel me halfway at 5Mbit",
    attachments: [{ url: "chariox-upload://pending/1/slow-10mb.bin", mime: "application/octet-stream", filename: "slow-10mb.bin" }],
    attachmentSizes: { "chariox-upload://pending/1/slow-10mb.bin": 10 * 1024 * 1024 },
    sentAtMs: Date.now(),
    state: "waiting" as const,
    cancel: () => {},
  }
  const followUpRow = {
    id: "pending-text-2",
    agent: { kernelId: id("k1"), sessionId: "r1", agentId: "a1" },
    text: "Follow up while uploading",
    attachments: [],
    sentAtMs: Date.now(),
    state: "waiting" as const,
  }
  const placed = placePendingPrompts([uploadRow, followUpRow], [], [], true, seen, Date.now())
  assert.equal(placed.turn.length, 1, "uploading prompt renders as a turn bubble with file tile, sending…, and Cancel even while busy")
  assert.equal(placed.turn[0]?.id, "pending-upload-1")
  assert.equal(placed.queue.length, 1, "plain text follow-up without an active upload stays in the queue strip")
  assert.equal(placed.queue[0]?.id, "pending-text-2")

  // Once the upload finishes and the kernel accepts it into the queue, it hands off to the queue cleanly.
  const queuedAfterUpload = placePendingPrompts(
    [{ ...uploadRow, state: "queued" as const, promptId: "p-q1", cancel: undefined }],
    [],
    [{ id: "p-q1", text: "Cancel me halfway at 5Mbit" }],
    true,
    seen,
    Date.now(),
  )
  assert.equal(queuedAfterUpload.turn.length, 0)
  assert.deepEqual(queuedAfterUpload.shown, ["pending-upload-1"])
})
