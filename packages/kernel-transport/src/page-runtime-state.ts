// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// addressed bundles share one page's transport owners.
// This state is memory only; it never crosses pages, tabs or browser profiles.
export function pageRuntimeState<T>(name: string, create: () => T): T {
  const page = globalThis as unknown as Record<symbol, unknown>
  const key = Symbol.for(`chariox.page.${name}`)
  if (!page[key]) Object.defineProperty(page, key, { value: create() })
  return page[key] as T
}
