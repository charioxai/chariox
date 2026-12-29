// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import test from "node:test"
import { JSDOM } from "jsdom"
import {
  clampFloatingPromptPosition,
  computeFloatingPromptWidth,
  FLOATING_PROMPT_MAX_HEIGHT,
  FLOATING_PROMPT_MAX_WIDTH,
  FLOATING_PROMPT_MIN_WIDTH,
  isPromptOwnedOverlay,
  PROMPT_FLOATING_ATTACHMENT_SELECTORS,
  PROMPT_OWNED_OVERLAY_SELECTORS,
  resolveFloatingPromptPlacement,
} from "./floating-prompt.js"
import { floatingPromptStyles } from "./floating-prompt-styles.js"

test("row 2924: computeFloatingPromptWidth starts at minWidth for whole controls, grows horizontally with text, and caps at maxWidth", () => {
  assert.equal(computeFloatingPromptWidth({ textWidth: 0, availableWidth: 1200 }), FLOATING_PROMPT_MIN_WIDTH)
  const mid = computeFloatingPromptWidth({ textWidth: 440, availableWidth: 1200 })
  assert.ok(mid > FLOATING_PROMPT_MIN_WIDTH && mid < FLOATING_PROMPT_MAX_WIDTH, `expected mid width, got ${mid}`)
  assert.equal(computeFloatingPromptWidth({ textWidth: 900, availableWidth: 1200 }), FLOATING_PROMPT_MAX_WIDTH)
  assert.equal(computeFloatingPromptWidth({ textWidth: 900, availableWidth: 420 }), 420)
})

test("row 2924: clampFloatingPromptPosition keeps floating prompt inside all 4 corners across 1440, 1920, and 2560", () => {
  const insets = { top: 44, left: 76, right: 14, bottom: 32 }
  const size = { width: 420, height: 110 }
  for (const viewport of [{ width: 1440, height: 900 }, { width: 1920, height: 1080 }, { width: 2560, height: 1440 }]) {
    const corners = [
      { x: 0, y: 0 },
      { x: viewport.width, y: 0 },
      { x: 0, y: viewport.height },
      { x: viewport.width, y: viewport.height },
    ]
    for (const pointer of corners) {
      const pos = clampFloatingPromptPosition({ pointer, focusedWindow: null, viewport, insets, size })
      assert.ok(pos.left >= insets.left, `left ${pos.left} < ${insets.left}`)
      assert.ok(pos.left + size.width <= viewport.width - insets.right, `right overflow at ${viewport.width}`)
      assert.ok(pos.top >= insets.top, `top ${pos.top} < ${insets.top}`)
      assert.ok(pos.top + size.height <= viewport.height - insets.bottom, `bottom overflow at ${viewport.height}`)
    }
  }
})

test("row 2924: outside or unmoved pointer centers floating prompt inside focused window", () => {
  const insets = { top: 44, left: 76, right: 14, bottom: 32 }
  const size = { width: 390, height: 90 }
  const focusedWindow = { left: 200, top: 100, width: 1000, height: 700 }
  const pos = clampFloatingPromptPosition({
    pointer: null,
    focusedWindow,
    viewport: { width: 1440, height: 900 },
    insets,
    size,
  })
  assert.deepEqual(pos, { left: 505, top: 405 })
})

test("row 2924 point (a): right edge starts offset left so maxWidth fits without moving sideways, and bottom edge anchors fixed bottom to grow upward", () => {
  const insets = { top: 44, left: 76, right: 14, bottom: 32 }
  const viewport = { width: 1440, height: 900 }

  // Near right edge: from the first letter, left reserves full maxWidth (560) so growing 390 -> 560 never shifts left.
  const rightMid = resolveFloatingPromptPlacement({ pointer: { x: 950, y: 200 }, focusedWindow: null, viewport, insets })
  const rightEdge = resolveFloatingPromptPlacement({ pointer: { x: 1380, y: 200 }, focusedWindow: null, viewport, insets })
  assert.equal(rightMid.left, viewport.width - insets.right - FLOATING_PROMPT_MAX_WIDTH)
  assert.equal(rightEdge.left, viewport.width - insets.right - FLOATING_PROMPT_MAX_WIDTH)
  assert.equal(rightEdge.left + FLOATING_PROMPT_MAX_WIDTH, viewport.width - insets.right)
  assert.equal(rightEdge.verticalAnchor, "top")
  assert.equal(rightEdge.top, 214)
  assert.equal(rightEdge.maxHeight, viewport.height - insets.bottom - 214)

  // Mid-lower pointer still top-anchored (y=550 in 1440x900): maxHeight must clamp to remaining space below top (304px), never full viewport availH (824px).
  const midLower = resolveFloatingPromptPlacement({ pointer: { x: 400, y: 550 }, focusedWindow: null, viewport, insets })
  assert.equal(midLower.verticalAnchor, "top")
  assert.equal(midLower.top, 564)
  assert.equal(midLower.maxHeight, viewport.height - insets.bottom - 564)
  assert.ok((midLower.top ?? 0) + midLower.maxHeight <= viewport.height - insets.bottom)

  // Near bottom edge: anchors a fixed lower edge (`bottom`) so multi-line growth expands cleanly upward.
  const bottomRight = resolveFloatingPromptPlacement({ pointer: { x: 1350, y: 850 }, focusedWindow: null, viewport, insets })
  assert.equal(bottomRight.left, 866)
  assert.equal(bottomRight.verticalAnchor, "bottom")
  assert.equal(bottomRight.top, null)
  assert.equal(bottomRight.bottom, 64)
  assert.ok((bottomRight.bottom ?? 0) >= insets.bottom)
  assert.equal(bottomRight.maxHeight, viewport.height - insets.top - 64)
  assert.ok(viewport.height - (bottomRight.bottom ?? 0) - FLOATING_PROMPT_MAX_HEIGHT >= insets.top)

  // Narrow window, 200% page zoom, and second-screen / out-of-bounds pointer stay strictly inside safe bounds.
  for (const [label, vp, ptr] of [
    ["narrow 720x900", { width: 720, height: 900 }, { x: 700, y: 860 }],
    ["zoom 200% 720x450", { width: 720, height: 450 }, { x: 680, y: 420 }],
    ["very narrow 480x360", { width: 480, height: 360 }, { x: 460, y: 340 }],
    ["second screen positive x", { width: 1440, height: 900 }, { x: 2400, y: 1200 }],
    ["second screen negative x", { width: 1440, height: 900 }, { x: -300, y: -50 }],
  ] as const) {
    const placed = resolveFloatingPromptPlacement({ pointer: ptr, focusedWindow: null, viewport: vp, insets })
    assert.ok(placed.left >= insets.left, `${label}: left ${placed.left} < ${insets.left}`)
    assert.ok(placed.left + placed.maxWidth <= vp.width - insets.right, `${label}: right overflow (${placed.left} + ${placed.maxWidth} > ${vp.width - insets.right})`)
    if (placed.verticalAnchor === "top") {
      assert.ok((placed.top ?? 0) >= insets.top, `${label}: top < inset`)
    } else {
      assert.ok((placed.bottom ?? 0) >= insets.bottom, `${label}: bottom < inset`)
    }
  }
})

test("row 2924 single overlay rule: every prompt-owned menu, skill picker, dictation banner, and stop dialog is covered by one registry and floating CSS", () => {
  // 1. Every floating attachment selector is registered in BOTH PROMPT_OWNED_OVERLAY_SELECTORS and floatingPromptStyles.
  for (const selector of PROMPT_FLOATING_ATTACHMENT_SELECTORS) {
    assert.ok(
      (PROMPT_OWNED_OVERLAY_SELECTORS as readonly string[]).includes(selector),
      `attachment ${selector} must be in PROMPT_OWNED_OVERLAY_SELECTORS`,
    )
    assert.ok(
      floatingPromptStyles.includes(selector),
      `attachment ${selector} must be styled by floatingPromptStyles`,
    )
  }

  // 2. Source audit: every menu/overlay rendered by PromptBar, SkillPickerMenu, and StopConfirmationDialog matches the registry.
  const promptBarSrc = readFileSync(new URL("../../src/terminal-os/prompt-bar.tsx", import.meta.url), "utf8")
  const skillMenuSrc = readFileSync(new URL("../../src/terminal-os/skill-picker-menu.tsx", import.meta.url), "utf8")
  const stopSrc = readFileSync(new URL("../../src/terminal-os/stop-confirmation.tsx", import.meta.url), "utf8")
  assert.match(promptBarSrc, /isPromptOwnedOverlay\(/, "prompt-bar.tsx must delegate to shared isPromptOwnedOverlay")
  assert.doesNotMatch(promptBarSrc, /\.skill-picker-menu\b/, "stale .skill-picker-menu selector must not exist")
  assert.doesNotMatch(floatingPromptStyles, /data-desktop-floating-wide/, "lower floating row must stay stable from first letter to full width without width-threshold pop-ins")
  assert.match(skillMenuSrc, /className="provider-menu skill-picker"/, "SkillPickerMenu must use the shared provider-menu surface")
  assert.match(skillMenuSrc, /data-prompt-owned="true"/, "SkillPickerMenu must mark itself prompt-owned")
  assert.match(stopSrc, /data-prompt-owned="true"/, "StopConfirmationDialog must mark itself prompt-owned")
  assert.match(promptBarSrc, /className="provider-menu prompt-plus-menu" data-prompt-owned="true"/, "plusMenu must mark itself prompt-owned")
  assert.match(promptBarSrc, /className="send-button prompt-hidden-stop" data-action="stop-turn"/, "hidden Stop button must reuse the ordinary send-button stop-turn look")
  assert.match(floatingPromptStyles, /\.prompt-plus-menu\[data-desktop-floating-menu="true"\]/, "floating plus menu must zero its top margin for 0px border overlap")

  // 3. DOM check: every registered overlay stays inside while unrelated external dialogs remain outside.
  const dom = new JSDOM(`<!doctype html><html><body>
    <div class="prompt-bar" data-prompt-bar>
      <div class="prompt-box"><textarea data-prompt-input></textarea></div>
      <div class="skill-picker" data-skill-picker data-prompt-owned="true"><button id="skill-row">Skill</button></div>
      <div class="dictation-banner"><button id="dict-btn">Dismiss</button></div>
      <div class="future-prompt-child"><button id="future-btn">Future</button></div>
    </div>
    <div class="app-popup window-close-popup"><div class="app-popup-body" data-stop-confirmation data-prompt-owned="true"><button id="stop-ok">Stop</button></div></div>
    <div class="provider-menu prompt-plus-menu" data-prompt-owned="true"><button id="plus-item">Add</button></div>
    <div class="model-chooser-menu"><button id="model-item">Model</button></div>
    <div role="dialog" id="external-dialog"><button id="ext-btn">Calendar</button></div>
  </body></html>`)
  const doc = dom.window.document
  const bar = doc.querySelector<HTMLElement>("[data-prompt-bar]")!
  const box = doc.querySelector<HTMLElement>(".prompt-box")!
  for (const id of ["skill-row", "dict-btn", "future-btn", "stop-ok", "plus-item", "model-item"]) {
    assert.equal(isPromptOwnedOverlay(doc.getElementById(id), bar, box), true, `#${id} must be recognized as prompt-owned`)
  }
  assert.equal(isPromptOwnedOverlay(doc.getElementById("ext-btn"), bar, box), false, "external dialog must NOT be prompt-owned")
})
