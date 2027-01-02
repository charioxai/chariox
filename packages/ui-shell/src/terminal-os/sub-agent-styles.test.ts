// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { agentsPanelMoreStyles } from "./agents-panel/agents-panel-more-styles.js"
import { subAgentStyles } from "./sub-agent-styles.js"

const phoneBlocks = (css: string) => [...css.matchAll(/@media \(max-width: 700px\) \{([\s\S]*?)\n\}/g)].map(match => match[1]!).join("\n")

test("row 2708: phone sub-agent tree and Agents panel search-match rows meet 44px touch targets without :has()", () => {
  const subPhone = phoneBlocks(subAgentStyles)
  assert.ok(subPhone, "subAgentStyles defines a @media (max-width: 700px) block")
  assert.match(subPhone, /\.sub-agent-tree-open/, "covers .sub-agent-tree-open")
  assert.match(subPhone, /\.sub-agent-tree-toggle/, "covers .sub-agent-tree-toggle")
  assert.match(subPhone, /var\(--touch-target\)/, "uses --touch-target")
  assert.doesNotMatch(subPhone, /:has\(/, "subAgentStyles phone block uses no :has()")

  const matchPhone = phoneBlocks(agentsPanelMoreStyles)
  assert.ok(matchPhone, "agentsPanelMoreStyles defines a @media (max-width: 700px) block")
  assert.match(matchPhone, /\.agents-row-match/, "covers .agents-row-match")
  assert.match(matchPhone, /var\(--touch-target\)/, "uses --touch-target")
  assert.doesNotMatch(matchPhone, /:has\(/, "agentsPanelMoreStyles phone block uses no :has()")
})
