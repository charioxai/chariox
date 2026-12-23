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

// Row 1645: Terminal reads the really computed pixel font size at phone and desktop widths, with larger user text sizes, and when text size changes live.
test("the terminal screen uses the really computed pixel text size without overlapping lines", { timeout: 60_000 }, async t => {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) return t.skip("No local browser installed")
  assert.ok(executablePath)
  const { readdir } = await import("node:fs/promises")
  const assetsDir = join(import.meta.dirname, "dist/assets")
  const emulatorFile = (await readdir(assetsDir)).find(name => name.startsWith("emulator.") && name.endsWith(".js"))
  assert.ok(emulatorFile, "built emulator chunk must exist")
  const { phoneTypeStyles } = await import("@chariox/ui-shell/terminal-os/phone-type-styles")
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())

  const origin = "http://127.0.0.1:4174"
  const cases = [
    { name: "phone-default", width: 390, height: 844, initialText: null, expectedInitial: 16, updatedText: "22px", expectedUpdated: 22 },
    { name: "desktop-default", width: 1440, height: 900, initialText: null, expectedInitial: 14, updatedText: "20px", expectedUpdated: 20 },
  ]
  for (const spec of cases) {
    const page = await browser.newPage({ viewport: { width: spec.width, height: spec.height } })
    await page.route("**/*", route => {
      const url = new URL(route.request().url())
      if (url.pathname === "/check") {
        const userStyle = spec.initialText ? `--ui-text:${spec.initialText};--ui-text-user:${spec.initialText};` : ""
        return route.fulfill({
          contentType: "text/html",
          body: `<!doctype html><html data-theme="light"><head><style>${terminalOsStyles}\n${phoneTypeStyles}</style></head>
            <body style="margin:0;overflow:hidden"><div class="terminal-os" data-look="opal-light" style="${userStyle}width:100vw;height:100vh">
              <div class="shell variant-a" style="display:block;width:100vw;height:100vh;padding:0;margin:0">
                <div class="room-terminal-screens" style="width:100vw;height:100vh">
                  <div class="agent-terminal terminal-screen" data-room-terminal-screen="t1">
                    <div id="host" class="room-terminal-surface"></div>
                  </div>
                </div>
              </div>
            </div></body></html>`,
        })
      }
      const path = join(assetsDir, url.pathname.replace(/^\/assets\//, ""))
      if (url.pathname.startsWith("/assets/") && existsSync(path)) return route.fulfill({ path })
      return route.abort()
    })
    await page.goto(`${origin}/check`)
    const measure = async () => page.evaluate(async () => {
      await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))
      const host = document.getElementById("host")
      const screen = document.querySelector(".xterm-screen")
      const rows = [...document.querySelectorAll(".xterm-rows > div")].slice(0, 6)
      const boxes = rows.map(el => {
        const r = el.getBoundingClientRect()
        const cs = getComputedStyle(el)
        return { top: r.top, bottom: r.bottom, height: r.height, fontSize: parseFloat(cs.fontSize) }
      })
      let minGap = Infinity
      for (let i = 0; i + 1 < boxes.length; i++) minGap = Math.min(minGap, boxes[i + 1].top - boxes[i].bottom)
      return {
        rowFontSize: boxes[0]?.fontSize ?? 0,
        rowHeight: boxes[0]?.height ?? 0,
        minGap,
        fitsWindow: screen ? screen.getBoundingClientRect().width <= host.getBoundingClientRect().width + 2 : false,
        cols: window.__emu.fit()?.cols ?? 0,
      }
    })

    await page.evaluate(async emuUrl => {
      const { createRoomTerminalEmulator } = await import(emuUrl)
      const host = document.getElementById("host")
      const emu = createRoomTerminalEmulator(host, { onInput() {}, onResize() {} })
      window.__emu = emu
      new ResizeObserver(() => { emu.fit() }).observe(host)
      emu.screen.ready()
      emu.fit()
      await emu.screen.write("user@host:/home/user$ echo CHARIOX_TERM_OK_1645\r\nCHARIOX_TERM_OK_1645\r\nline_three_with_underscores\r\nline_four_gjpqy_descenders\r\n")
    }, `${origin}/assets/${emulatorFile}`)

    const before = await measure()
    assert.equal(Math.round(before.rowFontSize), spec.expectedInitial, `${spec.name} initial fontSize`)
    assert.ok(before.rowHeight >= spec.expectedInitial, `${spec.name} rowHeight (${before.rowHeight}) must be >= fontSize (${spec.expectedInitial})`)
    assert.ok(before.minGap >= -0.5, `${spec.name} consecutive rows must not overlap (minGap=${before.minGap})`)
    assert.equal(before.fitsWindow, true, `${spec.name} columns must fit the window`)

    if (spec.name === "phone-default") {
      // Turn the phone from 390x844 to 844x390 landscape (crossing the 700 px breakpoint) and back to 390x844.
      await page.setViewportSize({ width: 844, height: 390 })
      const landscape = await measure()
      assert.equal(Math.round(landscape.rowFontSize), 14, "landscape 844x390 fontSize")
      assert.ok(landscape.rowHeight >= 14, `landscape rowHeight (${landscape.rowHeight}) must be >= 14`)
      assert.ok(landscape.minGap >= -0.5, `landscape rows must not overlap (${landscape.minGap})`)
      assert.equal(landscape.fitsWindow, true, "landscape columns must fit the window")
      assert.ok(landscape.cols > before.cols, `landscape must widen columns (${before.cols} -> ${landscape.cols})`)

      await page.setViewportSize({ width: 390, height: 844 })
      const portraitAgain = await measure()
      assert.equal(Math.round(portraitAgain.rowFontSize), 16, "portrait 390x844 fontSize after rotation back")
      assert.ok(portraitAgain.rowHeight >= 16, `portrait rowHeight (${portraitAgain.rowHeight}) must be >= 16 after rotation back`)
      assert.ok(portraitAgain.minGap >= -0.5, `portrait rows must not overlap after rotation back (${portraitAgain.minGap})`)
      assert.equal(portraitAgain.fitsWindow, true, "portrait columns must fit the window after rotation back")
      assert.equal(portraitAgain.cols, before.cols, "portrait columns restore cleanly after rotation back")
    }

    await page.evaluate(nextSize => {
      const root = document.querySelector(".terminal-os")
      root.style.setProperty("--ui-text", nextSize)
      root.style.setProperty("--ui-text-user", nextSize)
      window.__emu.applyTheme()
    }, spec.updatedText)

    const after = await measure()
    assert.equal(Math.round(after.rowFontSize), spec.expectedUpdated, `${spec.name} updated fontSize`)
    assert.ok(after.rowHeight >= spec.expectedUpdated, `${spec.name} updated rowHeight (${after.rowHeight}) must be >= fontSize (${spec.expectedUpdated})`)
    assert.ok(after.minGap >= -0.5, `${spec.name} updated rows must not overlap (minGap=${after.minGap})`)
    assert.equal(after.fitsWindow, true, `${spec.name} updated columns must fit the window`)
    assert.ok(after.cols < before.cols, `${spec.name} larger font must refit to fewer columns (${before.cols} -> ${after.cols})`)
    await page.close()
  }
})

// Row 1653: Settings > Appearance rows keep readable labels and unclipped colour/font values in a narrow desktop window at both 14 px and 20 px text sizes.
test("Settings Appearance rows stay unclipped in a narrow window at normal and large text sizes", { timeout: 60_000 }, async t => {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) return t.skip("No local browser installed")
  assert.ok(executablePath)
  const { appearanceStyles } = await import("@chariox/ui-shell/terminal-os/appearance/appearance-styles")
  const { customizeStyles } = await import("@chariox/ui-shell/terminal-os/appearance/customize-styles")
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } })
  const rowsMarkup = `
    <div class="settings-kernel-inventory">
      <div class="settings-kernel settings-kernel-management-row appearance-row" data-token="ui-font">
        <span class="kernel-choice-name"><span>Font</span><small>ui-font</small></span>
        <span class="appearance-value"><button type="button" class="workflow-settings-button" data-token-value><span class="customize-font"><span>Instrument Sans</span></span></button></span>
        <span class="appearance-trail"></span>
      </div>
      <div class="settings-kernel settings-kernel-management-row appearance-row" data-token="mono-font">
        <span class="kernel-choice-name"><span>Code font</span><small>mono-font</small></span>
        <span class="appearance-value"><button type="button" class="workflow-settings-button" data-token-value><span class="customize-font"><span>SFMono-Regular</span></span></button></span>
        <span class="appearance-trail"></span>
      </div>
      <div class="settings-kernel settings-kernel-management-row appearance-row" data-token="ui-text">
        <span class="kernel-choice-name"><span>Text size</span><small>ui-text</small></span>
        <span class="appearance-value"><button type="button" class="workflow-settings-button" data-token-value><span>20px</span></button></span>
        <span class="appearance-trail"><button type="button" class="workflow-settings-button" data-action="reset-token">Reset</button></span>
      </div>
      <div class="settings-kernel settings-kernel-management-row appearance-row" data-token="accent">
        <span class="kernel-choice-name"><span>Accent</span><small>accent</small></span>
        <span class="appearance-value"><button type="button" class="workflow-settings-button" data-token-value><span class="customize-swatch" style="background:#75513c"></span><span>#75513c</span></button></span>
        <span class="appearance-trail"></span>
      </div>
      <div class="settings-kernel settings-kernel-management-row appearance-row" data-token="paper">
        <span class="kernel-choice-name"><span>Page background</span><small>paper</small></span>
        <span class="appearance-value"><button type="button" class="workflow-settings-button" data-token-value><span class="customize-swatch" style="background:#f8f7ef"></span><span>#f8f7ef</span></button></span>
        <span class="appearance-trail"></span>
      </div>
    </div>`
  for (const spec of [
    { name: "narrow-20px", width: 300, textSize: "20px", expectSingleRow: false },
    { name: "narrow-14px", width: 300, textSize: "14px", expectSingleRow: false },
    { name: "wide-14px", width: 680, textSize: "14px", expectSingleRow: true },
  ]) {
    await page.setContent(`<!doctype html><html data-theme="light"><head><style>${terminalOsStyles}\n${appearanceStyles}\n${customizeStyles}</style></head>
      <body style="margin:0"><div class="terminal-os" data-look="opal-light" style="--ui-text:${spec.textSize};--ui-text-user:${spec.textSize};font-size:${spec.textSize}">
        <div class="shell variant-a" style="display:block;width:${spec.width}px;overflow:hidden">
          <div class="settings-window workflow-settings appearance-page customize-page" style="width:${spec.width}px;box-sizing:border-box">${rowsMarkup}</div>
        </div>
      </div></body></html>`)
    const report = await page.evaluate(() => {
      const box = document.querySelector(".appearance-page").getBoundingClientRect()
      return [...document.querySelectorAll(".appearance-row")].map(row => {
        const label = row.querySelector(".kernel-choice-name > span")
        const valueBtn = row.querySelector(".appearance-value > button")
        const labelRect = label.getBoundingClientRect()
        const valueRect = valueBtn.getBoundingClientRect()
        return {
          token: row.getAttribute("data-token"),
          labelClipped: label.scrollWidth > label.clientWidth + 1,
          labelWidth: Math.round(labelRect.width),
          valueRightOverflow: Math.round(valueRect.right - box.right),
          valueClipped: valueBtn.scrollWidth > valueBtn.clientWidth + 1,
          sameLine: Math.abs(labelRect.top - valueRect.top) < 12,
        }
      })
    })
    for (const row of report) {
      assert.equal(row.labelClipped, false, `${spec.name} ${row.token} label clipped (${JSON.stringify(row)})`)
      assert.ok(row.valueRightOverflow <= 1, `${spec.name} ${row.token} value overflows right edge (${JSON.stringify(row)})`)
      assert.equal(row.valueClipped, false, `${spec.name} ${row.token} value text clipped (${JSON.stringify(row)})`)
      assert.equal(row.sameLine, spec.expectSingleRow, `${spec.name} ${row.token} row alignment (${JSON.stringify(row)})`)
    }
  }
  await page.close()
})
