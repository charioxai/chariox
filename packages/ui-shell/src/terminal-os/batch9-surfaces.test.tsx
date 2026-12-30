// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Batch 9 (#61-#63): quiet Agents Panel loading, shared overview backdrop, PhoneFiles delayed loading mark, and phone call banner/SIM 44px touch targets.
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { cleanup, render } from "@testing-library/react"
import { isAssistantsLoading, type KernelConnectivity, type KernelId, type KernelsState } from "@chariox/terminal-domain"
import { AssistantsMenuSection } from "./agents-panel/agents-panel-parts.js"
import { overviewStyles } from "./overview-styles.js"
import { workflowStyles } from "./workflows/workflow-styles.js"
import { personCallBannerStyles } from "./programs/phone/person-call-banner.js"
import { incomingCallStyles } from "./programs/phone/incoming-call-surface.js"
import { PhoneFiles } from "./programs/files/phone-files.js"
import { simUnlockStyles } from "./sim-unlock-sheet.js"

test.afterEach(cleanup)

function kernelsWith(entries: readonly (readonly [string, KernelConnectivity])[]): KernelsState {
  const order = entries.map(([id]) => id as KernelId)
  const byId = Object.fromEntries(entries.map(([id, connectivity]) => [id, { id, name: id, connectivity }]))
  return { order, byId } as unknown as KernelsState
}

test("isAssistantsLoading waits only for machines that can answer and excludes needs-update and reconnecting", () => {
  const connected = kernelsWith([["k1", { state: "connected", protocol: 1051 }]])
  assert.equal(isAssistantsLoading(connected, {}, 0), true, "unanswered connected machine is loading")
  assert.equal(isAssistantsLoading(connected, { k1: [] }, 0), false, "answered connected machine stops loading")
  assert.equal(isAssistantsLoading(connected, {}, 1), false, "non-empty rows never report loading")

  assert.equal(isAssistantsLoading(kernelsWith([["k1", { state: "connecting" }]]), {}, 0), true)
  assert.equal(isAssistantsLoading(kernelsWith([["k1", { state: "unknown" }]]), {}, 0), true)

  for (const state of [
    { state: "needs-update", protocol: 1000 },
    { state: "reconnecting", reason: "dropped" },
    { state: "offline" },
    { state: "unreachable", reason: "timeout" },
    { state: "access-expired", issuer: "cloud" },
  ] as const satisfies readonly KernelConnectivity[]) {
    assert.equal(
      isAssistantsLoading(kernelsWith([["k1", state]]), {}, 0),
      false,
      `connectivity state ${state.state} must not keep Assistants loading forever`,
    )
  }

  const loading = isAssistantsLoading(connected, {}, 0)
  const { container, rerender } = render(
    <AssistantsMenuSection
      rows={[]}
      totalCount={loading ? null : 0}
      machineLabel="All"
      machineFiltered={false}
      machineMenuOpen={false}
      selectedKey={null}
      emptyText={loading ? null : "No assistants yet."}
    />,
  )
  assert.equal(container.querySelector(".agents-section-title small"), null)
  assert.equal(container.querySelector("[data-assistants-empty]"), null)
  assert.doesNotMatch(container.textContent ?? "", /No assistants yet|Assistants\s*0/)

  const settled = isAssistantsLoading(kernelsWith([["k1", { state: "needs-update", protocol: 1000 }]]), {}, 0)
  rerender(
    <AssistantsMenuSection
      rows={[]}
      totalCount={settled ? null : 0}
      machineLabel="All"
      machineFiltered={false}
      machineMenuOpen={false}
      selectedKey={null}
      emptyText={settled ? null : "No assistants yet."}
    />,
  )
  assert.equal(container.querySelector(".agents-section-title small")?.textContent, "0")
  assert.equal(container.querySelector("[data-assistants-empty]")?.textContent, "No assistants yet.")
})

test("Rooms and Workflows overviews inherit --sheet-shade without a diverging chrome backdrop override", () => {
  assert.doesNotMatch(overviewStyles, /\.service-window-overview\s*\{[^}]*background:/)
  assert.doesNotMatch(workflowStyles, /\.service-window-overview\s*\{[^}]*background:/)
  assert.match(overviewStyles, /\.window-list-overlay\s*\{[^}]*background:\s*var\(--sheet-shade\)/)
})

test("Batch 9 #61: PhoneFiles stays quiet before loaderDelayMs during initial folder load", () => {
  const { container } = render(
    <PhoneFiles
      folder="/work"
      active={null}
      read={{ listing: null, loading: true, refusal: null } as never}
      context={{ selected: new Set(), cut: new Set(), pick: () => {}, open: () => {}, menu: () => {}, drag: { dragging: new Set(), over: null, start: () => {}, end: () => {}, hint: null, target: () => ({ onDragOver: () => {}, onDragLeave: () => {}, onDrop: () => {} }) } }}
      viewer={null}
      restore={() => {}}
    />,
  )
  assert.equal(container.querySelector(".loading-mark"), null)
})

test("Batch 9 #62: CompactPersonCallBanner phone 44px controls override base compact rules in cascade order", () => {
  const baseActionsIndex = personCallBannerStyles.indexOf(".terminal-os .person-call-banner-actions > button {")
  const baseCollapseIndex = personCallBannerStyles.indexOf(".terminal-os .person-call-banner-collapse {")
  assert.ok(baseActionsIndex >= 0, "base action button rule exists")
  assert.ok(baseCollapseIndex >= 0, "base collapse button rule exists")
  const afterBase = personCallBannerStyles.slice(Math.max(baseActionsIndex, baseCollapseIndex))
  assert.match(
    afterBase,
    /@media \(max-width: 700px\)\s*\{[\s\S]*\.terminal-os\s+\.person-call-banner-actions\s*>\s*button\s*\{[^}]*height:\s*auto;\s*min-height:\s*var\(--touch-target\);/,
  )
  assert.match(
    afterBase,
    /@media \(max-width: 700px\)\s*\{[\s\S]*\.terminal-os\s+\.person-call-banner-collapse\s*\{[^}]*height:\s*auto;\s*min-height:\s*var\(--touch-target\);/,
  )
  assert.match(
    incomingCallStyles,
    /\.incoming-call-screen\s+\.call-phone-prompt\s+\.call-prompt-input\s*\{[^}]*min-height:\s*var\(--touch-target\);/,
  )
})

test("Batch 9 #63: SimUnlockSheet gives phone SIM PIN input and visibility toggle 44px touch targets", () => {
  const baseInputIndex = simUnlockStyles.indexOf(".sim-unlock-sheet .ui-input {")
  assert.ok(baseInputIndex >= 0, "base SIM input rule exists")
  const afterBase = simUnlockStyles.slice(baseInputIndex)
  assert.match(
    afterBase,
    /@media \(max-width: 700px\)\s*\{[\s\S]*\.sim-unlock-sheet\s+\.ui-input\.ui-input\.ui-input\s*\{[^}]*min-height:\s*var\(--touch-target\);/,
  )
  assert.match(
    afterBase,
    /@media \(max-width: 700px\)\s*\{[\s\S]*\.sim-unlock-sheet\s+\.device-secret-field-row\s*>\s*button\s*\{[^}]*min-height:\s*var\(--touch-target\);\s*min-width:\s*var\(--touch-target\);/,
  )
})
