// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import {
  importExternalProviderAgentRequest,
} from "./agent-requests.js"

test("the external provider agent import request matches the kernel protocol", () => {
  assert.deepEqual(importExternalProviderAgentRequest("session-1", "external-1", { focus: false }), {
    ImportExternalProviderAgent: {
      session_id: "session-1",
      external_session_id: "external-1",
      alias: null,
      provider: null,
      model: null,
      effort: null,
      focus: false,
    },
  })
})
