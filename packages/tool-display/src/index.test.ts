// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import { readFile } from "node:fs/promises"
import test from "node:test"

import {
  getProviderActivityLabel,
  isProviderIdleStatus,
  normalizeProviderActivityLabel,
  buildApplyPatchNewPreview,
  formatToolDisplay,
  mergeToolTranscriptUpdate,
  formatToolTranscriptUpdate,
  readApplyPatchFiles,
  shouldRenderProviderStatus,
  toProviderPresentParticiplePhrase,
  type ToolTranscriptUpdate,
} from "./index.js"

async function fixture(path: string) {
  return JSON.parse(await readFile(new URL(`../fixtures/${path}`, import.meta.url), "utf8")) as {
    input: ToolTranscriptUpdate
    expect: Record<string, unknown>
  }
}

test("formatToolDisplay produces shared patch display with new-change preview", async () => {
  const { input, expect } = await fixture("apply_patch/update.json")
  const display = formatToolDisplay(input)
  const patch = display.blocks.find((block) => block.kind === "patch")

  assert.equal(display.version, 1)
  assert.equal(display.tool, "apply_patch")
  assert.equal(display.summary, expect.summary)
  assert.equal(patch?.kind, "patch")
  assert.deepEqual(patch?.files[0]?.previewLines, expect.previewLines)
  assert.equal(
    patch?.files[0]?.previewLines.some((line) => line.kind === "removed" || line.text.includes("oldValue")),
    false,
  )
})

test("formatToolDisplay summarizes shell commands without requiring client JSON parsing", async () => {
  const { input, expect } = await fixture("bash/command.json")
  const display = formatToolDisplay(input)

  assert.equal(display.summary, expect.summary)
  assert.deepEqual(display.blocks.map((block) => block.kind), expect.blocks)
})

test("formatToolDisplay normalizes OpenCode Chariox read tool aliases", async () => {
  const { input, expect } = await fixture("opencode/managed-read.json")
  const display = formatToolDisplay(input)

  assert.equal(display.summary, expect.summary)
  assert.equal(display.title, "Read seed.txt")
  assert.deepEqual(display.blocks.map((block) => block.kind), expect.blocks)
  assert.match(JSON.stringify(display.blocks), /TOOL_DISPLAY_FIXTURE_SEED/)
})

test("formatToolDisplay normalizes OpenCode Chariox patch aliases", async () => {
  const { input, expect } = await fixture("opencode/managed-apply-patch.json")
  const display = formatToolDisplay(input)
  const patch = display.blocks.find((block) => block.kind === "patch")

  assert.equal(display.summary, expect.summary)
  assert.equal(patch?.kind, "patch")
  assert.deepEqual(patch?.files[0]?.previewLines, expect.previewLines)
})

test("formatToolDisplay accepts Codex runtime patch_text input", async () => {
  const { input, expect } = await fixture("codex/managed-apply-patch.json")
  const display = formatToolDisplay(input)
  const patch = display.blocks.find((block) => block.kind === "patch")

  assert.equal(display.summary, expect.summary)
  assert.equal(patch?.kind, "patch")
  assert.deepEqual(patch?.files[0]?.previewLines, expect.previewLines)
})

test("formatToolDisplay unwraps live MCP envelopes for Chariox read output", () => {
  const display = formatToolDisplay({
    id: "call_read",
    tool: "chariox.read_artifact",
    status: "completed",
    input: { path: "src/app.ts", domain: "text" },
    output: JSON.stringify({
      _meta: null,
      content: [
        {
          type: "text",
          text: JSON.stringify({
            content_text: "export const value = 1\n",
            domain: "text",
            path: "src/app.ts",
          }),
        },
      ],
    }),
  })

  assert.equal(display.title, "Read src/app.ts")
  assert.equal(display.summary, "src/app.ts")
  assert.deepEqual(display.blocks, [
    { kind: "code", language: "typescript", text: "export const value = 1" },
  ])
})

// Review of c#616 (also the shared code here): the viewer folds a long read behind "Show more", so the block keeps every line (a middle cut cannot be brought back).
for (const tool of ["chariox.read_artifact", "mcp__chariox__read_artifact", "mcp__chariox__chariox_read_artifact", "read"]) {
  test(`formatToolDisplay keeps every line of a long read by ${tool}`, () => {
    const lines = Array.from({ length: 60 }, (_, index) => `const line${index + 1} = ${index + 1}`)
    const display = formatToolDisplay({
      id: "call_long_read",
      tool,
      status: "completed",
      input: tool === "read" ? { filePath: "src/app.ts" } : { path: "src/app.ts", domain: "text" },
      output: tool === "read"
        ? lines.join("\n")
        : JSON.stringify({ _meta: null, content: [{ type: "text", text: JSON.stringify({ content_text: `${lines.join("\n")}\n`, domain: "text", path: "src/app.ts" }) }] }),
    })
    const code = display.blocks.find((block) => block.kind === "code")
    assert.ok(code?.kind === "code", "a code block")
    assert.ok(code.text === lines.join("\n"), `all 60 lines kept, got ${code.text.split("\n").length} lines`)
  })
}

test("formatToolDisplay unwraps live MCP envelopes for Chariox mutation output", () => {
  const display = formatToolDisplay({
    id: "call_write",
    tool: "chariox.write_artifact",
    status: "completed",
    input: { path: "src/app.ts", content_text: "next()\n", domain: "text" },
    output: JSON.stringify({
      _meta: null,
      content: [
        {
          type: "text",
          text: JSON.stringify({
            applied: true,
            change: {
              path: "src/app.ts",
              kind: "update",
              diff: "diff --git a/src/app.ts b/src/app.ts\n--- a/src/app.ts\n+++ b/src/app.ts\n@@ -1,1 +1,1 @@\n-old()\n+next()",
              diff_truncated: false,
            },
          }),
        },
      ],
    }),
  })
  const patch = display.blocks.find((block) => block.kind === "patch")

  assert.equal(display.title, "Wrote src/app.ts (+1 −1)")
  assert.equal(display.summary, "Patched src/app.ts")
  assert.equal(patch?.kind, "patch")
  assert.deepEqual(patch?.files[0]?.previewLines, [
    { kind: "meta", text: "@@ -1,1 +1,1 @@" },
    { kind: "added", text: "next()", lineNumber: 1 },
  ])
})

test("formatToolDisplay distinguishes home-proxy tool calls", () => {
  const update: ToolTranscriptUpdate = {
    id: "tool-home-1",
    tool: "home_lookup",
    placement: "home-proxy",
    authority: "home",
    execution_location: "home",
    status: "completed",
    input: { query: "status" },
    output: "ok",
  }

  const markdown = formatToolTranscriptUpdate(update)
  const display = formatToolDisplay(update)

  assert.match(markdown, /^\*\*Called home lookup\*\* · HOME-PROXY · COMPLETED/)
  assert.equal(display.title, "home-proxy · Called home lookup")
  assert.equal(display.collapsed.title, "home-proxy · Called home lookup · COMPLETED")
})

test("formatToolDisplay distinguishes worker-local tool calls", () => {
  const update: ToolTranscriptUpdate = {
    id: "tool-worker-1",
    tool: "worker_lookup",
    placement: "worker-local",
    authority: "worker",
    execution_location: "worker",
    status: "completed",
    input: { query: "status" },
    output: "ok",
  }

  const markdown = formatToolTranscriptUpdate(update)
  const display = formatToolDisplay(update)

  assert.match(markdown, /^\*\*Called worker lookup\*\* · WORKER-LOCAL · COMPLETED/)
  assert.equal(display.title, "worker-local · Called worker lookup")
  assert.equal(display.collapsed.title, "worker-local · Called worker lookup · COMPLETED")
})

test("provider status helpers map OpenCode status text to activity labels", () => {
  assert.equal(getProviderActivityLabel("OpenCode is idle."), null)
  assert.equal(getProviderActivityLabel("OpenCode is thinking..."), "thinking")
  assert.equal(getProviderActivityLabel("OpenCode status: reconnecting"), "reconnecting")
  assert.equal(getProviderActivityLabel("OpenCode status: retry_auth"), "retry authing")
  assert.equal(getProviderActivityLabel("OpenCode status: compile"), "compiling")
  assert.equal(getProviderActivityLabel("OpenCode is writing."), "writing")
  assert.equal(getProviderActivityLabel("OpenCode is compile."), "compile")
  assert.equal(getProviderActivityLabel("unrecognized"), null)
})

test("provider status helpers identify idle and renderable statuses", () => {
  assert.equal(isProviderIdleStatus("OpenCode is idle."), true)
  assert.equal(isProviderIdleStatus("OpenCode is idle"), true)
  assert.equal(isProviderIdleStatus("OpenCode is thinking..."), false)
  assert.equal(shouldRenderProviderStatus("OpenCode is idle."), false)
  assert.equal(shouldRenderProviderStatus("OpenCode is thinking..."), false)
  assert.equal(shouldRenderProviderStatus("OpenCode status: reconnecting"), true)
})

test("provider status helpers normalize activity label vocabulary", () => {
  assert.equal(normalizeProviderActivityLabel(" Writing "), "writing")
  assert.equal(normalizeProviderActivityLabel(""), null)
  assert.equal(toProviderPresentParticiplePhrase("run"), "running")
  assert.equal(toProviderPresentParticiplePhrase("die"), "dying")
  assert.equal(toProviderPresentParticiplePhrase("compile"), "compiling")
})

test("formatToolDisplay distinguishes skill snapshot tool calls", () => {
  const update: ToolTranscriptUpdate = {
    id: "tool-skill-1",
    tool: "skill_context",
    placement: "skill snapshot",
    authority: "home",
    execution_location: "none",
    status: "completed",
    text: "loaded",
  }

  const markdown = formatToolTranscriptUpdate(update)
  const display = formatToolDisplay(update)

  assert.match(markdown, /^\*\*Called skill context\*\* · SKILL SNAPSHOT · COMPLETED/)
  assert.equal(display.title, "skill snapshot · Called skill context")
  assert.equal(display.collapsed.title, "skill snapshot · Called skill context · COMPLETED")
})

test("formatToolTranscriptUpdate keeps legacy markdown summaries stable", () => {
  assert.equal(
    formatToolTranscriptUpdate({
      id: "tool-12",
      tool: "apply_patch",
      status: "completed",
      input: {
        patchText: [
          "*** Begin Patch",
          "*** Update File: src/app.ts",
          "@@",
          "-const oldValue = 1",
          "+const newValue = 2",
          "*** Delete File: src/old.ts",
          "*** End Patch",
        ].join("\n"),
      },
    }),
    [
      "**edit** · COMPLETED",
      "2 files · 1 updated, 1 deleted",
      "- Patched src/app.ts",
      "- Deleted src/old.ts",
    ].join("\n"),
  )
})

test("buildApplyPatchNewPreview hides old-side lines", () => {
  const [file] = readApplyPatchFiles({
    id: "tool-1",
    tool: "apply_patch",
    input: {
      patchText: [
        "*** Begin Patch",
        "*** Update File: src/app.ts",
        "@@",
        "-before()",
        "+after()",
        " context()",
        "*** End Patch",
      ].join("\n"),
    },
  })
  assert.ok(file)
  assert.deepEqual(buildApplyPatchNewPreview(file), [
    { kind: "meta", text: "@@" },
    { kind: "added", text: "after()" },
    { kind: "context", text: "context()" },
  ])
})

test("a namespaced Chariox write shows the kernel's returned diff, removals included, not a preview made from its input", () => {
  for (const tool of ["mcp__chariox__chariox_write_artifact", "mcp__chariox__write_artifact", "chariox_chariox_write_artifact"]) {
    const display = formatToolDisplay({
      id: "call_overwrite",
      tool,
      status: "completed",
      input: { path: "src/app.ts", content_text: "next()\n", domain: "text" },
      output: JSON.stringify({ applied: true, change: { path: "src/app.ts", kind: "update", diff: "--- a/src/app.ts\n+++ b/src/app.ts\n@@ -1,1 +1,1 @@\n-old()\n+next()", diff_truncated: false } }),
    })
    const patch = display.blocks.find((block) => block.kind === "patch")
    assert.ok(patch && patch.kind === "patch", tool)
    assert.ok(patch.files[0]!.diff?.includes("-old()"), `${tool}: the returned diff, with its removal, is kept`)
    assert.equal(display.title, "Wrote src/app.ts (+1 −1)", tool)
  }
})

test("a Codex file creation with a typed kind is an all-additions diff", () => {
  const raw = JSON.stringify([{ diff: "alpha\nbeta\n", kind: { type: "add" }, path: "/tmp/new.txt" }])
  const [file] = readApplyPatchFiles({ id: "tool-add", tool: "apply_patch", status: "completed", raw })
  assert.ok(file)
  assert.equal(file.kind, "add")
  assert.equal(file.title, "Created /tmp/new.txt")
  const added = buildApplyPatchNewPreview(file!).filter((line) => line.kind === "added").map((line) => line.text)
  assert.deepEqual(added, ["alpha", "beta"])
  const display = formatToolDisplay({ id: "tool-add", tool: "apply_patch", status: "completed", raw })
  assert.match(JSON.stringify(display), /\+2/)
})

test("a created file keeps every content line that starts with + or @@", () => {
  for (const content of ["++counter;\nreturn counter;\n", "+ item one\n+ item two\n", "@@ not a hunk @@\nplain\n"]) {
    const raw = JSON.stringify([{ diff: content, kind: { type: "add" }, path: "/tmp/new.txt" }])
    const [file] = readApplyPatchFiles({ id: "tool-add-raw", tool: "apply_patch", status: "completed", raw })
    const added = buildApplyPatchNewPreview(file!).filter((line) => line.kind === "added").map((line) => line.text)
    assert.deepEqual(added, content.trimEnd().split("\n"), JSON.stringify(content))
  }
})

test("a Codex typed update and move keep their kind and diff", () => {
  const raw = JSON.stringify([
    { diff: "@@ -1,2 +1,2 @@\n alpha\n-beta\n+gamma\n", kind: { type: "update", move_path: null }, path: "/tmp/a.txt" },
    { diff: "", kind: { type: "update", move_path: "/tmp/c.txt" }, path: "/tmp/b.txt" },
  ])
  const files = readApplyPatchFiles({ id: "tool-upd", tool: "apply_patch", status: "completed", raw })
  assert.deepEqual(files.map((file) => file.kind), ["update", "move"])
  assert.equal(files[1]?.filePath, "/tmp/c.txt")
})

test("MCP result text is shown as plain text under the call's arguments, never the result envelope", () => {
  const display = formatToolDisplay({
    id: "m1", tool: "request_credential_secret", title: "chariox", status: "completed", input: { label: "Token" },
    output: JSON.stringify({ _meta: null, content: [{ type: "text", text: "Secret stored." }], isError: false }),
  })
  assert.deepEqual(display.blocks, [
    { kind: "text", text: "**Input**" },
    { kind: "code", language: "json", text: JSON.stringify({ label: "Token" }, null, 2) },
    { kind: "text", text: "**Output**" },
    { kind: "code", language: "text", text: "Secret stored." },
  ])
})

test("an MCP result with a text summary and an embedded resource shows both", () => {
  const output = JSON.stringify({ content: [
    { type: "text", text: "Log attached" },
    { type: "resource", resource: { uri: "file:///log.txt", mimeType: "text/plain", text: "actual log" } },
  ] })
  const display = formatToolDisplay({ id: "m5", tool: "fetch_log", title: "chariox", status: "completed", input: {}, output })
  assert.deepEqual(display.blocks, [{ kind: "code", language: "text", text: "Log attached\n\nfile:///log.txt\nactual log" }])
})

test("a running MCP call shows its arguments and no raw markdown or status badge", () => {
  const display = formatToolDisplay({ id: "m2", tool: "request_credential_secret", title: "chariox", status: "running", input: { label: "Token" } })
  assert.deepEqual(display.blocks, [{ kind: "code", language: "json", text: JSON.stringify({ label: "Token" }, null, 2) }])
})

test("an MCP transport failure is one plain sentence", () => {
  const display = formatToolDisplay({
    id: "m3", tool: "request_credential_secret", title: "chariox", status: "failed",
    error: "Mcp error: -32000: local transport `runtime_tool_request_credential_secret` failed: invalid tool arguments: missing field `credential`",
  })
  assert.deepEqual(display.blocks, [{ kind: "text", text: "The tool could not run: its arguments were not valid." }])
  const other = formatToolDisplay({ id: "m4", tool: "x", title: "chariox", status: "failed", error: "Mcp error: -32001: Request timed out" })
  assert.deepEqual(other.blocks, [{ kind: "text", text: "The tool call failed." }])
})

test("a Claude result of text parts is shown as its text", () => {
  const display = formatToolDisplay({ id: "c1", tool: "Bash", status: "completed", input: { command: "ls" }, output: JSON.stringify([{ type: "text", text: "a.txt\nb.txt" }]) })
  assert.deepEqual(display.blocks, [{ kind: "code", language: "bash", text: "$ ls" }, { kind: "code", language: "text", text: "a.txt\nb.txt" }])
})

test("browser rows keep raster images and omission counts across status updates", () => {
  const png = "data:image/png;base64,AAAA"
  const update = mergeToolTranscriptUpdate({
    id: "capture", tool: "mcp__chariox__chariox_kernel_browser",
    input: { command: { op: "screenshot" } },
    output: "[Image: source: /local/capture.png]\nImage ready",
    images: ["https://example.org/a.png", "data:image/svg+xml;base64,AAAA", png],
    images_omitted: 1,
  }, { id: "capture", status: "completed" })
  const display = formatToolDisplay(update)
  assert.equal(display.title, "Looked at the browser page")
  assert.doesNotMatch(JSON.stringify(display), /local\/capture/)
  assert.doesNotMatch(formatToolTranscriptUpdate(update), /local\/capture/)
  assert.deepEqual(display.blocks.slice(-2), [{ kind: "image", src: png }, { kind: "text", text: "Image omitted (too large)" }])
  assert.equal(display.blocks.filter(block => block.kind === "image").length, 1)
  const many = formatToolDisplay({ ...update, images: Array(6).fill(png), images_omitted: 2 })
  assert.equal(many.blocks.filter(block => block.kind === "image").length, 4)
  assert.deepEqual(many.blocks.at(-1), { kind: "text", text: "2 images omitted (too large)" })
})

test("exec_command carries its command in cmd", () => {
  const display = formatToolDisplay({ id: "cmd", tool: "exec_command", input: { cmd: "git status" } })
  assert.equal(display.summary, "$ git status")
})
