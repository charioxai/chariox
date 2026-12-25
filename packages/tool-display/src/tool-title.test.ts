// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import { TOOL_DISPLAY_ICON_GLYPHS, formatToolDisplay, toolDisplayIcon, toolDisplayTitle } from "./index.js"

// MP-08 / MP-10 (panes R2, PANE-02): titles are verb + object, never a raw
// underscore function name, and identical for every client.
test("tool titles use a verb and an object for each provider's tool shapes", () => {
  const cases: Array<[Parameters<typeof toolDisplayTitle>[0], string]> = [
    // Codex app-server
    [{ id: "1", tool: "bash", status: "completed", input: { command: "/bin/bash -lc 'git status --short'" } }, "Ran git status --short"],
    [{ id: "2", tool: "bash", status: "running", input: { command: "/bin/bash -lc 'cargo test -p kernel'" } }, "Running cargo test -p kernel"],
    [{ id: "3", tool: "bash", status: "completed", input: { command: "/bin/bash -lc 'cat README.md'" } }, "Read README.md"],
    [{ id: "4", tool: "bash", status: "completed", input: { command: "/bin/bash -lc 'ls -la'" } }, "Listed files"],
    [{ id: "5", tool: "bash", status: "completed", input: { command: "/bin/bash -lc 'rg -n toolDisplay packages'" } }, "Searched for toolDisplay in packages"],
    [{ id: "6", tool: "bash", status: "completed", input: { command: "/bin/bash -lc 'echo hi > /tmp/a.txt && cat /tmp/a.txt'" } }, "Ran echo hi > /tmp/a.txt && cat /tmp/a.txt"],
    // MP-08 / MP-10 (panes R2 follow-up): option values are not the pattern; double-quoted scripts unescape.
    [{ id: "6b", tool: "bash", status: "completed", input: { command: "/bin/bash -lc \"rg --hidden -n -w --max-count 3 --glob '!.git/**' 'pane' .\"" } }, "Searched for pane in ."],
    [{ id: "6c", tool: "bash", status: "completed", input: { command: "/bin/bash -lc \"printf 'hello\\\\n' > /tmp/x\"" } }, "Ran printf 'hello\\n' > /tmp/x"],
    // NC-05: an agent's notification to the person reads as one line in the pane.
    [{ id: "6d", tool: "mcp__chariox__chariox_notify_person", status: "completed", input: { title: "PR review done" } }, "Notified you: PR review done"],
    [{ id: "6e", tool: "chariox.notify_person", status: "running", input: { title: "Build green" } }, "Notifying you: Build green"],
    [{ id: "7", tool: "search_docs", title: "context7", status: "completed", input: { q: "x" } }, "Called context7.search docs"],
    // Claude Code
    [{ id: "c1", tool: "Bash", status: "running", input: { command: "npm test", description: "Run tests" } }, "Running npm test"],
    [{ id: "c2", tool: "Read", status: "completed", input: { file_path: "/repo/src/app.ts" } }, "Read /repo/src/app.ts"],
    [{ id: "c3", tool: "Edit", status: "completed", input: { file_path: "src/app.ts", old_string: "a", new_string: "b" } }, "Edited src/app.ts"],
    [{ id: "c4", tool: "Write", status: "completed", input: { file_path: "notes.md", content: "x" } }, "Wrote notes.md"],
    [{ id: "c5", tool: "Grep", status: "completed", input: { pattern: "TODO", path: "src" } }, "Searched for TODO in src"],
    [{ id: "c6", tool: "Glob", status: "completed", input: { pattern: "**/*.ts" } }, "Searched files matching **/*.ts"],
    [{ id: "c7", tool: "WebFetch", status: "completed", input: { url: "https://example.com", prompt: "x" } }, "Fetched https://example.com"],
    [{ id: "c8", tool: "WebSearch", status: "completed", input: { query: "chariox" } }, "Searched the web for chariox"],
    [{ id: "c9", tool: "TodoWrite", status: "completed", input: { todos: [] } }, "Updated plan"],
    [{ id: "c10", tool: "mcp__github__create_pull_request", status: "completed", input: {} }, "Called github.create pull request"],
    [{ id: "c11", tool: "mcp__chariox__chariox_request_popup", status: "completed", input: {} }, "Asked a question"],
    [{ id: "v1", tool: "chariox.visual.show", status: "completed", input: { html: "<p>x</p>" } }, "Showed a page"],
    [{ id: "v2", tool: "mcp__chariox__chariox_visual_show", status: "running", input: { path: "/w/chart.html" } }, "Showing a page"],
    [{ id: "c1", tool: "mcp__chariox__chariox_call_read", status: "completed", input: { who: "Mia" } }, "Looked for the call"],
    [{ id: "c2", tool: "chariox.call.text", status: "completed", input: { with: "Mia Berg" } }, "Read the call with Mia Berg"],
    [{ id: "c12", tool: "chariox.call.text", status: "completed", input: { with: "Mia Berg", call_started_at_ms: 5, kept: "recents" } }, "The text of this call is in Recents"],
    [{ id: "w1", tool: "chariox.wait", status: "running", input: { reason: "the build" } }, "Waiting"],
    [{ id: "w2", tool: "chariox.wait", status: "completed", input: { reason: "the build" } }, "Waited"],
    [{ id: "v3", tool: "chariox.visual.preview", status: "completed", input: { html: "<p>x</p>" } }, "Previewed a page"],
    [{ id: "v5", tool: "chariox_chariox_visual_show", status: "pending" }, "Showing a page"],
    [{ id: "v4", tool: "chariox_visual_preview", status: "running", input: {} }, "Previewing a page"],
    [{ id: "c11", tool: "Task", status: "running", input: { description: "Audit the pane", prompt: "..." } }, "Delegating Audit the pane"],
    // OpenCode
    [{ id: "o1", tool: "read", status: "completed", input: { filePath: "/w/README.md" } }, "Read /w/README.md"],
    [{ id: "o2", tool: "edit", status: "running", input: { filePath: "a.ts", oldString: "x", newString: "y" } }, "Editing a.ts"],
    [{ id: "o3", tool: "list", status: "completed", input: { path: "/w" } }, "Listed /w"],
    [{ id: "o4", tool: "webfetch", status: "completed", input: { url: "https://developer.mozilla.org", format: "markdown" } }, "Fetched https://developer.mozilla.org"],
    [{ id: "o5", tool: "todowrite", status: "completed", input: { todos: [] } }, "Updated plan"],
    [{ id: "o6", tool: "some_custom_tool", status: "completed" }, "Called some custom tool"],
  ]
  const formattedTitles: Record<string, string> = {
    c3: "Edited src/app.ts (+1 −1)", c4: "Wrote notes.md (+1 −0)",
  }
  for (const [update, expected] of cases) {
    const title = toolDisplayTitle(update)
    assert.equal(title, expected, JSON.stringify(update))
    assert.equal(formatToolDisplay(update).title, formattedTitles[update.id] ?? expected)
    assert.doesNotMatch(title, /_/)
  }
})

test("patch tool titles name the file and the line counts", () => {
  const display = formatToolDisplay({
    id: "p1",
    tool: "apply_patch",
    status: "completed",
    raw: JSON.stringify([{ path: "src/app.ts", kind: "update", diff: "@@ -1,2 +1,2 @@\n-old()\n+next()\n+more()" }]),
  })
  assert.equal(display.title, "Edited src/app.ts (+2 −1)")
})

// MP-08 / MP-10 (panes, Miguel 2026-10-12 addition A): every tool row has an
// icon left of its title, one per tool kind, shared by web and TUI.
test("tool icons follow the tool kind for each provider's tool shapes", () => {
  const cases: Array<[Parameters<typeof toolDisplayIcon>[0], ReturnType<typeof toolDisplayIcon>]> = [
    [{ id: "1", tool: "exec_command", input: { cmd: "/bin/bash -lc 'pnpm test'" } }, "terminal"],
    [{ id: "2", tool: "bash", input: { command: "/bin/bash -lc 'cat README.md'" } }, "read"],
    [{ id: "3", tool: "bash", input: { command: "rg -n pane src" } }, "search"],
    [{ id: "4", tool: "Read", input: { file_path: "/w/a.ts" } }, "read"],
    [{ id: "5", tool: "read", title: "screenshot.png", input: { filePath: "/w/screenshot.png" } }, "read"],
    [{ id: "6", tool: "edit", input: { filePath: "a.ts", oldString: "x", newString: "y" } }, "edit"],
    [{ id: "7", tool: "Write", input: { file_path: "notes.md", content: "x" } }, "edit"],
    [{ id: "8", tool: "Grep", input: { pattern: "TODO" } }, "search"],
    [{ id: "9", tool: "webfetch", input: { url: "https://example.com" } }, "web"],
    [{ id: "10", tool: "mcp__playwright__browser_navigate", input: { url: "https://example.com" } }, "browser"],
    [{ id: "11", tool: "mcp__context7__search_docs", input: { q: "x" } }, "mcp"],
    [{ id: "12", tool: "search_docs", title: "context7", input: { q: "x" } }, "mcp"],
    [{ id: "13", tool: "Task", input: { description: "Audit" } }, "agent"],
    [{ id: "14", tool: "todowrite", input: { todos: [] } }, "plan"],
    [{ id: "15", tool: "mystery" }, "tool"],
    [{ id: "16", tool: "chariox_chariox_list_extensions", input: {} }, "mcp"],
    [{ id: "17", tool: "chariox.chariox.list_extensions", input: {} }, "mcp"],
    [{ id: "18", tool: "charioxify" }, "tool"],
  ]
  for (const [update, icon] of cases) {
    assert.equal(toolDisplayIcon(update), icon, `${update.tool}`)
    assert.equal(formatToolDisplay(update).icon, icon)
  }
  for (const glyph of Object.values(TOOL_DISPLAY_ICON_GLYPHS)) {
    assert.equal([...glyph].length, 1)
  }
})

// MP-08 / MP-10 (panes Phase-1 drill): OpenCode's workspace-relative title
// ("../../tmp/a.txt") does not repeat the file the row title already names.
test("file tool summaries skip the provider's relative copy of the path", () => {
  const display = formatToolDisplay({
    id: "w1",
    tool: "write",
    status: "completed",
    title: "../../../../tmp/a.txt",
    input: { filePath: "/tmp/a.txt", content: "x" },
    output: "Wrote file successfully.",
  })
  assert.equal(display.title, "Wrote /tmp/a.txt (+1 −0)")
  assert.doesNotMatch(display.summary, /\.\.\//)
  assert.equal(formatToolDisplay({ id: "m1", tool: "search_docs", title: "context7", input: { q: "x" } }).summary, "context7")
})

test("MP-08 / MP-10 shell titles keep explicit search patterns and ordinary listing flags", () => {
  for (const [command, expected] of [
    ["rg -e TODO src", "Searched for TODO in src"],
    ["grep --regexp TODO src", "Searched for TODO in src"],
    ["rg --regexp=TODO src", "Searched for TODO in src"],
    ["ls -A src", "Listed src"],
    ["ls -t src", "Listed src"],
    ["cat -A README.md", "Read README.md"],
  ]) assert.equal(toolDisplayTitle({id:"review-search",tool:"bash",status:"completed",input:{command:command!}}), expected)
})

// MP-08 / MP-10: -f supplies a pattern file; following operands remain paths.
test("shell search titles preserve pattern-file operands", () => {
  for (const command of ["rg -f patterns.txt src", "grep --file patterns.txt src", "rg --file=patterns.txt src"]) {
    assert.equal(toolDisplayTitle({ id: "patterns", tool: "bash", status: "completed", input: { command } }), "Searched using patterns from patterns.txt in src")
  }
})

// Row 763: kernel browser tool calls render plain-English titles across all provider naming shapes.
test("kernel browser tool calls use plain-English titles across provider naming shapes", () => {
  const screenshotInput = { command: { generation: 2, op: "screenshot", tab_id: "host-tab-c5126a4d-73db-4eb2-82a7-48c242ba3c1f" } }
  for (const tool of [
    "mcp__chariox__chariox_kernel_browser",
    "mcp__chariox__kernel_browser",
    "chariox.kernel_browser",
    "chariox_kernel_browser",
    "chariox.kernel browser",
    "kernel_browser",
  ]) {
    const done = { id: "kb-s", tool, status: "completed", input: screenshotInput }
    const running = { id: "kb-sr", tool, status: "running", input: screenshotInput }
    assert.equal(toolDisplayTitle(done), "Looked at the browser page", tool)
    assert.equal(toolDisplayTitle(running), "Looking at the browser page", tool)
    assert.doesNotMatch(toolDisplayTitle(done), /screenshot/i, tool)
    assert.doesNotMatch(toolDisplayTitle(running), /screenshot/i, tool)
    assert.equal(toolDisplayIcon(done), "browser", tool)
  }

  const ops: Array<[Record<string, unknown>, string, string]> = [
    [{ command: { op: "open", url: "http://127.0.0.1:42921/signin.html" } }, "Opened http://127.0.0.1:42921/signin.html", "Opening http://127.0.0.1:42921/signin.html"],
    [{ command: { op: "navigate", url: "https://example.com" } }, "Navigated to https://example.com", "Navigating to https://example.com"],
    [{ command: { op: "close", tab_id: "t", generation: 1 } }, "Closed a browser tab", "Closing a browser tab"],
    [{ command: { op: "snapshot", tab_id: "t", generation: 1 } }, "Inspected the browser page", "Inspecting the browser page"],
    [{ command: { op: "state" } }, "Checked browser tabs", "Checking browser tabs"],
    [{ command: { op: "find", tab_id: "t", generation: 1, query: "Sign in" } }, "Searched the browser page for Sign in", "Searching the browser page for Sign in"],
    [{ command: { op: "input", tab_id: "t", generation: 1, input: { kind: "click", x: 10, y: 20 } } }, "Clicked in the browser", "Clicking in the browser"],
    [{ command: { op: "input", tab_id: "t", generation: 1, input: { kind: "text", text: "hi" } } }, "Typed in the browser", "Typing in the browser"],
    [{ command: { op: "input", tab_id: "t", generation: 1, input: { kind: "key", key: "Enter" } } }, "Pressed a key in the browser", "Pressing a key in the browser"],
    [{ command: { op: "input", tab_id: "t", generation: 1, input: { kind: "scroll", x: 1, y: 2, delta_x: 0, delta_y: 40 } } }, "Scrolled the browser", "Scrolling the browser"],
    [{ command: { op: "save", tab_id: "t", generation: 1, path: "out.png" } }, "Saved out.png", "Saving out.png"],
    [{ command: { op: "wait", tab_id: "t", generation: 1, text: "Welcome" } }, "Waited for the browser", "Waiting for the browser"],
    [{ command: { op: "start" } }, "Started the browser", "Starting the browser"],
    [{ command: { op: "stop" } }, "Stopped the browser", "Stopping the browser"],
    [{ command: { op: "restart" } }, "Restarted the browser", "Restarting the browser"],
  ]
  for (const [input, expectedDone, expectedRunning] of ops) {
    assert.equal(toolDisplayTitle({ id: "kb", tool: "chariox.kernel_browser", status: "completed", input }), expectedDone)
    assert.equal(toolDisplayTitle({ id: "kb", tool: "chariox.kernel_browser", status: "running", input }), expectedRunning)
  }

  assert.equal(toolDisplayTitle({ id: "kl", tool: "chariox.load_kernel_browser", status: "completed", input: {} }), "Loaded the browser")
  assert.equal(toolDisplayTitle({ id: "kl", tool: "mcp__chariox__chariox_load_kernel_browser", status: "running", input: {} }), "Loading the browser")
  assert.equal(toolDisplayTitle({ id: "kp", tool: "chariox.kernel_browser_paste_secret", status: "completed", input: {} }), "Filled a secret in the browser")
})

test("chariox.events.* housekeeping tool calls render plain-English titles across all provider naming shapes", () => {
  const shapes: Array<[Parameters<typeof toolDisplayTitle>[0], string, string]> = [
    [{ id: "e1", tool: "chariox.events.ack", input: { sequence: 42 } }, "Acknowledged events", "Acknowledging events"],
    [{ id: "e2", tool: "chariox_events_ack", input: { sequence: 42 } }, "Acknowledged events", "Acknowledging events"],
    [{ id: "e3", tool: "mcp__chariox__chariox_events_ack", input: { sequence: 42 } }, "Acknowledged events", "Acknowledging events"],
    [{ id: "e4", tool: "mcp__chariox__events_ack", input: { sequence: 42 } }, "Acknowledged events", "Acknowledging events"],
    [{ id: "e5", tool: "events_ack", title: "chariox", input: { sequence: 42 } }, "Acknowledged events", "Acknowledging events"],
    [{ id: "e6", tool: "chariox.events.inbox", input: { after: 41 } }, "Checked inbox", "Checking inbox"],
    [{ id: "e7", tool: "mcp__chariox_local__chariox_events_inbox", input: { after: 41 } }, "Checked inbox", "Checking inbox"],
    [{ id: "e8", tool: "events.inbox", title: "chariox", input: { after: 41 } }, "Checked inbox", "Checking inbox"],
    [{ id: "e9", tool: "chariox.events.yield", input: { sources: [] } }, "Waited for updates", "Waiting for updates"],
    [{ id: "e10", tool: "chariox.events.wait", input: {} }, "Waited for updates", "Waiting for updates"],
    [{ id: "e11", tool: "chariox.events.blocked", input: { reason: "need choice" } }, "Paused for input", "Pausing for input"],
    [{ id: "e12", tool: "chariox.events.process", input: { pid: 1234 } }, "Tracked a background command", "Tracking a background command"],
    [{ id: "e13", tool: "chariox.events.timer", input: { delay_seconds: 20 } }, "Scheduled a reminder", "Scheduling a reminder"],
    [{ id: "e14", tool: "chariox.events.schedule", input: { cron: "*/5 * * * *" } }, "Scheduled a reminder", "Scheduling a reminder"],
    [{ id: "e15", tool: "chariox.events.cancel", input: { id: "t1" } }, "Cancelled a background wait", "Cancelling a background wait"],
    [{ id: "e16", tool: "chariox.events.unknown_op", input: {} }, "Handled background events", "Handling background events"],
  ]
  for (const [base, expectedDone, expectedRunning] of shapes) {
    const done = toolDisplayTitle({ ...base, status: "completed" })
    const running = toolDisplayTitle({ ...base, status: "running" })
    assert.equal(done, expectedDone, base.tool)
    assert.equal(running, expectedRunning, base.tool)
    assert.doesNotMatch(done, /chariox\.events|events_/i, base.tool)
    assert.doesNotMatch(running, /chariox\.events|events_/i, base.tool)
  }
  assert.equal(
    toolDisplayTitle({ id: "other", tool: "events_ack", title: "other-server", status: "completed", input: {} }),
    "Called other-server.events ack",
    "unrelated MCP servers keep their server.tool fallback",
  )
})

test("row 1802: the row of a read call says when the call was, with the day when it was not today", () => {
  const title = (at: Date) => toolDisplayTitle({ id: "c", tool: "chariox.call.text", status: "completed", input: { with: "Mia Berg", call_started_at_ms: at.getTime() } })
  const today = new Date()
  today.setHours(14, 3, 0, 0)
  assert.match(title(today), /^Read the call with Mia Berg, (?:2:03\sPM|14:03)$/)
  assert.match(title(new Date(2025, 2, 9, 14, 3)), /^Read the call with Mia Berg, .*9.*, (?:2:03\sPM|14:03)$/)
})
