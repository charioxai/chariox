// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The transcript's styles are sent with every trigger page. A rule for a class that no program of the page writes is dead weight.
import assert from "node:assert/strict"
import { readFileSync, readdirSync } from "node:fs"
import { createRequire } from "node:module"
import path from "node:path"
import test from "node:test"

const root = path.resolve(import.meta.dirname, "..")
const styles = path.join(root, "packages/transcript-view/src/styles")
const read = folder => readdirSync(folder, { recursive: true }).filter(name => /\.(ts|mjs)$/.test(name) && !name.includes(".test.")).map(name => path.join(folder, name))

test("every class the transcript's styles name is written by a program of the page", () => {
  const programs = ["packages/transcript-view/src", "packages/agent-trigger-gateway/src", "apps/server/src"].flatMap(folder => read(path.join(root, folder)))
    .filter(file => !file.startsWith(styles + path.sep)).map(file => readFileSync(file, "utf8")).join("\n")
  // A formula's classes are written by KaTeX while the page runs, in the text and in a line of its own.
  const katex = createRequire(path.join(root, "packages/transcript-view/package.json"))("katex")
  const formulas = [true, false].map(displayMode => katex.renderToString("\\frac{x+1}{2}", { displayMode })).join("\n")
  const written = new Set((programs + formulas).match(/[A-Za-z][\w-]*/g))
  const named = new Set(read(styles).flatMap(file => {
    // Only what stands before a brace is a selector; comments and values name no class, and one inside :not() is meant to be absent.
    const css = readFileSync(file, "utf8").replace(/\/\*[\s\S]*?\*\//g, "").replace(/:not\([^()]*\)/g, "")
    return [...css.matchAll(/([^{};`]+)\{/g)].flatMap(([, selector]) => selector.trim().startsWith("@") ? [] : [...selector.matchAll(/\.([A-Za-z][\w-]*)/g)].map(match => match[1]))
  }))
  assert.ok(named.size > 50)
  assert.deepEqual([...named].filter(name => !written.has(name)).sort(), [])
})

test("a formula on its own line stands at the left, close to the text around it", () => {
  const css = readFileSync(path.join(styles, "freeform/markdown.ts"), "utf8")
  assert.match(css, /\.freeform-md-math-display \.katex-display \{\s*margin: 0\.25em 0;\s*text-align: left;/)
})
