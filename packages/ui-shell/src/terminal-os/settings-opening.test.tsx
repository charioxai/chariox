// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import test from "node:test"

// React keeps the content of a boundary back for 300 ms once its fallback was shown, so a page that arrives 20 ms late appears after 320.
test("no page of Settings and no menu a press opens is loaded through lazy()", () => {
  for (const file of ["settings-window", "settings-pages", "settings-accounts", "dictation-settings", "lazy-surfaces"]) {
    const source = readFileSync(new URL(`../../src/terminal-os/${file}.tsx`, import.meta.url), "utf8")
    assert.doesNotMatch(source, /\blazy\(\(\)/, file)
  }
  for (const [file, name] of [["prompt-bar", "agent-usage-menu"], ["index", "uninstall-app-confirm"]]) {
    const source = readFileSync(new URL(`../../src/terminal-os/${file}.tsx`, import.meta.url), "utf8")
    assert.doesNotMatch(source, new RegExp(`lazy\\(\\(\\) => import\\("\\./${name}`), file)
  }
})
