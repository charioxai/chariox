// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import { join } from "node:path"
import test from "node:test"
import { chromium } from "playwright-core"
import { terminalOsStyles } from "@chariox/ui-shell/terminal-os/styles"

const executablePath = [process.env.CHROME_PATH, "/usr/bin/google-chrome", "/usr/bin/chromium", chromium.executablePath()].find(path => path && existsSync(path))

test("the built terminal starts offline, with one account link and no hosted requests", async t => {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) return t.skip("No local browser installed")
  assert.ok(executablePath)
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  for (const [width, prefix] of [[1280, "/"], [360, "/"], [360, "/folder/ui/"]]) {
    const page = await browser.newPage({ viewport: { width, height: 760 } })
    const failures = []
    const origin = "http://127.0.0.1:4173"
    const entry = prefix === "/" ? "/terminal" : prefix
    await page.route("**/*", route => {
      const url = new URL(route.request().url())
      const file = url.pathname === entry ? "index.html" : url.pathname.slice(prefix.length)
      const path = join(import.meta.dirname, "dist", file)
      if (url.origin !== origin || !url.pathname.startsWith(prefix) || !existsSync(path)) {
        failures.push(url.origin === origin ? url.pathname : url.origin)
        return route.abort()
      }
      return route.fulfill({ path })
    })
    page.on("pageerror", error => failures.push(error.message))
    await page.goto(origin + entry)
    assert.equal(await page.locator('meta[name="viewport"]').getAttribute("content"),
      "width=device-width, initial-scale=1, maximum-scale=1, user-scalable=no, interactive-widget=resizes-visual")
    await page.locator('[data-terminal-boot="ready"]').waitFor({ state: "attached", timeout: 8000 }).catch(() => {
      assert.fail("Terminal did not start: " + JSON.stringify(failures))
    })
    const account = page.getByRole("link", { name: "Connect an account", exact: true })
    await account.waitFor({ timeout: 5000 }).catch(async () => assert.fail(JSON.stringify({ width, failures, text: await page.locator("body").innerText() })))
    const text = await page.locator("body").innerText()
    assert.doesNotMatch(text, /Join Chariox Cloud|Cloud machines|Signed-in terminals|Rent a machine|Billing/)
    assert.equal(await account.count(), 1, text)
    assert.equal(await account.isVisible(), true)
    assert.equal(await page.locator("[data-dock-item=store]").count(), 0)
    const add = page.getByRole("button", { name: "Add this machine", exact: true })
    await add.click({ timeout: 3000 })
    const form = page.locator("form.settings-add-kernel")
    const submit = form.locator("button[type=submit]")
    await form.locator("#pairing-link").fill("invalid", { timeout: 3000 })
    assert.equal(await submit.isDisabled(), true)
    const pairing = { relay_url: "wss://relay.example", relay_token: "operator-client-token-required", target_daemon_id: "machine", terminal_id: "terminal" }
    await form.locator("#pairing-link").fill("chariox-terminal-pair-v1." + Buffer.from(JSON.stringify(pairing)).toString("base64url"))
    assert.equal(await submit.isDisabled(), true)
    await form.locator("#relay-client-token").fill("fixture")
    assert.equal(await submit.isEnabled(), true)
    await page.keyboard.press("Escape")
    assert.equal(await form.count(), 0)
    assert.deepEqual(failures, [])
    await page.close()
  }
})

test("the standalone directory contains the hosts, styles, fonts and lazy renderers its scripts request", async () => {
  const { readdir, readFile } = await import("node:fs/promises")
  const dir = join(import.meta.dirname, "dist/assets")
  const files = await readdir(dir)
  const scripts = await Promise.all(files.filter(name => /^(part|main)\..+\.js$/.test(name)).map(name => readFile(join(dir, name), "utf8")))
  const bundle = scripts.join("\n")
  for (const kind of ["mermaid", "highlighter", "math", "emulator"]) {
    const file = files.find(name => name.startsWith(kind + ".") && name.endsWith(".js"))
    assert.ok(file && bundle.includes("./" + file), kind)
  }
  assert.ok(bundle.includes("./visual-host/host.html"))
  assert.ok(bundle.includes("./assets/app-view-host/"))
  for (const file of ["visual-host/host.html", "app-view-host/host.html", "app-view-host/trusted-host.html"]) {
    assert.ok(existsSync(join(dir, file)), file)
  }
  const styles = files.find(name => name.startsWith("katex.") && name.endsWith(".css"))
  assert.ok(styles && bundle.includes("./assets/" + styles))
  const css = await readFile(join(dir, styles), "utf8")
  const fonts = [...css.matchAll(/url\(\.\/([^)]+\.woff2)\)/g)]
  assert.ok(fonts.length)
  for (const name of ["LICENSE", "THIRD_PARTY_LICENSES.md"])
    assert.deepEqual(await readFile(join(import.meta.dirname, "dist", name)), await readFile(join(import.meta.dirname, "../..", name)))
  for (const [, file] of fonts) assert.ok(existsSync(join(dir, file)), file)
  assert.ok(bundle.includes("url(./assets/fonts/instrument-sans-latin."))
  assert.ok(!bundle.includes("url(/assets/"))
})

// The list a menu row opens stands beside the menu, where it was placed on the screen, whole and on top.
test("a menu's second list is placed on the screen, not inside the menu", { timeout: 60_000 }, async t => {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) return t.skip("No local browser installed")
  assert.ok(executablePath)
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } })
  for (const menu of ["provider-menu agent-options-menu agent-row-options-menu", "provider-menu prompt-plus-menu", "session-flyout-panel"]) {
    await page.setContent(`<!doctype html><html data-theme="light"><style>${terminalOsStyles}</style><div class="terminal-os" data-look="" style="--glass-frost: blur(20px)"><div class="shell variant-a">
      <div class="${menu}" role="menu" data-has-list style="position: fixed; left: 1172px; top: 112px; right: auto; bottom: auto; width: 260px; height: 255px"><button class="agent-option-row">Provider</button>
        <div class="provider-menu agent-option-submenu" role="menu" style="left: 990px; top: 117px; width: 172px"><div class="agent-option-choices"><button id="choice" class="agent-option-choice">Local</button></div></div></div></div></div></html>`)
    await page.waitForTimeout(400)
    const seen = await page.locator(".agent-option-submenu").evaluate(list => {
      const box = list.getBoundingClientRect(), choice = document.getElementById("choice").getBoundingClientRect(), parent = list.parentElement
      return { left: Math.round(box.left), top: Math.round(box.top), onTop: document.elementFromPoint(choice.left + 10, choice.top + 5)?.closest("#choice") !== null,
        blurred: [getComputedStyle(parent), getComputedStyle(parent, "::before")].filter(style => style.backdropFilter.includes("blur")).length }
    })
    assert.deepEqual(seen, { left: 990, top: 117, onTop: true, blurred: 1 }, menu)
  }
})
