// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { agentsPanelStyles } from "./agents-panel-styles.js"

test("row 2646: phone Agents panel enforces 44 px (--touch-target) touch targets for its controls", () => {
  const mediaStart = agentsPanelStyles.indexOf("@media (max-width: 700px)")
  assert.notEqual(mediaStart, -1, "agentsPanelStyles defines a phone @media (max-width: 700px) block")
  const phoneBlock = agentsPanelStyles.slice(mediaStart)

  assert.match(
    phoneBlock,
    /\.agents-panel\[data-phone-start-panel\][^{]*\.agents-tool[^{]*\.agents-section-action[^{]*\{[^}]*width:\s*var\(--touch-target\)[^}]*height:\s*var\(--touch-target\)/,
    "phone Back and New assistant icon buttons are 44x44 (--touch-target)",
  )
  assert.match(
    phoneBlock,
    /\.agents-panel\[data-phone-start-panel\]\s+\.agents-search\s*\{[^}]*height:\s*calc\(var\(--touch-target\)\s*\+\s*var\(--line-2\)\)/,
    "phone search input container accounts for its 2 px border so the inner input is >= --touch-target tall",
  )
  assert.match(
    phoneBlock,
    /\.agents-panel\[data-phone-start-panel\]\s+\.agents-filters\s*\{[^}]*height:\s*calc\(var\(--touch-target\)/,
    "phone filter bar expands to fit a --touch-target tall filter button",
  )
  assert.match(
    phoneBlock,
    /\.agents-panel\[data-phone-start-panel\][^{]*\.agents-filter[^{]*\.assistants-machine-chip[^{]*\.agents-new-room[^{]*\{[^}]*height:\s*var\(--touch-target\)/,
    "phone Filter, machine chip, and New Room buttons are --touch-target tall",
  )
  assert.match(
    phoneBlock,
    /\.agents-panel\[data-phone-start-panel\][^{]*\.agents-section-toggle[^{]*\.agents-section-open[^{]*\{[^}]*min-height:\s*var\(--touch-target\)/,
    "phone section toggle and archive buttons are at least --touch-target tall",
  )
})
