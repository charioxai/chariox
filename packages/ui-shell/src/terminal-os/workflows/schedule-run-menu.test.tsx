// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act, cleanup, render } from "@testing-library/react"
import { ScheduleTriggerFields } from "./endpoint-trigger.js"

test.afterEach(cleanup)

// UI-PROMPT-08: the Run menu keeps the new-UI prototype's wording (workflow-endpoint-state.js): "Hourly", not "Every hour".
test("UI-PROMPT-08: the schedule's Run menu reads Hourly, and Hourly runs at the top of every hour", async () => {
  const previews: Record<string, unknown>[] = []
  const pending: Promise<unknown>[] = []
  const { container } = render(<div className="terminal-os"><div className="shell">
    <ScheduleTriggerFields
      preview={async request => { previews.push(request); return { WorkflowSchedulePreviewed: { preview: { next_run_at_ms: [] } } } }}
      add={async () => undefined}
      run={action => { pending.push(action()) }}
    />
  </div></div>)
  const choices = () => [...container.querySelectorAll("[data-endpoint-menu='Run'] .agent-option-choice")].map(node => node.textContent)
  assert.deepEqual(choices(), ["Every minute", "Every 5 minutes", "Hourly", "Daily", "Weekdays", "Weekly", "Monthly", "Custom interval", "Advanced cron"])
  const hourly = [...container.querySelectorAll<HTMLButtonElement>("[data-endpoint-menu='Run'] .agent-option-choice")].find(node => node.textContent === "Hourly")
  assert.ok(hourly, "the Run menu offers Hourly")
  await act(async () => { hourly.click() })
  assert.equal(container.querySelector("[data-endpoint-menu='Run'] summary")?.textContent, "Hourly")
  const preview = [...container.querySelectorAll<HTMLButtonElement>("button")].find(node => node.textContent === "Preview")!
  await act(async () => { preview.click(); await Promise.allSettled(pending) })
  await Promise.all(pending)
  assert.equal(previews.length, 1)
  const trigger = (previews[0]!.PreviewWorkflowSchedule as { trigger: { kind: string; expression: string } }).trigger
  assert.deepEqual({ kind: trigger.kind, expression: trigger.expression }, { kind: "cron", expression: "0 0 * * * *" })
})
