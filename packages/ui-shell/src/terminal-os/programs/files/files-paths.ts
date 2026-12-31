// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Absolute paths as the kernel prints them. The window never reads the disk, so these are string rules only.

export const trimSlash = (path: string): string => path === "/" ? "/" : path.replace(/\/+$/, "") || "/"

export const parentOf = (path: string): string => {
  const normalized = trimSlash(path)
  return normalized === "/" ? "/" : normalized.slice(0, normalized.lastIndexOf("/")) || "/"
}
export const nameOf = (path: string): string => {
  const normalized = trimSlash(path)
  return normalized === "/" ? "/" : normalized.slice(normalized.lastIndexOf("/") + 1)
}
export const joinPath = (folder: string, name: string): string => {
  const base = trimSlash(folder)
  const child = name.replace(/^\/+/, "")
  if (!child) return base
  return base === "/" ? `/${child}` : `${base}/${child}`
}
export const isWithin = (path: string, folder: string): boolean => {
  const target = trimSlash(path)
  const base = trimSlash(folder)
  return target === base || base === "/" || target.startsWith(`${base}/`)
}

/** Each folder from the root to `path`, `path` included: the columns of a column browser and the segments of a breadcrumb. */
export function pathChain(path: string): readonly string[] {
  const chain = ["/"]
  let at = ""
  for (const part of path.split("/").filter(Boolean)) chain.push(at += `/${part}`)
  return chain
}

/** The folders strictly between `root` and `path`'s parent that a tree must open to show `path`; the parent included. */
export function foldersBetween(root: string, path: string): readonly string[] {
  const base = trimSlash(root)
  return pathChain(parentOf(path)).filter(folder => folder !== base && isWithin(folder, base))
}
