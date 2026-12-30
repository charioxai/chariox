// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Batch 9 (#61-#63 + orch21 923993): quiet Agents Panel loading, shared overview backdrop, PhoneFiles delayed loading mark, and phone call banner 44px touch targets.
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { cleanup, render } from "@testing-library/react"
import { AssistantsMenuSection } from "./agents-panel/agents-panel-parts.js"
import { overviewStyles } from "./overview-styles.js"
import { workflowStyles } from "./workflows/workflow-styles.js"
import { personCallBannerStyles } from "./programs/phone/person-call-banner.js"
import { incomingCallStyles } from "./programs/phone/incoming-call-surface.js"
import { PhoneFiles } from "./programs/files/phone-files.js"
import { readFileSync } from "node:fs"

const simUnlockSource = new URL("../../src/terminal-os/sim-unlock-sheet.tsx", import.meta.url)

test.afterEach(cleanup)

test("orch21 923993: AssistantsMenuSection suppresses count and empty copy while loading", () => {
  const { container, rerender } = render(
    <AssistantsMenuSection
      rows={[]}
      totalCount={null}
      machineLabel="All"
      machineFiltered={false}
      machineMenuOpen={false}
      selectedKey={null}
      emptyText={null}
    />,
  )
  assert.equal(container.querySelector(".agents-section-title small"), null)
  assert.equal(container.querySelector("[data-assistants-empty]"), null)
  assert.doesNotMatch(container.textContent ?? "", /No assistants yet|Assistants\s*0/)

  rerender(
    <AssistantsMenuSection
      rows={[]}
      totalCount={0}
      machineLabel="All"
      machineFiltered={false}
      machineMenuOpen={false}
      selectedKey={null}
      emptyText="No assistants yet."
    />,
  )
  assert.equal(container.querySelector(".agents-section-title small")?.textContent, "0")
  assert.equal(container.querySelector("[data-assistants-empty]")?.textContent, "No assistants yet.")
})

test("orch21 923993: Rooms and Workflows overviews inherit --sheet-shade without a diverging chrome backdrop override", () => {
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
  const simSource = readFileSync(simUnlockSource, "utf8")
  const baseInputIndex = simSource.indexOf(".sim-unlock-sheet .ui-input {")
  assert.ok(baseInputIndex >= 0, "base SIM input rule exists")
  const afterBase = simSource.slice(baseInputIndex)
  assert.match(
    afterBase,
    /@media \(max-width: 700px\)\s*\{[\s\S]*\.sim-unlock-sheet\s+\.ui-input\.ui-input\.ui-input\s*\{[^}]*min-height:\s*var\(--touch-target\);/,
  )
  assert.match(
    afterBase,
    /@media \(max-width: 700px\)\s*\{[\s\S]*\.sim-unlock-sheet\s+\.device-secret-field-row\s*>\s*button\s*\{[^}]*min-height:\s*var\(--touch-target\);\s*min-width:\s*var\(--touch-target\);/,
  )
})
