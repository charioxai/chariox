import test from "node:test"
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import { getSessionUsageRequest } from "./ipc-recall-requests.js"
import { LOCAL_DAEMON_PROTOCOL_VERSION } from "./kernel-types.js"
import { formatSessionUsage } from "./usage-report.js"
test("MP-08 / MP-10 / MP-11: shared accounting request is bound to the current local protocol", () => {
  const protocol = JSON.parse(readFileSync(new URL("../../../fixtures/protocol-versions.json", import.meta.url), "utf8"))
  assert.equal(LOCAL_DAEMON_PROTOCOL_VERSION, protocol.local)
  assert.deepEqual(getSessionUsageRequest("s"), { GetSessionUsage: { session_id: "s" } })
})
test("MP-08 / MP-10 / MP-11: unavailable counters remain distinct from measured zero", () => {
  const usage = { input_tokens: null, cached_input_tokens: null, output_tokens: null, reasoning_tokens: null, cache_write: null, cache_write_5m: null, cache_write_1h: null }
  const text = formatSessionUsage({ session_id: "s", turns: [], agents: {}, delegation_trees: {}, total: { turns: 1, unavailable_turns: 1, usage } })
  assert.match(text, /input unavailable/); assert.doesNotMatch(text, /\$/)
})

test("MP-08 / MP-10 / MP-11: measured zero is printed as zero", () => {
  const usage = { input_tokens: 0, cached_input_tokens: 0, output_tokens: 0, reasoning_tokens: 0, cache_write: 0, cache_write_5m: 0, cache_write_1h: 0 }
  const text = formatSessionUsage({ session_id: "s", turns: [], agents: {}, delegation_trees: {}, total: { turns: 1, unavailable_turns: 0, usage } })
  assert.match(text, /input 0/)
  assert.match(text, /output 0/)
  assert.doesNotMatch(text, /(?:input|cached|output|reasoning) unavailable/)
})
