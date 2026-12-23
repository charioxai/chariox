// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Workflow object aliases are kernel identifiers; node labels remain free-form.
export function workflowAlias(value: string): string {
  const alias = value.trim()
  if (!/^[a-z0-9_-]+$/.test(alias)) throw new Error("Use lowercase letters, numbers, underscores or hyphens for the alias.")
  return alias
}
export function nextEndpointAlias(label: string, aliases: readonly (string | null | undefined)[]): string {
  const prefix = label.toLowerCase().replace(/[^a-z0-9_-]+/g, "-").replace(/^-+|-+$/g, "") || "node"
  let index = 1
  while (aliases.includes(`${prefix}-input-${index}`)) index++
  return `${prefix}-input-${index}`
}
