// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from "node:test"
import assert from "node:assert/strict"
import {
  achievablePresets, columnIndexOf, edgeDragSteps, edgeLimit, resizeView, cycleWidth, dragBoundary, dragDivider, dropPane, emptyStrip, minimapCellWidth, minimapColumnAt, minimapWidth, moveColumn,
  nearPreset, neighbourPane, openColumn, parseStripLayout, planStrip, reconcileStrip, reorderColumn, replacePane, revealPane, setFullScreen, snapToPreset, stackNeighbour, stackOrUnstack,
  stepStrip, stripGap, stripGeometry, stripMaxStack, stripMinWidth, stripPadding, stripPanes, viewFromColumn, type StripLayout, type StripSize,
} from "./pane-strip.js"

const agents = (count: number) => Array.from({ length: count }, (_, index) => `agent-${index + 1}`)
const strip = (count: number, size: StripSize): StripLayout => reconcileStrip(emptyStrip, agents(count), null, size)
const size = (width: number, height = 700): StripSize => ({ width, height })
const widthsInView = (layout: StripLayout, view: StripSize) => {
  const geometry = stripGeometry(layout, view, "view")
  return geometry.columns.filter(column => column.visible).map(column => column.w)
}

test("the columns in view fill the view exactly, at every width, and none is narrower than the minimum", () => {
  for (const width of [2000, 1700, 1400, 1100, 900, 700, 500]) {
    const view = size(width), layout = strip(8, view), geometry = stripGeometry(layout, view, "view")
    const shown = geometry.columns.filter(column => column.visible)
    assert.ok(shown.length >= 1)
    const total = shown.reduce((sum, column) => sum + column.w, 0) + (shown.length - 1) * stripGap
    assert.ok(Math.abs(total - (width - 2 * stripPadding)) < 0.01, `${width}: ${total}`)
    assert.ok(shown.every(column => column.w >= Math.min(stripMinWidth, width - 2 * stripPadding) - 0.5), `${width}: every column keeps the minimum`)
    assert.ok(Math.abs(shown[0]!.x - stripPadding) < 0.01 && shown.at(-1)!.x + shown.at(-1)!.w <= width - stripPadding + 0.01, `${width}: no pane is cut off`)
  }
})

test("a wider view brings the next column in, a narrower one lets columns go", () => {
  const layout = strip(6, size(1100)), count = (width: number) => planStrip(layout, size(width)).count
  assert.equal(count(1100), 2)
  assert.equal(count(1500), 3)
  assert.equal(count(1100), 2)
  assert.equal(count(900), 1)
})

test("the end of the strip is packed: the last columns end it without empty space", () => {
  const view = size(1100), layout = viewFromColumn(strip(5, view), 4)
  const plan = planStrip(layout, view)
  assert.equal(plan.first + plan.count, 5)
  assert.equal(plan.first, 3, "two columns fill the view, so the view starts at the fourth")
})

test("on a resize the focused column stays in view; columns leave from the side away from it", () => {
  const wide = size(1700), narrow = size(1000)
  for (const [focus, expectFirst] of [["agent-1", 0], ["agent-6", 5]] as const) {
    let layout = revealPane(strip(6, wide), focus, wide)
    layout = revealPane(layout, focus, narrow)
    const plan = planStrip(layout, narrow), index = columnIndexOf(layout, focus)
    assert.ok(index >= plan.first && index < plan.first + plan.count, `${focus} is in view`)
    if (expectFirst === 0) assert.equal(plan.first, 0, "focus on the first: the right columns leave")
    else assert.equal(plan.first + plan.count, 6, "focus on the last: the left columns leave")
  }
  let middle = revealPane(strip(6, wide), "agent-3", wide)
  middle = revealPane(middle, "agent-3", size(500))
  const plan = planStrip(middle, size(500))
  assert.equal(plan.first, 2)
  assert.equal(plan.count, 1)
})

test("the view moves by whole columns and stops at the ends", () => {
  const view = size(1100)
  let layout = strip(6, view)
  layout = stepStrip(layout, 1, view)
  assert.equal(planStrip(layout, view).first, 1)
  for (let step = 0; step < 10; step++) layout = stepStrip(layout, 1, view)
  assert.equal(planStrip(layout, view).first, 4, "the last two fill the view")
  for (let step = 0; step < 10; step++) layout = stepStrip(layout, -1, view)
  assert.equal(planStrip(layout, view).first, 0)
})

test("width presets are shares of the visible width; impossible ones are skipped", () => {
  const roomForThree = size(1700), roomForTwo = size(1100), roomForOne = size(700)
  const labels = (layout: StripLayout, view: StripSize) => achievablePresets(layout, columnIndexOf(layout, "agent-2"), view).map(result => result.preset.label)
  assert.deepEqual(labels(strip(5, roomForThree), roomForThree), ["1/3", "1/2", "2/3", "Full"].filter(label => label !== "1/2"))
  assert.deepEqual(labels(strip(5, roomForTwo), roomForTwo), ["1/2", "Full"], "2/3 would leave the second column under the minimum")
  assert.ok(labels(strip(5, size(1458)), size(1458)).includes("2/3"), "just wide enough for 2/3 + 1/3")
  assert.deepEqual(labels(strip(5, roomForOne), roomForOne), ["Full"])
})

test("cycling the width walks the presets and wraps, and every step keeps the view filled", () => {
  const view = size(1100)
  let layout = strip(5, view)
  const seen: number[] = []
  for (let step = 0; step < 4; step++) {
    layout = cycleWidth(layout, "agent-2", 1, view)
    seen.push(Math.round(stripGeometry(layout, view, "view").boxes["agent-2"]!.w))
    const shown = widthsInView(layout, view)
    assert.ok(Math.abs(shown.reduce((sum, width) => sum + width, 0) + (shown.length - 1) * stripGap - (view.width - 2 * stripPadding)) < 0.01)
  }
  assert.equal(new Set(seen).size, 2, `two distinct widths (1/2, Full): ${seen}`)
  assert.equal(seen[0], seen[2], "and it wraps")
  const back = cycleWidth(layout, "agent-2", -1, view)
  assert.notEqual(Math.round(stripGeometry(back, view, "view").boxes["agent-2"]!.w), seen[3])
})

test("dragging a boundary trades width between two columns and keeps the minimum; a release near a preset snaps", () => {
  const view = size(1700), layout = strip(3, view)
  const geometry = stripGeometry(layout, view, "view")
  const start = { left: geometry.boxes["agent-1"]!.w, right: geometry.boxes["agent-2"]!.w }
  const far = dragBoundary(layout, 0, start, 10)
  assert.ok(stripGeometry(far, view, "view").boxes["agent-1"]!.w >= stripMinWidth - 0.5, "the left column keeps the minimum")
  const farRight = dragBoundary(layout, 0, start, 5000)
  assert.ok(stripGeometry(farRight, view, "view").boxes["agent-2"]!.w >= stripMinWidth - 0.5, "so does the right one")
  const dragged = dragBoundary(layout, 0, start, start.left + 20)
  const near = nearPreset(dragged, 0, view)
  assert.ok(near !== null && near.preset.label === "1/3", "a column near 1/3 snaps to it")
  const snapped = snapToPreset(dragged, 0, near!, view)
  const share = stripGeometry(snapped, view, "view").boxes["agent-1"]!.w / (view.width - 2 * stripPadding - 2 * stripGap)
  assert.ok(Math.abs(share - 1 / 3) < 0.02)
  const two = strip(2, view), pair = stripGeometry(two, view, "view")
  const between = dragBoundary(two, 0, { left: pair.boxes["agent-1"]!.w, right: pair.boxes["agent-2"]!.w }, pair.boxes["agent-1"]!.w + 140)
  assert.equal(nearPreset(between, 0, view), null, "far from every preset it stays where it was dropped")
})

test("a stack holds at most three panes", () => {
  const view = size(1700)
  let layout = strip(5, view)
  layout = stackOrUnstack(layout, "agent-2", 1, view)
  layout = stackOrUnstack(layout, "agent-1", 1, view)
  assert.deepEqual(layout.columns[0]!.panes, ["agent-1", "agent-2", "agent-3"])
  const full = stackOrUnstack(layout, "agent-4", -1, view)
  assert.deepEqual(full.columns.map(column => column.panes.length), [3, 1, 1], "a fourth pane does not fit")
  assert.ok(layout.columns.every(column => column.panes.length <= stripMaxStack))
  const dropped = dropPane(layout, "agent-4", { kind: "stack", column: 0, at: 0 }, view)
  assert.deepEqual(dropped.columns[0]!.panes, layout.columns[0]!.panes, "a drop into a full stack changes nothing")
})

test("a stacked pane leaves its column for one of its own beside it, and stack heights stay even", () => {
  const view = size(1700)
  let layout = stackOrUnstack(strip(4, view), "agent-2", -1, view)
  assert.deepEqual(layout.columns.map(column => column.panes), [["agent-1", "agent-2"], ["agent-3"], ["agent-4"]])
  assert.deepEqual(layout.columns[0]!.heights, [0.5, 0.5])
  layout = stackOrUnstack(layout, "agent-2", 1, view)
  assert.deepEqual(layout.columns.map(column => column.panes), [["agent-1"], ["agent-2"], ["agent-3"], ["agent-4"]])
})

test("the divider between stacked panes moves and keeps each pane at least the minimum height", () => {
  const view = size(1700, 800)
  const layout = stackOrUnstack(strip(3, view), "agent-2", -1, view)
  const available = view.height - 2 * stripPadding - stripGap
  const moved = dragDivider(layout, 0, 0, layout.columns[0]!.heights, 100, available)
  assert.ok(moved.columns[0]!.heights[0]! > 0.5)
  const extreme = dragDivider(layout, 0, 0, layout.columns[0]!.heights, 10_000, available)
  assert.ok(extreme.columns[0]!.heights[1]! * available >= 119.9)
  assert.ok(Math.abs(extreme.columns[0]!.heights.reduce((sum, height) => sum + height, 0) - 1) < 1e-9)
})

for (const available of [800, 240, 100, 0]) {
  test(`the divider keeps every pane a positive height when ${available} px is available`, () => {
    const view = size(1700, 800)
    const layout = stackOrUnstack(strip(3, view), "agent-2", -1, view)
    const start = layout.columns[0]!.heights
    for (const delta of [0, 30, -30, 10_000, -10_000]) {
      const moved = dragDivider(layout, 0, 0, start, delta, available).columns[0]!.heights
      assert.ok(moved.every(height => height > 0), `heights ${moved} after ${delta}`)
      assert.ok(Math.abs(moved.reduce((sum, height) => sum + height, 0) - 1) < 1e-9, `heights ${moved} keep the column whole`)
    }
  })
}

test("dropping a pane stacks it, moves it to a column of its own, or does nothing where it already is", () => {
  const view = size(1700)
  const layout = strip(4, view)
  const stacked = dropPane(layout, "agent-1", { kind: "stack", column: 2, at: 1 }, view)
  assert.deepEqual(stacked.columns.map(column => column.panes), [["agent-2"], ["agent-3", "agent-1"], ["agent-4"]])
  const moved = dropPane(layout, "agent-1", { kind: "column", index: 3 }, view)
  assert.deepEqual(stripPanes(moved), ["agent-2", "agent-3", "agent-1", "agent-4"])
  assert.equal(dropPane(layout, "agent-2", { kind: "column", index: 1 }, view), layout, "dropping beside itself changes nothing")
})

test("the focused column moves left and right and stays in view", () => {
  const view = size(1100)
  let layout = revealPane(strip(5, view), "agent-3", view)
  layout = moveColumn(layout, "agent-3", -1, view)
  assert.deepEqual(stripPanes(layout).slice(0, 3), ["agent-1", "agent-3", "agent-2"])
  const index = columnIndexOf(layout, "agent-3"), plan = planStrip(layout, view)
  assert.ok(index >= plan.first && index < plan.first + plan.count)
  assert.equal(moveColumn(strip(3, view), "agent-1", -1, view).columns[0]!.panes[0], "agent-1", "the first column cannot go further left")
})

test("focus moves to the neighbouring column's nearest pane, and up or down inside a stack", () => {
  const view = size(1700, 800)
  const layout = stackOrUnstack(strip(4, view), "agent-3", 1, view)
  assert.deepEqual(layout.columns.map(column => column.panes), [["agent-1"], ["agent-2"], ["agent-3", "agent-4"]])
  const [upper, lower] = layout.columns[2]!.panes as [string, string]
  assert.equal(stackNeighbour(layout, upper, 1), lower)
  assert.equal(stackNeighbour(layout, lower, -1), upper)
  assert.equal(stackNeighbour(layout, upper, -1), null)
  assert.equal(neighbourPane(layout, "agent-2", 1, view), upper, "equal heights: the stack's upper pane is nearest the lone pane's middle")
  assert.equal(neighbourPane(layout, layout.columns[0]!.panes[0]!, -1, view), null)
})

test("full screen shows one pane per page, in the Room's order; the pages are the whole view", () => {
  const view = size(1100, 600)
  const layout = setFullScreen(strip(3, view), true)
  const geometry = stripGeometry(layout, view, "pages", "agent-2")
  assert.equal(geometry.boxes["agent-2"]!.x, stripPadding)
  assert.equal(geometry.boxes["agent-2"]!.w, view.width - 2 * stripPadding)
  assert.equal(geometry.boxes["agent-3"]!.x, view.width + stripPadding)
  assert.equal(geometry.boxes["agent-1"]!.x, -view.width + stripPadding)
  assert.equal(neighbourPane(layout, "agent-2", 1, view), "agent-3")
  assert.equal(neighbourPane(layout, "agent-3", 1, view), "agent-3", "the last page has no next")
})

test("a layout follows the Room's agents: gone ones leave, new ones join right of the focused column", () => {
  const view = size(1700)
  let layout = strip(3, view)
  layout = reconcileStrip(layout, ["agent-1", "agent-3"], "agent-1", view)
  assert.deepEqual(stripPanes(layout), ["agent-1", "agent-3"])
  layout = reconcileStrip(layout, ["agent-1", "agent-3", "agent-9"], "agent-1", view)
  assert.deepEqual(stripPanes(layout), ["agent-1", "agent-9", "agent-3"])
  layout = stackOrUnstack(layout, "agent-9", -1, view)
  layout = reconcileStrip(layout, ["agent-1", "agent-3"], "agent-1", view)
  assert.deepEqual(layout.columns.map(column => column.panes), [["agent-1"], ["agent-3"]])
})

test("a pane that takes another's place keeps its column, its stack place and the view", () => {
  const view = size(1700)
  let layout = openColumn(strip(3, view), "new", 1, view)
  assert.deepEqual(stripPanes(replacePane(layout, "new", "agent-4")), ["agent-1", "agent-4", "agent-2", "agent-3"])
  layout = stackOrUnstack(layout, "new", -1, view)
  const replaced = replacePane(layout, "new", "agent-4")
  assert.deepEqual(replaced.columns.map(column => column.panes), layout.columns.map(column => column.panes.map(pane => pane === "new" ? "agent-4" : pane)))
  assert.deepEqual(replaced.columns.map(column => column.heights), layout.columns.map(column => column.heights))
  const both = reconcileStrip(strip(2, view), ["agent-1", "agent-2", "new", "agent-3"], "agent-2", view)
  assert.deepEqual(stripPanes(replacePane(both, "new", "agent-3")), ["agent-1", "agent-2", "agent-3"])
  assert.equal(replacePane(layout, "gone", "agent-4"), layout)
})

test("a new column takes the average share of the columns in view", () => {
  const view = size(1700)
  const layout = openColumn(strip(3, view), "agent-9", 1, view)
  assert.equal(layout.columns[1]!.weight, 1)
  assert.deepEqual(stripPanes(layout), ["agent-1", "agent-9", "agent-2", "agent-3"])
})

test("the overview can reorder columns", () => {
  const layout = reorderColumn(strip(4, size(1700)), 0, 2)
  assert.deepEqual(stripPanes(layout), ["agent-2", "agent-3", "agent-1", "agent-4"])
})

test("the minimap gives every column the same cell and finds the column under a click", () => {
  assert.equal(minimapWidth, 72)
  assert.ok(Math.abs(minimapCellWidth(4) * 4 + 3 * 2 + 4 - 72) < 1e-9)
  assert.equal(minimapColumnAt(0, 4), 0)
  assert.equal(minimapColumnAt(70, 4), 3)
  assert.equal(minimapColumnAt(36, 4), 1)
})

test("a saved layout is read back; one that is not a layout is refused", () => {
  const view = size(1100), layout = setFullScreen(viewFromColumn(stackOrUnstack(strip(4, view), "agent-2", -1, view), 1), true)
  assert.deepEqual(parseStripLayout(JSON.parse(JSON.stringify(layout))), layout)
  assert.equal(parseStripLayout({ columns: [{ panes: ["a"] }, { panes: ["a"] }] }), null, "a pane in two columns")
  assert.equal(parseStripLayout({ columns: [{ panes: [] }] }), null)
  assert.equal(parseStripLayout("nope"), null)
  assert.equal(parseStripLayout({ columns: [{ panes: ["a", "b", "c", "d"] }] }), null, "a stack above the limit")
})

const spanOf = (layout: StripLayout, view: StripSize) => { const plan = planStrip(layout, view); return { first: plan.first, end: plan.first + plan.count } }

test("the person's column count caps the view, snaps to whole columns, and never exceeds what the width fits or the panes there are", () => {
  const view = size(1700), layout = strip(5, view), start = spanOf(layout, view)
  assert.equal(planStrip(layout, view).count, 3, "unset, as many as fit")
  const two = resizeView(layout, "right", 2, start, view)
  assert.equal(planStrip(two, view).count, 2)
  assert.equal(widthsInView(two, view).length, 2)
  assert.equal(planStrip(resizeView(layout, "right", 1, start, view), view).count, 1)
  assert.equal(planStrip(resizeView(layout, "right", 9, start, view), view).count, 3, "no more than fit")
  assert.equal(planStrip(resizeView(layout, "right", -4, start, view), view).count, 1, "at least one")
  assert.equal(edgeLimit(layout, "right", start, view), 3)
  assert.equal(edgeLimit(strip(2, view), "right", { first: 0, end: 1 }, view), 2, "no more than there are panes")
  assert.equal(planStrip(two, size(1100)).count, 2)
  assert.equal(planStrip(two, size(900)).count, 1, "a window too narrow for the chosen count shows what fits")
})

test("an edge held at a limit changes nothing, and the edge that is not moved stays where it was", () => {
  const view = size(1700), base = strip(5, view)
  const middle = viewFromColumn(base, 1), at = spanOf(middle, view)
  assert.deepEqual(at, { first: 1, end: 4 })
  assert.equal(resizeView(middle, "left", at.first - 1, at, view), middle, "growing the left edge at the maximum is no pan")
  assert.equal(resizeView(middle, "right", at.end + 1, at, view), middle, "growing the right edge at the maximum is no change")
  const one = resizeView(middle, "right", 2, at, view), oneAt = spanOf(one, view)
  assert.deepEqual(oneAt, { first: 1, end: 2 })
  assert.equal(resizeView(one, "left", oneAt.first + 1, oneAt, view), one, "shrinking the left edge at the minimum does not advance")
  assert.equal(resizeView(one, "right", oneAt.end - 1, oneAt, view), one, "shrinking the right edge at the minimum changes nothing")
  const shrunk = resizeView(middle, "left", 2, at, view)
  assert.deepEqual(spanOf(shrunk, view), { first: 2, end: 4 }, "the right edge stays")
  assert.deepEqual(spanOf(resizeView(shrunk, "left", 0, spanOf(shrunk, view), view), view), { first: 1, end: 4 }, "a left edge pulled past the limit keeps the right edge")
})

test("the chosen count is saved with the layout, and a width preset hands the count back to the width", () => {
  const view = size(1700), chosen = resizeView(strip(5, view), "right", 2, { first: 0, end: 3 }, view)
  assert.equal(parseStripLayout(JSON.parse(JSON.stringify(chosen)))!.visible, 2)
  assert.equal(parseStripLayout({ columns: [], first: 0, fullScreen: false, visible: 0 })!.visible, null)
  assert.equal(cycleWidth(chosen, "agent-1", 1, view).visible, null)
})

test("an edge drag changes its pane count only past the middle by the margin, measured from where the drag began", () => {
  assert.equal(edgeDragSteps(0, 14, 0), 0)
  assert.equal(edgeDragSteps(7.5, 14, 0), 0, "past the middle by a hair is not enough")
  assert.equal(edgeDragSteps(11, 14, 0), 1)
  assert.equal(edgeDragSteps(7, 14, 1), 1, "back at the middle keeps the count")
  assert.equal(edgeDragSteps(4, 14, 1), 0)
  assert.equal(edgeDragSteps(-11, 14, 0), -1)
  let applied = 0
  for (const moved of [9, 9.7, 9, 9.7]) applied = edgeDragSteps(moved, 14, applied)
  assert.equal(applied, 0, "wobbling short of the margin never changes it")
  for (const moved of [10.5, 9, 10.5, 9, 8]) applied = edgeDragSteps(moved, 14, applied)
  assert.equal(applied, 1, "once past the margin the wobble does not flip it back")
})

test("with unequal widths an edge grows only as far as the fixed opposite pane stays in view, for both edges", () => {
  const view = size(1700), withWeights = (weights: number[]) => { const base = strip(5, view); return { ...base, columns: base.columns.map((each, at) => ({ ...each, weight: weights[at]! })) } }
  // A heavy last column: the three light columns before it fit together, but none of them fits beside it.
  const heavyLast = withWeights([1, 1, 1, 1, 4]), last = { first: 4, end: 5 }
  assert.deepEqual(spanOf(viewFromColumn(heavyLast, 4), view), last)
  assert.equal(edgeLimit(heavyLast, "left", last, view), 1, "the left edge cannot grow without pushing the fixed last pane out")
  const stay = resizeView(viewFromColumn(heavyLast, 4), "left", 3, last, view)
  assert.deepEqual(spanOf(stay, view), last, "the last pane stays in view")
  assert.equal(edgeLimit(heavyLast, "right", { first: 0, end: 3 }, view), 3, "the light columns still grow together")
  // A heavy first column: the right edge cannot grow beside it.
  const heavyFirst = withWeights([4, 1, 1, 1, 1]), first = { first: 0, end: 1 }
  assert.deepEqual(spanOf(heavyFirst, view), first)
  assert.equal(edgeLimit(heavyFirst, "right", first, view), 1)
  assert.equal(resizeView(heavyFirst, "right", 2, first, view), heavyFirst, "the right edge at its limit changes nothing")
})
