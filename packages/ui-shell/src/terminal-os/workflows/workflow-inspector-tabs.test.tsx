// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { workflowWorkbenchStyles } from "./workflow-workbench-styles.js"

test("Row 2486: sticky workflow inspector Configuration/Traces tabs use an opaque surface and mask the top scroll gap", () => {
  const host = document.createElement("div")
  host.className = "terminal-os"
  host.innerHTML = `<aside class="workflow-inspector"><div class="workflow-inspector-body"><nav class="workflow-settings-tabs" role="tablist"><button type="button" role="tab">Configuration</button><button type="button" role="tab">Traces</button></nav></div></aside>`
  document.body.appendChild(host)
  try {
    const tabs = host.querySelector<HTMLElement>(".workflow-settings-tabs")!
    const tabsRule = workflowWorkbenchStyles.match(/^\.terminal-os \.workflow-settings-tabs \{([^}]*)\}/m)?.[1] ?? ""
    assert.ok(tabsRule, "expected .terminal-os .workflow-settings-tabs rule")
    assert.doesNotMatch(tabsRule, /background:\s*color-mix\([^;]*transparent\)/, "sticky tabs must not use a transparent background that reveals scrolled controls underneath")
    assert.match(tabsRule, /background:\s*color-mix\([^;]*var\(--paper\)\)/, "sticky tabs must mix onto opaque var(--paper)")

    const maskMatch = workflowWorkbenchStyles.match(/^(\.terminal-os \.workflow-inspector-body > \.workflow-settings-tabs) \{([^}]*)\}/m)
    assert.ok(maskMatch, "expected top-gap scroll mask rule for sticky inspector tabs")
    assert.equal(tabs.matches(maskMatch[1]!), true, "top-gap mask selector must match rendered sticky inspector tabs")
    assert.match(maskMatch[2]!, /box-shadow:[^;]*var\(--paper\)/, "top-gap mask must paint opaque var(--paper) above sticky tabs")
  } finally {
    host.remove()
  }
})
