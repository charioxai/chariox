// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { cleanup, render } from "@testing-library/react"
import { ToolBody } from "./pane-tool.js"

test.afterEach(cleanup)

const png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="

test("row 763: expanded browser screenshot shows only the picture without raw JSON or paths", () => {
  const snapshot = {
    id: "kb-shot-1",
    tool: "mcp__chariox__chariox_kernel_browser",
    status: "done",
    input: { command: { generation: 2, op: "screenshot", tab_id: "host-tab-1" } },
    output: "{\"document_id\":\"doc-1\"}",
    images: [png],
  }
  const { container } = render(<ToolBody text={JSON.stringify(snapshot)} />)
  assert.equal(container.querySelector<HTMLImageElement>("[data-pane-image] img")?.getAttribute("src"), png)
  const expandedText = container.textContent ?? ""
  assert.doesNotMatch(expandedText, /Input|Output|"op":\s*"screenshot"|host-tab-|document_id/)
})

test("row 763: failed browser screenshot with no image still shows plain failure text", () => {
  const snapshot = {
    id: "kb-shot-fail",
    tool: "mcp__chariox__chariox_kernel_browser",
    status: "failed",
    input: { command: { generation: 2, op: "screenshot", tab_id: "host-tab-1" } },
    error: "Tab is not ready yet.",
  }
  const { container } = render(<ToolBody text={JSON.stringify(snapshot)} />)
  const expandedText = container.textContent ?? ""
  assert.ok(expandedText.includes("Tab is not ready yet."), `expected failure text, got: ${JSON.stringify(expandedText)}`)
})
