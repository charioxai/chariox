// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import test from "node:test"

// Every page reads its approval prompts at the start, before any card opens. The card texts are one large table: a single import
// of it, or of the install card's summary, from the prompt reader puts all of it into the first download.
test("reading approval prompts loads neither the card texts nor the App install summary", () => {
  const seen = new Set<string>(), outside = new Set<string>()
  const visit = (url: URL): void => {
    if (seen.has(url.href)) return
    seen.add(url.href)
    for (const [, target] of readFileSync(url, "utf8").matchAll(/^(?:import|export)\b[^;'"]*?["']([^"']+)["']/gm)) {
      if (target!.startsWith(".")) visit(new URL(target!, url))
      else outside.add(target!)
    }
  }
  visit(new URL("./passkey-prompts.js", import.meta.url))
  assert.ok([...seen].some(href => href.endsWith("/app-install-wire.js")), "the prompt reader still checks App installs")
  assert.deepEqual([...seen].filter(href => href.endsWith("/app-install.js")), [])
  assert.deepEqual([...outside].filter(name => name.includes("runtime-card-copy")), [])
})
