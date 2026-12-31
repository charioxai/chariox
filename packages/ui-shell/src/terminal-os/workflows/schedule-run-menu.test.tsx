// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act, cleanup, render } from "@testing-library/react"
import { ScheduleTriggerFields } from "./endpoint-trigger.js"
import type { WorkflowScheduleTrigger } from "@chariox/terminal-domain"

test.afterEach(cleanup)

test("UI-PROMPT-08: the schedule's Run menu offers Every hour, and Every hour runs at the top of every hour", async () => {
  const previews: WorkflowScheduleTrigger[] = []
  const pending: Promise<unknown>[] = []
  const { container } = render(<div className="terminal-os"><div className="shell">
    <ScheduleTriggerFields
      preview={async trigger => { previews.push(trigger); return { WorkflowSchedulePreviewed: { preview: { next_run_at_ms: [] } } } }}
      add={async () => undefined}
      run={action => { pending.push(action()) }}
    />
  </div></div>)
  const choices = () => [...container.querySelectorAll("[data-endpoint-menu='Run'] .agent-option-choice")].map(node => node.textContent)
  assert.deepEqual(choices(), ["Every minute", "Every 5 minutes", "Every hour", "Daily", "Weekdays", "Weekly", "Monthly", "Custom interval", "Advanced cron"])
  const everyHour = [...container.querySelectorAll<HTMLButtonElement>("[data-endpoint-menu='Run'] .agent-option-choice")].find(node => node.textContent === "Every hour")
  assert.ok(everyHour, "the Run menu offers Every hour")
  await act(async () => { everyHour.click() })
  assert.equal(container.querySelector("[data-endpoint-menu='Run'] summary")?.textContent, "Every hour")
  const preview = [...container.querySelectorAll<HTMLButtonElement>("button")].find(node => node.textContent === "Preview")!
  await act(async () => { preview.click(); await Promise.allSettled(pending) })
  await Promise.all(pending)
  assert.equal(previews.length, 1)
  const trigger = previews[0]!
  assert.equal(trigger.kind, "cron")
  assert.deepEqual({ kind: trigger.kind, expression: trigger.expression }, { kind: "cron", expression: "0 0 * * * *" })
})
