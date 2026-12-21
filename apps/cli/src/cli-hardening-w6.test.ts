import assert from "node:assert/strict"
import { tmpdir } from "node:os"
import { PassThrough } from "node:stream"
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
  createHiddenInstructionRedactor,
  createSseHiddenInstructionRedactor,
  proxyOpenCodeEventsForNativeTui,
} from "./native-tui/opencode-event-stream.js"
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

test("opencode-event-stream preserves split multi-byte UTF-8 across chunks and blocks protocol-relative SSRF", async () => {
  const frameBytes = Buffer.from('data: {"text":"🚀"}\n\n', "utf8")
  const splitAt = frameBytes.indexOf(0xf0) + 2

  for (const redactor of [createSseHiddenInstructionRedactor(), createHiddenInstructionRedactor()]) {
    const out: string[] = []
    const done = new Promise<string>((resolve, reject) => {
      redactor.on("data", (chunk: Buffer | string) => out.push(String(chunk)))
      redactor.on("error", reject)
      redactor.on("end", () => resolve(out.join("")))
    })
    redactor.write(frameBytes.subarray(0, splitAt))
    redactor.write(frameBytes.subarray(splitAt))
    redactor.end()
    const result = await done
    assert.equal(result, 'data: {"text":"🚀"}\n\n')
    assert.equal(result.includes("\uFFFD"), false)
  }

  const originalFetch = globalThis.fetch
  let fetched = false
  globalThis.fetch = (async () => {
    fetched = true
    throw new Error("fetch must not be called for cross-origin event URL")
  }) as typeof fetch
  let statusCode = 0
  let endedBody = ""
  const fakeResponse = Object.assign(new PassThrough(), {
    statusCode: 0,
    writeHead(code: number) { statusCode = code; return this },
    setHeader() {},
    end(chunk?: unknown) { if (chunk) endedBody += String(chunk); return this },
  })
  try {
    await proxyOpenCodeEventsForNativeTui(
      { url: "//attacker.example/event", method: "GET", headers: {} } as never,
      fakeResponse as never,
      "http://127.0.0.1:43993",
      { providerSessionId: null },
      () => {},
    )
    assert.equal(fetched, false)
    assert.equal(statusCode || fakeResponse.statusCode, 400)
    assert.match(endedBody, /Invalid/i)
  } finally {
    globalThis.fetch = originalFetch
  }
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
