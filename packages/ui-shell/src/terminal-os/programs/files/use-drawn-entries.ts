// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { startTransition, useEffect, useState } from "react"
import type { FileEntry } from "@chariox/terminal-domain"

/** More rows than any window shows at once. */
export const firstEntries = 120

/**
 * The rows of a folder to draw now. A folder with thousands of files shows its first screen at once and the rest right behind it,
 * so its window is never empty while all of them are built. `keep` rows past the first screen (the one selected, the one the next column continues from) are there from the start.
 */
export function useDrawnEntries(entries: readonly FileEntry[], keep: (entry: FileEntry) => boolean): readonly FileEntry[] {
  const [whole, setWhole] = useState<readonly FileEntry[] | null>(null)
  const long = entries.length > firstEntries && whole !== entries
  useEffect(() => { if (long) startTransition(() => setWhole(entries)) }, [long, entries])
  // A folder already on screen that is read again keeps all its rows.
  if (!long || whole !== null && whole[0]?.path === entries[0]?.path || entries.slice(firstEntries).some(keep)) return entries
  return entries.slice(0, firstEntries)
}
