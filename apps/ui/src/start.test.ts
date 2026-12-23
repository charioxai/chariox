// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from "node:test"
import assert from "node:assert/strict"
import { JSDOM } from "jsdom"
import { startTerminalOs, showTerminalStartupFailure } from "./start.js"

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
    assert.equal(dom.window.document.title, "Chariox — Could not start")
    assert.ok(!dom.window.document.querySelector("[data-terminal-boot-placeholder]"))
    const alert = dom.window.document.querySelector("[role=\"alert\"]")
    assert.ok(alert)
    assert.ok(alert.textContent?.includes("Local Chariox session could not start"))
    assert.ok(alert.textContent?.includes("Reload"))
  } finally {
    dom.window.close()
  }
})
