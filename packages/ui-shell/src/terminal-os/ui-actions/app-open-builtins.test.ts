// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 883: app.open opens every built-in app and service the catalogue names (phone, messages, contacts, store included) through
// the dock's own opener, as before C1; only other names are looked up among the installed Apps.
import assert from "node:assert/strict"
import test from "node:test"

import { runShellUiAction, type ShellUiContext } from "./shell-ui-actions.js"
import { shellUiDeclarations } from "./shell-ui-catalogue.js"

test("app.open opens the built-in services the catalogue names with the dock's opener", async () => {
  const opened: string[] = []
  const context = { outline: [], openers: { openApp: (app: string) => { opened.push(app) } } } as unknown as ShellUiContext
  const description = shellUiDeclarations.find(declaration => declaration.name === "app.open")!.description
  for (const app of ["phone", "messages", "contacts", "store"]) {
    assert.match(description, new RegExp(`\\b${app}\\b`), `the catalogue names ${app}`)
    assert.deepEqual(await runShellUiAction(context, "app.open", { app }), { opened: app })
  }
  assert.deepEqual(opened, ["phone", "messages", "contacts", "store"])
})
