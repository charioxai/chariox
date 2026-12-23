// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1590: an Assistant's small window on a phone stays clear of the Prompt bar, so a finger on the bar reaches it. The real window, prompt hook,
// on-screen keyboard and styles, laid out and touched in a real browser.
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import { join } from "node:path"
import test from "node:test"
import { build } from "esbuild"
import { chromium } from "playwright-core"

const executablePath = [process.env.CHROME_PATH, "/usr/bin/google-chrome", "/usr/bin/chromium", chromium.executablePath()].find(path => path && existsSync(path))
const origin = "http://127.0.0.1:4173"
const size = { width: 412, height: 892 }, statusBar = 28, phoneKeyboard = 320

const phoneShell = `
import { createElement as h, useState } from "react"
import { createRoot } from "react-dom/client"
import PhoneFloatingWindow from "@chariox/ui-shell/terminal-os/phone-floating-window"
import PhoneKeyboardHost from "@chariox/ui-shell/terminal-os/phone-keyboard/keyboard-view"
import { usePhonePrompt } from "@chariox/ui-shell/terminal-os/use-phone-prompt"
import { terminalOsStyles } from "@chariox/ui-shell/terminal-os/styles"
import { phoneShellStyles } from "@chariox/ui-shell/terminal-os/phone-shell-styles"
import { phonePromptStyles } from "@chariox/ui-shell/terminal-os/phone-prompt-styles"
import { phoneQuickStyles } from "@chariox/ui-shell/terminal-os/phone-quick-styles"
const storage = { read: () => undefined, write: () => ({ saved: true }) }
const labels = { close: "Close", maximize: "Maximize", shrink: "Shrink", show: "Show" }
function Phone({ ownKeyboard, appOpen }) {
  const prompt = usePhonePrompt(storage, "person"), [text, setText] = useState("")
  return h("div", { className: "shell variant-a", "data-phone-window": appOpen ? "true" : undefined },
    h(PhoneFloatingWindow, { name: "assistant", storage, className: "phone-assistant", label: "Assistant", openSequence: 1, onClose() {}, labels, title: () => h("button", { type: "button" }, "Assistant"), contentClassName: "assistant-thread", children: () => h("p", null, "Start of conversation") }),
    h("main", { className: "desktop" }), h("aside", { className: "dock" }),
    h("div", { ref: prompt.bar, className: "prompt-bar", "data-phone-typing": prompt.focused },
      h("textarea", { "data-prompt-input": "", "aria-label": "Prompt", value: text, onChange: event => setText(event.target.value), onFocus: () => prompt.setFocused(true), onBlur: () => prompt.setFocused(false),
        style: { display: "block", boxSizing: "border-box", width: "100%", border: 0, height: 52 + 20 * (text.split("\\n").length - 1) } })),
    h(PhoneKeyboardHost, { enabled: ownKeyboard, initialLang: "en" }))
}
export function show(options) {
  document.head.append(Object.assign(document.createElement("style"), { textContent: terminalOsStyles + phoneShellStyles + phonePromptStyles + phoneQuickStyles }))
  createRoot(document.querySelector(".terminal-os")).render(h(Phone, options))
}
`
let bundle
const phoneBundle = () => bundle ??= build({ stdin: { contents: phoneShell, resolveDir: join(import.meta.dirname, "../../packages/ui-shell") }, bundle: true, write: false, format: "iife", globalName: "phone", platform: "browser", target: "es2022", define: { "import.meta.url": JSON.stringify(origin + "/client.js"), "process.env.NODE_ENV": '"production"' } }).then(result => result.outputFiles[0].text)

async function openPhone(t, options) {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) { t.skip("No local browser installed"); return null }
  assert.ok(executablePath)
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const page = await (await browser.newContext({ viewport: size, isMobile: true, hasTouch: true })).newPage()
  await page.route("**/*", route => route.fulfill({ contentType: "text/html", body: `<!doctype html><meta name="viewport" content="width=device-width"><div class="terminal-os" data-phone-status-bar="true" style="--phone-status-height:${statusBar}px"></div>` }))
  await page.goto(origin)
  await page.addScriptTag({ content: await phoneBundle() })
  await page.evaluate(shown => globalThis.phone.show(shown), options)
  await page.locator(".phone-floating").waitFor()
  const settled = () => page.evaluate(() => Promise.all(document.getAnimations().map(animation => animation.finished.catch(() => {}))).then(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done)))))
  return {
    page,
    /** The phone's own keyboard covers the page and only shrinks what is seen of it, as with \`interactive-widget=resizes-visual\`. */
    async phoneKeyboard(up) {
      await page.evaluate(([up, keyboard, status]) => {
        Object.defineProperty(window.visualViewport, "height", { configurable: true, get: () => innerHeight - (up ? keyboard : 0) })
        const os = document.querySelector(".terminal-os")
        if (up) os.style.setProperty("--phone-content-height", innerHeight - keyboard - status + "px")
        else os.style.removeProperty("--phone-content-height")
        window.visualViewport.dispatchEvent(new Event("resize"))
      }, [up, phoneKeyboard, statusBar])
    },
    async places() {
      await settled()
      return page.evaluate(() => {
        const box = selector => { const { top, bottom } = document.querySelector(selector).getBoundingClientRect(); return { top: Math.round(top), bottom: Math.round(bottom) } }
        const field = document.querySelector("[data-prompt-input]").getBoundingClientRect(), hit = document.elementFromPoint(field.left + field.width / 2, field.top + field.height / 2)
        return { window: box(".phone-floating"), prompt: box(".prompt-bar"), reached: hit?.hasAttribute("data-prompt-input") ? "prompt" : hit?.closest(".phone-floating") ? "window" : hit?.className }
      })
    },
    /** One finger on the middle of the field. */
    async tapPrompt() {
      await settled()
      const field = await page.locator("[data-prompt-input]").boundingBox()
      await page.touchscreen.tap(field.x + field.width / 2, field.y + field.height / 2)
      return page.evaluate(() => document.activeElement?.hasAttribute("data-prompt-input") ?? false)
    },
  }
}

const clear = ({ window, prompt, reached }, when) => {
  assert.equal(reached, "prompt", `${when}: a finger on the prompt reaches it`)
  assert.ok(window.bottom <= prompt.top, `${when}: the window ends at ${window.bottom}, above the prompt at ${prompt.top}`)
  assert.ok(window.bottom >= prompt.top - 100, `${when}: and close to it, ${window.bottom} and ${prompt.top}`)
  assert.ok(window.bottom - window.top > 150 && window.top >= 0, `${when}: with room for the conversation, ${window.top} to ${window.bottom}`)
}

for (const [where, appOpen] of [["on the Desk", false], ["over an open app", true]]) {
  test(`row 1590: the Assistant's small window ${where} leaves the prompt to the finger, with the phone's own keyboard down and up`, { timeout: 60_000 }, async t => {
    const phone = await openPhone(t, { ownKeyboard: false, appOpen })
    if (!phone) return
    clear(await phone.places(), "keyboard down")
    assert.equal(await phone.tapPrompt(), true)
    await phone.phoneKeyboard(true)
    const up = await phone.places()
    clear(up, "keyboard up")
    assert.ok(up.prompt.bottom <= size.height - phoneKeyboard, "the prompt is above the keyboard")
    await phone.page.keyboard.insertText("one\ntwo\nthree\nfour")
    const grown = await phone.places()
    assert.ok(grown.prompt.top < up.prompt.top, "four lines make the prompt taller")
    clear(grown, "four lines typed")
    await phone.page.evaluate(() => document.activeElement.blur()); await phone.phoneKeyboard(false)
    clear(await phone.places(), "keyboard down again")
  })
  test(`row 1590: the Assistant's small window ${where} rises above Chariox's own keyboard with the prompt`, { timeout: 60_000 }, async t => {
    const phone = await openPhone(t, { ownKeyboard: true, appOpen })
    if (!phone) return
    const down = await phone.places()
    clear(down, "keyboard down")
    assert.equal(await phone.tapPrompt(), true)
    await phone.page.locator('.prompt-bar[data-inapp-keyboard="true"]').waitFor()
    const up = await phone.places()
    assert.ok(up.prompt.bottom < down.prompt.bottom - 150, "the prompt rises above the keys")
    clear(up, "keyboard up")
    await phone.page.evaluate(() => document.activeElement.blur())
    clear(await phone.places(), "keyboard down again")
  })
}

test("row 1590: enlarged and back, the Assistant's window leaves the prompt to the finger, and typing restyles neither the shell nor the page", { timeout: 60_000 }, async t => {
  const phone = await openPhone(t, { ownKeyboard: true, appOpen: false })
  if (!phone) return
  const marks = () => phone.page.evaluate(() => [".terminal-os", ".shell"].map(selector => { const element = document.querySelector(selector); return [element.getAttribute("style"), ...Object.entries(element.dataset).flat()].join(" ") }))
  await phone.page.getByRole("button", { name: "Maximize" }).tap()
  assert.equal((await phone.places()).reached, "prompt", "enlarged")
  await phone.page.getByRole("button", { name: "Shrink" }).tap()
  clear(await phone.places(), "small again")
  const before = await marks()
  assert.equal(await phone.tapPrompt(), true)
  await phone.page.locator('.prompt-bar[data-inapp-keyboard="true"]').waitFor()
  assert.deepEqual(await marks(), before, "row 1365: nothing every element inherits changes")
})
