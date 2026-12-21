// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A path the person typed into the path bar, made into one the kernel takes. Apart from files-paths.ts, which the window
// loads with the first paint: only the browser's own chunk needs this.

/** A path the person typed starts at the home folder when it is `~` or `~/…`. */
export const fromHome = (typed: string): boolean => {
  const trimmed = typed.trim()
  return trimmed === "~" || trimmed.startsWith("~/")
}

/** A typed path as the absolute path the kernel takes: one `fromHome` starts at `home`, a relative one at `folder`; `.` and `..` are walked. */
export function typedPath(typed: string, folder: string, home: string): string {
  const trimmed = typed.trim()
  const start = !trimmed
    ? folder
    : fromHome(trimmed)
      ? `${home}${trimmed.slice(1)}`
      : trimmed.startsWith("/")
        ? trimmed
        : `${folder}/${trimmed}`
  const parts: string[] = []
  for (const part of start.split("/")) {
    if (part === "..") parts.pop()
    else if (part && part !== ".") parts.push(part)
  }
  return `/${parts.join("/")}`
}
