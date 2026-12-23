import assert from "node:assert/strict"
import test from "node:test"
import { forwardWorkflowResult } from "./publication-http-response.js"
import type { WorkflowInvocationResult, WorkflowPublicationConfig } from "./publication-types.js"

const publication = {
  publication_id: "p",
  session_id: "s",
  workflow_ref: "w",
  endpoint_ref: "e",
} as WorkflowPublicationConfig

function invokeWithFinalOutput(text: string) {
  let code = 0
  let sentHeaders: Record<string, string> | null = null
  const result: WorkflowInvocationResult = {
    accepted: true,
    workflow_run: {
      id: "run-1",
      status: "completed",
      final_output: { message: text },
    },
  } as unknown as WorkflowInvocationResult
  const body = forwardWorkflowResult(
    {
      code: (value) => { code = value },
      headers: (value) => { sentHeaders = value },
    },
    publication,
    result,
  )
  return { code, sentHeaders, body }
}

test("forwardWorkflowResult forwards valid http_response envelopes with defaults and custom headers", () => {
  const defaulted = invokeWithFinalOutput(JSON.stringify({ kind: "http_response", body: "ok" }))
  assert.equal(defaulted.code, 200)
  assert.deepEqual(defaulted.sentHeaders, {})
  assert.equal(defaulted.body, "ok")

  const custom = invokeWithFinalOutput(JSON.stringify({
    kind: "http_response",
    status: 201,
    headers: { "content-type": "text/plain", "x-request-id": "req-1" },
    body: "created",
  }))
  assert.equal(custom.code, 201)
  assert.deepEqual(custom.sentHeaders, { "content-type": "text/plain", "x-request-id": "req-1" })
  assert.equal(custom.body, "created")
})

test("forwardWorkflowResult rejects malformed http_response roots, invalid status codes, and CRLF or non-string headers", () => {
  const invalidPayloads = [
    "null",
    "[]",
    JSON.stringify({ kind: "http_response", status: 99, body: "low" }),
    JSON.stringify({ kind: "http_response", status: 600, body: "high" }),
    JSON.stringify({ kind: "http_response", status: 200.5, body: "float" }),
    JSON.stringify({ kind: "http_response", status: "200", body: "string" }),
    JSON.stringify({ kind: "http_response", status: null, body: "null" }),
    JSON.stringify({ kind: "http_response", headers: null, body: "null-headers" }),
    JSON.stringify({ kind: "http_response", headers: [], body: "array-headers" }),
    JSON.stringify({ kind: "http_response", headers: { "x-num": 123 }, body: "num-header" }),
    JSON.stringify({ kind: "http_response", headers: { "bad header": "ok" }, body: "space-name" }),
    JSON.stringify({ kind: "http_response", headers: { "x-bad:name": "ok" }, body: "colon-name" }),
    JSON.stringify({ kind: "http_response", headers: { "x-ok": "line1\r\nSet-Cookie: evil=1" }, body: "crlf-value" }),
    JSON.stringify({ kind: "http_response", headers: { "x-ok": "null\0byte" }, body: "nul-value" }),
  ]

  for (const payload of invalidPayloads) {
    const out = invokeWithFinalOutput(payload)
    assert.equal(out.code, 200, `expected fallback 200 for ${payload}`)
    assert.equal(out.sentHeaders, null, `expected transport headers not forwarded for ${payload}`)
    assert.equal((out.body as { accepted?: boolean }).accepted, true)
  }
})
