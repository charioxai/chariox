// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { phoneServiceStyles } from "./phone-service-styles.js"
import { ServiceSection } from "./service-section.js"
import { WorkflowSurface } from "./workflows/workflow-surfaces.js"

test("row 1869: phone ServiceSection row renders a trailing disclosure chevron so it reads as an actionable row, not an empty heading", async () => {
  const prevMatchMedia = window.matchMedia
  window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width: 700px"),
    media: query,
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia

  const host = document.createElement("div")
  host.className = "terminal-os"
  document.body.appendChild(host)
  const root = createRoot(host)
  try {
    await act(async () => {
      root.render(
        <ServiceSection label="External agent access">
          <p>No external agent holds access.</p>
        </ServiceSection>,
      )
    })
    const btn = host.querySelector<HTMLButtonElement>("button.phone-service-row")
    assert.ok(btn, "phone ServiceSection renders a disclosure button")
    assert.equal(btn.querySelector("span")?.textContent, "External agent access")
    assert.ok(btn.querySelector("svg.icon"), "phone ServiceSection button renders a trailing chevron icon")
    assert.match(phoneServiceStyles, /\.phone-service-row\s*\{[^}]*justify-content:\s*space-between/)
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
    window.matchMedia = prevMatchMedia
  }
})

test("row 2178: phone workflow run card portaled into phone-service-section matches stacking rules outside workflow-surface-page", async () => {
  const prevMatchMedia = window.matchMedia
  window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width: 700px"),
    media: query,
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia

  const host = document.createElement("div")
  host.className = "terminal-os"
  const shell = document.createElement("div")
  shell.className = "shell"
  host.appendChild(shell)
  document.body.appendChild(host)
  const root = createRoot(shell)
  try {
    await act(async () => {
      root.render(
        <WorkflowSurface
          surface="runs"
          roomId="room-1"
          controller={{} as never}
          run={() => {}}
          workflow={{ id: "wf-1", alias: "release", endpoints: [{ id: "ep-1", alias: "entry-1", entry_node_id: "n1" }] } as never}
          session={{
            id: "room-1",
            workflow_prompt_queues: [{ id: "q-019d8f7e-4c2b-7a91-b8f0-abcdef123456", workflow_id: "wf-1", alias: "priority" }],
            workflow_runs: [{
              id: "run-1",
              workflow_id: "wf-1",
              endpoint_id: "ep-1",
              runtime_instance_id: "workflow-instance-80ae40869e7aff7e4058e693eaf85e12",
              queue_ref: "q-019d8f7e-4c2b-7a91-b8f0-abcdef123456",
              workflow_revision: 3,
              status: "Completed",
              invocation_prompt: "Deploy nightly build",
              invocation_source: "manual",
              created_at_ms: 1700000000000,
              node_runs: [],
              failure_events: [],
            }, {
              id: "run-2",
              workflow_id: "wf-1",
              endpoint_id: "ep-1",
              runtime_instance_id: "workflow-instance-c412ab99deadbeef",
              queue_ref: "wf-1:default",
              workflow_revision: 3,
              status: "Stopped",
              invocation_prompt: "Fallback queue check",
              invocation_source: "manual",
              created_at_ms: 1699999000000,
              node_runs: [],
              failure_events: [],
            }],
          } as never}
        />,
      )
    })
    const buttons = [...shell.querySelectorAll<HTMLButtonElement>(".workflow-surface-page button.phone-service-row")]
    assert.equal(buttons.length, 2, "phone ServiceSection renders a disclosure row per run")
    await act(async () => { buttons[0]!.click() })

    const card = shell.querySelector<HTMLElement>(".phone-service-section article.workflow-run-card")
    assert.ok(card, "opened ServiceSection portals workflow-run-card into .terminal-os .shell")
    assert.equal(card.closest(".workflow-surface-page"), null, "portaled run card sits outside .workflow-surface-page")
    const facts = Object.fromEntries(
      [...card.querySelectorAll<HTMLElement>("dl > div")].map(row => [
        row.querySelector("dt")?.textContent ?? "",
        row.querySelector("dd")?.textContent ?? "",
      ]),
    )
    assert.equal(facts["Entry point"], "entry-1")
    assert.equal(facts["Instance"], "80ae4086", "workflow-instance-<hex> id is shortened to 8 distinguishing chars")
    assert.equal(card.querySelector<HTMLElement>("dl > div:nth-child(2) dd")?.getAttribute("title"), "workflow-instance-80ae40869e7aff7e4058e693eaf85e12")
    assert.equal(facts["Queue"], "priority", "queue_ref resolves to the queue's alias")
    const factRow = card.querySelector<HTMLElement>("dl > div")!
    const dt = card.querySelector<HTMLElement>("dt")!
    const dd = card.querySelector<HTMLElement>("dd")!

    const gridSelector = phoneServiceStyles.match(/^\s*([^{}\n]+\.workflow-run-card[^{}\n]*)\s*\{[^}]*display:\s*grid/m)?.[1]?.trim()
    const dtSelector = phoneServiceStyles.match(/^\s*([^{}\n]+\.workflow-run-card[^{}\n]*dt)\s*\{[^}]*overflow-wrap:\s*normal/m)?.[1]?.trim()
    const ddSelector = phoneServiceStyles.match(/^\s*([^{}\n]+\.workflow-run-card[^{}\n]*dd)\s*\{[^}]*overflow-wrap:\s*anywhere/m)?.[1]?.trim()
    assert.ok(gridSelector && dtSelector && ddSelector, "phoneServiceStyles defines stacking, dt, and dd rules for workflow-run-card")
    assert.equal(factRow.matches(gridSelector), true, `stacking rule "${gridSelector}" must match portaled dl > div`)
    assert.equal(dt.matches(dtSelector), true, `label rule "${dtSelector}" must match portaled dt`)
    assert.equal(dd.matches(ddSelector), true, `value rule "${ddSelector}" must match portaled dd`)

    // Open the second run to confirm `<workflowId>:default` strips the opaque workflow id prefix when no queue row matches.
    await act(async () => { buttons[1]!.click() })
    const cards = [...shell.querySelectorAll<HTMLElement>(".phone-service-section article.workflow-run-card")]
    const secondFacts = Object.fromEntries(
      [...cards[cards.length - 1]!.querySelectorAll<HTMLElement>("dl > div")].map(row => [
        row.querySelector("dt")?.textContent ?? "",
        row.querySelector("dd")?.textContent ?? "",
      ]),
    )
    assert.equal(secondFacts["Instance"], "c412ab99")
    assert.equal(secondFacts["Queue"], "default")
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
    window.matchMedia = prevMatchMedia
  }
})

test("row 2124: phone Settings back button leaves room for its focus outline so neither the left nor bottom edge clips it", () => {
  const backRule = phoneServiceStyles.match(/\.terminal-os \.settings-shell \[data-phone-page-back\] \{([^}]*)\}/)?.[1] ?? ""
  assert.ok(backRule, "expected .settings-shell [data-phone-page-back] rule")
  assert.match(backRule, /\bmargin:\s*var\(--density-pad-block\)\s+var\(--density-gap\);/, "back button keeps inset margin away from the left and bottom clip edges")
  assert.match(phoneServiceStyles, /\.settings-shell \[data-phone-page-back\]:focus-visible \{[^}]*outline-offset:\s*calc\(var\(--px\)\s*\*\s*-2\)/, "inset focus outline never clips outside the back button")
})
