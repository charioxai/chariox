// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
const header = "// SPDX-FileCopyrightText: Chariox contributors\n// SPDX-License-Identifier: MIT OR Apache-2.0\n// Generated from docs/runtime-card-types.json; edit the authoritative list, not this file.\n"

// One authoring list; Rust includes the JSON and clients use these checked projections. The texts have their own file, so a page that only
// tells card classes apart does not load them.
export function runtimeCardTypesSource(entries) {
  return `${header}export const runtimeCardTypes: Readonly<Record<string, string>> = Object.freeze(${JSON.stringify(Object.fromEntries(entries.map(entry => [entry.type, entry.class])), null, 2)})\n\nexport function runtimeCardClass(type: string): string | undefined {\n  return Object.hasOwn(runtimeCardTypes, type) ? runtimeCardTypes[type] : undefined\n}\n`
}

export function runtimeCardCopySource(entries) {
  const copy = entries.filter(entry => entry.copy !== undefined)
    .map(entry => `  ${JSON.stringify(entry.type)}: Object.freeze(${JSON.stringify(entry.copy)})`).join(",\n")
  return `${header}export const runtimeCardCopy = Object.freeze({\n${copy}\n})\n`
}
