import test from "node:test"
import assert from "node:assert/strict"
import {readAgainMs, VisitorPages} from "@chariox/agent-trigger-gateway/visitor-pages"

// Row 2091: what a public page asks the machine for, always as one visitor.
const address = {session_id: "session", trigger_id: "trigger"}
const empty = {agent_id: "agent", agent_alias: "Guide", online: true, enabled: true, takes_visitors: true, turns: [], next_before: null}

function fixture(kept: string | null = null) {
  const asked: Array<[string, Record<string, unknown>]> = []
  let invocation: object = {status: "accepted", outcome: "queued"}, resendAnswer: object = {}, picture: object | undefined, stored = kept
  const answer = (how: string) => async (build: (at: typeof address) => Record<string, unknown>) => {
    const request = build(address);asked.push([how, request])
    const kind = Object.keys(request)[0]!
    return ({OpenAgentTriggerVisitor: {AgentTriggerVisitorOpened: {visitor: "visitor-1"}}, ReadAgentTriggerTranscript: {AgentTriggerTranscript: {page: empty}},
      InvokeAgentTrigger: {AgentTriggerInvoked: {invocation}}, ReadAgentTriggerPicture: {WorkspaceFileContent: {content: picture}}, ResendTriggerDelivery: resendAnswer} as Record<string, object>)[kind]
  }
  const pages = new VisitorPages({read: answer("read"), send: answer("send")} as never, {get: () => stored, set: value => {stored = value}})
  return {pages, asked, stored: () => stored, invocationIs: (value: object) => {invocation = value}, resendIs: (value: object) => {resendAnswer = value}, pictureIs: (bytes: Buffer, more = {}) => {picture = {content_base64: bytes.toString("base64"), size_bytes: bytes.length, ...more}}}
}

test("row 2091: every request names the visitor the machine gave, asked for once and kept", async () => {
  const f = fixture()
  const page = await f.pages.newest()
  assert.equal(page.alias, "Guide");assert.equal(f.stored(), "visitor-1")
  await f.pages.earlier(7);await f.pages.resend("prompt")
  assert.equal(await f.pages.send("hello"), "queued")
  assert.deepEqual(f.asked, [
    ["read", {OpenAgentTriggerVisitor: address}],
    ["read", {ReadAgentTriggerTranscript: {...address, visitor: "visitor-1"}}],
    ["read", {ReadAgentTriggerTranscript: {...address, visitor: "visitor-1", before: 7}}],
    ["send", {ResendTriggerDelivery: {session_id: "session", prompt_id: "prompt", visitor: "visitor-1"}}],
    ["send", {InvokeAgentTrigger: {...address, input: {prompt: "hello"}, visitor: "visitor-1"}}],
  ])
})

test("row 2091: a kept value is shown to the machine, whose answer counts", async () => {
  const f = fixture("made-up")
  await f.pages.newest()
  assert.deepEqual(f.asked[0], ["read", {OpenAgentTriggerVisitor: {...address, visitor: "made-up"}}])
  assert.equal((f.asked[1]![1].ReadAgentTriggerTranscript as {visitor: string}).visitor, "visitor-1");assert.equal(f.stored(), "visitor-1")
})

test("row 2091: a refused message says why in a sentence", async () => {
  const f = fixture()
  for (const [status, words] of [["limit_reached", "This page takes no more messages today."], ["offline", "Agent offline."], ["visitors_refused", "This page takes no messages."]]) {
    f.invocationIs({status})
    await assert.rejects(f.pages.send("hello"), {message: words})
  }
})

test("row 2091: a refused resend throws the refusal sentence instead of reporting sent", async () => {
  const f = fixture()
  for (const [status, words] of [["limit_reached", "This page takes no more messages today."], ["busy", "Agent busy; retry shortly."]]) {
    f.resendIs({AgentTriggerInvoked: {invocation: {status}}})
    await assert.rejects(f.pages.resend("prompt"), {message: words})
  }
  f.resendIs({AgentTriggerInvoked: {invocation: {status: "accepted", outcome: "queued"}}})
  await f.pages.resend("prompt")
})

test("row 2091: only a picture by its first bytes is shown", async () => {
  const f = fixture(), png = Buffer.from("89504e470d0a1a0a0000000d49484452", "hex")
  assert.equal(await f.pages.picture("prompt", 0), null, "missing")
  f.pictureIs(png)
  const blob = await f.pages.picture("prompt", 0)
  assert.equal(blob?.type, "image/png");assert.deepEqual(Buffer.from(await blob!.arrayBuffer()), png)
  f.pictureIs(Buffer.from("<svg onload=alert(1)></svg>"));assert.equal(await f.pages.picture("prompt", 0), null)
  f.pictureIs(png, {truncated: true});assert.equal(await f.pages.picture("prompt", 0), null)
  f.pictureIs(png, {size_bytes: 9 * 1024 * 1024});assert.equal(await f.pages.picture("prompt", 0), null)
})

test("row 2091: the page asks often only while an answer is on its way", () => {
  assert.deepEqual((["waiting", "working", "idle", "unreachable"] as const).map(readAgainMs), [1_000, 1_000, 10_000, 15_000])
})
