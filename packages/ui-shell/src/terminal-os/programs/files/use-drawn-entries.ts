// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { startTransition, useEffect, useState } from "react"
import type { FileEntry } from "@chariox/terminal-domain"

/** More rows than any window shows at once. */
export const firstEntries = 120

/**
 * The rows of a folder to draw now. A folder with thousands of files shows its first screen at once and the rest right behind it,
 * so its window is never empty while all of them are built. Once all rows of a folder were drawn it keeps them, however its files or their order change, until another folder is shown.
 * `folder` is null until its files are read. `keep` rows past the first screen (the one selected, the one the next column continues from) are there from the start.
 */
export function useDrawnEntries(folder: string | null, entries: readonly FileEntry[], keep: (entry: FileEntry) => boolean): readonly FileEntry[] {
  const [whole, setWhole] = useState<string | null>(null)
  useEffect(() => { if (whole !== folder) startTransition(() => setWhole(folder)) }, [whole, folder])
  if (entries.length <= firstEntries || whole === folder || entries.slice(firstEntries).some(keep)) return entries
  return entries.slice(0, firstEntries)
}
