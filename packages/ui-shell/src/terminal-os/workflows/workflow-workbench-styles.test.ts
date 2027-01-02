// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { responsibleStyles } from "../responsible-styles.js"
import { workflowWorkbenchStyles } from "./workflow-workbench-styles.js"

test("row 2716: phone Workflows workbench and Responsible picker controls meet 44px touch targets without :has()", () => {
  const responsiblePhone = /@media \(max-width: 700px\) \{([\s\S]*?)\n\}/.exec(responsibleStyles)?.[1]
  assert.ok(responsiblePhone, "responsibleStyles defines a @media (max-width: 700px) block")
  assert.match(responsiblePhone, /\.workflow-responsible-menu\s+\.nav-row/, "covers Responsible picker rows")
  assert.match(responsiblePhone, /\.workflow-responsible-row/, "covers Responsible trigger row")
  assert.doesNotMatch(responsiblePhone, /:has\(/, "responsibleStyles phone block uses no :has()")

  const workbenchOnly = workflowWorkbenchStyles.slice(0, workflowWorkbenchStyles.lastIndexOf(responsibleStyles))
  const workbenchPhone = /@media \(max-width: 700px\) \{([\s\S]*?)\n\}/.exec(workbenchOnly)?.[1]
  assert.ok(workbenchPhone, "workflowWorkbenchStyles defines a @media (max-width: 700px) block")
  assert.match(workbenchPhone, /\.workflow-canvas-add/, "covers canvas Add node button")
  assert.match(workbenchPhone, /\.workflow-code-page\s+footer/, "covers Code surface footer buttons")
  assert.match(workbenchPhone, /\.workflow-trigger-row/, "covers schedule/publication/run-again trigger row buttons")
  assert.match(workbenchPhone, /\.workflow-endpoint-weekdays/, "covers weekly schedule day chips")
  assert.match(workbenchPhone, /\.workflow-endpoint-advanced\s*>\s*summary/, "covers endpoint Advanced summary")
  assert.match(workbenchPhone, /\.workflow-node-schema-option\s+\.pane-action/, "covers schema delete icon button")
  assert.doesNotMatch(workbenchPhone, /:has\(/, "workflowWorkbenchStyles phone block uses no :has()")
})
