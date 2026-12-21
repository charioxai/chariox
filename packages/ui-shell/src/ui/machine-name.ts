// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/** What a machine without a registered name is called; never its raw machine id. */
export function machineName(name: string | null | undefined): string {
  return name?.trim() || "Unnamed computer"
}
