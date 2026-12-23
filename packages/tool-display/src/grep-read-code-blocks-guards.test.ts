import assert from "node:assert/strict"
import test from "node:test"
import { collapseMiddleLines, displayGrepPath } from "./code-blocks.js"
import { formatGrepTranscriptUpdate } from "./grep-display.js"
import { formatReadWindow, readReadInput } from "./read-display.js"

test("formatGrepTranscriptUpdate preserves repeated file blocks, guards overflow match counts, and rejects array inputs", () => {
  const arrayInput = Object.assign([], { pattern: "needle" })
  assert.equal(
    formatGrepTranscriptUpdate({
      id: "g1",
      tool: "grep",
      status: "completed",
      input: arrayInput,
      output: "Found 1 match\nsrc/a.ts:\n  Line 1: needle",
    }),
    null,
  )

  const hugeCount = "9".repeat(400)
  const rendered = formatGrepTranscriptUpdate({
    id: "g2",
    tool: "grep",
    status: "completed",
    input: { pattern: "needle", path: "/repo/src/" },
    output: [
      `Found ${hugeCount} matches`,
      "/repo/src/a.ts:",
      "  Line 1: first needle",
      "/repo/src/a.ts:",
      "  Line 9: second needle",
    ].join("\n"),
  })
  assert.ok(rendered)
  assert.match(rendered, /in a\.ts \(2 matches\)/)
  assert.match(rendered, /Line 1: first needle/)
  assert.match(rendered, /Line 9: second needle/)
})

test("readReadInput and formatReadWindow reject arrays and non-finite offsets or limits", () => {
  const arrayInput = Object.assign([], { filePath: "a.ts", offset: 1, limit: 10 })
  assert.equal(readReadInput(arrayInput), null)

  assert.deepEqual(
    readReadInput({ filePath: "a.ts", offset: Number.NaN, limit: Number.POSITIVE_INFINITY }),
    { filePath: "a.ts" },
  )
  assert.equal(formatReadWindow({ offset: Number.NaN, limit: Number.NEGATIVE_INFINITY }), "")
  assert.equal(formatReadWindow({ offset: 5, limit: 20 }), " [offset=5, limit=20]")
})

test("collapseMiddleLines and displayGrepPath guard zero/negative visibleLines and trailing slashes", () => {
  assert.equal(collapseMiddleLines("a\nb\nc", 0), "...")
  assert.equal(collapseMiddleLines("a\nb\nc", -2), "...")
  assert.equal(collapseMiddleLines("a\nb\nc", Number.NaN), "...")
  assert.equal(collapseMiddleLines("single", 0), "single")
  assert.equal(collapseMiddleLines("1\n2\n3\n4", 1.9), "1\n...\n4")

  assert.equal(displayGrepPath("/repo/src/app.ts", "/repo/src/"), "app.ts")
  assert.equal(displayGrepPath("/repo/src/app.ts", "/repo/src///"), "app.ts")
})
