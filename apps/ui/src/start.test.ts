// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from "node:test"
import assert from "node:assert/strict"
import { JSDOM } from "jsdom"
import { builtInLook, lookOwnerStorageName, lookStorageKey, lookStorageName } from "@chariox/terminal-os-model"
import { onDemandScreensTimeoutMs, startTerminalOs, showTerminalStartupFailure, waitForOnDemandScreens } from "./start.js"

test("startTerminalOs catches rejected local-UI POST and GET bootstrap and renders recovery alert without unhandled rejections", async () => {
  for (const scenario of [
    {
      name: "expired boot ticket (POST 403)",
      html: "<!doctype html><html data-chariox-local-ui=\"1\" data-terminal-boot=\"pending\"><body><div data-terminal-boot-placeholder></div></body></html>",
      url: "http://127.0.0.1:44123/terminal?local_ui=1#local_ui_ticket=expired-tok",
      expectedMethod: "POST",
      status: 403,
    },
    {
      name: "discarded cookie session on bare /terminal reload (GET 401)",
      html: "<!doctype html><html data-chariox-local-ui=\"1\" data-terminal-boot=\"pending\"><body><div data-terminal-boot-placeholder></div></body></html>",
      url: "http://127.0.0.1:44123/terminal",
      expectedMethod: "GET",
      status: 401,
    },
  ]) {
    const dom = new JSDOM(scenario.html, { url: scenario.url })
    const previousWindow = globalThis.window
    const previousDocument = globalThis.document
    const previousFetch = globalThis.fetch
    const previousConsoleError = console.error
    const calls: string[] = []
    const unhandled: unknown[] = []
    const onUnhandled = (reason: unknown) => { unhandled.push(reason) }
    process.on("unhandledRejection", onUnhandled)
    globalThis.window = dom.window as unknown as Window & typeof globalThis
    globalThis.document = dom.window.document
    console.error = () => {}
    const failingFetch: typeof fetch = async (input, init) => {
      calls.push(`${init?.method ?? "GET"} ${String(input)}`)
      return new Response("unauthorized", { status: scenario.status })
    }
    globalThis.fetch = failingFetch
    ;(dom.window as unknown as { fetch: typeof fetch }).fetch = failingFetch
    try {
      await startTerminalOs(dom.window.document)
      for (let i = 0; i < 40 && !dom.window.document.querySelector('[role="alert"]'); i += 1) {
        await new Promise(resolve => setTimeout(resolve, 25))
      }
      assert.equal(calls.length, 1, scenario.name)
      assert.ok(calls[0]!.startsWith(`${scenario.expectedMethod} http://127.0.0.1:44123/v1/local-ui/session`), `${scenario.name}: ${calls[0]}`)
      assert.equal(dom.window.document.documentElement.dataset.terminalBoot, "error", scenario.name)
      assert.ok(!dom.window.document.querySelector("[data-terminal-boot-placeholder]"), scenario.name)
      const alert = dom.window.document.querySelector('[role="alert"]')
      assert.ok(alert, scenario.name)
      assert.ok(alert.textContent?.includes("Local Chariox session could not start"), scenario.name)
      assert.ok(alert.textContent?.includes("Reload"), scenario.name)
      assert.deepEqual(unhandled, [], scenario.name)
    } finally {
      process.off("unhandledRejection", onUnhandled)
      console.error = previousConsoleError
      globalThis.fetch = previousFetch
      globalThis.document = previousDocument
      globalThis.window = previousWindow
      dom.window.close()
    }
  }
})

test("showTerminalStartupFailure renders plain recovery notice and clears boot placeholders", () => {
  const dom = new JSDOM("<!doctype html><html data-chariox-local-ui=\"1\" data-terminal-boot=\"pending\"><body><div data-terminal-boot-placeholder></div></body></html>", {
    url: "http://127.0.0.1:44123/terminal",
  })
  try {
    showTerminalStartupFailure(
      dom.window.document,
      "Local Chariox session could not start. Reload this page, or reopen Chariox on this device. ",
    )
    assert.equal(dom.window.document.documentElement.dataset.terminalBoot, "error")
    assert.ok(!dom.window.document.querySelector("[data-terminal-boot-placeholder]"))
    const alert = dom.window.document.querySelector("[role=\"alert\"]")
    assert.ok(alert)
    assert.ok(alert.textContent?.includes("Local Chariox session could not start"))
    assert.ok(alert.textContent?.includes("Reload"))
  } finally {
    dom.window.close()
  }
})

test("row 1709: waitForOnDemandScreens bounds a hanging on-demand group and clears timers without unhandled rejections", async () => {
  assert.equal(onDemandScreensTimeoutMs, 10_000)

  // 1. Fast resolution clears its timeout timer and returns null.
  let cleared = 0
  const fastView: Pick<Window, "setTimeout" | "clearTimeout"> = {
    setTimeout: ((handler: () => void, ms?: number) => globalThis.setTimeout(handler, ms)) as unknown as Window["setTimeout"],
    clearTimeout: ((id?: number) => {
      cleared += 1
      globalThis.clearTimeout(id as unknown as ReturnType<typeof setTimeout>)
    }) as unknown as Window["clearTimeout"],
  }
  assert.equal(await waitForOnDemandScreens(Promise.resolve(null), fastView, 5_000), null)
  assert.equal(cleared, 1, "timeout must be cleared once on-demand screens finish")

  // 2. Rejected import still surfaces its error for reload handling.
  const loadError = new TypeError("Failed to fetch dynamically imported module")
  const failed = await waitForOnDemandScreens(Promise.resolve({ error: loadError }), fastView, 5_000)
  assert.deepEqual(failed, { error: loadError })

  // 3. Hanging on-demand screens time out after the limit instead of blocking startup forever.
  const unhandled: unknown[] = []
  const onUnhandled = (reason: unknown) => { unhandled.push(reason) }
  process.on("unhandledRejection", onUnhandled)
  try {
    let settleLate!: (value: { readonly error: unknown }) => void
    const hanging = new Promise<null | { readonly error: unknown }>(resolve => { settleLate = resolve })
    const startedAt = Date.now()
    const outcome = await waitForOnDemandScreens(hanging, fastView, 30)
    assert.deepEqual(outcome, { timedOut: true })
    assert.ok(Date.now() - startedAt < 2_000, "hanging group must not block past its timeout")

    // Settling later after timeout must not produce unhandled rejections.
    settleLate({ error: loadError })
    await new Promise(resolve => setTimeout(resolve, 10))
    assert.deepEqual(unhandled, [])
  } finally {
    process.off("unhandledRejection", onUnhandled)
  }
})

test("row 3061: startTerminalOs does not fetch uncached built-in wallpaper over network before mount when a stored look exists", async () => {
  const dom = new JSDOM("<!doctype html><html data-chariox-local-ui=\"1\" data-terminal-boot=\"pending\"><body><div data-terminal-boot-placeholder></div></body></html>", {
    url: "http://127.0.0.1:44123/terminal",
  })
  const previousWindow = globalThis.window
  const previousDocument = globalThis.document
  const previousFetch = globalThis.fetch
  const previousConsoleError = console.error
  dom.window.localStorage.setItem(lookStorageName, lookStorageKey.serialize(builtInLook("original")))
  dom.window.localStorage.setItem(lookOwnerStorageName, "person-1")
  let imageLoads = 0
  class SpyImage {
    src = ""
    decode() {
      imageLoads += 1
      return Promise.resolve()
    }
  }
  ;(dom.window as unknown as { Image: typeof SpyImage }).Image = SpyImage
  globalThis.window = dom.window as unknown as Window & typeof globalThis
  globalThis.document = dom.window.document
  console.error = () => {}
  const failingFetch: typeof fetch = async () => new Response("unauthorized", { status: 401 })
  globalThis.fetch = failingFetch
  ;(dom.window as unknown as { fetch: typeof fetch }).fetch = failingFetch
  try {
    await startTerminalOs(dom.window.document)
    await new Promise(resolve => setTimeout(resolve, 25))
    assert.equal(imageLoads, 0, "startTerminalOs must not start network wallpaper decode before mount on an empty cache")
  } finally {
    console.error = previousConsoleError
    globalThis.fetch = previousFetch
    globalThis.document = previousDocument
    globalThis.window = previousWindow
    dom.window.close()
  }
})
