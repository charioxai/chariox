// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { PressPieces } from "./press-rules.js"

// The rules a built shell cuts out of its two base sheets (press-rules.ts). build.mjs writes them into this module;
// unbuilt, the base sheets still hold every rule and there is nothing to add.
export const pressStylePieces: readonly [before: PressPieces, after: PressPieces] = [[], []]
