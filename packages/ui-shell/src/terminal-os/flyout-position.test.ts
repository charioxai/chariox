// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { positionSubmenu } from "./flyout-position.js"

function mockPanel(width: number, height: number, scrollHeight = height): HTMLElement {
  const style = { left: "", top: "", maxHeight: "" }
  return { offsetWidth: width, offsetHeight: height, scrollHeight, style } as unknown as HTMLElement
}

function overlaps(
  a: { left: number; right: number; top: number; bottom: number },
  b: { left: number; right: number; top: number; bottom: number },
): boolean {
  return a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

function panelRect(panel: HTMLElement, width: number, height: number) {
  const left = Number.parseFloat(panel.style.left)
  const top = Number.parseFloat(panel.style.top)
  const maxH = panel.style.maxHeight ? Number.parseFloat(panel.style.maxHeight) : height
  const effectiveHeight = Math.min(height, maxH)
  return { left, right: left + width, top, bottom: top + effectiveHeight }
}

test("positionSubmenu places submenu beside parent on desktop (right or flipped left)", () => {
  const view = { innerWidth: 1440, innerHeight: 900 } as Window
  const rightParent = { left: 590, right: 826, top: 80, bottom: 340 }
  const sub1 = mockPanel(214, 56)
  positionSubmenu(sub1, rightParent, 128, view)
  assert.equal(sub1.style.left, "832px")
  assert.equal(sub1.style.top, "128px")
  assert.equal(sub1.style.maxHeight, "")
  assert.equal(overlaps(rightParent, panelRect(sub1, 214, 56)), false)

  const nearRightEdgeParent = { left: 1196, right: 1432, top: 80, bottom: 340 }
  const sub2 = mockPanel(214, 56)
  positionSubmenu(sub2, nearRightEdgeParent, 128, view)
  assert.equal(sub2.style.left, "976px")
  assert.equal(sub2.style.top, "128px")
  assert.equal(overlaps(nearRightEdgeParent, panelRect(sub2, 214, 56)), false)
})

test("row 2592: positionSubmenu stacks below or above parent on narrow 390px viewport without overlapping primary menu", () => {
  const view = { innerWidth: 390, innerHeight: 844 } as Window
  const primary = { left: 146, right: 382, top: 76, bottom: 336 }
  const secondary = mockPanel(214, 56)
  positionSubmenu(secondary, primary, 130, view)
  const secondaryRect = panelRect(secondary, 214, 56)
  assert.equal(overlaps(primary, secondaryRect), false, "secondary must not cover Agents/Workflows rows in primary menu")
  assert.equal(secondaryRect.top, 342)
  assert.equal(secondaryRect.left, 146)
  assert.equal(secondary.style.maxHeight, "")

  // Tertiary submenu also stacks below secondary with zero overlap.
  const tertiary = mockPanel(232, 240)
  positionSubmenu(tertiary, secondaryRect, 348, view)
  const tertiaryRect = panelRect(tertiary, 232, 240)
  assert.equal(overlaps(primary, tertiaryRect), false)
  assert.equal(overlaps(secondaryRect, tertiaryRect), false)
  assert.equal(tertiaryRect.top, 404)

  // When primary sits near the bottom of a phone viewport, submenu stacks cleanly above it.
  const bottomPrimary = { left: 146, right: 382, top: 560, bottom: 820 }
  const aboveSub = mockPanel(214, 56)
  positionSubmenu(aboveSub, bottomPrimary, 610, view)
  const aboveRect = panelRect(aboveSub, 214, 56)
  assert.equal(overlaps(bottomPrimary, aboveRect), false)
  assert.equal(aboveRect.bottom, 554)

  // Tall submenu below primary constrains maxHeight instead of clamping upward onto primary.
  const tallSub = mockPanel(214, 600)
  positionSubmenu(tallSub, primary, 130, view)
  const tallRect = panelRect(tallSub, 214, 600)
  assert.equal(overlaps(primary, tallRect), false)
  assert.equal(tallRect.top, 342)
  assert.equal(tallSub.style.maxHeight, "494px")

  // Tertiary submenu with avoid=union(primary, secondary) near bottom stacks above primary without overlapping either.
  const midPrimary = { left: 146, right: 382, top: 440, bottom: 700 }
  const lowSecondary = { left: 146, right: 360, top: 706, bottom: 762 }
  const unionAvoid = { left: 146, right: 382, top: 440, bottom: 762 }
  const aboveTertiary = mockPanel(232, 240)
  positionSubmenu(aboveTertiary, lowSecondary, 710, view, unionAvoid)
  const aboveTertiaryRect = panelRect(aboveTertiary, 232, 240)
  assert.equal(overlaps(midPrimary, aboveTertiaryRect), false)
  assert.equal(overlaps(lowSecondary, aboveTertiaryRect), false)
  assert.equal(aboveTertiaryRect.bottom, 434)
})
