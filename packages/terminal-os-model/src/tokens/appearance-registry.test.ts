// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync, readFileSync } from "node:fs"
import { dirname, join } from "node:path"
import test from "node:test"
import { fileURLToPath } from "node:url"

import { appearanceRegistry, appearanceRegistryPath, appearanceRegistryText } from "./appearance-registry.js"
import { tokens } from "./registry.js"

const repo = join(dirname(fileURLToPath(import.meta.url)), "../../../..")
const ossCopy = join(process.env.CHARIOX_OSS_ROOT ?? join(repo, "../chariox"), appearanceRegistryPath)

test("B2-8 the kernel's registry copy in OSS is what scripts/generate-appearance-registry.mjs writes from this registry", { skip: !existsSync(ossCopy) && `no OSS checkout with ${appearanceRegistryPath} (CHARIOX_OSS_ROOT)` }, () => {
  assert.equal(readFileSync(ossCopy, "utf8"), appearanceRegistryText(), `${ossCopy} differs: run node scripts/generate-appearance-registry.mjs and commit the copy in OSS`)
})

test("B2-8 the registry copy holds every token with its description, all ten themes, Reset look's defaults and both verdicts of every type", () => {
  const copy = appearanceRegistry()
  assert.deepEqual(copy.tokens.map(token => token.name), tokens.map(token => token.name))
  assert.ok(copy.tokens.every(token => token.description.length > 8))
  assert.equal(copy.themes.length, 10)
  assert.deepEqual(copy.reset, { light: "original", dark: "catppuccin-mocha" })
  for (const type of new Set(tokens.map(token => token.type))) {
    const verdicts = new Set(copy.value_checks.filter(check => check.type === type).map(check => check.fits))
    assert.deepEqual(verdicts, new Set([true, false]), type)
  }
})
