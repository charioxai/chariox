// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/** What a transcript names: the absolute path, and the line when the reference ends in `:line(:column)`; null when a relative path has no worktree to be read from. */
export type FileReference = { readonly path: string; readonly line: number | null }

export function referencedLocation(reference: string, worktree: string | null): FileReference | null {
  const position = /:([1-9]\d*)(?::[1-9]\d*)?$/.exec(reference)
  const named = position ? reference.slice(0, position.index) : reference
  if (!named.startsWith("/") && !worktree) return null
  const parts: string[] = []
  for (const part of (named.startsWith("/") ? named : `${worktree}/${named}`).split("/")) {
    if (part === "..") parts.pop()
    else if (part !== "" && part !== ".") parts.push(part)
  }
  return { path: `/${parts.join("/")}`, line: position ? Number(position[1]) : null }
}
