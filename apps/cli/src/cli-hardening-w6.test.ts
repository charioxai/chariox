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

test("opencode-event-stream keeps delivering SSE events when a transcript refresh times out", async () => {
  const originalFetch = globalThis.fetch
  const debugEvents: Array<{ label: string; payload: unknown }> = []
  let headerRefreshAborted = false
  let bodyRefreshAborted = false

  globalThis.fetch = (async (input: string | URL | Request, init?: RequestInit) => {
    const url = String(input)
    if (url.includes("/event")) {
      const encoder = new TextEncoder()
      const stream = new ReadableStream<Uint8Array>({
        start(controller) {
          controller.enqueue(encoder.encode('data: {"type":"session.idle","properties":{"sessionID":"sess-1"}}\n\n'))
          controller.enqueue(encoder.encode('data: {"type":"session.idle","properties":{"sessionID":"sess-2"}}\n\n'))
          controller.enqueue(encoder.encode('data: {"type":"message.delta","properties":{"text":"after-slow-refresh"}}\n\n'))
          controller.close()
        },
      })
      return new Response(stream, { status: 200, headers: { "content-type": "text/event-stream" } })
    }
    if (url.includes("/session/sess-1/message")) {
      return await new Promise<Response>((_resolve, reject) => {
        const fallback = setTimeout(() => {
          reject(new DOMException("The operation was aborted due to timeout", "TimeoutError"))
        }, 120)
        init?.signal?.addEventListener("abort", () => {
          headerRefreshAborted = true
          clearTimeout(fallback)
          reject(init.signal?.reason ?? new DOMException("The operation was aborted due to timeout", "TimeoutError"))
        }, { once: true })
      })
    }
    if (url.includes("/session/sess-2/message")) {
      const slowBody = new ReadableStream<Uint8Array>({
        start(controller) {
          const fallback = setTimeout(() => {
            controller.error(new DOMException("The operation was aborted due to timeout", "TimeoutError"))
          }, 120)
          init?.signal?.addEventListener("abort", () => {
            bodyRefreshAborted = true
            clearTimeout(fallback)
            controller.error(init.signal?.reason ?? new DOMException("The operation was aborted due to timeout", "TimeoutError"))
          }, { once: true })
        },
      })
      return new Response(slowBody, { status: 200, headers: { "content-type": "application/json" } })
    }
    throw new Error(`unexpected fetch url: ${url}`)
  }) as typeof fetch

  const written: string[] = []
  let ended = false
  const fakeResponse = Object.assign(new PassThrough(), {
    statusCode: 0,
    writeHead() { return this },
    setHeader() {},
    write(chunk: unknown) { written.push(String(chunk)); return true },
    end(chunk?: unknown) { if (chunk) written.push(String(chunk)); ended = true; return this },
  })
  try {
    await proxyOpenCodeEventsForNativeTui(
      { url: "/event", method: "GET", headers: {} } as never,
      fakeResponse as never,
      "http://127.0.0.1:43993",
      { providerSessionId: null },
      (label, payload) => { debugEvents.push({ label, payload }) },
      30,
    )
    const streamOutput = written.join("")
    assert.equal(ended, true)
    assert.equal(headerRefreshAborted, true, "slow refresh headers must be aborted by bounded timeout")
    assert.equal(bodyRefreshAborted, true, "slow refresh body read must be aborted by bounded timeout")
    assert.match(streamOutput, /"sessionID":"sess-1"/)
    assert.match(streamOutput, /"sessionID":"sess-2"/)
    assert.match(streamOutput, /"text":"after-slow-refresh"/, "stream must stay alive and deliver subsequent events after refresh timeout")
    assert.equal(
      debugEvents.filter((entry) => entry.label === "native_refresh_request_failed").length,
      2,
      "both timed-out refreshes must be logged via debug",
    )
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
