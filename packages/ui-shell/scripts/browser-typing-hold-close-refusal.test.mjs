// Row 1449: verify MirrorTypingHold closes cleanly without leaking slowMs timers or
// wedging `changed(true)`, drops dependent held typing when an in-flight focus/selection
// send is definitively refused, and immediately pokes queued input once an earlier
// in-flight send finishes.
import test from "node:test"
import assert from "node:assert/strict"
import { createRequire } from "node:module"
import path from "node:path"
import { fileURLToPath } from "node:url"

const here = path.dirname(fileURLToPath(import.meta.url))
const root = path.resolve(here, "../../..")
const require = createRequire(import.meta.url)
const esbuild = require(process.env.ESBUILD_MODULE || path.join(root, "node_modules/esbuild"))

async function loadTypingHold() {
  const built = await esbuild.build({
    stdin: {
      contents: `
        export * from ${JSON.stringify(path.join(root, "packages/ui-shell/src/kernel/mirror-typing-hold.ts"))};
        export { BrowserKernelRequestError } from "@chariox/kernel-transport/browser-kernel-errors";
      `,
      resolveDir: root,
      loader: "ts",
    },
    bundle: true,
    write: false,
    format: "esm",
    platform: "neutral",
    target: "es2022",
    mainFields: ["module", "main"],
    alias: {
      "@chariox/kernel-transport/errors": path.join(root, "packages/kernel-transport/src/errors.ts"),
      "@chariox/kernel-transport/page-runtime-state": path.join(root, "packages/kernel-transport/src/page-runtime-state.ts"),
      "@chariox/kernel-transport/browser-kernel-errors": path.join(root, "packages/kernel-transport/src/browser-kernel-errors.ts"),
    },
  })
  const code = built.outputFiles[0].text
  return import(`data:text/javascript;base64,${Buffer.from(code, "utf8").toString("base64")}`)
}

test("Row 1449: close() clears active slow state and cancels pending slowMs timer", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const { MirrorTypingHold } = await loadTypingHold()

  // Case A: slowTimer already fired -> close() must notify changed(false) immediately.
  const statesA = []
  let resolveA
  const holdA = new MirrorTypingHold({
    now: () => 0,
    maxAgeMs: 60_000,
    max: 64,
    retryMs: 500,
    slowMs: 100,
    page: () => "page",
    ready: () => true,
    prepare: () => async () => {},
    changed: waiting => statesA.push(waiting),
  })
  const pendingA = holdA.send({ kind: "text", text: "a" }, () => new Promise(r => { resolveA = r }), "held", "page")
  t.mock.timers.tick(100)
  assert.deepEqual(statesA, [true], "slowMs timer should report waiting=true")
  holdA.close()
  assert.deepEqual(statesA, [true, false], "close() must immediately clear slow waiting state")
  resolveA("ok")
  await pendingA
  assert.deepEqual(statesA, [true, false], "late resolve after close() must not corrupt waiting state")

  // Case B: close() before slowTimer fires -> slowTimer must never fire changed(true) post-close.
  const statesB = []
  let resolveB
  const holdB = new MirrorTypingHold({
    now: () => 0,
    maxAgeMs: 60_000,
    max: 64,
    retryMs: 500,
    slowMs: 100,
    page: () => "page",
    ready: () => true,
    prepare: () => async () => {},
    changed: waiting => statesB.push(waiting),
  })
  const pendingB = holdB.send({ kind: "text", text: "b" }, () => new Promise(r => { resolveB = r }), "held", "page")
  holdB.close()
  t.mock.timers.tick(500)
  assert.deepEqual(statesB, [], "close() must cancel pending slowMs timer so changed(true) never fires")
  resolveB("ok")
  await pendingB
})

test("Row 1449: definitively refused in-flight click or selection drops dependent held typing", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const { MirrorTypingHold, BrowserKernelRequestError } = await loadTypingHold()

  const replayed = []
  const refusals = []
  let rejectClick
  const hold = new MirrorTypingHold({
    now: () => 0,
    maxAgeMs: 60_000,
    max: 64,
    retryMs: 500,
    page: () => "page",
    ready: () => true,
    prepare: action => async () => { replayed.push(action) },
    refused: error => refusals.push(error.code),
  })

  // Ticket 1: in-flight click.
  const clickPromise = hold.send(
    { kind: "click", node_id: "n1", x: 10, y: 10 },
    () => new Promise((_, reject) => { rejectClick = reject }),
    "held",
    "page",
  )
  // Ticket 2: typing queued behind the click; Ticket 3: next click; Ticket 4: typing for Ticket 3.
  hold.hold({ kind: "text", text: "secret-for-n1" }, "page")
  hold.hold({ kind: "click", node_id: "n2", x: 20, y: 20 }, "page")
  hold.hold({ kind: "text", text: "for-n2" }, "page")

  // Ticket 1 is definitively refused by the kernel.
  rejectClick(new BrowserKernelRequestError({ code: "user_domain_not_granted", message: "refused" }))
  await assert.rejects(clickPromise, { code: "user_domain_not_granted" })

  // Let microtasks run (no retryMs tick needed!).
  await Promise.resolve()
  await Promise.resolve()

  assert.equal(refusals.length, 1, "refused focus action must notify refusal for dropped dependents")
  assert.deepEqual(
    replayed,
    [
      { kind: "click", node_id: "n2", x: 20, y: 20 },
      { kind: "text", text: "for-n2" },
    ],
    "typing for the refused click must be dropped while subsequent focus + typing flush immediately",
  )

  // Same guarantee for a definitively refused in-flight selection replacement.
  replayed.length = 0
  let rejectSelection
  const selPromise = hold.send(
    { kind: "selection", anchor_id: "t1", anchor_offset: 0, focus_id: "t1", focus_offset: 3 },
    () => new Promise((_, reject) => { rejectSelection = reject }),
    "held",
    "page",
  )
  hold.hold({ kind: "text", text: "replacement-for-refused-selection" }, "page")
  rejectSelection(new BrowserKernelRequestError({ code: "user_domain_not_granted", message: "selection refused" }))
  await assert.rejects(selPromise, { code: "user_domain_not_granted" })
  await Promise.resolve()
  await Promise.resolve()
  assert.equal(refusals.length, 2, "refused selection must notify refusal for dropped dependent text")
  assert.deepEqual(replayed, [], "typing queued behind refused selection must not replay")
  hold.close()
})

test("Row 1449: completing an earlier in-flight send pokes waiting held typing without waiting retryMs", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const { MirrorTypingHold } = await loadTypingHold()

  const replayed = []
  let resolveFirst
  const hold = new MirrorTypingHold({
    now: () => 0,
    maxAgeMs: 60_000,
    max: 64,
    retryMs: 500,
    page: () => "page",
    ready: () => true,
    prepare: action => async () => { replayed.push(action) },
  })

  const first = hold.send(
    { kind: "text", text: "first" },
    () => new Promise(r => { resolveFirst = r }),
    "held",
    "page",
  )
  hold.hold({ kind: "text", text: "second" }, "page")
  hold.poke() // blocked behind in-flight ticket 1
  await Promise.resolve()
  assert.deepEqual(replayed, [], "ticket 2 must wait while ticket 1 is in-flight")

  resolveFirst("ok")
  await first
  await Promise.resolve()
  await Promise.resolve()

  assert.deepEqual(
    replayed,
    [{ kind: "text", text: "second" }],
    "ticket 2 must flush immediately once ticket 1 resolves without waiting retryMs",
  )
  hold.close()
})
