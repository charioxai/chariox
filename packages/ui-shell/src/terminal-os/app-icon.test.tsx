// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import fs from "node:fs"
import test from "node:test"
import { fileURLToPath } from "node:url"

import { parseMonochromeSvg } from "./app-icon.js"

const toSvgDataUrl = (svg: string) => `data:image/svg+xml;base64,${Buffer.from(svg, "utf8").toString("base64")}`

test("parses built-in one-colour App icons (mail, calendar, camera) as currentColor inline SVG", () => {
  for (const app of ["mail", "calendar", "camera"]) {
    const svgText = fs.readFileSync(
      fileURLToPath(new URL(`../../../../apps/${app}/ui/icon.svg`, import.meta.url)),
      "utf8",
    )
    const parsed = parseMonochromeSvg(toSvgDataUrl(svgText))
    assert.ok(parsed, `expected ${app} icon.svg to parse as monochrome SVG`)
    assert.equal(parsed.viewBox, "0 0 24 24")
    assert.equal(parsed.rootProps.stroke, "currentColor")
    assert.equal(parsed.rootProps.fill, "none")
    assert.ok(parsed.children.length > 0)
  }
})

test("normalizes dark achromatic monochrome SVGs and implicit black fills to currentColor", () => {
  const darkStroke = parseMonochromeSvg(
    toSvgDataUrl(`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#111"><rect x="2" y="2" width="20" height="20"/></svg>`),
  )
  assert.ok(darkStroke)
  assert.equal(darkStroke.rootProps.stroke, "currentColor")

  const implicitFill = parseMonochromeSvg(
    toSvgDataUrl(`<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24"><path d="M4 4h16v16H4z"/></svg>`),
  )
  assert.ok(implicitFill)
  assert.equal(implicitFill.viewBox, "0 0 24 24")
  assert.equal(implicitFill.rootProps.fill, "currentColor")

  const utf8DataUrl = `data:image/svg+xml,${encodeURIComponent(`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><circle cx="8" cy="8" r="6" fill="rgb(17, 17, 17)"/></svg>`)}`
  const parsedUtf8 = parseMonochromeSvg(utf8DataUrl)
  assert.ok(parsedUtf8)
  assert.equal(parsedUtf8.children[0]?.props.fill, "currentColor")
})

test("keeps multi-colour, light-on-dark two-tone, and non-static SVGs untouched as img", () => {
  const blueTodo = parseMonochromeSvg(
    toSvgDataUrl(`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><rect width="24" height="24" rx="5" fill="#2563eb"/><path d="M6 12l4 4 8-8" fill="none" stroke="#fff" stroke-width="2"/></svg>`),
  )
  assert.equal(blueTodo, null)

  const greenBadge = parseMonochromeSvg(
    toSvgDataUrl(`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><rect width="24" height="24" fill="#2a7"/></svg>`),
  )
  assert.equal(greenBadge, null)

  const blackAndWhiteBadge = parseMonochromeSvg(
    toSvgDataUrl(`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><rect width="24" height="24" fill="#111"/><path d="M6 12l4 4 8-8" fill="none" stroke="#fff" stroke-width="2"/></svg>`),
  )
  assert.equal(blackAndWhiteBadge, null)

  const withGradient = parseMonochromeSvg(
    toSvgDataUrl(`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><defs><linearGradient id="g"><stop offset="0%" stop-color="#000"/></linearGradient></defs><rect width="24" height="24" fill="url(#g)"/></svg>`),
  )
  assert.equal(withGradient, null)

  const withScript = parseMonochromeSvg(
    toSvgDataUrl(`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><script>alert(1)</script><rect width="24" height="24" fill="#000"/></svg>`),
  )
  assert.equal(withScript, null)

  const png = parseMonochromeSvg("data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==")
  assert.equal(png, null)
})
