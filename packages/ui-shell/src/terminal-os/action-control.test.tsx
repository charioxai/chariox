// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { readFileSync, readdirSync } from "node:fs"
import test from "node:test"
import { renderToStaticMarkup } from "react-dom/server"

import { ActionControl } from "./action-control.js"
import { personOnlyControlNames, shellUiDeclarations } from "./ui-actions/shell-ui-catalogue.js"

test("ActionControl names the control's action and adds nothing to what is drawn", () => {
  assert.equal(renderToStaticMarkup(<ActionControl action="dock.hide"><button type="button" className="bar-button">Dock</button></ActionControl>),
    '<button type="button" class="bar-button" data-ui-action="dock.hide">Dock</button>')
})

test("every ActionControl in the shell names an action of the catalogue or a person-only control", () => {
  const source = new URL("../../src/terminal-os/", import.meta.url)
  const callable = shellUiDeclarations.map(declaration => declaration.name as string)
  const personOnly: readonly string[] = personOnlyControlNames
  assert.deepEqual(callable.filter(name => personOnly.includes(name)), [], "a person-only control is never agent-callable")
  const declared = new Set<string>([...callable, ...personOnly])
  const used: string[] = []
  for (const file of readdirSync(source, { recursive: true })) {
    if (typeof file !== "string" || !file.endsWith(".tsx") || file.endsWith(".test.tsx")) continue
    const text = readFileSync(new URL(file, source), "utf8")
    // A computed name (`action={action}`) is typed ShellUiActionName, so the typecheck holds it to the catalogue; a literal one is checked here.
    for (const match of text.matchAll(/<ActionControl\b([^>]*)>/g)) { const literal = /\baction="([^"]+)"/.exec(match[1]!)?.[1]; if (literal !== undefined) used.push(`${file} ${literal}`) }
  }
  assert.ok(used.length > 0, "the shell has ActionControls")
  assert.deepEqual(used.filter(entry => !declared.has(entry.split(" ")[1]!)), [])
})
