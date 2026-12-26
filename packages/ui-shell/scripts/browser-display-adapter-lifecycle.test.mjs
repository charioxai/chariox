// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1449: verify attachBrowserDisplay() shares close() teardown across concurrent callers,
// never leaks or double-releases relay display registrations, wakes next() on close(),
// and marks display_suspend / display_park as retired-lifecycle expected failures.
import test from "node:test"
import assert from "node:assert/strict"
import { createRequire } from "node:module"
import path from "node:path"
import { fileURLToPath } from "node:url"

const here = path.dirname(fileURLToPath(import.meta.url))
const root = path.resolve(here, "../../..")
const require = createRequire(import.meta.url)
const esbuild = require(process.env.ESBUILD_MODULE || path.join(root, "node_modules/esbuild"))

async function loadDisplayModule() {
  const built = await esbuild.build({
    entryPoints: [path.join(root, "packages/ui-shell/src/kernel-browser/display.ts")],
    bundle: true,
    write: false,
    format: "esm",
    platform: "neutral",
    target: "es2022",
    mainFields: ["module", "main"],
    define: {
      __CHARIOX_BROWSER_DISPLAY_PRESENTER_URL__: JSON.stringify("./presenter.js"),
    },
    plugins: [{
      name: "workspace-ts",
      setup(build) {
        build.onResolve({ filter: /^@chariox\/kernel-transport\/(.+)$/ }, args => ({
          path: path.join(root, "packages/kernel-transport/src", `${args.path.slice("@chariox/kernel-transport/".length)}.ts`),
        }))
      },
    }],
  })
  const code = built.outputFiles[0].text
  return import(`data:text/javascript;base64,${Buffer.from(code, "utf8").toString("base64")}`)
}

function makeFakeCanvas() {
  const listeners = new Map()
  const doc = {
    hidden: false,
    location: { href: "https://example.test/" },
    addEventListener(type, fn) {
      let set = listeners.get(type)
      if (!set) { set = new Set(); listeners.set(type, set) }
      set.add(fn)
    },
    removeEventListener(type, fn) { listeners.get(type)?.delete(fn) },
  }
  return {
    ownerDocument: doc,
    dataset: {},
    width: 1280,
    height: 800,
    getContext() { return null },
  }
}

test("Row 1449: concurrent close() callers all await presenter teardown", async () => {
  const { attachBrowserDisplay } = await loadDisplayModule()
  let resolveClose
  let closeCalls = 0
  const client = {
    localDaemonProtocolVersion: 1055,
    onKernelEvent: () => () => {},
    send: async () => ({ KernelBrowser: { result: {} } }),
  }
  const handle = await attachBrowserDisplay(
    client,
    { tab_id: "tab-1", generation: 1, device_scale_factor: 1 },
    makeFakeCanvas(),
    async () => ({
      async attachBrowserDisplay() {
        return {
          start() {},
          next: async () => false,
          input: async () => ({}),
          error: null,
          running: true,
          close() {
            closeCalls++
            return new Promise(resolve => { resolveClose = resolve })
          },
        }
      },
    }),
  )

  let firstDone = false
  let secondDone = false
  const p1 = handle.close().then(() => { firstDone = true })
  const p2 = handle.close().then(() => { secondDone = true })
  await Promise.resolve()
  await Promise.resolve()

  assert.equal(closeCalls, 1)
  assert.equal(firstDone, false)
  assert.equal(secondDone, false, "second close() must wait for in-flight teardown instead of returning early")

  resolveClose()
  await Promise.all([p1, p2])
  assert.equal(firstDone, true)
  assert.equal(secondDone, true)
})

test("Row 2285: a resting display costs no poll, and a paint, a failure or close() wakes a waiting next() at once", async () => {
  const { attachBrowserDisplay } = await loadDisplayModule()
  const client = { localDaemonProtocolVersion: 1055, onKernelEvent: () => () => {}, send: async () => ({ KernelBrowser: { result: {} } }) }
  let options
  const display = { binding: { generation: 1, subscription_id: "s" }, error: null, running: true, start() {}, async close() {}, input: async () => {} }
  const handle = await attachBrowserDisplay(client, { tab_id: "t", generation: 1, device_scale_factor: 1 }, makeFakeCanvas(),
    async () => ({ attachBrowserDisplay: async (_canvas, _transport, _tab, given) => { options = given; return display } }))
  const soon = async (promises, what) => {
    let timer
    const late = new Promise((_, reject) => { timer = setTimeout(() => reject(Error(`${what} did not wake next()`)), 400) })
    try { return await Promise.race([Promise.allSettled(promises), late]) } finally { clearTimeout(timer) }
  }
  const real = globalThis.setTimeout
  let timers = 0
  globalThis.setTimeout = (...args) => { timers++; return real(...args) }
  let first, second
  try {
    first = handle.next(); second = handle.next()
    await new Promise(resolve => real(resolve, 300))
  } finally { globalThis.setTimeout = real }
  assert.ok(timers <= 2, `${timers} timers in 0.3 s while nothing happens`)
  // One paint answers one waiting next(), whichever of them it is; the next paint answers the other.
  const paint = sequence => options.onPresented({ sequence, kind: "png", css_width: 10, css_height: 10, document_id: "d" })
  paint(1)
  assert.equal((await soon([Promise.race([first, second])], "a paint"))[0].value, true)
  paint(2)
  assert.deepEqual((await soon([first, second], "the next paint")).map(r => r.value), [true, true])
  const failing = [handle.next(), handle.next()]
  display.error = Error("push pump failed"); options.onFailure?.()
  assert.deepEqual((await soon(failing, "a failure")).map(r => r.reason?.message), ["push pump failed", "push pump failed"])
  display.error = null
  const closing = [handle.next(), handle.next()]
  await handle.close()
  assert.deepEqual((await soon(closing, "close()")).map(r => r.value), [false, false])
})

test("Row 1449: subscribeDisplay releases relay registration if display closes mid-register or re-registers, and unsubscribeDisplay is once-only", async () => {
  const { attachBrowserDisplay } = await loadDisplayModule()
  let transport
  const registrations = []
  const client = {
    localDaemonProtocolVersion: 1055,
    onKernelEvent: () => () => {},
    send: async () => ({ KernelBrowser: { result: {} } }),
    registerBrowserDisplay(id) {
      let resolveReg
      let releases = 0
      const entry = {
        id,
        get releases() { return releases },
        resolve() { resolveReg(async () => { releases++ }) },
      }
      registrations.push(entry)
      return new Promise(resolve => { resolveReg = resolve })
    },
  }

  // Case 1: close() finishes while registerBrowserDisplay is still pending -> late registration must release immediately.
  const handle1 = await attachBrowserDisplay(
    client,
    { tab_id: "tab-1", generation: 1, device_scale_factor: 1 },
    makeFakeCanvas(),
    async () => ({
      async attachBrowserDisplay(_c, t) {
        transport = t
        return { start() {}, next: async () => false, input: async () => ({}), error: null, running: true, close: async () => { await t.unsubscribeDisplay() } }
      },
    }),
  )
  const subPending = transport.subscribeDisplay({ subscription_id: "sub-late", generation: 1 })
  await handle1.close()
  registrations[0].resolve()
  await subPending
  assert.equal(registrations[0].releases, 1, "relay registration completing after close() must be released immediately")

  // Case 2: second subscribeDisplay releases the first, and concurrent unsubscribeDisplay calls release only once.
  const handle2 = await attachBrowserDisplay(
    client,
    { tab_id: "tab-2", generation: 1, device_scale_factor: 1 },
    makeFakeCanvas(),
    async () => ({
      async attachBrowserDisplay(_c, t) {
        transport = t
        return { start() {}, next: async () => false, input: async () => ({}), error: null, running: true, close: async () => { await t.unsubscribeDisplay() } }
      },
    }),
  )
  const pA = transport.subscribeDisplay({ subscription_id: "sub-a", generation: 1 })
  registrations[1].resolve()
  await pA
  const pB = transport.subscribeDisplay({ subscription_id: "sub-b", generation: 1 })
  registrations[2].resolve()
  await pB
  assert.equal(registrations[1].releases, 1, "replaced relay registration must be released")
  assert.equal(registrations[2].releases, 0)

  await Promise.all([transport.unsubscribeDisplay(), transport.unsubscribeDisplay()])
  assert.equal(registrations[2].releases, 1, "concurrent unsubscribeDisplay calls must not double-release")
  await handle2.close()
})

test("Row 1449: display_suspend and display_park pass expectedFailure for retired lifecycle errors", async () => {
  const { attachBrowserDisplay } = await loadDisplayModule()
  let transport
  const sent = []
  const client = {
    localDaemonProtocolVersion: 1055,
    onKernelEvent: () => () => {},
    async send(req, options = {}) {
      sent.push({ op: req?.KernelBrowser?.command?.op, options })
      return { KernelBrowser: { result: {} } }
    },
  }
  const handle = await attachBrowserDisplay(
    client,
    { tab_id: "tab-1", generation: 1, device_scale_factor: 1 },
    makeFakeCanvas(),
    async () => ({
      async attachBrowserDisplay(_c, t) {
        transport = t
        return { start() {}, next: async () => false, input: async () => ({}), error: null, running: true, close: async () => {} }
      },
    }),
  )

  await transport.request({ KernelBrowser: { command: { op: "display_suspend", subscription_id: "sub-1", generation: 1 } } })
  await transport.request({ KernelBrowser: { command: { op: "display_park", subscription_id: "sub-1", generation: 1, parked: true } } })
  await transport.request({ KernelBrowser: { command: { op: "display_film", subscription_id: "sub-1", generation: 1 } } })
  for (const op of ["display_suspend", "display_park", "display_film"]) {
    const call = sent.find(s => s.op === op)
    assert.ok(call, `expected ${op} request`)
    assert.equal(typeof call.options.expectedFailure, "function", `${op} must pass expectedFailure`)
    assert.equal(call.options.expectedFailure("display_retired", "user_domain_stale_reference"), true)
  }
  await handle.close()
})

test("Row 2033: in the dark the kernel is told of no pause, so the sound of a page shown as video goes on", async () => {
  const { attachBrowserDisplay } = await loadDisplayModule()
  const sent = []
  let request, dark = false
  const client = { localDaemonProtocolVersion: 1055, onKernelEvent: () => () => {}, send: async value => { sent.push(value.KernelBrowser.command); return { KernelBrowser: { result: { push: "running" } } } } }
  const attach = callbacks => attachBrowserDisplay(client, { tab_id: "tab-1", generation: 1, device_scale_factor: 1 }, makeFakeCanvas(), async () => ({
    async attachBrowserDisplay(_canvas, adapter) { request = adapter.request; return { start() {}, async close() {}, binding: {} } },
  }), callbacks)
  const pause = { op: "display_ack", subscription_id: "s", generation: 1, sequence: 7, lost: false, paused: true }, { paused: _paused, ...plain } = pause
  const page = await attach({ keptInDark: () => dark })
  await request({ KernelBrowser: { command: pause } })
  dark = true
  const answer = await request({ KernelBrowser: { command: pause } })
  assert.deepEqual(sent, [pause, plain], "only the pause of the page kept in the dark changes")
  assert.equal(answer.KernelBrowser.result.push, "running", "the answer reaches the presenter as before")
  // A picture that was being drawn as the screen went dark is acknowledged after the pause. That is nobody watching again: the
  // pause said now would stop the sound for the whole dark.
  sent.length = 0
  await request({ KernelBrowser: { command: plain } })
  assert.deepEqual(sent, [plain], "a late acknowledgement in the dark does not say the pause")
  // The kernel holds bursts nobody took. The pause it hears of now makes it forget them, so the picture comes at once.
  sent.length = 0; dark = false
  const wake = { ...plain, lost: true }
  await Promise.all([request({ KernelBrowser: { command: wake } }), request({ KernelBrowser: { command: plain } })])
  assert.deepEqual(sent.filter(command => command.paused), [pause], "the screen is on again: the pause is said once")
  assert.ok(sent.indexOf(pause) < sent.indexOf(wake), "before the picture is asked for, also with another acknowledgement beside it")
  sent.splice(0, sent.length, pause, wake)
  await request({ KernelBrowser: { command: plain } })
  assert.deepEqual(sent.slice(2), [plain], "and only once")
  sent.length = 0; dark = true
  await request({ KernelBrowser: { command: pause } })
  dark = false
  await request({ KernelBrowser: { command: pause } })
  await request({ KernelBrowser: { command: wake } })
  assert.deepEqual(sent, [plain, pause, wake], "out of view when the screen comes on: it pauses as before, nothing is said twice")
  await page.close(); sent.length = 0
  const other = await attach({})
  await request({ KernelBrowser: { command: pause } })
  assert.deepEqual(sent, [pause], "a part of the page or Chrome's bar pauses as before")
  await other.close()
})
