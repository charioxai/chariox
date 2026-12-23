import assert from "node:assert/strict"
import test from "node:test"
import { formatAccessibilityNodes } from "./accessibility-outline.js"

test("formatAccessibilityNodes clamps negative and non-finite maxDepth without throwing", () => {
  const nodes = [
    { element_ref: "n1", role: "main", name: "Root" },
    { element_ref: "n2", parent_ref: "n1", role: "button", name: "Go" },
  ]
  assert.deepEqual(formatAccessibilityNodes(nodes, false, -3), [
    'main "Root"',
    'button "Go"',
  ])
  assert.deepEqual(formatAccessibilityNodes(nodes, false, Number.NaN), [
    'main "Root"',
    'button "Go"',
  ])
  assert.deepEqual(formatAccessibilityNodes(nodes, false, Number.NEGATIVE_INFINITY), [
    'main "Root"',
    'button "Go"',
  ])
  assert.deepEqual(formatAccessibilityNodes(nodes, false, 1.9), [
    'main "Root"',
    '  button "Go"',
  ])
})
