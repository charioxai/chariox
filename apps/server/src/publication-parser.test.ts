import assert from "node:assert/strict"
import test from "node:test"
import { parseAndValidateRequest } from "./publication-parser.js"
import type { GatewayRequest, WorkflowPublicationConfig } from "./publication-types.js"
const publication = { publication_id:"p",session_id:"s",workflow_ref:"w",endpoint_ref:"e",input_schema: { type: "object", properties: { count: { type: "integer" }, urgent: { type: "boolean" } }, required: ["count", "urgent"], additionalProperties: false } } as WorkflowPublicationConfig
const request = (url: string) => ({ method: "GET", url, headers: {} }) as GatewayRequest

test("typed GET preserves prompt and query lexemes for kernel coercion", async () => {
  const data = await parseAndValidateRequest(request("/?prompt=triage&count=7&urgent=true"), publication)
  assert.deepEqual({ ...(data as object) }, { prompt: "triage", count: "7", urgent: "true" })
})
test("typed GET refuses ambiguous, unsafe and undeclared data", async () => {
  for (const query of ["count=01&urgent=true", "count=9007199254740992&urgent=true", "count=7&urgent=1", "count=7&count=8&urgent=true", "count=7&urgent=true&extra=x"]) {
    await assert.rejects(parseAndValidateRequest(request(`/?prompt=triage&${query}`), publication))
  }
})
test("oversized GET tells the caller to send POST", async () => {
  await assert.rejects(parseAndValidateRequest(request(`/?prompt=${"x".repeat(8192)}`), publication), /send POST/)
})

test("HTTP gate acceptance exposes status without owner replay state", async () => {
  const {forwardWorkflowResult}=await import("./publication-http-response.js")
  let status=0
  const result=forwardWorkflowResult({code:value=>{status=value},headers:()=>{}},publication,{accepted:true,gate_entry:{entry_id:"e",disposition:"ready",next_due_at_ms:1,deadline_ms:10,decisions:[{private:"private-business-state"}]} as unknown as import("@chariox/kernel-client").WorkflowGateEntry})
  assert.equal(status,202)
  assert.deepEqual(result,{accepted:true,gate_entry:{entry_id:"e",disposition:"ready",next_due_at_ms:1,deadline_ms:10}})
  assert.ok(!JSON.stringify(result).includes("private-business-state"))
})

test("publication parser guards own-property schema checks, finite numbers, optional regex groups, and bad percent-encoding", async () => {
  const { validateInput } = await import("./publication-parser.js")
  assert.throws(() => validateInput({}, { required: ["toString"] }), /missing required field toString/)
  assert.throws(() => validateInput(null, { required: ["id"] }), /expected object/)
  assert.throws(() => validateInput({ score: Number.NaN }, { properties: { score: { type: "number" } } }), /expected number/)
  assert.throws(() => validateInput({ score: Number.POSITIVE_INFINITY }, { properties: { score: { type: "number" } } }), /expected number/)

  const regexPub = {
    parser: { kind: "regex" as const, source: "path" as const, pattern: "^/items/(?<id>[^/]+)(?:/(?<tag>[^/]+))?$" },
  }
  const matched = await parseAndValidateRequest(
    { method: "POST", url: "/items/42", headers: {}, raw: null },
    regexPub,
  ) as Record<string, unknown>
  assert.equal(matched.id, "42")
  assert.equal(Object.hasOwn(matched, "tag"), false)
  await assert.rejects(
    parseAndValidateRequest({ method: "POST", url: "/items/%E0%A4%A", headers: {}, raw: null }, regexPub),
    /invalid percent-encoding/,
  )
  const templatePub = { parser: { kind: "path_template" as const, template: "/:item/:__proto__" } }
  const templated = await parseAndValidateRequest(
    { method: "POST", url: "/widget/safe", headers: {}, raw: null },
    templatePub,
  ) as Record<string, unknown>
  assert.equal(Object.getPrototypeOf(templated), null)
  assert.equal(templated.item, "widget")
  await assert.rejects(
    parseAndValidateRequest({ method: "POST", url: "/%ZZ/safe", headers: {}, raw: null }, templatePub),
    /invalid percent-encoding/,
  )
})

test("origin guard rejects invalid loopback ports, duplicate headers, null queries, and cross-site mutations", async () => {
  const { foreignRequestReason, invokesTrigger } = await import("@chariox/agent-trigger-gateway/origin-guard")
  const req = (overrides: Record<string, unknown>) => ({
    method: "GET",
    url: "/t/",
    headers: { host: "127.0.0.1:41000" },
    query: {},
    ...overrides,
  }) as never
  assert.equal(foreignRequestReason(req({ headers: { host: "127.0.0.1:0" } }), "/t/"), "foreign host")
  assert.equal(foreignRequestReason(req({ headers: { host: "127.0.0.1:70000" } }), "/t/"), "foreign host")
  assert.equal(foreignRequestReason(req({ headers: { host: ["127.0.0.1:41000", "evil.example"] } }), "/t/"), "foreign host")
  assert.equal(foreignRequestReason(req({ headers: { host: "127.0.0.1:41000", origin: ["http://127.0.0.1:41000", "https://evil.example"] } }), "/t/"), "foreign origin")
  assert.equal(foreignRequestReason(req({ method: "PUT", headers: { host: "127.0.0.1:41000", "sec-fetch-site": "cross-site", "sec-fetch-mode": "navigate" } }), "/t/"), "cross-site invocation")
  assert.equal(invokesTrigger(req({ method: "GET", url: "/t/?prompt=hi", query: null }), "/t/"), false)
  assert.equal(invokesTrigger(req({ method: "DELETE", url: "/t/" }), "/t/"), true)
})
