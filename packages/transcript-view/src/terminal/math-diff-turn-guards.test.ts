import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import test from "node:test"
import MarkdownIt from "markdown-it"
import { renderDiffHtml, renderPatchFilesDiffHtml, renderUnifiedDiffHtml } from "../markdown/diff-render.js"
import { fillMathSlots, markdownMath } from "../markdown/markdown-math.js"
import {
  normalizeTerminalPromptOrigin,
  terminalPromptTextImpliesCharioxPromptOrigin,
  terminalPromptTextIsPrivateContinuation,
  terminalSourceAttachmentImpliesCharioxPromptOrigin,
} from "./prompt-origin.js"
import { terminalOutputEntryShouldRenderInAgentPane } from "./terminal-output-render-policy.js"
import { formatDurationMs, formatSystemDateTime, formatTurnDuration } from "./turn-renderer.js"
import { hasTerminalTurnId, terminalTurnCompletionSortValue, terminalTurnIsCompleted } from "./turn-state.js"

test("markdown-math fillMathSlots and renderer tolerate missing env and out-of-range slots", () => {
  assert.equal(fillMathSlots("<span data-math-slot=\"0\"></span>", null), "<span data-math-slot=\"0\"></span>")
  assert.equal(fillMathSlots(null as unknown as string, { mathSlots: ["<b>x</b>"] }), "")
  assert.equal(
    fillMathSlots("<span data-math-slot=\"0\"></span><span data-math-slot=\"99\"></span>", { mathSlots: ["<b>x</b>"] }),
    "<b>x</b><span data-math-slot=\"99\"></span>",
  )

  const md = new MarkdownIt()
  markdownMath(md)
  const rendered = md.render("Inline $x+1$ math")
  assert.match(rendered, /data-math-key="/)
})

test("diff-render guards non-array inputs, non-finite counts, and non-string text", () => {
  assert.match(renderPatchFilesDiffHtml(null as unknown as never), /data-diff-additions="0"/)
  assert.match(renderUnifiedDiffHtml(null as unknown as string), /data-diff-additions="0"/)
  const html = renderDiffHtml([{
    change: "update",
    path: "a.ts",
    previousPath: null,
    additions: Number.NaN,
    deletions: -4,
    rows: [
      { kind: "line", line: "added", number: Number.NaN, text: null as unknown as string },
    ],
  }])
  assert.match(html, /data-diff-additions="0" data-diff-deletions="0"/)
  assert.doesNotMatch(html, /NaN/)
})

test("turn-state rejects NaN completedAtMs and never poisons completion sort values", () => {
  const turn = {
    id: "t1",
    agentId: "a1",
    startedAtMs: 100,
    lastEntryAtMs: Number.NaN,
    completedAtMs: Number.NaN,
    kernelObservedActive: false,
    expanded: false,
  }
  assert.equal(terminalTurnIsCompleted(turn), false)
  assert.equal(terminalTurnCompletionSortValue(turn), 100)
  assert.equal(hasTerminalTurnId(123 as unknown as string), false)
})

test("prompt-origin and render-policy guard non-string inputs cleanly", () => {
  assert.equal(normalizeTerminalPromptOrigin(123 as unknown as string), null)
  assert.equal(terminalSourceAttachmentImpliesCharioxPromptOrigin(123 as unknown as string), false)
  assert.equal(terminalPromptTextImpliesCharioxPromptOrigin(123 as unknown as string), false)
  assert.equal(terminalPromptTextIsPrivateContinuation(123 as unknown as string), false)
  assert.equal(terminalOutputEntryShouldRenderInAgentPane(null as unknown as never), false)
  assert.equal(
    terminalOutputEntryShouldRenderInAgentPane({
      role: "status",
      source: null,
      externalObservation: null,
      key: 42 as unknown as string,
      text: 99 as unknown as string,
    }),
    false,
  )
})

test("turn-renderer handles out-of-range Date timestamps and non-finite durations without throwing or NaN", () => {
  assert.equal(formatSystemDateTime(1e16), "")
  assert.equal(formatSystemDateTime(-1e16), "")
  assert.equal(formatDurationMs(Number.NaN), "0s")
  assert.equal(formatDurationMs(Number.POSITIVE_INFINITY), "0s")
  assert.equal(formatDurationMs(-500), "0s")
  assert.equal(formatTurnDuration(Number.NaN, 1000), "0s")
  assert.equal(formatDurationMs(500), "<1s")
  assert.equal(formatDurationMs(3_665_000), "1h 01m 05s")
})

// The language is fixed when a process starts, so each language is its own process.
test("a morning turn is sent at 08:05:07, also in a language that writes 8:05:07", () => {
  const written = (language: string) => execFileSync(process.execPath, ["--input-type=module", "-e", `
    const { formatSystemDateTime } = await import(${JSON.stringify(new URL("./turn-renderer.js", import.meta.url).href)})
    process.stdout.write(formatSystemDateTime(new Date(2026, 11, 23, 8, 5, 7).getTime()))
  `], { encoding: "utf8", env: { ...process.env, LC_ALL: language } })
  assert.equal(written("en_US.UTF-8"), "12/23/2026, 08:05:07")
  assert.equal(written("es_ES.UTF-8"), "23/12/2026, 08:05:07")
  assert.equal(written("ja_JP.UTF-8"), "2026/12/23 08:05:07")
})
