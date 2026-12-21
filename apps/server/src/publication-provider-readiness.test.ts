import assert from "node:assert/strict"
import test from "node:test"

import { providerCommand } from "./publication-provider-readiness.js"

test("providerCommand resolves CHARIOX_<PROVIDER>_BIN overrides for any registry provider", () => {
  const keys = [
    "CHARIOX_CODEX_BIN",
    "CHARIOX_CLAUDE_BIN",
    "CHARIOX_OPENCODE_BIN",
    "CHARIOX_ANTIGRAVITY_BIN",
    "CHARIOX_CLAUDE_P_BIN",
  ] as const
  const previous = Object.fromEntries(keys.map((key) => [key, process.env[key]]))
  try {
    for (const key of keys) delete process.env[key]
    assert.equal(providerCommand("codex"), "codex")
    assert.equal(providerCommand("claude"), "claude")
    assert.equal(providerCommand("opencode"), "opencode")
    assert.equal(providerCommand("antigravity"), "antigravity")

    process.env.CHARIOX_CODEX_BIN = "/opt/bin/codex"
    process.env.CHARIOX_CLAUDE_BIN = "/opt/bin/claude"
    process.env.CHARIOX_OPENCODE_BIN = "/opt/bin/opencode"
    process.env.CHARIOX_ANTIGRAVITY_BIN = "/opt/bin/antigravity"
    process.env.CHARIOX_CLAUDE_P_BIN = "/opt/bin/claude-p"

    assert.equal(providerCommand("codex"), "/opt/bin/codex")
    assert.equal(providerCommand("claude"), "/opt/bin/claude")
    assert.equal(providerCommand("opencode"), "/opt/bin/opencode")
    assert.equal(providerCommand("antigravity"), "/opt/bin/antigravity")
    assert.equal(providerCommand("claude-p"), "/opt/bin/claude-p")

    process.env.CHARIOX_ANTIGRAVITY_BIN = ""
    assert.equal(providerCommand("antigravity"), "antigravity")
  } finally {
    for (const key of keys) {
      if (previous[key] === undefined) delete process.env[key]
      else process.env[key] = previous[key]
    }
  }
})
