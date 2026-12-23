// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { agentsSearchResource, type AgentSearchHit } from "./agents-search.js"

test("agentsSearchResource.merge preserves exact array reference when search hits are unchanged", () => {
  const previous: readonly AgentSearchHit[] = [
    { room_id: "r-1", agent_id: "a-1", sequence: 10, timestamp_ms: 1_000, line: "hello world" },
    { room_id: "r-1", agent_id: "a-2", sequence: 11, timestamp_ms: 2_000, line: "second hit" },
  ]
  const incoming: readonly AgentSearchHit[] = [
    { room_id: "r-1", agent_id: "a-1", sequence: 10, timestamp_ms: 1_000, line: "hello world" },
    { room_id: "r-1", agent_id: "a-2", sequence: 11, timestamp_ms: 2_000, line: "second hit" },
  ]
  const merged = agentsSearchResource.merge(previous, incoming)
  assert.equal(merged === previous, true, "unchanged search hits must preserve the previous array reference")
})
