// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { violations } from "./lint-terminal-boundaries.mjs"

test("shared terminal packages reach the page and services through platform ports", () => {
  const cases = [
    'window.location.href', 'globalThis["localStorage"]', 'sessionStorage.clear()',
    'document.cookie', 'window.document.cookie', 'fetch("/browser/relay-kernel/bootstrap")',
    'import type { Account } from "@chariox-cloud/auth"', 'import("@chariox-cloud/control-plane-instance")',
    'export * from "../../../apps/web/src/terminal/api.js"',
  ]
  for (const code of cases) assert.equal(violations("packages/terminal-domain/src/example.ts", code).length, 1, code)
  assert.deepEqual(violations("view.ts", 'const target = { location: service.location, cookie: result.cookie }'), [])
})
