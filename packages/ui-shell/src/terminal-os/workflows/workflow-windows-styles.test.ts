// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { readFileSync } from "node:fs"
import { fileURLToPath } from "node:url"
import { mountShellSheets } from "../shell-sheets.js"

test("WorkflowWindows installs overviewStyles synchronously at module load instead of after mount", async () => {
  const source = readFileSync(fileURLToPath(new URL("../../../src/terminal-os/workflows/workflow-windows.tsx", import.meta.url)), "utf8")
  assert.doesNotMatch(source, /import\(["']\.\.\/overview-styles\.js["']\)/, "overviewStyles must not be dynamically imported after mount")

  mountShellSheets(document)
  await import("./workflow-windows.js")
  const hasOverviewRules = [...document.head.querySelectorAll("style")].some(style => (style.textContent ?? "").includes(".window-list-overlay"))
  assert.equal(hasOverviewRules, true, "importing workflow-windows installs overviewStyles before the first paint")
})
