import assert from "node:assert/strict"
import { mkdtemp, rm } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import test from "node:test"
import { CommandFailure } from "./agent-command-table.js"
import type { LocalIpcClient } from "./ipc.js"
import { withRegionScreenshot } from "./region-screenshot.js"
import { downloadRoomEnvironmentScreenshot } from "./room-screenshot-api.js"
import { attachSessionView, listSessions } from "./session-api.js"
import { getPromptInputHistory, getSessionHistoryOutline } from "./session-history-api.js"
import { runTerminalVerb, waitMsOf } from "./terminal-verbs.js"

test("withRegionScreenshot rejects zero dimensions, blank ids, and prototype-inherited responses", async () => {
  const noop = async () => {}
  const neverSend = async <T>(): Promise<T> => { throw new Error("should not send") }
  await assert.rejects(
    withRegionScreenshot({ args: ["room", "0", "0", "0", "10"], sessionId: "s", attachmentId: "a", send: neverSend, check: () => {}, attach: noop }),
    /Invalid capture coordinates/,
  )
  await assert.rejects(
    withRegionScreenshot({ args: ["tab", "   ", "0", "0", "1", "1"], sessionId: "s", attachmentId: "a", send: neverSend, check: () => {}, attach: noop }),
    /usage:/,
  )
  const inheritedState = Object.create({ RoomEnvironmentState: { environment: { runtime_generation: 1, viewport: { revision: 1, desktop_pixel_width: 100, desktop_pixel_height: 100 } } } })
  await assert.rejects(
    withRegionScreenshot({ args: ["room", "0", "0", "1", "1"], sessionId: "s", attachmentId: "a", send: async <T>() => inheritedState as T, check: () => {}, attach: noop }),
    /Room environment is unavailable/,
  )
})

test("downloadRoomEnvironmentScreenshot rejects prototype-inherited envelopes and NUL/backslash display names", async () => {
  const dir = await mkdtemp(join(tmpdir(), "chx-rm-shot-guard-"))
  try {
    const inherited = Object.create({
      RoomEnvironmentScreenshotCaptured: {
        artifact: { artifact_id: "a1", sha256: "a".repeat(64), size_bytes: 3, media_type: "image/png", display_name: "ok.png" },
      },
    })
    await assert.rejects(
      downloadRoomEnvironmentScreenshot({ sessionId: "s", attachmentId: "a", outputRoot: dir, send: async <T>() => inherited as T }),
      /malformed/,
    )
    await assert.rejects(
      downloadRoomEnvironmentScreenshot({
        sessionId: "s",
        attachmentId: "a",
        outputRoot: dir,
        send: async <T>() => ({
          RoomEnvironmentScreenshotCaptured: {
            artifact: { artifact_id: "a1", sha256: "a".repeat(64), size_bytes: 3, media_type: "image/png", display_name: "a\\b.png" },
          },
        }) as T,
      }),
      /metadata is invalid/,
    )
  } finally {
    await rm(dir, { recursive: true, force: true })
  }
})

test("session and history APIs reject non-array lists and invalid history limits", async () => {
  const badSessions = { send: async () => ({ SessionsListed: { sessions: "bad" } }) } as unknown as LocalIpcClient
  await assert.rejects(listSessions(badSessions), /unexpected sessions list/)

  const badView = {
    send: async () => ({ SessionViewAttached: { attachment: null, state: { SessionState: { session: null } }, history: {} } }),
  } as unknown as LocalIpcClient
  await assert.rejects(attachSessionView(badView, "s1", "c1"), /attachment malformed/)

  const badOutline = { send: async () => ({ SessionHistoryOutline: { agents: null } }) } as unknown as LocalIpcClient
  await assert.rejects(getSessionHistoryOutline(badOutline, "s1", ["a1"]), /unexpected session history outline/)

  const neverClient = { send: async () => { throw new Error("should not send") } } as unknown as LocalIpcClient
  await assert.rejects(getPromptInputHistory(neverClient, "s1", null, 0), /positive integer/)
  await assert.rejects(getPromptInputHistory(neverClient, "s1", null, Number.NaN), /positive integer/)
})

test("terminal verbs reject blank flags, non-decimal integers, and zero cols/rows", async () => {
  const neverSend = async () => { throw new Error("should not send") }
  assert.throws(() => waitMsOf("wait", { noEnter: false, timeout: "0x10" }), CommandFailure)
  assert.throws(() => waitMsOf("read", { noEnter: false, waitMs: "   " }), CommandFailure)
  await assert.rejects(runTerminalVerb("open", [], { noEnter: false, cols: "0" }, neverSend), (e: unknown) => e instanceof CommandFailure && e.code === "usage")
  await assert.rejects(runTerminalVerb("open", [], { noEnter: false, rows: "0" }, neverSend), (e: unknown) => e instanceof CommandFailure && e.code === "usage")
  await assert.rejects(runTerminalVerb("close", [], { noEnter: false, session: "s1", terminal: "   " }, neverSend), (e: unknown) => e instanceof CommandFailure && e.code === "usage")
  await assert.rejects(runTerminalVerb("open", [], { noEnter: false, directory: "   " }, neverSend), (e: unknown) => e instanceof CommandFailure && e.code === "usage")
})
