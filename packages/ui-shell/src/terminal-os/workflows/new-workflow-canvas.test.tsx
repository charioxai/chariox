// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1600: Empty Workflows page shows one short plain line (no explaining box) plus Choose Room button at >= 44 px on phone.
import "../test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { NewWorkflowCanvas } from "./new-workflow-canvas.js"
import { workflowStyles } from "./workflow-styles.js"

test("row 1600: empty Workflows page shows one plain muted line and a Choose Room button without an explaining box", async t => {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })

  await act(async () => {
    root.render(<NewWorkflowCanvas kernels={[]} create={async () => {}} newRoom={() => {}} />)
  })

  const empty = host.querySelector("[data-new-workflow-empty]")
  assert.ok(empty, "must render one plain line explaining the first step")
  assert.equal(empty.tagName, "P", "plain paragraph line, not a boxed card")
  assert.match(empty.textContent ?? "", /Choose a Room to start a workflow\./)

  const btn = host.querySelector<HTMLButtonElement>("[data-new-workflow-room]")
  assert.ok(btn, "Choose Room trigger must be rendered")
  assert.match(btn.textContent ?? "", /Choose Room/)

  assert.match(workflowStyles, /\.new-workflow-empty\s*\{\s*margin:\s*0;\s*color:\s*var\(--muted\);\s*\}/, "no box, border or background on empty line")
  assert.match(workflowStyles, /@media\s*\(max-width:\s*700px\)\s*\{\s*\.terminal-os\s+\[data-new-workflow-room\]\s*\{[^}]*min-height:\s*var\(--touch-target\)/, "phone Choose Room button reaches 44px touch target")
})
