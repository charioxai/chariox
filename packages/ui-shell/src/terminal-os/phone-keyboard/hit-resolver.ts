// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Pure touch hit resolver:
// 1. Touch-offset correction: compensates for systematic downward thumb landing bias (~5 CSS px)
//    plus bottom-row / Spacebar seam protection so taps aimed at Space never land on 'n'/'b'.
// 2. Next-letter-probability hit zones (iOS-style): dynamically weights borderline taps between
//    neighboring keys using EN/ES next-letter & word-end probabilities, while keeping each key's
//    inner 55% safe core strictly literal so intentional code/URL/name taps are never overridden.

import { getLayoutRows, type KeyboardLang, type KeyboardMode, type KeySpec } from "./layouts.js"
import { nextCharProbability } from "./lm-en-es.js"

export interface KeyboardGridRect {
  readonly left: number
  readonly top: number
  readonly width: number
  readonly height: number
}

export interface HitResolverOptions {
  readonly mode: KeyboardMode
  readonly lang: KeyboardLang
  /** Current word prefix before the caret (used for next-letter-probability hit zones). */
  readonly prefix: string
  /** Disable language-model biasing on password / url / email / code fields. */
  readonly disableLanguageModel?: boolean
  /** Upward vertical touch-offset correction in CSS px (default 5 px for downward thumb bias). */
  readonly touchOffsetY?: number
  /** Strength of next-letter-probability bias (0 = pure geometry, default 0.32). */
  readonly lmWeight?: number
}

export interface KeyRect {
  readonly key: KeySpec
  readonly left: number
  readonly top: number
  readonly right: number
  readonly bottom: number
  readonly cx: number
  readonly cy: number
  readonly width: number
  readonly height: number
}

export interface HitResolution {
  readonly key: KeySpec
  readonly adjustedX: number
  readonly adjustedY: number
  readonly usedProbabilityBias: boolean
  /**
   * Other letter keys (and " " for Space) this tap could plausibly have meant: keys whose edge
   * lies within PLAUSIBLE_KEY_RADIUS of the corrected tap point. Empty for a tap inside its key's
   * literal core. Last-word autocorrect may only swap a typed letter for one of these.
   */
  readonly alternatives: readonly string[]
}

export const DEFAULT_TOUCH_OFFSET_Y = 5
export const DEFAULT_LM_WEIGHT = 0.32
/** Central fraction of each key where a tap is always taken literally. */
export const LITERAL_CORE_FRACTION = 0.55
/**
 * Plausible-key radius as a fraction of one key width / row height (see HitResolution.alternatives):
 * a tap inside its key's literal core has no alternatives.
 */
export const PLAUSIBLE_KEY_RADIUS = (1 - LITERAL_CORE_FRACTION) / 2

/** Computes pixel rectangles for every key in the 4-row keyboard grid. */
export function computeKeyRects(
  mode: KeyboardMode,
  lang: KeyboardLang,
  grid: KeyboardGridRect,
): readonly KeyRect[] {
  const rows = getLayoutRows(mode, lang)
  const rowCount = rows.length
  const rowH = grid.height / Math.max(1, rowCount)
  const rects: KeyRect[] = []
  for (let r = 0; r < rowCount; r++) {
    const row = rows[r]!
    const top = grid.top + r * rowH
    const bottom = top + rowH
    for (const key of row) {
      const unitW = grid.width / key.rowUnits
      const left = grid.left + key.col * unitW
      const width = key.span * unitW
      const right = left + width
      rects.push({
        key,
        left,
        top,
        right,
        bottom,
        cx: left + width / 2,
        cy: top + rowH / 2,
        width,
        height: rowH,
      })
    }
  }
  return rects
}

/** Distance from point (x, y) to the interior of rect (0 if inside). */
function rectDistance(x: number, y: number, r: KeyRect): number {
  const dx = x < r.left ? r.left - x : x > r.right ? x - r.right : 0
  const dy = y < r.top ? r.top - y : y > r.bottom ? y - r.bottom : 0
  return Math.hypot(dx, dy)
}

/** Values of letter/Space keys other than `chosen` that lie within PLAUSIBLE_KEY_RADIUS of (x, y). */
function plausibleAlternatives(
  x: number,
  y: number,
  rects: readonly KeyRect[],
  chosen: KeySpec,
  unitW: number,
  rowH: number,
): readonly string[] {
  const out: string[] = []
  for (const r of rects) {
    if (r.key.id === chosen.id) continue
    const value = r.key.action === "space" ? " " : r.key.letter ? r.key.value : undefined
    if (!value) continue
    const dx = x < r.left ? r.left - x : x > r.right ? x - r.right : 0
    const dy = y < r.top ? r.top - y : y > r.bottom ? y - r.bottom : 0
    if (Math.hypot(dx / unitW, dy / rowH) <= PLAUSIBLE_KEY_RADIUS && !out.includes(value)) out.push(value)
  }
  return out
}

/** Whether (x, y) lies inside the central safe core (fraction of width/height) of a key. */
function insideInnerCore(x: number, y: number, r: KeyRect, coreFraction = LITERAL_CORE_FRACTION): boolean {
  const mx = (r.width * (1 - coreFraction)) / 2
  const my = (r.height * (1 - coreFraction)) / 2
  return x >= r.left + mx && x <= r.right - mx && y >= r.top + my && y <= r.bottom - my
}

/**
 * Resolves a touch tap (clientX, clientY) inside `grid` to the most likely KeySpec,
 * applying vertical thumb touch-offset correction + next-letter-probability hit zones.
 */
export function resolveKeyHit(
  clientX: number,
  clientY: number,
  grid: KeyboardGridRect,
  options: HitResolverOptions,
): HitResolution | null {
  if (grid.width <= 0 || grid.height <= 0) return null
  const rects = computeKeyRects(options.mode, options.lang, grid)
  if (!rects.length) return null

  const rowH = grid.height / 4
  const unitW = grid.width / (options.mode === "numeric" ? 3 : 10)
  const rawOffset = options.touchOffsetY ?? DEFAULT_TOUCH_OFFSET_Y
  // Clamp touch offset so taps in the bottom-most Spacebar row (or the bottom seam directly
  // above the Spacebar) are NOT pulled upward onto 'b'/'n'/'m' (directly preventing "handlenthat").
  const spaceRowTop = grid.top + 3 * rowH
  const overSpaceX = clientX >= grid.left + 2.35 * unitW && clientX <= grid.left + 7.4 * unitW
  const inBottomRow = clientY >= spaceRowTop
  const nearSpaceSeam = options.mode === "alpha" && overSpaceX && clientY >= spaceRowTop - rowH * 0.16 && clientY < spaceRowTop
  const effectiveOffsetY = inBottomRow
    ? Math.min(rawOffset * 0.25, Math.max(0, clientY - spaceRowTop - 2))
    : nearSpaceSeam
      ? 0
      : rawOffset

  const adjustedX = Math.max(grid.left, Math.min(grid.left + grid.width, clientX))
  const adjustedY = Math.max(grid.top, Math.min(grid.top + grid.height, clientY - effectiveOffsetY))

  // Locate direct geometric hit after touch-offset correction.
  let geometricHit: KeyRect | null = null
  let bestGeomDist = Infinity
  for (const r of rects) {
    const d = rectDistance(adjustedX, adjustedY, r)
    if (d < bestGeomDist) {
      bestGeomDist = d
      geometricHit = r
    }
  }
  if (!geometricHit) return null

  // Non-alpha modes, disabled LM, or non-letter/non-space direct hits (Shift, Backspace, Enter, 123, etc.):
  // return the offset-corrected geometric hit directly.
  const lmWeight = options.disableLanguageModel ? 0 : (options.lmWeight ?? DEFAULT_LM_WEIGHT)
  const eligible = options.mode === "alpha" && lmWeight > 0 && (geometricHit.key.letter || geometricHit.key.action === "space")
  const resolved = (key: KeySpec, usedProbabilityBias: boolean): HitResolution => ({
    key,
    adjustedX,
    adjustedY,
    usedProbabilityBias,
    alternatives: plausibleAlternatives(adjustedX, adjustedY, rects, key, unitW, rowH),
  })
  if (!eligible) return resolved(geometricHit.key, false)

  // Spacebar seam protection: if a tap landed in the bottom 28% of the z..m row directly above
  // the Spacebar AND the prefix already forms a high-probability complete word, allow Space
  // to compete strongly with v/b/n/m; conversely, taps solidly inside a key's inner 55% core stay literal.
  const inSpaceSeam =
    geometricHit.key.row === 2 &&
    adjustedY >= geometricHit.bottom - geometricHit.height * 0.28 &&
    adjustedX >= grid.left + 2.35 * unitW &&
    adjustedX <= grid.left + 7.4 * unitW

  if (!inSpaceSeam && insideInnerCore(adjustedX, adjustedY, geometricHit)) {
    return resolved(geometricHit.key, false)
  }

  // Candidate neighborhood: letter keys and Space within 0.72 key-widths of the adjusted tap point.
  const radius = unitW * 0.72
  let bestRect = geometricHit
  let bestScore = Infinity

  for (const r of rects) {
    if (!r.key.letter && r.key.action !== "space") continue
    if (rectDistance(adjustedX, adjustedY, r) > radius) continue

    // Normalized spatial distance from adjusted tap to key's target center (using clamped x and
    // upper-half anchor for the wide Spacebar where thumbs naturally strike).
    const targetX = r.key.action === "space"
      ? Math.max(r.left + unitW * 0.5, Math.min(r.right - unitW * 0.5, adjustedX))
      : r.cx
    const targetY = r.key.action === "space" ? r.top + r.height * 0.34 : r.cy
    const dx = (adjustedX - targetX) / unitW
    const dy = (adjustedY - targetY) / rowH
    const spatialCost = dx * dx + dy * dy

    const prob = nextCharProbability(options.prefix, r.key.value ?? "", options.lang)
    // Log-probability bonus bounded to keep boundary shifts <= ~0.28 key-widths.
    const rawBonus = lmWeight * Math.max(0, Math.log10(prob * 100 + 1) / 2)
    const seamExtra = r.key.action === "space" && inSpaceSeam && prob >= 0.4 ? 0.16 : 0
    const score = spatialCost - Math.min(0.42, rawBonus + seamExtra)

    if (score < bestScore) {
      bestScore = score
      bestRect = r
    }
  }

  return resolved(bestRect.key, bestRect.key.id !== geometricHit.key.id)
}
