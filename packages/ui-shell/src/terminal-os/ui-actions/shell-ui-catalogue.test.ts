// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import test from "node:test"
import { shellUiDeclarations } from "./shell-ui-catalogue.js"

const kernelCopy = new URL("../../../../../apps/kernel/base/src/runtime/ui_surface/shell-ui-actions.json", import.meta.url)
const kernelStruct = new URL("../../../../../packages/app-package/src/v2/ui_actions.rs", import.meta.url)

test("the page registers exactly the kernel's declarations", () => {
  assert.deepEqual(shellUiDeclarations, JSON.parse(readFileSync(kernelCopy, "utf8")))
})

test("every declaration has only the fields the kernel accepts", () => {
  // One unknown field makes the kernel refuse the whole page, which then registers again and again.
  const body = readFileSync(kernelStruct, "utf8").match(/pub struct UiActionDeclaration \{([^}]+)\}/)![1]!
  const fields = new Set([...body.matchAll(/pub (\w+):/g)].map(match => match[1]!.replace(/_(\w)/g, (_, letter: string) => letter.toUpperCase())))
  assert.ok(fields.has("inputSchema"))
  const unknown = shellUiDeclarations.flatMap(action => Object.keys(action).filter(key => !fields.has(key)).map(key => `${action.name}: ${key}`))
  assert.deepEqual(unknown, [])
})
