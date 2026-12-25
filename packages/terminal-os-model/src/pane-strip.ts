// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Room's agent panes as columns on a strip. The view shows whole columns only: the longest run that still gives every
// column its minimum width, and those columns share the view's width exactly. A column is one pane, or up to three stacked.
// Everything here is a pure function of the layout and the size of the view; the layout is what a Room remembers.

export const stripMinWidth = 480
export const stripPadding = 6
export const stripGap = 5
export const stripMinHeight = 120
export const stripMaxStack = 3

export interface StripColumn {
  readonly panes: readonly string[]
  /** The column's share among the columns in view (relative to theirs, not pixels). */
  readonly weight: number
  /** A column alone in the view. */
  readonly full: boolean
  /** The stacked panes' shares of the column's height. */
  readonly heights: readonly number[]
}

export interface StripLayout {
  readonly columns: readonly StripColumn[]
  /** The first column in view. */
  readonly first: number
  /** One pane at a time over the whole view. */
  readonly fullScreen: boolean
  /** How many columns the person set the view to show at once; null shows as many as fit. The view still shows fewer when the window is too narrow for that many. */
  readonly visible: number | null
}

export interface StripSize {
  readonly width: number
  readonly height: number
}

export interface PaneBox {
  readonly x: number
  readonly y: number
  readonly w: number
  readonly h: number
}

export const emptyStrip: StripLayout = { columns: [], first: 0, fullScreen: false, visible: null }

const clamp = (value: number, low: number, high: number) => Math.max(low, Math.min(high, value))
const even = (count: number) => Array.from({ length: count }, () => 1 / count)
const innerWidth = (size: StripSize) => Math.max(0, size.width - 2 * stripPadding)
const innerHeight = (size: StripSize) => Math.max(0, size.height - 2 * stripPadding)

export const stripPanes = (layout: StripLayout): string[] => layout.columns.flatMap(column => column.panes)
export function columnIndexOf(layout: StripLayout, pane: string): number {
  const columns = layout.columns
  for (let i = 0; i < columns.length; i += 1) {
    const panes = columns[i]!.panes
    for (let j = 0; j < panes.length; j += 1) {
      if (panes[j] === pane) return i
    }
  }
  return -1
}

const column = (panes: readonly string[], weight: number, heights?: readonly number[]): StripColumn => ({ panes, weight, full: false, heights: heights ?? even(panes.length) })
const replaced = (layout: StripLayout, index: number, next: StripColumn): StripLayout => ({ ...layout, columns: layout.columns.map((existing, at) => at === index ? next : existing) })

// ---- What is in view ----

/** How many columns are in view when the view starts at `from`: the longest run that still fits, and no more than `cap`. */
function spanFrom(columns: readonly StripColumn[], from: number, inner: number, cap: number | null): number {
  const firstCol = columns[from]!
  if (firstCol.full || inner < stripMinWidth) return 1
  let total = firstCol.weight
  let minWeight = total
  let count = 1
  for (let to = from + 1; to < columns.length && (cap === null || count < cap); to++) {
    const col = columns[to]!
    if (col.full) break
    const weight = col.weight
    const nextTotal = total + weight
    const nextMin = weight < minWeight ? weight : minWeight
    const room = inner - stripGap * (to - from)
    if (nextMin / nextTotal * room < stripMinWidth - 0.5) break
    total = nextTotal
    minWeight = nextMin
    count = to - from + 1
  }
  return count
}

export interface StripPlan {
  readonly first: number
  readonly count: number
  /** Every column's width. */
  readonly widths: readonly number[]
  /** Every column's x in the view: the visible run from the padding, the others just outside it. */
  readonly xs: readonly number[]
  /** Every column's x when all columns sit in one row, as the overview shows them. */
  readonly flat: readonly number[]
  readonly flatWidth: number
}

/** The normalised view for the layout: the first column is kept so that the last columns end the strip without empty space. */
export function planStrip(layout: StripLayout, size: StripSize): StripPlan {
  const columns = layout.columns, count = columns.length, inner = innerWidth(size)
  if (count === 0) return { first: 0, count: 0, widths: [], xs: [], flat: [], flatWidth: size.width }
  let first = clamp(layout.first, 0, count - 1), span = spanFrom(columns, first, inner, layout.visible)
  if (first + span >= count) {
    while (first > 0) {
      const wider = spanFrom(columns, first - 1, inner, layout.visible)
      if (first - 1 + wider < count) break
      first--; span = wider
    }
  }
  const room = inner - stripGap * (span - 1)
  let total = 0
  for (let at = first; at < first + span; at++) total += columns[at]!.weight
  const unit = columns[first]!.full ? inner : room / total
  const widths = columns.map((each, at) => inner < stripMinWidth ? inner : each.full ? inner : at >= first && at < first + span ? each.weight * unit : clamp(each.weight * unit, stripMinWidth, inner))
  const flat: number[] = []
  let x = stripPadding
  for (let at = 0; at < count; at++) { flat[at] = x; x += widths[at]! + stripGap }
  const xs: number[] = []
  let run = stripPadding
  for (let at = first; at < first + span; at++) { xs[at] = run; run += widths[at]! + stripGap }
  let right = size.width + stripGap
  for (let at = first + span; at < count; at++) { xs[at] = right; right += widths[at]! + stripGap }
  let left = -stripGap
  for (let at = first - 1; at >= 0; at--) { left -= widths[at]!; xs[at] = left; left -= stripGap }
  return { first, count: span, widths, xs, flat, flatWidth: x - stripGap + stripPadding }
}

/**
 * The most columns an edge can grow the span to while the opposite edge's column stays fixed and in view, from the actual column widths: the right edge
 * grows the run that starts at `span.first`, the left edge the run that ends at the span's last column; each stops where a column would fall under the minimum width.
 */
export function edgeLimit(layout: StripLayout, edge: "left" | "right", span: { readonly first: number; readonly end: number }, size: StripSize): number {
  const columns = layout.columns, inner = innerWidth(size)
  if (edge === "right") return spanFrom(columns, span.first, inner, null)
  const last = span.end - 1
  if (span.end <= 1 || inner < stripMinWidth || columns[last]!.full) return 1
  let total = columns[last]!.weight
  let minWeight = total
  let count = 1
  for (let at = last - 1; at >= 0; at--) {
    const col = columns[at]!
    if (col.full) break
    const weight = col.weight
    const nextTotal = total + weight
    const nextMin = weight < minWeight ? weight : minWeight
    const room = inner - stripGap * (last - at)
    if (nextMin / nextTotal * room < stripMinWidth - 0.5) break
    total = nextTotal
    minWeight = nextMin
    count = last - at + 1
  }
  return count
}

/** How far past the middle between two whole panes the pointer must go before an edge drag changes its count, as a share of a pane's pitch. */
export const edgeDragMargin = 0.2

/** The whole panes an edge has moved by after the pointer moved `moved` px, with `pitch` px per pane, from the panes it had moved by (`applied`): it changes only once the pointer is past the middle by the margin, so jitter near a boundary never flips it. */
export function edgeDragSteps(moved: number, pitch: number, applied: number): number {
  const ratio = moved / pitch, nearest = Math.round(ratio)
  return nearest !== applied && Math.abs(ratio - applied) > 0.5 + edgeDragMargin ? nearest : applied
}

/**
 * The pager's edge dragged or stepped to column boundary `boundary` (a column index: the right edge's end, the left edge's first column), measured from
 * the span the view had when the move began. The edge that is not moved keeps its column, fixed and in view: the count stays between 1 and `edgeLimit`, so at a limit nothing moves at all.
 */
export function resizeView(layout: StripLayout, edge: "left" | "right", boundary: number, start: { readonly first: number; readonly end: number }, size: StripSize): StripLayout {
  const columns = layout.columns.length
  if (columns === 0) return layout
  const limit = edgeLimit(layout, edge, start, size)
  const count = clamp(edge === "right" ? boundary - start.first : start.end - boundary, 1, limit)
  const first = edge === "right" ? start.first : start.end - count
  const now = planStrip(layout, size)
  return count === now.count && first === now.first ? layout : { ...layout, visible: count, first }
}

/** The first column that brings column `index` into view with the least movement (the current view when it is already in it). */
export function firstForColumn(layout: StripLayout, index: number, size: StripSize): number {
  const inner = innerWidth(size), plan = planStrip(layout, size)
  if (index < plan.first) return index
  for (let first = plan.first; first <= index; first++) if (index < first + spanFrom(layout.columns, first, inner, layout.visible)) return first
  return index
}

/** The layout with column `index` in view. */
export function revealColumn(layout: StripLayout, index: number, size: StripSize): StripLayout {
  if (index < 0 || index >= layout.columns.length) return layout
  const first = firstForColumn(layout, index, size)
  return first === layout.first ? layout : { ...layout, first }
}

export function revealPane(layout: StripLayout, pane: string | null, size: StripSize): StripLayout {
  return pane === null ? layout : revealColumn(layout, columnIndexOf(layout, pane), size)
}

// ---- Boxes ----

export interface StripColumnBox {
  readonly index: number
  readonly x: number
  readonly w: number
  readonly visible: boolean
}

export interface StripGeometry {
  readonly boxes: Readonly<Record<string, PaneBox>>
  readonly columns: readonly StripColumnBox[]
  readonly plan: StripPlan
  readonly inner: { readonly width: number; readonly height: number }
}

export type StripMode = "view" | "flat" | "pages"

/** Where each pane sits. `view` is the strip as shown; `flat` puts every column in one row (the overview); `pages` puts each pane on a page of its own, `focus` first. */
export function stripGeometry(layout: StripLayout, size: StripSize, mode: StripMode, focus: string | null = null): StripGeometry {
  const plan = planStrip(layout, size), boxes: Record<string, PaneBox> = {}, columns: StripColumnBox[] = []
  const inner = { width: innerWidth(size), height: innerHeight(size) }
  if (mode === "pages") {
    const panes = stripPanes(layout), page = Math.max(0, panes.indexOf(focus ?? ""))
    panes.forEach((pane, at) => {
      const x = (at - page) * size.width + stripPadding
      boxes[pane] = { x, y: stripPadding, w: inner.width, h: inner.height }
      columns.push({ index: at, x, w: inner.width, visible: at === page })
    })
    return { boxes, columns, plan, inner }
  }
  layout.columns.forEach((each, index) => {
    const w = plan.widths[index]!, x = mode === "flat" ? plan.flat[index]! : plan.xs[index]!
    const heights = each.heights.length === each.panes.length ? each.heights : even(each.panes.length)
    const available = inner.height - (each.panes.length - 1) * stripGap
    let y = stripPadding
    each.panes.forEach((pane, at) => { const h = heights[at]! * available; boxes[pane] = { x, y, w, h }; y += h + stripGap })
    columns.push({ index, x, w, visible: index >= plan.first && index < plan.first + plan.count })
  })
  return { boxes, columns, plan, inner }
}

// ---- Keeping the layout in step with the Room's agents ----

const averageWeight = (layout: StripLayout, size: StripSize): number => {
  const plan = planStrip(layout, size), shown = layout.columns.slice(plan.first, plan.first + plan.count)
  return shown.length ? shown.reduce((sum, each) => sum + each.weight, 0) / shown.length : 1
}

/** Drops the panes of agents that are gone (unless the Room has not said who is there yet: `prune` false); the agents that have no pane yet each get a column to the right of the focused one (in order, or after the last when none is). */
export function reconcileStrip(layout: StripLayout, agents: readonly string[], focus: string | null, size: StripSize, prune = true): StripLayout {
  const known = new Set(agents)
  let next: StripLayout = layout
  if (prune && stripPanes(layout).some(pane => !known.has(pane))) {
    const columns = layout.columns.flatMap(each => {
      const panes = each.panes.filter(pane => known.has(pane))
      return panes.length === 0 ? [] : panes.length === each.panes.length ? [each] : [{ ...each, panes, heights: even(panes.length) }]
    })
    next = { ...layout, columns, first: clamp(layout.first, 0, Math.max(0, columns.length - 1)) }
  }
  const placed = new Set(stripPanes(next))
  const fresh = agents.filter(agent => !placed.has(agent))
  if (fresh.length === 0) return next
  const bulk = next.columns.length === 0
  let at = focus === null ? next.columns.length : columnIndexOf(next, focus) + 1
  if (at <= 0 && focus !== null) at = next.columns.length
  const columns = [...next.columns]
  const weight = bulk ? 1 : averageWeight(next, size)
  for (const agent of fresh) columns.splice(at++, 0, column([agent], weight))
  return { ...next, columns }
}

/** A pane that takes another's place: the same column, stack place and height. When both are there already, the one that is replaced leaves. */
export function replacePane(layout: StripLayout, from: string, to: string): StripLayout {
  const panes = stripPanes(layout)
  if (from === to || !panes.includes(from)) return layout
  const kept = panes.includes(to) ? takePane(layout, to) : layout
  return { ...kept, columns: kept.columns.map(each => each.panes.includes(from) ? { ...each, panes: each.panes.map(pane => pane === from ? to : pane) } : each) }
}

/** The layout without one pane; its column goes with its last pane. */
function takePane(layout: StripLayout, gone: string): StripLayout {
  const at = columnIndexOf(layout, gone)
  const columns = layout.columns.flatMap(each => {
    if (!each.panes.includes(gone)) return [each]
    const panes = each.panes.filter(pane => pane !== gone)
    return panes.length === 0 ? [] : [{ ...each, panes, heights: even(panes.length) }]
  })
  const first = columns.length < layout.columns.length && at < layout.first ? layout.first - 1 : layout.first
  return { ...layout, columns, first: clamp(first, 0, Math.max(0, columns.length - 1)) }
}

// ---- Moving the view and the focus ----

/** The view one whole column over. */
export function stepStrip(layout: StripLayout, direction: number, size: StripSize): StripLayout {
  const first = clamp(planStrip(layout, size).first + direction, 0, Math.max(0, layout.columns.length - 1))
  return { ...layout, first }
}

/** The view starting at a column (the minimap's drag). */
export function viewFromColumn(layout: StripLayout, first: number): StripLayout {
  return { ...layout, first: clamp(first, 0, Math.max(0, layout.columns.length - 1)) }
}

/** The pane left or right of the focused one: in the neighbouring column, the one nearest in height. In full screen, the previous or next page. */
export function neighbourPane(layout: StripLayout, focus: string | null, direction: number, size: StripSize): string | null {
  if (focus === null) return null
  if (layout.fullScreen) { const panes = stripPanes(layout); return panes[clamp(panes.indexOf(focus) + direction, 0, panes.length - 1)] ?? null }
  const index = columnIndexOf(layout, focus), target = layout.columns[index + direction]
  if (index < 0 || !target) return null
  const geometry = stripGeometry(layout, size, "view"), here = geometry.boxes[focus]!, middle = here.y + here.h / 2
  return target.panes.reduce((best, pane) => {
    const box = geometry.boxes[pane]!, bestBox = geometry.boxes[best]!
    return Math.abs(box.y + box.h / 2 - middle) < Math.abs(bestBox.y + bestBox.h / 2 - middle) ? pane : best
  }, target.panes[0]!)
}

/** The pane above or below the focused one in its stack. */
export function stackNeighbour(layout: StripLayout, focus: string | null, direction: number): string | null {
  const index = focus === null ? -1 : columnIndexOf(layout, focus)
  if (index < 0 || layout.fullScreen) return null
  const panes = layout.columns[index]!.panes
  return panes[panes.indexOf(focus!) + direction] ?? null
}

// ---- Widths ----

export interface WidthPreset { readonly id: "third" | "half" | "twothird" | "full"; readonly label: string; readonly share: number }
export const widthPresets: readonly WidthPreset[] = [
  { id: "third", label: "1/3", share: 1 / 3 }, { id: "half", label: "1/2", share: 1 / 2 }, { id: "twothird", label: "2/3", share: 2 / 3 }, { id: "full", label: "Full", share: 1 },
]

export interface PresetResult { readonly preset: WidthPreset; readonly px: number; readonly weight: number; readonly full: boolean }

const columnPixels = (layout: StripLayout, index: number, size: StripSize) => stripGeometry(layout, size, "view").boxes[layout.columns[index]!.panes[0]!]!.w
const visibleSpace = (layout: StripLayout, size: StripSize) => { const plan = planStrip(layout, size); return innerWidth(size) - stripGap * (plan.count - 1) }

/** What giving column `index` a preset comes to: the preset is a share of the visible width and the other visible columns, with their mean weight, share the rest. Null when the minimum width makes it impossible. */
function trialPreset(layout: StripLayout, index: number, preset: WidthPreset, size: StripSize): PresetResult | null {
  const target = layout.columns[index]!, others = layout.columns.filter((_, at) => at !== index)
  const mean = others.length ? others.reduce((sum, each) => sum + each.weight, 0) / others.length : 1
  const full = preset.id === "full"
  let best: PresetResult | null = null, honoured = false
  for (let visibleOthers = 1; visibleOthers <= Math.max(1, others.length); visibleOthers++) {
    const weight = full ? target.weight : preset.share / (1 - preset.share) * visibleOthers * mean
    const trial = { ...replaced(layout, index, { ...target, weight, full }), visible: null }
    const placed = revealColumn(trial, index, size)
    const px = columnPixels(placed, index, size), actual = px / visibleSpace(placed, size)
    honoured = full || Math.abs(actual - preset.share) < 0.015
    if (best === null || honoured) best = { preset, px, weight, full }
    if (honoured || full) break
  }
  return honoured ? best : null
}

/** The presets that column `index` can really have, each distinct in pixels, narrowest first. */
export function achievablePresets(layout: StripLayout, index: number, size: StripSize): PresetResult[] {
  const found: PresetResult[] = []
  for (const preset of widthPresets) {
    const result = trialPreset(layout, index, preset, size)
    if (result && !found.some(other => Math.abs(other.px - result.px) < 2)) found.push(result)
  }
  return found
}

function givePreset(layout: StripLayout, index: number, result: PresetResult, size: StripSize): StripLayout {
  // A width is a share of the view, so it decides again how many columns fit.
  return revealColumn({ ...replaced(layout, index, { ...layout.columns[index]!, weight: result.weight, full: result.full }), visible: null }, index, size)
}

/** The focused column's next (or previous) preset; the first call from an in-between width goes to the nearest one. */
export function cycleWidth(layout: StripLayout, focus: string | null, direction: number, size: StripSize): StripLayout {
  const index = focus === null ? -1 : columnIndexOf(layout, focus)
  if (index < 0 || layout.fullScreen) return layout
  const options = achievablePresets(layout, index, size)
  if (options.length === 0) return layout
  const px = columnPixels(layout, index, size)
  const now = options.reduce((best, option, at) => Math.abs(option.px - px) < Math.abs(options[best]!.px - px) ? at : best, 0)
  return givePreset(layout, index, options[(now + direction + options.length) % options.length]!, size)
}

/** A boundary drag: column `index` and its right neighbour trade width, each keeping the minimum. `pixels` is the left column's new width. */
export function dragBoundary(layout: StripLayout, index: number, start: { readonly left: number; readonly right: number }, pixels: number): StripLayout {
  const left = layout.columns[index], right = layout.columns[index + 1]
  if (!left || !right) return layout
  const sum = start.left + start.right, width = clamp(pixels, Math.min(stripMinWidth, sum / 2), Math.max(sum - stripMinWidth, sum / 2))
  const weights = left.weight + right.weight, first = width / sum * weights
  return { ...layout, columns: layout.columns.map((each, at) => at === index ? { ...each, weight: first } : at === index + 1 ? { ...each, weight: weights - first } : each) }
}

/** The preset a dragged column is near enough to snap to when released (within 6% of the visible width), if any. */
export function nearPreset(layout: StripLayout, index: number, size: StripSize): PresetResult | null {
  const options = achievablePresets(layout, index, size)
  if (options.length === 0) return null
  const px = columnPixels(layout, index, size)
  const nearest = options.reduce((best, option) => Math.abs(option.px - px) < Math.abs(best.px - px) ? option : best)
  return Math.abs(nearest.px - px) < 0.06 * visibleSpace(layout, size) ? nearest : null
}

export function snapToPreset(layout: StripLayout, index: number, result: PresetResult, size: StripSize): StripLayout {
  return givePreset(layout, index, result, size)
}

/** The divider between stacked panes `at` and `at + 1` moves by `delta`; each keeps the minimum height, or half of what the pair has when the window is shorter. */
export function dragDivider(layout: StripLayout, index: number, at: number, start: readonly number[], delta: number, available: number): StripLayout {
  const target = layout.columns[index]
  if (!target || at < 0 || at + 1 >= target.panes.length) return layout
  if (!(available > 0)) return layout
  const sum = start[at]! + start[at + 1]!, low = Math.min(stripMinHeight / available, sum / 2)
  const first = clamp(start[at]! + delta / available, low, sum - low)
  return replaced(layout, index, { ...target, heights: start.map((height, position) => position === at ? first : position === at + 1 ? sum - first : height) })
}

// ---- Structure ----

function without(layout: StripLayout, pane: string): { readonly layout: StripLayout; readonly index: number; readonly weight: number; readonly alone: boolean } {
  const index = columnIndexOf(layout, pane), source = layout.columns[index]!
  const panes = source.panes.filter(other => other !== pane)
  if (panes.length === 0) return { layout: { ...layout, columns: layout.columns.filter((_, at) => at !== index) }, index, weight: source.weight, alone: true }
  return { layout: replaced(layout, index, { ...source, panes, heights: even(panes.length) }), index, weight: source.weight, alone: false }
}

function inserted(layout: StripLayout, index: number, pane: string, weight: number): StripLayout {
  const columns = [...layout.columns]
  columns.splice(clamp(index, 0, columns.length), 0, column([pane], weight))
  return { ...layout, columns }
}

/** A new column for a pane, with the average share of the columns in view. */
export function openColumn(layout: StripLayout, pane: string, at: number, size: StripSize): StripLayout {
  return inserted(layout, at, pane, averageWeight(layout, size))
}

/** The focused pane's column swaps places with its neighbour. */
export function moveColumn(layout: StripLayout, focus: string | null, direction: number, size: StripSize): StripLayout {
  const index = focus === null ? -1 : columnIndexOf(layout, focus), other = index + direction
  if (index < 0 || other < 0 || other >= layout.columns.length || layout.fullScreen) return layout
  const columns = [...layout.columns]
  ;[columns[index], columns[other]] = [columns[other]!, columns[index]!]
  return revealColumn({ ...layout, columns }, other, size)
}

/** A lone pane stacks into its neighbour (when it has room); a stacked pane leaves its column for a column of its own beside it. */
export function stackOrUnstack(layout: StripLayout, focus: string | null, direction: number, size: StripSize): StripLayout {
  const index = focus === null ? -1 : columnIndexOf(layout, focus)
  if (index < 0 || layout.fullScreen) return layout
  const source = layout.columns[index]!
  if (source.panes.length === 1) {
    const target = layout.columns[index + direction]
    if (!target || target.panes.length >= stripMaxStack) return layout
    const rest = layout.columns.filter((_, at) => at !== index), at = index + direction - (direction > 0 ? 1 : 0)
    const panes = direction > 0 ? [focus!, ...target.panes] : [...target.panes, focus!]
    const columns = rest.map((each, position) => position === at ? { ...each, panes, heights: even(panes.length) } : each)
    return revealPane({ ...layout, columns }, focus, size)
  }
  const removed = without(layout, focus!)
  return revealPane(inserted(removed.layout, direction > 0 ? index + 1 : index, focus!, removed.weight), focus, size)
}

export type DropTarget =
  | { readonly kind: "column"; readonly index: number }
  | { readonly kind: "stack"; readonly column: number; readonly at: number }

/** Drops a pane into a stack or as a column of its own; a stack that is full, or a pane dropped where it already is, changes nothing. */
export function dropPane(layout: StripLayout, pane: string, target: DropTarget, size: StripSize): StripLayout {
  const index = columnIndexOf(layout, pane)
  if (index < 0) return layout
  const source = layout.columns[index]!
  if (target.kind === "stack") {
    const into = layout.columns[target.column]!
    if (into !== source && into.panes.length >= stripMaxStack) return layout
    if (into === source) {
      const others = source.panes.filter(other => other !== pane)
      const panes = [...others.slice(0, target.at), pane, ...others.slice(target.at)]
      return revealPane(replaced(layout, index, { ...source, panes, heights: even(panes.length) }), pane, size)
    }
    const removed = without(layout, pane)
    const destination = removed.layout.columns.indexOf(into)
    const panes = [...into.panes.slice(0, target.at), pane, ...into.panes.slice(target.at)]
    return revealPane(replaced(removed.layout, destination, { ...into, panes, heights: even(panes.length) }), pane, size)
  }
  const alone = source.panes.length === 1
  if (alone && (target.index === index || target.index === index + 1)) return layout
  const removed = without(layout, pane)
  const at = alone && index < target.index ? target.index - 1 : target.index
  return revealPane(inserted(removed.layout, at, pane, alone ? removed.weight : averageWeight(removed.layout, size)), pane, size)
}

/** The overview's drag: the column at `from` takes the place `to`. */
export function reorderColumn(layout: StripLayout, from: number, to: number): StripLayout {
  if (from === to || from < 0 || to < 0 || from >= layout.columns.length || to >= layout.columns.length) return layout
  const columns = [...layout.columns], [moved] = columns.splice(from, 1)
  columns.splice(to, 0, moved!)
  return { ...layout, columns }
}

export function setFullScreen(layout: StripLayout, fullScreen: boolean): StripLayout {
  return layout.fullScreen === fullScreen ? layout : { ...layout, fullScreen }
}

// ---- Minimap ----

export const minimapWidth = 72
export const minimapGap = 2

/** Width of each column's cell: equal for every column. */
export const minimapCellWidth = (columns: number) => (minimapWidth - 4 - (columns - 1) * minimapGap) / Math.max(1, columns)

/** The column under a minimap x (relative to its left edge). */
export function minimapColumnAt(x: number, columns: number): number {
  const cell = minimapCellWidth(columns)
  return clamp(Math.floor((x - 2) / (cell + minimapGap)), 0, Math.max(0, columns - 1))
}

// ---- Saved layouts ----

const isRecord = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null && !Array.isArray(value)

/** A saved layout, or null when what was saved is not one. */
export function parseStripLayout(value: unknown): StripLayout | null {
  if (!isRecord(value) || !Array.isArray(value.columns)) return null
  const columns: StripColumn[] = []
  for (const saved of value.columns) {
    if (!isRecord(saved) || !Array.isArray(saved.panes) || saved.panes.length === 0 || saved.panes.length > stripMaxStack || !saved.panes.every(pane => typeof pane === "string")) return null
    const weight = typeof saved.weight === "number" && Number.isFinite(saved.weight) && saved.weight > 0 ? saved.weight : 1
    const heights = Array.isArray(saved.heights) && saved.heights.length === saved.panes.length && saved.heights.every(height => typeof height === "number" && height > 0) ? saved.heights as number[] : even(saved.panes.length)
    columns.push({ panes: saved.panes as string[], weight, full: saved.full === true, heights })
  }
  const panes = columns.flatMap(each => each.panes)
  if (new Set(panes).size !== panes.length) return null
  const visible = typeof value.visible === "number" && Number.isInteger(value.visible) && value.visible >= 1 ? value.visible : null
  return { columns, first: typeof value.first === "number" ? Math.max(0, Math.floor(value.first)) : 0, fullScreen: value.fullScreen === true, visible }
}

// ---- Overview ----

const overviewMargin = 24

export interface OverviewMetrics {
  /** How much smaller the strip is drawn. */
  readonly scale: number
  readonly x: number
  readonly y: number
  /** How far the miniatures can be scrolled sideways when they do not all fit. */
  readonly maxScroll: number
}

/** The strip zoomed out so its columns sit in one row, centred when they fit and scrolled by `scroll` when they do not. */
export function overviewMetrics(size: StripSize, flatWidth: number, scroll: number): OverviewMetrics {
  const room = size.width - 2 * overviewMargin
  const scale = clamp(room / Math.max(1, flatWidth), 0.3, 0.55), drawn = flatWidth * scale
  const maxScroll = Math.max(0, drawn - room), offset = clamp(scroll, 0, maxScroll)
  return { scale, x: drawn <= room ? (size.width - drawn) / 2 : overviewMargin - offset, y: (size.height - size.height * scale) / 2 - 12, maxScroll }
}
