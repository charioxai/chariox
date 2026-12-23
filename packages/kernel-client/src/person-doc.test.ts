import assert from "node:assert/strict"
import { readFile } from "node:fs/promises"
import test from "node:test"

import {
  canonicalPersonDocEntry,
  comparePersonDocStamps,
  mergePersonDocEntries,
  nextPersonDocStamp,
  observePersonDocStamp,
  personDocAssetHashes,
  personDocHash,
  personDocPositionBetween,
  readPersonAssetChunk,
  readPersonAssetWritten,
  readPersonDocResource,
  readPersonDocSynced,
  resolvePersonDoc,
  validatePersonDocEntry,
  type PersonDocEntry,
  type PersonDocStamp,
} from "./index.js"
import { isPersonDocStamp } from "./person-doc-stamp.js"

interface Vectors {
  readonly clock: readonly {
    readonly name: string
    readonly clock: PersonDocStamp
    readonly steps: readonly { readonly now: number; readonly observe?: PersonDocStamp }[]
    readonly expected: readonly PersonDocStamp[]
  }[]
  readonly positions: readonly { readonly before?: string; readonly after?: string; readonly expected?: string }[]
  readonly refused: readonly { readonly name: string; readonly entry: unknown; readonly refusal: string }[]
  readonly merges: readonly {
    readonly name: string
    readonly entries: readonly unknown[]
    readonly expected: unknown
    readonly hash: string
    readonly assets: readonly string[]
  }[]
}

const vectors = JSON.parse(
  await readFile(new URL("../../../fixtures/person-doc/merge-vectors.json", import.meta.url), "utf8"),
) as Vectors

// Every order for up to six entries, otherwise 50 seeded shuffles.
const EXHAUSTIVE_ENTRIES = 6
const SHUFFLES = 50

test("person doc clock never goes backwards and passes every stamp it observes", () => {
  for (const vector of vectors.clock) {
    let clock = vector.clock
    vector.steps.forEach((step, index) => {
      const next = step.observe === undefined
        ? nextPersonDocStamp(clock, step.now)
        : observePersonDocStamp(clock, step.observe, step.now)
      assert.deepEqual(next, vector.expected[index], `${vector.name}, step ${index}`)
      assert.ok(comparePersonDocStamps(next, clock) > 0, `${vector.name}: clock went backwards`)
      if (step.observe !== undefined) assert.ok(comparePersonDocStamps(next, step.observe) > 0)
      clock = next
    })
  }
  const base: PersonDocStamp = { ms: 100, n: 2, r: "0123456789abcdef" }
  const remote: PersonDocStamp = { ms: 100, n: 5, r: "fedcba9876543210" }
  for (const badNow of [Number.NaN, Number.POSITIVE_INFINITY, -50, 105.7]) {
    const next = nextPersonDocStamp(base, badNow)
    assert.ok(isPersonDocStamp(next))
    assert.ok(comparePersonDocStamps(next, base) > 0)
    const obs = observePersonDocStamp(base, remote, badNow)
    assert.ok(isPersonDocStamp(obs))
    assert.ok(comparePersonDocStamps(obs, remote) > 0)
  }
})

test("person doc clock normalizes fractional and non-finite wall times and readers reject array or out-of-bounds payloads", () => {
  const clock: PersonDocStamp = { ms: 1000, n: 2, r: "0123456789abcdef" }
  const remote: PersonDocStamp = { ms: 1050, n: 1, r: "fedcba9876543210" }

  const fractional = nextPersonDocStamp(clock, 1200.9)
  assert.deepEqual(fractional, { ms: 1200, n: 0, r: clock.r })
  assert.equal(isPersonDocStamp(fractional), true)

  const nanObserved = observePersonDocStamp(clock, remote, Number.NaN)
  assert.deepEqual(nanObserved, { ms: 1050, n: 2, r: clock.r })
  assert.equal(isPersonDocStamp(nanObserved), true)

  assert.throws(() => readPersonDocResource([]), /person_doc resource is an object/)
  assert.throws(() => readPersonDocResource({ sequence: 1, preview: [] }), /person_doc\.preview is an object or null/)
  assert.throws(() => readPersonDocSynced([]), /PersonDocSynced is an object/)
  assert.throws(() => readPersonAssetChunk([]), /PersonAssetChunk is an object/)
  assert.throws(() => readPersonAssetWritten([]), /PersonAssetWritten is an object/)
  assert.throws(
    () => readPersonAssetChunk({ sha256: "a".repeat(64), offset: 12, size: 10, data_base64: "", eof: true }),
    /PersonAssetChunk has offset/,
  )
})

test("person doc dock positions fall strictly between their neighbours", () => {
  for (const { before, after, expected } of vectors.positions) {
    const label = `between ${before ?? "start"} and ${after ?? "end"}`
    if (expected === undefined) {
      assert.throws(() => personDocPositionBetween(before, after), RangeError, label)
      continue
    }
    const position = personDocPositionBetween(before, after)
    assert.equal(position, expected, label)
    if (before !== undefined) assert.ok(before < position, label)
    if (after !== undefined) assert.ok(position < after, label)
  }
})

test("person doc validation refuses entries no rule accepts", () => {
  for (const { name, entry, refusal } of vectors.refused) {
    const check = validatePersonDocEntry(entry)
    assert.equal(check.ok ? "accepted" : check.refusal, refusal, name)
  }
})

test("person doc merge vectors resolve and hash the same in every arrival order", async () => {
  for (const [caseIndex, vector] of vectors.merges.entries()) {
    const entries = vector.entries.map(input => {
      const check = validatePersonDocEntry(input)
      assert.ok(check.ok, `${vector.name}: ${check.ok ? "" : check.reason}`)
      return check.entry
    })
    const orders = entries.length <= EXHAUSTIVE_ENTRIES
      ? permutations(entries)
      : seededShuffles(entries, SHUFFLES, caseIndex + 1)
    for (const order of orders) {
      const label = `${vector.name}: ${order.map(entry => entries.indexOf(entry)).join(",")}`
      const withDuplicates = [...order, ...order.slice(0, Math.ceil(order.length / 2)).reverse()]
      for (const arrival of [order, withDuplicates]) {
        const document = resolvePersonDoc(arrival)
        assert.deepStrictEqual(document, vector.expected, label)
        assert.deepStrictEqual(personDocAssetHashes(document), vector.assets, `${label}: referred files`)
        assert.equal(await personDocHash(arrival), vector.hash, label)
      }
      for (let split = 0; split <= withDuplicates.length; split += 1) {
        const left = withDuplicates.slice(0, split)
        const right = withDuplicates.slice(split)
        const merged = mergePersonDocEntries(left, right)
        assert.deepEqual(canonical(mergePersonDocEntries(right, left)), canonical(merged), `${label}: merge is not symmetric`)
        assert.deepEqual(canonical(mergePersonDocEntries(merged, right)), canonical(merged), `${label}: merge is not idempotent`)
        assert.deepStrictEqual(resolvePersonDoc(merged), vector.expected, `${label}: split ${split}`)
      }
    }
  }
})

function canonical(entries: readonly PersonDocEntry[]): string[] {
  return entries.map(canonicalPersonDocEntry)
}

function permutations<T>(items: readonly T[]): T[][] {
  if (items.length <= 1) return [[...items]]
  return items.flatMap((item, index) => (
    permutations([...items.slice(0, index), ...items.slice(index + 1)]).map(rest => [item, ...rest])
  ))
}

// mulberry32; the kernel's vector test shuffles with the same generator.
function seededShuffles<T>(items: readonly T[], count: number, seed: number): T[][] {
  let state = seed >>> 0
  const nextU32 = (): number => {
    state = (state + 0x6d2b79f5) >>> 0
    let t = state
    t = Math.imul(t ^ (t >>> 15), t | 1)
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61)
    return (t ^ (t >>> 14)) >>> 0
  }
  return Array.from({ length: count }, () => {
    const order = [...items]
    for (let index = order.length - 1; index > 0; index -= 1) {
      const pick = nextU32() % (index + 1)
      ;[order[index], order[pick]] = [order[pick] as T, order[index] as T]
    }
    return order
  })
}
