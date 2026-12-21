// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { KernelEventRecord } from "../platform/kernel-link.js"
import { PasskeyPromptRegistry, type PasskeyPopupState, type PasskeyPromptClient } from "./passkey-prompt-registry.js"

test("PasskeyPromptRegistry indexes prior prompts and closures in O(P + C) without quadratic scans", () => {
  const promptCount = 60
  const closureCount = 30
  const handlers = new Set<(event: KernelEventRecord) => void>()
  const notifications: string[] = []
  const client: PasskeyPromptClient = {
    localDaemonProtocolVersion: 1012,
    onKernelEvent: handler => { handlers.add(handler as (event: KernelEventRecord) => void); return () => { handlers.delete(handler as (event: KernelEventRecord) => void) } },
    onClose: () => () => {},
    send: async <T>(request: Record<string, unknown>): Promise<T> => {
      if ("GetDaemonHealth" in request) return { DaemonHealth: { now_ms: 1 } } as T
      return {} as T
    },
  }
  const makePrompts = () => Array.from({ length: promptCount }, (_, i) => ({
    kind: "critical_approval",
    session_id: `room-${i}`,
    interaction_id: `card-${i}`,
    title: `Approve ${i}`,
    message: `agent-${i} asks`,
    approve_choice_id: "approve",
    refuse_choice_id: "cancel",
    requested_at_ms: 100 + i,
    expires_at_ms: 9_999_999_999_999,
  }))
  const closures = Array.from({ length: closureCount }, (_, i) => ({
    session_id: `room-${promptCount - 1 - i}`,
    interaction_id: `card-${promptCount - 1 - i}`,
    kind: "critical_approval",
    expires_at_ms: 9_999_999_999_999,
    reason: "expired",
  }))

  let state: PasskeyPopupState = { entries: [], focus: null }
  const registry = new PasskeyPromptRegistry(next => { state = next }, () => false, { notify: msg => notifications.push(msg) })
  const release = registry.bind(client, "k1")
  try {
    for (const handler of handlers) {
      handler({ event: "passkey_prompts_changed", kernel_now_ms: 1, prompts: makePrompts() } as KernelEventRecord)
    }
    assert.equal(state.entries.length, promptCount)

    const originalFind = Array.prototype.find
    let findCalls = 0
    Array.prototype.find = function (this: unknown[], predicate: (value: unknown, index: number, obj: unknown[]) => unknown, thisArg?: unknown) {
      if (this.length >= promptCount) findCalls += 1
      return originalFind.call(this, predicate, thisArg)
    }
    try {
      for (const handler of handlers) {
        handler({ event: "passkey_prompts_changed", kernel_now_ms: 2, prompts: makePrompts(), closed: closures } as KernelEventRecord)
      }
    } finally {
      Array.prototype.find = originalFind
    }

    assert.equal(state.entries.length, promptCount)
    assert.equal(notifications.length, closureCount)
    assert.equal(findCalls, 0, `expected 0 O(P) Array.prototype.find scans during update/closures, got ${findCalls}`)
  } finally {
    release()
  }
})
