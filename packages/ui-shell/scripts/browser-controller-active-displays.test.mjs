// Row 1449: verify KernelBrowserController tracks active display subscriptions across
// display_suspend / display_resume, in-flight focus changes, retired display_focus
// errors, browser generation transitions, and closePages().
import test from "node:test"
import assert from "node:assert/strict"
import { createRequire } from "node:module"
import path from "node:path"
import { fileURLToPath } from "node:url"

const here = path.dirname(fileURLToPath(import.meta.url))
const root = path.resolve(here, "../../..")
const require = createRequire(import.meta.url)
const esbuild = require(process.env.ESBUILD_MODULE || path.join(root, "node_modules/esbuild"))

async function loadModules() {
  const built = await esbuild.build({
    stdin: {
      contents: `
        export { KernelBrowserController } from "./packages/ui-shell/src/kernel-browser/controller.ts"
        export { BrowserKernelRequestError, isRetiredBrowserLifecycleFailure } from "@chariox/kernel-transport/browser-kernel-errors"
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

async function flushMicrotasks() {
  for (let i = 0; i < 6; i++) await Promise.resolve()
}

function makeClient(handler) {
  const sent = []
  const client = {
    localDaemonProtocolVersion: 1055,
    async send(request, options = {}) {
      const cmd = request?.KernelBrowser?.command
      sent.push({ command: cmd, options })
      return handler(cmd, options, request)
    },
  }
  return { client, sent }
}

function stateResult(generation = 1, tabId = "tab-1") {
  return {
    KernelBrowser: {
      result: {
        revision: `rev-${generation}`,
        generation,
        active_tab_id: tabId,
        tabs: [{ tab_id: tabId, document_id: `doc-${generation}`, url: "https://example.test/", title: "Example" }],
      },
    },
  }
}

test("display_suspend drops focus target, display_resume registers replacement and syncs focus", async () => {
  const { KernelBrowserController } = await loadModules()
  let generation = 1
  const { client, sent } = makeClient(async cmd => {
    if (cmd?.op === "state_wait" || cmd?.op === "state") return stateResult(generation)
    if (cmd?.op === "display_subscribe") return { KernelBrowser: { result: { subscription_id: "sub-1", generation } } }
    if (cmd?.op === "display_suspend") return { KernelBrowser: { result: { generation, suspended: true } } }
    if (cmd?.op === "display_resume") return { KernelBrowser: { result: { subscription_id: "sub-2", generation, resumed: true } } }
    if (cmd?.op === "display_focus") return { KernelBrowser: { result: { generation, focused: cmd.focused } } }
    if (cmd?.op === "unsubscribe") return { KernelBrowser: { result: { ok: true } } }
    return { KernelBrowser: { result: {} } }
  })

  const controller = new KernelBrowserController({ client: () => client, bindingKey: () => "k1", focused: true })
  await controller.refreshWindowAccess()
  assert.ok(controller.current)
  const guarded = controller.current.client

  await guarded.send({ KernelBrowser: { command: { op: "display_subscribe", tab_id: "tab-1", generation: 1, codecs: ["png"], bitrate: 1_000_000, device_scale_factor: 1 } } })
  const subCmd = sent.find(s => s.command?.op === "display_subscribe")
  assert.equal(subCmd.command.focused, true)

  controller.setFocused(false)
  await flushMicrotasks()
  assert.deepEqual(
    sent.filter(s => s.command?.op === "display_focus").map(s => [s.command.subscription_id, s.command.focused]),
    [["sub-1", false]],
  )

  // Suspend sub-1 and flip focus while suspended: must NOT send display_focus to suspended sub-1.
  await guarded.send({ KernelBrowser: { command: { op: "display_suspend", subscription_id: "sub-1", generation: 1 } } })
  controller.setFocused(true)
  await flushMicrotasks()
  assert.deepEqual(
    sent.filter(s => s.command?.op === "display_focus").map(s => [s.command.subscription_id, s.command.focused]),
    [["sub-1", false]],
  )

  // Resume returns replacement sub-2: must sync current focused=true to sub-2 and never touch retired sub-1 again.
  await guarded.send({ KernelBrowser: { command: { op: "display_resume", subscription_id: "sub-1", generation: 1 } } })
  await flushMicrotasks()
  assert.deepEqual(
    sent.filter(s => s.command?.op === "display_focus").map(s => [s.command.subscription_id, s.command.focused]),
    [["sub-1", false], ["sub-2", true]],
  )

  controller.setFocused(false)
  await flushMicrotasks()
  assert.deepEqual(
    sent.filter(s => s.command?.op === "display_focus").map(s => [s.command.subscription_id, s.command.focused]),
    [["sub-1", false], ["sub-2", true], ["sub-2", false]],
  )
})

test("in-flight display_subscribe reconciles focus flips made before subscribe resolves", async () => {
  const { KernelBrowserController } = await loadModules()
  let resolveSub
  const subPromise = new Promise(resolve => { resolveSub = resolve })
  const { client, sent } = makeClient(async cmd => {
    if (cmd?.op === "state_wait" || cmd?.op === "state") return stateResult(1)
    if (cmd?.op === "display_subscribe") return subPromise
    if (cmd?.op === "display_focus") return { KernelBrowser: { result: { generation: 1, focused: cmd.focused } } }
    return { KernelBrowser: { result: {} } }
  })

  const controller = new KernelBrowserController({ client: () => client, bindingKey: () => "k1", focused: true })
  await controller.refreshWindowAccess()
  const guarded = controller.current.client

  const pending = guarded.send({ KernelBrowser: { command: { op: "display_subscribe", tab_id: "tab-1", generation: 1, codecs: ["png"], bitrate: 1_000_000, device_scale_factor: 1 } } })
  await flushMicrotasks()
  controller.setFocused(false)
  resolveSub({ KernelBrowser: { result: { subscription_id: "sub-inflight", generation: 1 } } })
  await pending
  await flushMicrotasks()

  assert.deepEqual(
    sent.filter(s => s.command?.op === "display_focus").map(s => [s.command.subscription_id, s.command.focused]),
    [["sub-inflight", false]],
  )
})

test("retired display_focus rejection prunes stale subscription and passes expectedFailure", async () => {
  const { KernelBrowserController, BrowserKernelRequestError } = await loadModules()
  const { client, sent } = makeClient(async cmd => {
    if (cmd?.op === "state_wait" || cmd?.op === "state") return stateResult(1)
    if (cmd?.op === "display_subscribe") return { KernelBrowser: { result: { subscription_id: "sub-retired", generation: 1 } } }
    if (cmd?.op === "display_focus") {
      throw new BrowserKernelRequestError({ code: "user_domain_stale_reference", message: "display_retired" })
    }
    return { KernelBrowser: { result: {} } }
  })

  const controller = new KernelBrowserController({ client: () => client, bindingKey: () => "k1", focused: true })
  await controller.refreshWindowAccess()
  const guarded = controller.current.client
  await guarded.send({ KernelBrowser: { command: { op: "display_subscribe", tab_id: "tab-1", generation: 1, codecs: ["png"], bitrate: 1_000_000, device_scale_factor: 1 } } })

  controller.setFocused(false)
  await flushMicrotasks()
  const focusCalls1 = sent.filter(s => s.command?.op === "display_focus")
  assert.equal(focusCalls1.length, 1)
  assert.equal(typeof focusCalls1[0].options?.expectedFailure, "function")
  assert.equal(focusCalls1[0].options.expectedFailure("display_retired", "user_domain_stale_reference"), true)

  // Subsequent focus flip must NOT re-send to pruned sub-retired.
  controller.setFocused(true)
  await flushMicrotasks()
  const focusCalls2 = sent.filter(s => s.command?.op === "display_focus")
  assert.equal(focusCalls2.length, 1)
})

test("follow() generation bump and closePages() clear stale active display subscriptions", async () => {
  const { KernelBrowserController } = await loadModules()
  const { client, sent } = makeClient(async cmd => {
    if (cmd?.op === "state_wait" || cmd?.op === "state") return stateResult(1)
    if (cmd?.op === "display_subscribe") return { KernelBrowser: { result: { subscription_id: `sub-g${cmd.generation}`, generation: cmd.generation } } }
    if (cmd?.op === "display_focus") return { KernelBrowser: { result: { generation: cmd.generation, focused: cmd.focused } } }
    return { KernelBrowser: { result: {} } }
  })

  const controller = new KernelBrowserController({ client: () => client, bindingKey: () => "k1", focused: true })
  await controller.refreshWindowAccess()
  const guarded = controller.current.client
  await guarded.send({ KernelBrowser: { command: { op: "display_subscribe", tab_id: "tab-1", generation: 1, codecs: ["png"], bitrate: 1_000_000, device_scale_factor: 1 } } })

  controller.follow("tab-1", 1, 2)
  controller.setFocused(false)
  await flushMicrotasks()
  assert.equal(sent.filter(s => s.command?.op === "display_focus").length, 0)

  await guarded.send({ KernelBrowser: { command: { op: "display_subscribe", tab_id: "tab-1", generation: 2, codecs: ["png"], bitrate: 1_000_000, device_scale_factor: 1 } } })
  await controller.closePages()
  controller.setFocused(true)
  await flushMicrotasks()
  assert.equal(sent.filter(s => s.command?.op === "display_focus").length, 0)
})
