// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 3229: the page must know every name the kernel gives an update it begins by itself. One it misses opens a question over the whole page.
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import test from "node:test"
import { kernelUpdatePrefixes } from "./app-install-wire.js"

const kernel = (file: string) => readFileSync(new URL(`../../../../apps/kernel/state/src/runtime/${file}`, import.meta.url), "utf8")

test("row 3229: the page and the kernel name the same updates as begun by the kernel", () => {
  const updates = kernel("store/auto_update.rs")
  const check = /fn is_auto_update_request_id\(request_id: &str\) -> bool \{\n([\s\S]*?)\n\}/.exec(updates)?.[1]
  assert.ok(check, "the kernel's check is found")
  const names = [...check.matchAll(/starts_with\(\s*(?:\w+::)*(\w+)\s*\)/g)].map(match => match[1]!)
  assert.equal(names.length, check.split("request_id").length - 1, "every condition of the kernel's check is a known prefix")
  const values = names.map(name => new RegExp(`const ${name}: &str =\\s*"([^"]+)";`).exec(updates + kernel("builtin_apps.rs"))?.[1])
  assert.deepEqual([...kernelUpdatePrefixes].sort(), values.sort())
})
