import assert from "node:assert/strict"
import test from "node:test"

import { createPromptStopController } from "./prompt-stop-controller.js"

test("request cancels the active prompt once and stays in flight until reset", async () => {
  let cancellationCount = 0
  let requestedAgentId: string | null = null
  const controller = createPromptStopController({
    getAttachment: () => ({ id: "attachment-1" }),
    getActivePrompt: () => ({ target_agent_id: "agent-1" }),
    getSessionId: () => "session-1",
    getFallbackStreamingAgentId: () => null,
    cancelActivePrompt: async (sessionId, attachmentId) => {
      assert.equal(sessionId, "session-1")
      assert.equal(attachmentId, "attachment-1")
      cancellationCount += 1
    },
    onCancellationRequested: (targetAgentId) => {
      requestedAgentId = targetAgentId
    },
    onCancellationFailed: () => {},
  })

  assert.equal(await controller.request(), true)
  assert.equal(await controller.request(), false)
  assert.equal(cancellationCount, 1)
  assert.equal(requestedAgentId, "agent-1")
  assert.equal(controller.isInFlight(), true)

  controller.reset()
  assert.equal(controller.isInFlight(), false)
})

test("request is idle without an active prompt or attachment", async () => {
  let cancellations = 0
  let attachment: { id: string } | null = null
  let activePrompt: { target_agent_id?: string | null } | null = {
    target_agent_id: "agent-1",
  }
  const controller = createPromptStopController({
    getAttachment: () => attachment,
    getActivePrompt: () => activePrompt,
    getSessionId: () => "session-1",
    getFallbackStreamingAgentId: () => null,
    cancelActivePrompt: async () => {
      cancellations += 1
    },
    onCancellationRequested: () => {},
    onCancellationFailed: () => {},
  })

  assert.equal(await controller.request(), false)
  attachment = { id: "attachment-1" }
  activePrompt = null
  assert.equal(await controller.request(), false)
  assert.equal(cancellations, 0)
})

test("request clears in-flight state and reports cancellation failures", async () => {
  let failure: unknown
  const controller = createPromptStopController({
    getAttachment: () => ({ id: "attachment-1" }),
    getActivePrompt: () => ({ target_agent_id: "agent-1" }),
    getSessionId: () => "session-1",
    getFallbackStreamingAgentId: () => null,
    cancelActivePrompt: async () => {
      throw new Error("cancel failed")
    },
    onCancellationRequested: () => {},
    onCancellationFailed: (error) => {
      failure = error
    },
  })

  assert.equal(await controller.request(), false)

  assert.match(failure instanceof Error ? failure.message : String(failure), /cancel failed/)
  assert.equal(controller.isInFlight(), false)
})

test("request falls back to the current streaming agent when active prompt target is missing", async () => {
  let requestedAgentId: string | null = null
  const controller = createPromptStopController({
    getAttachment: () => ({ id: "attachment-1" }),
    getActivePrompt: () => ({}),
    getSessionId: () => "session-1",
    getFallbackStreamingAgentId: () => "streaming-agent",
    cancelActivePrompt: async () => {},
    onCancellationRequested: (targetAgentId) => {
      requestedAgentId = targetAgentId
    },
    onCancellationFailed: () => {},
  })

  assert.equal(await controller.request(), true)

  assert.equal(requestedAgentId, "streaming-agent")
})

// MP-08 / MP-09 / MP-10 / MP-11 A10/G03: capture the same peer across cancellation I/O.
test("request preserves the selected peer when focus changes while cancellation is pending", async () => {
  let prompt = { target_agent_id: "peer" }
  let target: string | null | undefined
  let notified: string | null = null
  let release!: () => void
  const pending = new Promise<void>((resolve) => { release = resolve })
  const controller = createPromptStopController({
    getAttachment: () => ({ id: "terminal" }), getActivePrompt: () => prompt,
    getSessionId: () => "room", getFallbackStreamingAgentId: () => null,
    cancelActivePrompt: async (_room: string, _terminal: string, agent?: string | null) => {
      target = agent
      await pending
    },
    onCancellationRequested: (agent) => { notified = agent }, onCancellationFailed: () => {},
  })
  const requested = controller.request()
  prompt = { target_agent_id: "other" }
  release()
  assert.equal(await requested, true)
  assert.equal(target, "peer")
  assert.equal(notified, "peer")
})

// MP-08 / MP-09 / MP-10 / MP-11 G02: a parked task has no active provider prompt.
test("request stops parked work on the focused agent and preserves that target across I/O", async () => {
  let focused = "parked-peer"
  let target: string | null | undefined
  let notified: string | null = null
  let release!: () => void
  const pending = new Promise<void>((resolve) => { release = resolve })
  const controller = createPromptStopController({
    getAttachment: () => ({ id: "terminal" }), getActivePrompt: () => null,
    getSessionId: () => "room", getFallbackStreamingAgentId: () => "other-stream",
    getCancellableTaskAgentId: () => focused,
    cancelActivePrompt: async (_room, _terminal, agent) => { target = agent; await pending },
    onCancellationRequested: (agent) => { notified = agent }, onCancellationFailed: () => {},
  })
  const requested = controller.request()
  focused = "other-peer"
  assert.equal(await controller.request(), false)
  release()
  assert.equal(await requested, true)
  assert.equal(target, "parked-peer")
  assert.equal(notified, "parked-peer")
})

test("request reports when the focused agent has no work to stop", async () => {
  let idle = 0
  const controller = createPromptStopController({
    getAttachment: () => ({ id: "terminal" }), getActivePrompt: () => null,
    getSessionId: () => "room", getFallbackStreamingAgentId: () => "unrelated-stream",
    getCancellableTaskAgentId: () => null,
    onNothingToCancel: () => { idle += 1 },
    cancelActivePrompt: async () => { assert.fail("no work") },
    onCancellationRequested: () => {}, onCancellationFailed: () => {},
  })
  assert.equal(await controller.request(), false)
  assert.equal(idle, 1)
})

test("request ignores stale cancellation completion or failure after reset or Room switch", async () => {
  let rejectFirst!: (error: Error) => void
  let resolveSecond!: () => void
  let attempt = 0
  let sessionId = "room-1"
  const requested: Array<string | null> = []
  const failed: unknown[] = []

  const controller = createPromptStopController({
    getAttachment: () => ({ id: "att-1" }),
    getActivePrompt: () => ({ target_agent_id: `agent-${attempt}` }),
    getSessionId: () => sessionId,
    getFallbackStreamingAgentId: () => null,
    cancelActivePrompt: () => {
      attempt += 1
      if (attempt === 1) {
        return new Promise<void>((_, reject) => { rejectFirst = reject })
      }
      return new Promise<void>((resolve) => { resolveSecond = resolve })
    },
    onCancellationRequested: (id) => requested.push(id),
    onCancellationFailed: (err) => failed.push(err),
  })

  const first = controller.request()
  controller.reset()
  sessionId = "room-2"
  const second = controller.request()

  rejectFirst(new Error("stale failure"))
  assert.equal(await first, false)
  assert.equal(controller.isInFlight(), true)
  assert.deepEqual(failed, [])

  resolveSecond()
  assert.equal(await second, true)
  assert.deepEqual(requested, ["agent-1"])
})
