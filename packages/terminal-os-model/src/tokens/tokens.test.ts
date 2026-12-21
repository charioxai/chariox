// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { builtInThemes } from "../themes/built-in.js"
import { tokenDescriptions } from "./descriptions.js"
import { layerDeclarations, layers, tokenDeclarations, tokens } from "./registry.js"
import { checkThemeDocument } from "./theme-check.js"
import { resolvedTokenValue, themeDeclarations } from "./theme-document.js"

test("B0-4 every built-in theme passes the theme-document check", () => {
  assert.equal(builtInThemes.length, 10)
  for (const theme of builtInThemes) assert.deepEqual(checkThemeDocument(JSON.parse(JSON.stringify(theme))), { ok: true, document: theme }, theme.id)
})

test("B0-4 a theme with an unknown token, a url(), a length for a colour and schema 2 is refused, naming each problem", () => {
  const original = builtInThemes[0]!
  const broken = { ...original, schema: 2, tokens: { global: { ...original.tokens.global, accent: "url(https://example.com/x.png)", ink: "12px", sparkle: "#fff" }, services: { panes: { keyword: "#000" }, clock: { face: "#fff" } } } }
  const result = checkThemeDocument(broken)
  assert.equal(result.ok, false)
  const problems = result.ok ? [] : result.problems
  for (const named of [/schema is 2/, /"accent" must be a colour; "url\(/, /"ink" must be a colour; "12px"/, /"sparkle" is not a token/, /"clock" is not a service/]) {
    assert.ok(problems.some(problem => named.test(problem)), `${named} in ${JSON.stringify(problems)}`)
  }
  assert.equal(problems.length, 5)
})

test("B0-4 values are typed: a service token by its short name, a font list, a shadow and a border", () => {
  const theme = { schema: 1, id: "test", name: "Test", base: "dark", tokens: {
    global: { "ui-font": "\"Inter\", system-ui", "window-shadow": "0 8px 20px rgb(0 0 0 / 40%), inset 0 0 0 1px #fff", rule: "2px dashed #123", "ui-text": "2px", "desk-slide-duration": "0.2s" },
    services: { "agent-pane": { text: "17px" }, panes: { "active-shadow-deep": "40%" } },
  } }
  assert.equal(checkThemeDocument(theme).ok, true)
  for (const [key, value] of [["ui-font", "Inter; color: red"], ["window-shadow", "0 0 var(--x)"], ["rule", "solid url(x)"], ["ui-text", "large"], ["desk-slide-duration", "fast"]] as const) {
    const bad = checkThemeDocument({ ...theme, tokens: { global: { [key]: value } } })
    assert.equal(bad.ok, false, `${key}: ${value}`)
  }
  assert.equal(checkThemeDocument({ ...theme, tokens: { services: { panes: { "ap-text": "1px" } } } }).ok, false, "another service's token is not this service's")
})

test("B0-2 every token resolves in every built-in theme, reading only registry tokens", () => {
  for (const theme of builtInThemes) for (const token of tokens) {
    const value = resolvedTokenValue(theme, token.name)
    assert.ok(value.length > 0 && !value.includes("var("), `${theme.id} --${token.name}: ${value}`)
  }
})

test("a theme paints only its own values, in registry order", () => {
  const dracula = builtInThemes.find(theme => theme.id === "dracula")!
  const own = themeDeclarations(dracula)
  assert.ok(own.some(([name, value]) => name === "pane-ansi-green" && value === "#50fa7b"), "a service value is painted under its full name")
  assert.equal(own.some(([name]) => name === "pink"), false, "a token the theme leaves alone follows its default")
  assert.equal(resolvedTokenValue(dracula, "pink"), resolvedTokenValue(dracula, "accent"))
  assert.equal(resolvedTokenValue(dracula, "pane-added"), "#50fa7b")
  const order = tokens.map(token => token.name)
  assert.deepEqual(own.map(([name]) => name), [...own.map(([name]) => name)].sort((a, b) => order.indexOf(a) - order.indexOf(b)))
})

test("the generated defaults declare every token and layer once", () => {
  const declared = [...tokenDeclarations().matchAll(/--([\w-]+):/g)].map(match => match[1])
  assert.deepEqual(declared, tokens.map(token => token.name))
  assert.equal(new Set(declared).size, declared.length)
  assert.deepEqual([...layerDeclarations().matchAll(/--([\w-]+):/g)].map(match => match[1]), Object.keys(layers))
})

test("every token has a one-line description, and nothing else has one", () => {
  assert.deepEqual(Object.keys(tokenDescriptions).sort(), tokens.map(token => token.name).sort())
  for (const [name, description] of Object.entries(tokenDescriptions)) assert.ok(description.length > 8 && !description.includes("\n"), name)
})

test("row 1156 solid call Answer/Decline tokens stay strong green/red with white labels in dark themes", () => {
  for (const theme of builtInThemes) {
    assert.equal(resolvedTokenValue(theme, "call-accept-fill"), "#18834b", `${theme.id} call-accept-fill`)
    assert.equal(resolvedTokenValue(theme, "call-decline-fill"), "#bf4038", `${theme.id} call-decline-fill`)
    assert.equal(resolvedTokenValue(theme, "call-action-label"), "#ffffff", `${theme.id} call-action-label`)
  }
})
