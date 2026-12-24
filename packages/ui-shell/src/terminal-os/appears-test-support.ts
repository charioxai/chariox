// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { act } from "@testing-library/react"

/**
 * A window, screen or action loads its code when it is first used, which takes as long as this computer is busy: goes on as soon as it is there.
 * The limit only ends a test whose screen or request never comes.
 */
export async function appears<T extends object>(read: () => T | null | undefined, what: string): Promise<T> {
  for (const end = Date.now() + 45_000; Date.now() < end;) {
    const found = read()
    if (found) return found
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 5)) })
  }
  return assert.fail(what)
}
