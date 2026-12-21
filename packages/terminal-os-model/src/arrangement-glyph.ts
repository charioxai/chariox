// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The symbol that stands for a window arrangement. The presentation draws it.

export type ArrangementGlyph =
  | { kind: "freeform" }
  | { kind: "custom" }
  | { kind: "grid"; columns: number[] }

export function arrangementGlyph(left: number, right: number, preset = "grid"): ArrangementGlyph {
  if (preset === "freeform") return { kind: "freeform" }
  if (preset === "custom") return { kind: "custom" }
  return { kind: "grid", columns: [left, right].filter(Boolean) }
}
