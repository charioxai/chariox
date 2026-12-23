// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { readdirSync, readFileSync } from "node:fs"
import test from "node:test"
import { fileURLToPath } from "node:url"
import { iconShapes } from "./icons.js"

// `Icon` draws nothing for a name without a shape, so a missing one shows only as an empty space.
test("every icon the shell names has a shape", () => {
  const root = fileURLToPath(new URL("../../src/terminal-os/", import.meta.url))
  const missing: string[] = []
  let named = 0
  for (const file of readdirSync(root, { recursive: true, encoding: "utf8" })) {
    if (!/\.tsx?$/.test(file) || /\.test\.tsx?$/.test(file)) continue
    for (const [, drawn, placeholder, listed] of readFileSync(root + file, "utf8").matchAll(/<Icon name="([^"]+)"|<PlaceholderView icon="([^"]+)"|\bicon: "([^"]+)"/g)) {
      const name = (drawn ?? placeholder ?? listed)!
      named += 1
      if (!Object.hasOwn(iconShapes, name)) missing.push(`${file}: ${name}`)
    }
  }
  assert.ok(named > 100, `only ${named} icon names found`)
  assert.deepEqual(missing, [])
})
