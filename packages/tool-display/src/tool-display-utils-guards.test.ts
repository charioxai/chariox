import assert from "node:assert/strict"
import test from "node:test"
import { guessPathFenceLanguage } from "./language.js"
import { patchFileView } from "./patch-file-view.js"
import { formatToolStatusBadge } from "./status.js"
import { normalizeToolOutputPayload, renderDetail } from "./strings.js"

test("strings guards circular/BigInt renderDetail and bounded/own-property normalizeToolOutputPayload", () => {
  const circular: Record<string, unknown> = {}
  circular.self = circular
  assert.equal(typeof renderDetail(circular), "string")
  assert.equal(renderDetail(42n), "42")

  // Self-referential structuredContent must not overflow the call stack.
  const recursive: Record<string, unknown> = {}
  recursive.structuredContent = recursive
  assert.equal(normalizeToolOutputPayload(recursive), recursive)

  // Prototype-inherited structuredContent / content / text must be ignored.
  const inherited = Object.create({ structuredContent: { leaked: true }, content: [{ text: "leaked" }] })
  assert.equal(normalizeToolOutputPayload(inherited), inherited)
})

test("status, language, and patchFileView handle whitespace-only status, trailing slashes, and missing diff", () => {
  assert.equal(formatToolStatusBadge("   "), "")
  assert.equal(formatToolStatusBadge(" queued "), " · QUEUED")
  assert.equal(guessPathFenceLanguage("  src/index.ts  "), "typescript")
  assert.equal(guessPathFenceLanguage("Dockerfile/"), "dockerfile")
  assert.equal(guessPathFenceLanguage("   "), "text")

  const view = patchFileView({
    kind: "update",
    filePath: "a.bin",
    diff: undefined as unknown as string | null,
    note: "binary file",
  })
  assert.equal(view.additions, 0)
  assert.equal(view.deletions, 0)
  assert.deepEqual(view.rows, [{ kind: "meta", text: "binary file" }])
})
