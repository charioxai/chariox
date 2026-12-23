// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../../terminal-os/test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"

test("1394 Wave 194: the workspace, extensions and file viewer panels are memoized", async () => {
  const { WorkspaceSidebarPanel } = await import("./WorkspaceSidebarPanelMount.js")
  const { ExtensionsSidebarPanel } = await import("./ExtensionsSidebarPanelMount.js")
  const { WorkspaceFileViewer } = await import("./WorkspaceFileViewerMount.js")
  for (const [name, panel] of Object.entries({ WorkspaceSidebarPanel, ExtensionsSidebarPanel, WorkspaceFileViewer })) {
    assert.equal((panel as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), `${name} must be memoized`)
  }
})
