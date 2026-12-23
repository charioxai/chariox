import assert from "node:assert/strict"
import test from "node:test"
import process from "node:process"
import { LocalIpcError } from "@chariox/kernel-client/ipc"
import type { SliceRecord } from "@chariox/kernel-client/kernel-types"

import type { LocalIpcClient } from "./ipc.js"
import { attachRoomTerminal, TERMINAL_DETACH_BYTE } from "./room-terminal-attach.js"
import { FakeTerminalIo, FakeTerminalKernel, until } from "./room-terminal-fake-kernel.test-fixture.js"
import { readRoomViewerAvailability } from "./room-viewer-availability.js"
import { pollRuntimeNotices, pumpTerminalOutput, resizeSessionTerminal } from "./session-runtime-api.js"
import { buildDetachedSessionState } from "./session-state.js"
import {
  evaluateSliceViewerAvailability,
  safeSliceViewerDiagnostic,
  validateRoomBoundSliceIdentity,
} from "./slice-viewer-availability.js"

test("session-runtime-api rejects blank args, non-array payloads, and invalid resize dimensions", async () => {
  const sent: unknown[] = []
  const client = {
    send: async (request: unknown) => {
      sent.push(request)
      if ("PumpTerminalOutput" in (request as object)) {
        return { TerminalOutput: { records: "not-an-array" } }
      }
      if ("PollRuntimeNotices" in (request as object)) {
        return { RuntimeNotices: { notices: null } }
      }
      return {}
    },
  } as unknown as LocalIpcClient

  await assert.rejects(() => pumpTerminalOutput(client, "   ", "att-1"), /sessionId/)
  await assert.rejects(() => pumpTerminalOutput(client, "sess-1", ""), /attachmentId/)
  await assert.rejects(() => pumpTerminalOutput(client, "sess-1", "att-1"), /records must be an array/)

  await assert.rejects(() => pollRuntimeNotices(client, "", "att-1"), /sessionId/)
  await assert.rejects(() => pollRuntimeNotices(client, "sess-1", "  "), /attachmentId/)
  await assert.rejects(() => pollRuntimeNotices(client, "sess-1", "att-1"), /notices must be an array/)

  const sentBeforeResize = sent.length
  const properties = ["isTTY", "columns", "rows"] as const
  const descriptors = Object.fromEntries(properties.map((p) => [p, Object.getOwnPropertyDescriptor(process.stdout, p)]))
  try {
    Object.defineProperties(process.stdout, {
      isTTY: { configurable: true, value: true },
      columns: { configurable: true, value: -10 },
      rows: { configurable: true, value: Number.NaN },
    })
    await resizeSessionTerminal(client, "sess-1")
    assert.equal(sent.length, sentBeforeResize, "invalid dimensions must not send ResizeTerminal")

    Object.defineProperties(process.stdout, {
      isTTY: { configurable: true, value: true },
      columns: { configurable: true, value: 80.9 },
      rows: { configurable: true, value: 24.4 },
    })
    await resizeSessionTerminal(client, "   ")
    assert.equal(sent.length, sentBeforeResize, "blank sessionId must not send ResizeTerminal")

    await resizeSessionTerminal(client, "sess-1")
    assert.equal(sent.length, sentBeforeResize + 1)
    assert.deepEqual(sent.at(-1), {
      ResizeTerminal: {
        session_id: "sess-1",
        provider_run_id: null,
        cols: 80,
        rows: 24,
      },
    })
  } finally {
    for (const p of properties) {
      const descriptor = descriptors[p]
      if (descriptor) Object.defineProperty(process.stdout, p, descriptor)
      else delete (process.stdout as unknown as Record<string, unknown>)[p]
    }
  }
})

test("buildDetachedSessionState falls back on blank workspace and worktree strings", () => {
  const session = buildDetachedSessionState({
    clientId: "client-1",
    model: "default",
    accountProfile: "default",
    effort: "high",
    workspace: "   ",
    worktree: "",
  })
  assert.equal(session.workspace_id, process.cwd())
  assert.equal(session.worktree_id, process.cwd())
})

test("readRoomViewerAvailability rejects blank session/attachment/keys and malformed or inherited envelopes", async () => {
  const blankSession = await readRoomViewerAvailability({
    send: async () => { throw new Error("should not call send") },
  }, "   ", "/room status", false)
  assert.equal(blankSession.availability.state, "error")

  const inheritedBinding = Object.create({ RoomEnvironmentSlice: { binding: null } })
  const resInherited = await readRoomViewerAvailability({
    send: async <T>() => inheritedBinding as T,
  }, "session-1", "/room status", false)
  assert.equal(resInherited.availability.state, "error")
  assert.match(resInherited.availability.message, /malformed/)

  const nullEnvelope = await readRoomViewerAvailability({
    send: async <T>() => ({ RoomEnvironmentSlice: null }) as T,
  }, "session-1", "/room status", false)
  assert.equal(nullEnvelope.availability.state, "error")

  const binding = {
    session_id: "session-1",
    slice_id: "slice-1",
    owner_kernel_id: "kernel-home",
    worker_kernel_ref: "kernel-worker",
  }
  const nullSlice = await readRoomViewerAvailability({
    send: async <T>(request: unknown) => {
      if ("GetRoomEnvironmentSlice" in (request as object)) return { RoomEnvironmentSlice: { binding } } as T
      if ("GetSlice" in (request as object)) return { Slice: { slice: null } } as T
      throw new Error("unexpected")
    },
  }, "session-1", "/room status", false)
  assert.equal(nullSlice.availability.state, "error")
  assert.match(nullSlice.availability.message, /malformed/)

  const validSlice = {
    id: "slice-1",
    name: "desktop",
    owner_kernel_id: "kernel-home",
    owner_machine_id: "machine-home",
    backend: "ssh_docker",
    os: "linux",
    display_mode: "headed",
    status: "running",
    workspace_mount: null,
    worker_kernel_ref: "kernel-worker",
    worker_kernel_id: "kernel-worker-id",
    worker_machine_id: "machine-worker",
    relay_endpoint: null,
    local_docker_ports: null,
    providers: [],
    provider_auth: [],
    display_endpoint: {
      slice_id: "slice-1",
      kind: "selkies",
      url: "http://127.0.0.1:45500/",
      access: "local",
      expires_at_ms: null,
      capabilities: ["view"],
      stream_protocol: null,
      stream_id: null,
      peer_public_key: null,
    },
    created_at_ms: 1,
    updated_at_ms: 2,
  } as unknown as SliceRecord

  const blankAttachment = await readRoomViewerAvailability({
    attachmentId: () => "   ",
    send: async <T>(request: unknown) => {
      if ("GetRoomEnvironmentSlice" in (request as object)) return { RoomEnvironmentSlice: { binding } } as T
      if ("GetSlice" in (request as object)) return { Slice: { slice: validSlice } } as T
      throw new Error("should not request endpoint with blank attachment")
    },
  }, "session-1", "/room view", true)
  assert.equal(blankAttachment.availability.state, "error")
  assert.match(blankAttachment.availability.message, /active Room attachment/)

  const blankRelayKey = await readRoomViewerAvailability({
    attachmentId: () => "att-1",
    isRelayConnection: () => true,
    createViewerPublicKey: async () => "   ",
    send: async <T>(request: unknown) => {
      if ("GetRoomEnvironmentSlice" in (request as object)) return { RoomEnvironmentSlice: { binding } } as T
      if ("GetSlice" in (request as object)) return { Slice: { slice: validSlice } } as T
      throw new Error("should not request endpoint with blank relay key")
    },
  }, "session-1", "/room view", true)
  assert.equal(blankRelayKey.availability.state, "error")
  assert.match(blankRelayKey.availability.message, /paired key-bound relay identity/)

  const nullEndpoint = await readRoomViewerAvailability({
    attachmentId: () => "att-1",
    isRelayConnection: () => false,
    send: async <T>(request: unknown) => {
      if ("GetRoomEnvironmentSlice" in (request as object)) return { RoomEnvironmentSlice: { binding } } as T
      if ("GetSlice" in (request as object)) return { Slice: { slice: validSlice } } as T
      if ("GetSliceDisplayEndpoint" in (request as object)) return { SliceDisplayEndpoint: { endpoint: null } } as T
      throw new Error("unexpected")
    },
  }, "session-1", "/room view", true)
  assert.equal(nullEndpoint.availability.state, "error")
  assert.match(nullEndpoint.availability.message, /malformed display endpoint/)
})

test("slice-viewer-availability rejects blank identities/endpoints and strips control chars + secrets in diagnostics", () => {
  const slice = {
    id: "",
    name: "desktop",
    owner_kernel_id: "k1",
    worker_kernel_ref: "w1",
    display_mode: "headed",
    status: "running",
    display_endpoint: { slice_id: "slice-1", kind: "selkies" },
  } as unknown as SliceRecord

  assert.notEqual(
    validateRoomBoundSliceIdentity("session-1", {
      session_id: "session-1",
      slice_id: "",
      owner_kernel_id: "k1",
      worker_kernel_ref: "w1",
    }, slice),
    null,
    "blank matching slice_id must not pass identity validation",
  )

  const badEndpoint = evaluateSliceViewerAvailability(
    { ...slice, id: "slice-1" },
    { endpoint: null as unknown as NonNullable<SliceRecord["display_endpoint"]> },
  )
  assert.equal(badEndpoint.state, "error")

  const diag = safeSliceViewerDiagnostic(new Error("err \x1b]2;injected\x07 api_key=abc123 client_secret=xyz cookie=sid"))
  assert.ok(!diag.includes("\x1b") && !diag.includes("\x07"))
  assert.ok(!diag.includes("abc123") && !diag.includes("xyz") && !diag.includes("sid"))
  assert.match(diag, /api_key=\[redacted\]/)
  assert.match(diag, /client_secret=\[redacted\]/)
  assert.match(diag, /cookie=\[redacted\]/)
})

test("attachRoomTerminal detaches on earliest detach token, sanitizes OSC title, drops post-detach queued input, and wakes concurrent retries", async () => {
  const kernel = new FakeTerminalKernel()
  const io = new FakeTerminalIo()
  io.columns = -5
  io.rows = Number.NaN

  // 1. Negative/NaN terminal dimensions fall back to 80x24; earliest detach token wins when both Ctrl-] and kitty appear
  const done1 = attachRoomTerminal({
    send: kernel.send,
    target: { sessionId: "room" },
    terminal: kernel.summary(),
    input: io,
    output: io,
  })
  await until(() => io.text.includes("PROMPT$ "), "initial screen")
  assert.deepEqual(kernel.size, { cols: 80, rows: 24 })

  const combined = Buffer.concat([
    Buffer.from("ab"),
    Buffer.from([TERMINAL_DETACH_BYTE]),
    Buffer.from("SHOULD_NOT_SEND"),
    Buffer.from("\x1b[93;5u"),
  ])
  io.type(combined)
  assert.deepEqual(await done1, { reason: "detached" })
  assert.equal(kernel.typed.map((b) => b.toString()).join("|"), "ab")

  // 2. Refusal message containing OSC/BEL injection is sanitized before writing title
  const kernel2 = new FakeTerminalKernel()
  const io2 = new FakeTerminalIo()
  const done2 = attachRoomTerminal({
    send: async (request) => {
      const op = (request as { RoomTerminal: { operation: { operation: string } } }).RoomTerminal.operation.operation
      if (op === "input") {
        return {
          RoomTerminal: {
            result: {
              result: "input",
              input: { accepted: false, refusal: "denied\x07\x1b]2;evil\x07", driver: { state: "free" } },
            },
          },
        }
      }
      return kernel2.send(request)
    },
    target: { sessionId: "room" },
    terminal: kernel2.summary(),
    input: io2,
    output: io2,
  })
  await until(() => io2.text.includes("PROMPT$ "), "second screen")
  io2.type("z")
  await until(() => io2.written.some((chunk) => chunk.includes("denied")), "sanitized refusal title")
  const refusalTitles = io2.written.filter((chunk) => chunk.includes("denied"))
  assert.equal(refusalTitles.length, 1)
  // Exactly one BEL terminator at the very end, no embedded ESC/BEL
  assert.equal(refusalTitles[0]!.split("\x07").length - 1, 1)
  assert.ok(refusalTitles[0]!.startsWith("\x1b]2;") && refusalTitles[0]!.endsWith("\x07"))
  assert.ok(!refusalTitles[0]!.slice(4, -1).includes("\x1b"))
  io2.type(Buffer.from([TERMINAL_DETACH_BYTE]))
  assert.deepEqual(await done2, { reason: "detached" })

  // 3. Queued second key does not transmit after detach even when first stalled key resolves
  const kernel3 = new FakeTerminalKernel()
  const io3 = new FakeTerminalIo()
  let releaseFirst!: () => void
  let inputCalls = 0
  const done3 = attachRoomTerminal({
    send: async (request) => {
      const op = (request as { RoomTerminal: { operation: { operation: string } } }).RoomTerminal.operation.operation
      if (op === "input") {
        inputCalls += 1
        if (inputCalls === 1) {
          await new Promise<void>((resolve) => { releaseFirst = resolve })
        }
      }
      return kernel3.send(request)
    },
    target: { sessionId: "room" },
    terminal: kernel3.summary(),
    input: io3,
    output: io3,
  })
  await until(() => io3.text.includes("PROMPT$ "), "third screen")
  io3.type("a")
  await until(() => inputCalls === 1, "first key in flight")
  io3.type("b")
  io3.type(Buffer.from([TERMINAL_DETACH_BYTE]))
  assert.deepEqual(await done3, { reason: "detached" })
  releaseFirst()
  await new Promise((resolve) => setTimeout(resolve, 25))
  assert.equal(inputCalls, 1, "queued key must not be sent after detach once prior input resolves")

  // 4. Concurrent resize retry does not clobber read-loop retry wakeup on Ctrl-]
  const kernel4 = new FakeTerminalKernel()
  const io4 = new FakeTerminalIo()
  let failReadsAndResizes = false
  const done4 = attachRoomTerminal({
    send: async (request) => {
      const op = (request as { RoomTerminal: { operation: { operation: string } } }).RoomTerminal.operation.operation
      if (failReadsAndResizes && (op === "read_output" || op === "resize")) {
        throw new LocalIpcError("send", "lost", "connection_closed", true)
      }
      return kernel4.send(request)
    },
    target: { sessionId: "room" },
    terminal: kernel4.summary(),
    input: io4,
    output: io4,
  })
  await until(() => io4.text.includes("PROMPT$ "), "fourth screen")
  failReadsAndResizes = true
  io4.resizeTo(90, 30)
  await until(() => io4.written.some((chunk) => chunk.includes("reconnecting")), "entering retry")
  io4.type(Buffer.from([TERMINAL_DETACH_BYTE]))
  const result4 = await Promise.race([done4, new Promise<string>((resolve) => setTimeout(() => resolve("stuck"), 120))])
  assert.deepEqual(result4, { reason: "detached" })
})
