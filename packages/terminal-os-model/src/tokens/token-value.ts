// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Whether a value is of its token's type: typed values, no raw CSS and no `url()`. It imports nothing at run
// time, so the person document's client (loaded after the first render) can check values without sharing a module with the first load.
import type { Token, TokenType } from "./registry.js"

const number = String.raw`-?(?:\d+\.?\d*|\.\d+)`
const hex = /^#(?:[0-9a-f]{3,4}|[0-9a-f]{6}|[0-9a-f]{8})$/i
const colourFunction = new RegExp(String.raw`^(?:rgba?|hsla?|hwb|lab|lch|oklab|oklch)\((?:\s*(?:${number}(?:%|deg|turn|rad)?|none|/|,)\s*)+\)$`, "i")
const length = new RegExp(String.raw`^(?:0|${number}(?:px|rem|em|%|vh|vw|vmin|vmax|ch|ex|pt))$`)
const percentage = new RegExp(String.raw`^${number}%$`)
const duration = new RegExp(String.raw`^${number}m?s$`)
const fontName = /^(?:"[^"\\]+"|'[^'\\]+'|[A-Za-z][\w -]*)$/
const borderStyle = /^(?:none|hidden|solid|dashed|dotted|double|groove|ridge|inset|outset)$/

const keywordColour = /^(?:transparent|currentcolor)$/i
const spaceParts = /(?:[^\s(]+|\([^)]*\))+/g
const commaSplit = /,(?![^(]*\))/

const isColour = (value: string) => hex.test(value) || colourFunction.test(value) || keywordColour.test(value)

function isFontList(value: string): boolean {
  const entries = value.split(commaSplit)
  for (let i = 0; i < entries.length; i++) {
    if (!fontName.test(entries[i]!.trim())) return false
  }
  return true
}

function isShadowList(value: string): boolean {
  if (value === "none") return true
  const shadows = value.split(commaSplit)
  for (let i = 0; i < shadows.length; i++) {
    const tokens = shadows[i]!.trim().match(spaceParts)
    if (!tokens || tokens.length === 0) return false
    for (let j = 0; j < tokens.length; j++) {
      const part = tokens[j]!
      if (part !== "inset" && !length.test(part) && !isColour(part)) return false
    }
  }
  return true
}

function isBorder(value: string): boolean {
  const tokens = value.match(spaceParts)
  if (!tokens || tokens.length === 0) return false
  for (let i = 0; i < tokens.length; i++) {
    const part = tokens[i]!
    if (!length.test(part) && !borderStyle.test(part) && !isColour(part)) return false
  }
  return true
}

const valueChecks: Readonly<Record<TokenType, (value: string) => boolean>> = {
  colour: isColour,
  length: value => length.test(value),
  percentage: value => percentage.test(value),
  duration: value => duration.test(value),
  font: isFontList,
  shadow: isShadowList,
  border: isBorder,
}

/** Whether a value is of its token's type: what a theme value, an override or an agent's value must be before it is painted. */
export function tokenValueFits(token: Token, value: unknown): value is string {
  return typeof value === "string" && valueChecks[token.type](value.trim())
}
