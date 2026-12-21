// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import {
  BrowserKernelEventDispatcher,
  kernelEventSessionId,
  type KernelEvent,
} from "./browser-kernel-events.js"

test("browser kernel event dispatcher emits until unsubscribed", () => {
  const dispatcher = new BrowserKernelEventDispatcher()
  const events: KernelEvent[] = []
  const unsubscribe = dispatcher.add((event) => events.push(event))

  assert.equal(dispatcher.hasHandlers, true)
  dispatcher.emit({ event: "heartbeat", session_id: "session-1" })
  unsubscribe()
  assert.equal(dispatcher.hasHandlers, false)
  dispatcher.emit({ event: "heartbeat", session_id: "session-2" })

  assert.deepEqual(events, [{ event: "heartbeat", session_id: "session-1" }])
})

test("browser kernel event dispatcher retries only failed consumers by relay identity", () => {
  const dispatcher = new BrowserKernelEventDispatcher()
  const owner = registeredOwner(dispatcher)
  let successfulConsumerCalls = 0
  let failingConsumerCalls = 0
  let fail = true
  dispatcher.add(() => {
    successfulConsumerCalls += 1
  })
  dispatcher.add(() => {
    failingConsumerCalls += 1
    if (fail) {
      throw new Error("consumer failed")
    }
  })
  const event = { event: "heartbeat", session_id: "session-1" } satisfies KernelEvent
  const context = {
    scope: "session",
    sessionId: "session-1",
    attachmentId: "attachment-1",
    eventId: 7,
  } as const

  assert.throws(() => dispatcher.emit(event, context, owner))
  assert.deepEqual([successfulConsumerCalls, failingConsumerCalls], [1, 1])

  fail = false
  dispatcher.emit(event, context, owner)
  assert.deepEqual([successfulConsumerCalls, failingConsumerCalls], [1, 2])
})

test("browser kernel event dispatcher retries a surviving failed consumer after another failed consumer is disposed", () => {
  const dispatcher = new BrowserKernelEventDispatcher()
  const owner = registeredOwner(dispatcher)
  let firstConsumerCalls = 0
  let secondConsumerCalls = 0
  let fail = true
  const disposeFirst = dispatcher.add(() => {
    firstConsumerCalls += 1
    if (fail) {
      throw new Error("first consumer failed")
    }
  })
  dispatcher.add(() => {
    secondConsumerCalls += 1
    if (fail) {
      throw new Error("second consumer failed")
    }
  })
  const event = { event: "heartbeat", session_id: "session-survivors" } satisfies KernelEvent
  const context = {
    scope: "session",
    sessionId: "session-survivors",
    attachmentId: "attachment-survivors",
    eventId: 1,
  } as const

  assert.throws(() => dispatcher.emit(event, context, owner))
  assert.deepEqual([firstConsumerCalls, secondConsumerCalls], [1, 1])

  disposeFirst()
  fail = false
  dispatcher.emit(event, context, owner)

  assert.deepEqual([firstConsumerCalls, secondConsumerCalls], [1, 2])
})

test("browser kernel event dispatcher isolates replay state by session identity", () => {
  const dispatcher = new BrowserKernelEventDispatcher()
  const sessionOneOwner = registeredOwner(dispatcher)
  const sessionTwoOwner = registeredOwner(dispatcher)
  const calls: string[] = []
  let failSessionOne = true
  dispatcher.add((_event, context) => {
    const sessionId = context?.sessionId ?? "missing"
    calls.push(sessionId)
    if (sessionId === "session-1" && failSessionOne) {
      throw new Error("session one consumer failed")
    }
  })
  const event = { event: "heartbeat", session_id: "session-1" } satisfies KernelEvent
  const sessionOne = {
    scope: "session",
    sessionId: "session-1",
    attachmentId: "attachment-1",
    eventId: 7,
  } as const
  const sessionTwo = {
    scope: "session",
    sessionId: "session-2",
    attachmentId: "attachment-2",
    eventId: 7,
  } as const

  assert.throws(() => dispatcher.emit(event, sessionOne, sessionOneOwner))
  dispatcher.emit({ event: "heartbeat", session_id: "session-2" }, sessionTwo, sessionTwoOwner)
  assert.deepEqual(calls, ["session-1", "session-2"])

  failSessionOne = false
  dispatcher.emit(event, sessionOne, sessionOneOwner)
  assert.deepEqual(calls, ["session-1", "session-2", "session-1"])
})

test("browser kernel event dispatcher retires disposed consumers without replaying to later subscribers", () => {
  const dispatcher = new BrowserKernelEventDispatcher()
  const owner = registeredOwner(dispatcher)
  let firstConsumerCalls = 0
  let failingConsumerCalls = 0
  let laterConsumerCalls = 0
  const disposeFirst = dispatcher.add(() => {
    firstConsumerCalls += 1
  })
  const disposeFailing = dispatcher.add(() => {
    failingConsumerCalls += 1
    throw new Error("consumer failed")
  })
  const event = { event: "heartbeat", session_id: "session-1" } satisfies KernelEvent
  const context = {
    scope: "session",
    sessionId: "session-1",
    attachmentId: "attachment-1",
    eventId: 7,
  } as const

  assert.throws(() => dispatcher.emit(event, context, owner))
  disposeFailing()
  const disposeLater = dispatcher.add(() => {
    laterConsumerCalls += 1
  })

  dispatcher.emit(event, context, owner)

  assert.deepEqual([firstConsumerCalls, failingConsumerCalls, laterConsumerCalls], [1, 1, 0])
  dispatcher.emit({ event: "heartbeat", session_id: "session-1" }, {
    scope: "session",
    sessionId: "session-1",
    attachmentId: "attachment-1",
    eventId: 8,
  }, owner)
  assert.deepEqual([firstConsumerCalls, failingConsumerCalls, laterConsumerCalls], [2, 1, 1])
  disposeFirst()
  disposeLater()
})

test("browser kernel event dispatcher bounds failed replay state per registered owner", () => {
  const dispatcher = new BrowserKernelEventDispatcher()
  const failedOwner = registeredOwner(dispatcher)
  const healthyOwner = registeredOwner(dispatcher)
  let calls = 0
  dispatcher.add((_event, context) => {
    calls += 1
    if (context?.sessionId !== "healthy-session") {
      throw new Error(`consumer failed for ${context?.sessionId ?? "missing"}`)
    }
  })

  for (let eventId = 1; eventId <= 64; eventId += 1) {
    const sessionId = `session-${eventId}`
    assert.throws(() => dispatcher.emit({ event: "heartbeat", session_id: sessionId }, {
      scope: "session",
      sessionId,
      attachmentId: `attachment-${eventId}`,
      eventId,
    }, failedOwner))
  }

  assert.throws(() => dispatcher.emit({ event: "heartbeat", session_id: "session-65" }, {
    scope: "session",
    sessionId: "session-65",
    attachmentId: "attachment-65",
    eventId: 65,
  }, failedOwner), /kernel event replay buffer full/)

  assert.doesNotThrow(() => dispatcher.emit({ event: "heartbeat", session_id: "healthy-session" }, {
    scope: "session",
    sessionId: "healthy-session",
    attachmentId: "healthy-attachment",
    eventId: 1,
  }, healthyOwner))
  assert.equal(calls, 65)
})

test("browser kernel event dispatcher caps adversarial distinct streams and recovers one retained failure", () => {
  const dispatcher = new BrowserKernelEventDispatcher()
  let calls = 0
  let fail = true
  const owners: object[] = []
  dispatcher.add((_event, context) => {
    calls += 1
    if (fail) {
      throw new Error(`consumer failed for ${context?.sessionId ?? "missing"}`)
    }
  })

  for (let eventId = 1; eventId <= 65; eventId += 1) {
    const sessionId = `adversarial-session-${eventId}`
    const owner = registeredOwner(dispatcher)
    owners.push(owner)
    assert.throws(() => dispatcher.emit({ event: "heartbeat", session_id: sessionId }, {
      scope: "session",
      sessionId,
      attachmentId: `attachment-${eventId}`,
      eventId,
    }, owner))
  }
  assert.equal(calls, 65)

  for (let eventId = 66; eventId <= 1_024; eventId += 1) {
    const sessionId = `adversarial-session-${eventId}`
    const owner = registeredOwner(dispatcher)
    owners.push(owner)
    assert.throws(() => dispatcher.emit({ event: "heartbeat", session_id: sessionId }, {
      scope: "session",
      sessionId,
      attachmentId: `attachment-${eventId}`,
      eventId,
    }, owner))
  }
  assert.equal(calls, 1_024)

  fail = false
  dispatcher.emit({ event: "heartbeat", session_id: "adversarial-session-1" }, {
    scope: "session",
    sessionId: "adversarial-session-1",
    attachmentId: "attachment-1",
    eventId: 1,
  }, owners[0])
  assert.equal(calls, 1_025)

  dispatcher.emit({ event: "heartbeat", session_id: "adversarial-session-66" }, {
    scope: "session",
    sessionId: "adversarial-session-66",
    attachmentId: "attachment-66",
    eventId: 66,
  }, owners[65])
  assert.equal(calls, 1_026)

  const healthyOwner = registeredOwner(dispatcher)
  dispatcher.emit({ event: "heartbeat", session_id: "healthy-after-recovery" }, {
    scope: "session",
    sessionId: "healthy-after-recovery",
    attachmentId: "healthy-after-recovery",
    eventId: 1,
  }, healthyOwner)
  assert.equal(calls, 1_027)

  for (const owner of owners) {
    dispatcher.unregisterOwner(owner)
  }
  dispatcher.unregisterOwner(healthyOwner)
  assert.throws(() => dispatcher.emit({ event: "heartbeat", session_id: "adversarial-session-1" }, {
    scope: "session",
    sessionId: "adversarial-session-1",
    attachmentId: "attachment-1",
    eventId: 1,
  }, owners[0]), /kernel event owner not registered/)
  assert.equal(calls, 1_027)
})

test("browser kernel event dispatcher retires all pending state for a disposed consumer after source replay", () => {
  const dispatcher = new BrowserKernelEventDispatcher()
  const owner = registeredOwner(dispatcher)
  let completedConsumerCalls = 0
  let failingConsumerCalls = 0
  let laterConsumerCalls = 0
  const disposeCompleted = dispatcher.add(() => {
    completedConsumerCalls += 1
  })
  const disposeFailing = dispatcher.add(() => {
    failingConsumerCalls += 1
    throw new Error("consumer failed")
  })

  for (let eventId = 1; eventId <= 64; eventId += 1) {
    const sessionId = `disposed-session-${eventId}`
    assert.throws(() => dispatcher.emit({ event: "heartbeat", session_id: sessionId }, {
      scope: "session",
      sessionId,
      attachmentId: `attachment-${eventId}`,
      eventId,
    }, owner))
  }
  assert.deepEqual([completedConsumerCalls, failingConsumerCalls], [64, 64])

  disposeFailing()
  const disposeLater = dispatcher.add(() => {
    laterConsumerCalls += 1
  })

  for (let eventId = 1; eventId <= 64; eventId += 1) {
    const sessionId = `disposed-session-${eventId}`
    dispatcher.emit({ event: "heartbeat", session_id: sessionId }, {
      scope: "session",
      sessionId,
      attachmentId: `attachment-${eventId}`,
      eventId,
    }, owner)
  }
  assert.deepEqual([completedConsumerCalls, failingConsumerCalls, laterConsumerCalls], [64, 64, 0])

  dispatcher.emit({ event: "heartbeat", session_id: "healthy-after-dispose" }, {
    scope: "session",
    sessionId: "healthy-after-dispose",
    attachmentId: "healthy-after-dispose",
    eventId: 1,
  }, owner)
  assert.deepEqual([completedConsumerCalls, failingConsumerCalls, laterConsumerCalls], [65, 64, 1])

  disposeCompleted()
  disposeLater()
})

test("browser kernel event dispatcher keeps a healthy stream live when failed streams fill replay capacity", () => {
  const dispatcher = new BrowserKernelEventDispatcher()
  let failFailedStreams = true
  const failedOwners: object[] = []
  const completedConsumerEvents: string[] = []
  const failingConsumerEvents: string[] = []
  dispatcher.add((_event, context) => {
    completedConsumerEvents.push(`${context?.sessionId}:${context?.eventId}`)
  })
  dispatcher.add((_event, context) => {
    const sessionId = context?.sessionId ?? "missing"
    failingConsumerEvents.push(`${sessionId}:${context?.eventId}`)
    if (sessionId.startsWith("failed-session-") && failFailedStreams) {
      throw new Error("failed stream consumer")
    }
  })

  for (let eventId = 1; eventId <= 64; eventId += 1) {
    const sessionId = `failed-session-${eventId}`
    const owner = registeredOwner(dispatcher)
    failedOwners.push(owner)
    assert.throws(() => dispatcher.emit({ event: "heartbeat", session_id: sessionId }, {
      scope: "session",
      sessionId,
      attachmentId: `attachment-${eventId}`,
      eventId,
    }, owner))
  }

  const healthyOwner = registeredOwner(dispatcher)
  assert.doesNotThrow(() => dispatcher.emit({ event: "heartbeat", session_id: "healthy-session" }, {
    scope: "session",
    sessionId: "healthy-session",
    attachmentId: "healthy-attachment",
    eventId: 65,
  }, healthyOwner))
  assert.equal(completedConsumerEvents.filter((value) => value === "healthy-session:65").length, 1)
  assert.equal(failingConsumerEvents.filter((value) => value === "healthy-session:65").length, 1)

  assert.throws(() => dispatcher.emit({ event: "heartbeat", session_id: "failed-session-1" }, {
    scope: "session",
    sessionId: "failed-session-1",
    attachmentId: "attachment-1",
    eventId: 2,
  }, failedOwners[0]), /kernel event replay pending/)
  assert.equal(completedConsumerEvents.filter((value) => value === "failed-session-1:2").length, 0)

  failFailedStreams = false
  dispatcher.emit({ event: "heartbeat", session_id: "failed-session-1" }, {
    scope: "session",
    sessionId: "failed-session-1",
    attachmentId: "attachment-1",
    eventId: 1,
  }, failedOwners[0])
  assert.equal(completedConsumerEvents.filter((value) => value === "failed-session-1:1").length, 1)
  assert.equal(failingConsumerEvents.filter((value) => value === "failed-session-1:1").length, 2)

  dispatcher.emit({ event: "heartbeat", session_id: "failed-session-1" }, {
    scope: "session",
    sessionId: "failed-session-1",
    attachmentId: "attachment-1",
    eventId: 2,
  }, failedOwners[0])
  assert.equal(completedConsumerEvents.filter((value) => value === "failed-session-1:2").length, 1)
  assert.equal(failingConsumerEvents.filter((value) => value === "failed-session-1:2").length, 1)
})

test("browser kernel event dispatcher keeps the next healthy owner live after 65 failed owners", () => {
  const dispatcher = new BrowserKernelEventDispatcher()
  let calls = 0
  const failedOwners: object[] = []
  dispatcher.add((_event, context) => {
    calls += 1
    if (context?.sessionId !== "healthy-after-spare-admission") {
      throw new Error("failed stream consumer")
    }
  })

  for (let eventId = 1; eventId <= 65; eventId += 1) {
    const sessionId = `failed-before-healthy-${eventId}`
    const owner = registeredOwner(dispatcher)
    failedOwners.push(owner)
    assert.throws(() => dispatcher.emit({ event: "heartbeat", session_id: sessionId }, {
      scope: "session",
      sessionId,
      attachmentId: `attachment-${eventId}`,
      eventId,
    }, owner))
  }
  assert.equal(calls, 65)

  const healthyOwner = registeredOwner(dispatcher)
  assert.doesNotThrow(() => dispatcher.emit({ event: "heartbeat", session_id: "healthy-after-spare-admission" }, {
    scope: "session",
    sessionId: "healthy-after-spare-admission",
    attachmentId: "healthy-after-spare-admission",
    eventId: 66,
  }, healthyOwner))
  assert.equal(calls, 66)
})

test("kernel event session identity reads direct and snapshot session ids", () => {
  assert.equal(kernelEventSessionId({ event: "heartbeat", session_id: "session-1" }), "session-1")
  assert.equal(kernelEventSessionId({
    event: "session_snapshot",
    session: { id: "session-2" },
    provider_run: null,
    agent_activity: {},
  }), "session-2")
  assert.equal(kernelEventSessionId({ event: "terminal_output", records: [] }), null)
  assert.equal(kernelEventSessionId({ event: "heartbeat", session_id: "   " }), null)
})

function registeredOwner(dispatcher: BrowserKernelEventDispatcher): object {
  const owner = {}
  dispatcher.registerOwner(owner)
  return owner
}
