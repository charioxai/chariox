import assert from "node:assert/strict"
import test from "node:test"
import { chooseNotificationSource } from "./notification-source-reference.js"
import { parseProviderNamespaceCommand } from "./provider-namespace-command.js"
import { validateProviderNamespaceSubmit } from "./provider-namespace-submit-policy.js"
import { getToolActivityLabel } from "./provider-status.js"
import { nextQueuedPromptSelectionId, selectedQueuedPromptIndex } from "./queued-prompt-selection.js"

test("getToolActivityLabel avoids prototype lookup for Object.prototype keys", () => {
  assert.equal(typeof getToolActivityLabel("toString"), "string")
  assert.equal(getToolActivityLabel("apply_patch"), "patching")
  assert.equal(getToolActivityLabel("read"), "reading")
})

test("queued-prompt-selection guards non-finite/fractional deltas and non-array inputs", () => {
  const items = [{ promptId: "p1" }, { promptId: "p2" }]
  assert.equal(nextQueuedPromptSelectionId(items, "p1", Number.NaN), "p1")
  assert.equal(nextQueuedPromptSelectionId(items, "p1", Number.POSITIVE_INFINITY), "p1")
  assert.equal(nextQueuedPromptSelectionId(items, "p1", 1.9), "p2")
  assert.equal(selectedQueuedPromptIndex(null as unknown as typeof items, "p1"), -1)
})

test("provider-namespace parsing/policy and notification source parsing handle tabs, whitespace, and non-arrays", () => {
  const parsed = parseProviderNamespaceCommand("/codex\tstatus")
  assert.deepEqual(parsed, { raw: "/codex\tstatus", provider: "codex", forwardedCommand: "/status" })
  assert.equal(parseProviderNamespaceCommand(null as unknown as string), null)

  const blankCmd = validateProviderNamespaceSubmit({
    command: { raw: "/codex", provider: "codex", forwardedCommand: "   " },
    focusedProvider: "codex",
    workflowScreenShowing: false,
    pendingAttachmentCount: 0,
  })
  assert.equal(blankCmd.ok, false)

  const nanAttach = validateProviderNamespaceSubmit({
    command: { raw: "/codex status", provider: "codex", forwardedCommand: "/status" },
    focusedProvider: "codex",
    workflowScreenShowing: false,
    pendingAttachmentCount: Number.NaN,
  })
  assert.equal(nanAttach.ok, false)

  const blankApp = chooseNotificationSource(["app:  /  "], [])
  assert.equal("error" in blankApp, true)
  const missingSources = chooseNotificationSource(["unknown"], null as unknown as [])
  assert.equal("error" in missingSources, true)
})
