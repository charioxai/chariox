// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Tests read what the UI logged instead of showing; a scope is the first argument of reportUiError.
import type { TestContext } from "node:test"

export function captureUiErrors(t: TestContext): { readonly scopes: () => string[]; readonly text: () => string } {
  const spy = t.mock.method(console, "error", () => {})
  const lines = () => spy.mock.calls.map(call => call.arguments.map(String).join(" "))
  return { scopes: () => lines().map(line => line.replace(/^\[terminal-os\] /, "").split(" ")[0]!), text: () => lines().join("\n") }
}
