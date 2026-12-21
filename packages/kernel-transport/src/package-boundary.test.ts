// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import { readFileSync, readdirSync } from "node:fs"
import test from "node:test"

test("the browser transport and its published types load independently of the UI", async () => {
  const manifest = JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8"))
  for (const dependencies of [manifest.dependencies, manifest.devDependencies, manifest.peerDependencies]) {
    assert.ok(!dependencies?.["@chariox/terminal-domain"])
  }
  const output = new URL("./", import.meta.url)
  for (const file of readdirSync(output)) {
    if (!/\.(?:js|d\.ts)$/.test(file) || file.includes(".test.")) continue
    const code = readFileSync(new URL(file, output), "utf8")
    assert.doesNotMatch(code, /@chariox\/(?:terminal-domain|terminal-os-model|ui-shell|ui-web-platform)\b/, file)
  }
  const entry = "@chariox/kernel-transport/kernel-requests"
  const requests = await import(entry)
  assert.equal(typeof requests.submitPromptRequest, "function")
  assert.equal(typeof requests.getSessionHistoryOutlineRequest, "function")
  assert.ok(!("startNavigator" in requests))
})
