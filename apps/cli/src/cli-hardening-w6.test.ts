import assert from "node:assert/strict"
import { tmpdir } from "node:os"
import test from "node:test"

import type { CloudControlProfile } from "./cloud-control-auth.js"
import {
  DeploymentSetupRequestError,
  getDeploymentSetup,
  listDeploymentSetups,
} from "./deployed-workflow-setup-api.js"
import { expectVariant } from "./ipc-response.js"
import { extractClaudeNativePromptAttachments } from "./native-tui/claude-attachments.js"
import {
  hiddenInstructionsEnd,
  hiddenInstructionsStart,
  redactHiddenInstructionsFromJson,
} from "./native-tui/hidden-instructions.js"
import {
  extractOpenCodeSelection,
  extractPromptAttachments,
  extractPromptText,
} from "./native-tui/opencode-prompt.js"

test("claude-attachments ignores malformed @file:// mentions instead of crashing prompt extraction", () => {
  assert.deepEqual(
    extractClaudeNativePromptAttachments("check @file://remote-host/etc/passwd and @file:///bad%ZZ", tmpdir()),
    [],
  )
})

test("redactHiddenInstructionsFromJson handles circular objects without stack overflow while preserving DAG refs", () => {
  const shared = { text: `Hi ${hiddenInstructionsStart}secret${hiddenInstructionsEnd}` }
  const payload: Record<string, unknown> = { first: shared, second: shared }
  payload.self = payload

  const redacted = redactHiddenInstructionsFromJson(payload) as Record<string, unknown>
  assert.deepEqual(redacted.first, { text: "Hi " })
  assert.deepEqual(redacted.second, { text: "Hi " })
  assert.equal(redacted.self, "[Circular]")
  assert.doesNotThrow(() => JSON.stringify(redacted))
})

test("deployed-workflow-setup-api rejects blank setupId and non-JSON 200 responses cleanly", async () => {
  const profile = {
    apiUrl: "https://api.chariox.test",
    accountId: "acc-1",
    cloudSessionToken: "tok",
    authenticatedFetch: async () => new Response("<html>proxy error</html>", { status: 200 }),
  } as unknown as CloudControlProfile

  await assert.rejects(
    () => getDeploymentSetup(profile, "   "),
    /deployment setup ID is required/,
  )
  await assert.rejects(
    () => listDeploymentSetups(profile),
    (error: unknown) => error instanceof DeploymentSetupRequestError && /non-JSON HTTP 200/.test(error.message),
  )
})

test("opencode-prompt helpers tolerate null or non-object bodies without throwing TypeError", () => {
  assert.equal(extractPromptText(null as never), "")
  assert.deepEqual(extractPromptAttachments(null as never), [])
  assert.equal(extractOpenCodeSelection(null as never), null)
  assert.equal(extractPromptText([] as never), "")
})

test("expectVariant rejects prototype properties and Array responses", () => {
  assert.throws(
    () => expectVariant({} as never, "toString"),
    /unexpected response variant: expected toString/,
  )
  assert.throws(
    () => expectVariant([] as never, "length"),
    /unexpected response variant: expected length/,
  )
})
