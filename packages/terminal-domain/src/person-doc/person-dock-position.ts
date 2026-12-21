// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The default dock's position keys: an app of the default dock that a layout section keeps without a position
// of its own sits at its default key, a lowercase letter spread over "b" to "y" so a move fits between any two (and before the first).
// Writing the default dock out therefore adds only the apps: no key is written, so it never overwrites a move another device made meanwhile.
export function defaultDockPosition(order: readonly string[], app: string): string | undefined {
  const index = order.indexOf(app)
  return index < 0 ? undefined : String.fromCharCode(97 + Math.floor((index + 1) * 25 / (order.length + 1)))
}
