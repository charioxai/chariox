// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import { registerHooks } from "node:module"
import test from "node:test"
import { prefetchLazySurfaces } from "./lazy-surfaces.js"

test("the code of a Room and of its text is loaded while the page is idle, before the first tap on a Room", async t => {
  const asked: string[] = []
  const hooks = registerHooks({ resolve: (specifier, context, next) => { asked.push(specifier); return next(specifier, context) } })
  t.after(() => hooks.deregister())
  let loaded: Promise<unknown> | undefined
  prefetchLazySurfaces(run => { loaded = run() })
  await loaded
  for (const code of ["./room-window.js", "../markdown/markdown-library.js"]) assert.ok(asked.includes(code), code)
})
