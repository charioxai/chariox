// Row 2007: a changed list of children travels as the changed stretch. The machine and the app each remember the last lists; this
// test holds the two halves together, because one rule kept differently would show a page with children missing or twice.
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import { createRequire } from "node:module"
import test from "node:test"
import { CHILD_LIST_MIN, CHILD_LISTS_MAX, shortenChildList } from "../../../apps/kernel/slice-linux-docker/docker/kernel-browser-mirror2-child-lists.mjs"

const { transformSync } = createRequire(import.meta.url)(process.env.ESBUILD_MODULE ?? "esbuild")
const source = readFileSync(new URL("../src/kernel/browser-mirror2-child-lists.ts", import.meta.url), "utf8")
const viewer = await import(`data:text/javascript;base64,${Buffer.from(transformSync(source, { loader: "ts" }).code).toString("base64")}`)
const ids = (from, count) => Array.from({ length: count }, (_, i) => `n${from + i}`)
const children = (id, list, more = {}) => ({ op: "children", id, children: list, nodes: [], ...more })

/** Both ends of one page copy: what goes in comes out, and `sent` is what travelled. */
function pair() {
  const machine = new Map(); let app = new Map(); const sent = []
  return { machine, sent, app: () => app, send(ops, reset = false) {
    if (reset) machine.clear()
    const packet = JSON.parse(JSON.stringify({ ...(reset ? { reset: true } : {}), ops: ops.map(op => op.op === "children" ? shortenChildList(machine, op) : op) }))
    sent.push(packet)
    const next = new Map(app), out = viewer.resolveMirror2ChildLists(packet, next); app = next
    assert.deepEqual(out.ops, ops); assert.deepEqual([...app], [...machine], "both remember the same")
    return packet.ops
  } }
}

test("row 2007: the same rules on both sides", () => {
  assert.equal(viewer.CHILD_LIST_MIN, CHILD_LIST_MIN); assert.equal(viewer.CHILD_LISTS_MAX, CHILD_LISTS_MAX)
})

test("row 2007: a large page's parts and later changes name only what is new", () => {
  const page = pair(), all = ids(10, 10_000)
  let bytes = 0; for (let to = 200; to <= 10_000; to += 200) bytes += JSON.stringify(page.send([children("n1", all.slice(0, to), { continued: true })])).length
  assert.ok(bytes < 2.2 * JSON.stringify(all).length, `each child is named once, not with every part: ${bytes}`)
  assert.deepEqual(page.send([children("n1", [...all, "n99999"])])[0], children("n1", ["n99999"], { splice: [10_000, 0] }))
  assert.deepEqual(page.send([children("n1", all)])[0], children("n1", [], { splice: [10_000, 1] }), "removed at the end")
  assert.deepEqual(page.send([children("n1", ["n5", ...all])])[0], children("n1", ["n5"], { splice: [0, 0] }), "added in front")
  assert.deepEqual(page.send([children("n1", ["n5", ...all])])[0], children("n1", [], { splice: [10_001, 0] }), "nothing changed")
  assert.equal(page.send([children("n1", [...all].reverse())])[0].splice, undefined, "new for the most part: whole")
})

test("row 2007: short lists, a reset and too many parents go whole", () => {
  const page = pair(), long = ids(10, CHILD_LIST_MIN), short = long.slice(1)
  page.send([children("n1", short)]); assert.equal(page.send([children("n1", long)])[0].splice, undefined, "too short to be remembered")
  assert.deepEqual(page.send([children("n1", short)])[0].splice, [0, 1])
  assert.equal(page.send([children("n1", long)])[0].splice, undefined)
  assert.equal(page.send([children("n1", long)], true)[0].splice, undefined, "a reset forgets")
  page.send(Array.from({ length: CHILD_LISTS_MAX }, (_, i) => children(`n${1000 + i}`, long)))
  assert.equal(page.machine.size, CHILD_LISTS_MAX)
  assert.equal(page.send([children("n1", long)])[0].splice, undefined, "the one unchanged for longest went")
})

test("row 2007: 3,000 random changes arrive as they were made", () => {
  let seed = 7; const random = n => (seed = seed * 48271 % 2147483647) % n
  const page = pair(), lists = new Map(); let fresh = 100_000
  for (let step = 0; step < 3000; step++) {
    if (random(400) === 0) { lists.clear(); page.send([], true); continue }
    const ops = []; for (let i = random(3); i >= 0; i--) {
      const id = `n${1 + random(90)}`, list = [...lists.get(id) ?? ids(fresh, random(160))]; fresh += 200
      list.splice(random(list.length + 1), random(5) === 0 ? random(list.length + 1) : random(4), ...ids(fresh, random(5))); fresh += 10
      if (random(20) === 0) list.reverse()
      lists.set(id, list); ops.push(children(id, list), { op: "text", id: "n2", text: "x" })
    }
    page.send(ops)
  }
  assert.ok(page.sent.flatMap(p => p.ops).filter(op => op.splice).length > 500, "most of them travelled shortened")
})

test("row 2007: a stretch that fits no remembered list is refused, never guessed", () => {
  const long = ids(10, 100)
  for (const [known, splice] of [[false, [0, 0]], [true, [101, 0]], [true, [50, 51]], [true, [-1, 0]], [true, [0.5, 0]], [true, [0]], [true, "ab"]]) {
    assert.throws(() => viewer.resolveMirror2ChildLists({ ops: [children("n1", ["n5"], { splice })] }, new Map(known ? [["n1", long]] : [])), /lost child list/, JSON.stringify(splice))
  }
})
