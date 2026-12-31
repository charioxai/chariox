// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

// The styles of the surfaces that only a press opens (press-rules.ts). A module that writes one of their class names imports this one,
// so the rules arrive with its code and stand in their old places before it can draw anything. A split build fetches them apart: there
// this import brings nothing, and the place that loads the module waits for them (build.mjs, press-ready.ts).
import { pressStylePieces } from "./press-style-pieces.js"
import { installPressStyles } from "./shell-sheets.js"

installPressStyles(pressStylePieces)
