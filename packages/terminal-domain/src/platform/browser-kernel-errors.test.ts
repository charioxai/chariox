// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { recordedSessionStateReply } from "../kernel-wire/recorded-kernel-wire.fixture.js"
import { refusedByKernel, startPromptService, type KernelId, type KernelLink } from "../index.js"
import { BrowserKernelRequestError, transportLogLevel } from "@chariox/kernel-transport/browser-kernel-errors"

test("only an error the kernel answered with counts as a refusal; a timeout or a failure on the way does not", () => {
  assert.equal(refusedByKernel(new BrowserKernelRequestError({ code: "invalid_request", message: "room is archived" })), true)
  assert.equal(refusedByKernel(new BrowserKernelRequestError({ code: "local_transport_error", message: "link lost" })), false)
  assert.equal(refusedByKernel(new BrowserKernelRequestError({ code: "target_not_connected", message: "kernel is away" })), false)
  assert.equal(refusedByKernel(new BrowserKernelRequestError({ message: "no code" })), false)
  assert.equal(refusedByKernel(new Error("kernel request timed out")), false)
})

test("a warning that only reports an away kernel is logged at debug, any other warning keeps its level", () => {
  for (const message of [
    "target daemon is not connected to relay",
    "target daemon disconnected from relay",
    "kernel client closed",
    "kernel did not answer on the control socket",
    "Selected relay kernel target is not online; next: start or reconnect this kernel target",
  ]) assert.equal(transportLogLevel("warn", { message }), "debug", message)
  assert.equal(transportLogLevel("warn", { message: "relay handshake returned invalid JSON" }), "warn")
  assert.equal(transportLogLevel("warn", {}), "warn")
  assert.equal(transportLogLevel("warn", { message: "kernel request timed out" }), "warn", "a healthy request deadline still logs a failure")
  assert.equal(transportLogLevel("info", { message: "target daemon is not connected to relay" }), "info")
})

for (const code of ["transport_error", "steer_unconfirmed", "prompt_steer_event_unrecorded", "unknown_error", "prompt_steer_rejected"]) test(code === "prompt_steer_rejected" ? "Send now confirms a browser sudo-turn refusal leaves its exact prompt queued" : `Send now keeps browser ${code} unconfirmed without resending a held queue item`, async () => {
  let attempts = 0, confirmations = 0
  const error = new BrowserKernelRequestError({ code, message: code === "prompt_steer_rejected" ? "queued prompts cannot steer a human-authorized sudo turn" : "the worker may have taken the steer" })
  const kernelId = "k" as KernelId
  const room = recordedSessionStateReply({
    session: { id: "r", agents: [{ id: "a" }], prompt_states: { a: { active_prompt: { id: "running-now" }, queued_prompts: [{ id: "q", prompt: "q" }] } } },
  })
  const link: KernelLink = {
    kernelId, status: () => ({ state: "ready", protocol: 1017 }), onStatus: () => () => {}, onEvent: () => () => {},
    watchRoomList: async () => {}, watchResources: async () => [], watchSession: async () => {}, unwatchSession: async () => {}, close: async () => {},
    send: async <T>(request: Readonly<Record<string, unknown>>) => {
      if ("SteerQueuedPrompt" in request) { attempts++; throw error }
      if ("GetSessionState" in request) { confirmations++; return room as T }
      return {} as T
    },
  }
  const service = startPromptService(() => link, { held: () => ({ state: room, attachmentId: "view", stateReadOrder: 0 }), onChange: () => () => {} })
  try {
    const sending = service.sendQueued({ kernelId, sessionId: "r", agentId: "a" }, "q")
    if (code === "prompt_steer_rejected") {
      await sending
      assert.deepEqual(service.settingRefusals.get().map(row => [row.stays, row.field === "queue" && row.stays === "deferred" ? row.promptId : null]), [["deferred", "q"]])
      assert.equal(confirmations, 1, "the definitive refusal confirms the exact retained prompt")
    } else {
      await assert.rejects(sending, error)
      assert.deepEqual(service.settingRefusals.get().map(row => row.stays), ["steer"])
      assert.equal(confirmations, 1, "the machine is asked once, and a row it still holds cannot prove an uncertain delivery is queued")
    }
    assert.equal(attempts, 1, "the queue action is never resent")
  } finally { await service.close() }
})
