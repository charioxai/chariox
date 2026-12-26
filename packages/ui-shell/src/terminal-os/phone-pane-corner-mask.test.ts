// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { materialStyles } from "./material-styles.js"
import { phoneMaterial } from "./phone-material.js"

// Row 2476: applying non-round corner-shape (squircle/bevel) directly on scrolling .agent-pane
// forces Chromium Viz to allocate a full-pane clip-mask RenderPass on every scroll frame.
// On phone width (<= 700px) where the ground behind .agent-pane is opaque --body-glass, remove
// the clip from .agent-pane itself and paint the exact corner-shape border + outer corner
// spandrels on ::after instead.
test("row 2476: phoneMaterial masks Room pane corners via ::after so .agent-pane never clips scroll with non-round corner-shape", () => {
  assert.match(
    phoneMaterial,
    /@media\s*\(max-width:\s*700px\)/,
    "phone pane corner mask rules must stay scoped to phone width",
  )
  assert.match(
    phoneMaterial,
    /\.room-workspace\s+\.agent-pane\s*\{[^}]*corner-shape:\s*round;[^}]*border-radius:\s*0;[^}]*border-width:\s*0;[^}]*padding:\s*var\(--px\);/,
    "phone .agent-pane must not clip scrolling children with border-radius or non-round corner-shape",
  )
  assert.match(
    phoneMaterial,
    /\.room-workspace\s+\.agent-pane\s*>\s*\.agent-head\s*\{[^}]*border-top-left-radius:\s*calc\(var\(--agent-pane-radius\)\s*-\s*var\(--px\)\);[^}]*border-top-right-radius:\s*calc\(var\(--agent-pane-radius\)\s*-\s*var\(--px\)\);[^}]*corner-shape:\s*var\(--cut,\s*round\);/,
    "phone .agent-head must keep inner top corner radius so its fill does not bleed behind ::after's curved border",
  )
  assert.match(
    phoneMaterial,
    /\.room-workspace\s+\.agent-pane::after\s*\{[^}]*pointer-events:\s*none;[^}]*border-radius:\s*var\(--agent-pane-radius\);[^}]*corner-shape:\s*var\(--cut,\s*round\);[^}]*box-shadow:\s*0\s+0\s+0\s+calc\(var\(--px\)\s*\*\s*36\)\s+var\(--body-glass\)\s*!important;/,
    "phone .agent-pane::after must preserve each theme's exact corner-shape and border over opaque --body-glass (overriding global *::after box-shadow: none !important)",
  )
  // Desktop materialStyles keeps its direct corner-shape on .agent-pane untouched.
  assert.match(materialStyles, /\.agent-pane[\s\S]*?corner-shape:\s*var\(--cut,\s*round\);/)
})
