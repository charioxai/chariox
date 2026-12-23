import assert from "node:assert/strict"
import { execFile } from "node:child_process"
import { mkdtemp, readFile, rm, stat } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import test from "node:test"
import { promisify } from "node:util"
import type { LocalIpcClient } from "./ipc.js"
import { createMutableLocalIpcClient } from "./mutable-local-ipc-client.js"
import { archiveProject, listProjects, renameProject } from "./project-api.js"
import { localAttachmentPath, preparePromptAttachmentsForSubmit } from "./prompt-attachment-transfer.js"
import {
  cancelQueuedPrompt,
  respondToHandoff,
  respondToInteraction,
  respondToKernelAccessDecision,
  steerQueuedPrompt,
} from "./prompt-runtime-api.js"

const execute = promisify(execFile)

test("project API rejects blank IDs/names and malformed kernel envelopes", async () => {
  const neverClient = { send: async () => { throw new Error("should not send") } } as unknown as LocalIpcClient
  await assert.rejects(renameProject(neverClient, "   ", "Name"), /project ID must not be empty/)
  await assert.rejects(renameProject(neverClient, "p1", "   "), /project name must not be empty/)
  await assert.rejects(archiveProject(neverClient, "   "), /project ID must not be empty/)

  const badList = { send: async () => ({ ProjectsListed: { projects: "bad" } }) } as unknown as LocalIpcClient
  await assert.rejects(listProjects(badList), /unexpected project list/)

  const badArchive = { send: async () => ({ ProjectArchived: { project: { id: "p1" }, sessions: null } }) } as unknown as LocalIpcClient
  await assert.rejects(archiveProject(badArchive, "p1"), /unexpected archived project sessions/)
})

test("prompt runtime API rejects blank interaction args and missing receipt sub-objects", async () => {
  const neverClient = { send: async () => { throw new Error("should not send") } } as unknown as LocalIpcClient
  await assert.rejects(respondToInteraction(neverClient, "   ", "i1", "c1", null), /non-empty session/)
  await assert.rejects(respondToHandoff(neverClient, "s1", "   ", { kind: "cancel" } as never), /non-empty session/)
  await assert.rejects(respondToKernelAccessDecision(neverClient, "   ", "c1"), /non-empty interaction/)

  const missingPrompt = { send: async () => ({ QueuedPromptSteered: { session_id: "s1", prompt: null } }) } as unknown as LocalIpcClient
  await assert.rejects(steerQueuedPrompt(missingPrompt, "s1", "a1", "ag1", "p1"), /did not confirm/)

  const missingCancel = { send: async () => ({ QueuedPromptCancelled: { session_id: "s1", prompt: null } }) } as unknown as LocalIpcClient
  await assert.rejects(cancelQueuedPrompt(missingCancel, "s1", "a1", "ag1", "p1"), /did not confirm/)
})

test("prompt attachment transfer rejects NUL paths and non-regular FIFOs promptly", { skip: process.platform === "win32" }, async () => {
  assert.equal(localAttachmentPath("/tmp/a\0b.txt"), null)
  const dir = await mkdtemp(join(tmpdir(), "chx-attach-fifo-"))
  const fifo = join(dir, "pipe.fifo")
  try {
    await execute("mkfifo", [fifo])
    await assert.rejects(
      preparePromptAttachmentsForSubmit([{ url: fifo, mime: "text/plain", filename: "pipe.fifo" }], { inlineLocalFiles: true }),
      /must be a regular file/,
    )
  } finally {
    await rm(dir, { recursive: true, force: true })
  }
})

test("prompt attachment transfer reads zero-stat virtual regular files to EOF", { skip: process.platform !== "linux" }, async () => {
  const virtualPath = "/proc/version"
  const info = await stat(virtualPath)
  assert.equal(info.isFile(), true)
  assert.equal(info.size, 0)
  const expected = await readFile(virtualPath)
  assert.ok(expected.length > 1)
  const [inlined] = await preparePromptAttachmentsForSubmit(
    [{ url: virtualPath, mime: "text/plain", filename: "version" }],
    { inlineLocalFiles: true },
  )
  assert.equal(inlined?.contents_base64, expected.toString("base64"))
})

test("createMutableLocalIpcClient tracks duplicate listener registrations independently without leaking on dispose or swap", () => {
  let active1 = 0
  let active2 = 0
  const makeFake = (inc: () => void, dec: () => void) => ({
    socketPath: "ws://127.0.0.1:1",
    onKernelEvent: () => { inc(); return () => { dec() } },
    onRelaySubscriptionDiagnostic: () => () => {},
    close: async () => {},
  }) as unknown as LocalIpcClient
  const c1 = makeFake(() => { active1 += 1 }, () => { active1 -= 1 })
  const c2 = makeFake(() => { active2 += 1 }, () => { active2 -= 1 })

  const mutable = createMutableLocalIpcClient(c1)
  const shared = () => {}
  const off1 = mutable.onKernelEvent(shared)
  const off2 = mutable.onKernelEvent(shared)
  assert.equal(active1, 2)

  off1()
  assert.equal(active1, 1)
  off1() // idempotent
  assert.equal(active1, 1)

  mutable.swapClient(c2)
  assert.equal(active1, 0)
  assert.equal(active2, 1)

  off2()
  assert.equal(active2, 0)
})
