// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2992, measured in a real browser: a narrow phone row names the model, and a setting line's names are read or not shown.
import "./test-dom.js"
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { act } from "react"
import type { KernelId } from "@chariox/terminal-domain"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import { appears } from "./appears-test-support.js"
import { type FakeKernel, mount } from "./shell-test-support.js"
import { phonePromptStyles } from "./phone-prompt-styles.js"
import { promptBarStyles } from "./prompt-bar-styles.js"
import { prototypeStyles } from "./prototype-styles.js"
import { terminalOsStyles } from "./styles.js"
import { stylesheet } from "../styles.js"

const requireBrowser = process.env.REQUIRE_BROWSER_TESTS === "1" || process.env.CI === "true"
const chromePath = [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
  .find((candidate): candidate is string => Boolean(candidate && existsSync(candidate)))

async function chrome(t: test.TestContext) {
  if (!chromePath) {
    if (requireBrowser) assert.fail("Chrome/Chromium binary is required when REQUIRE_BROWSER_TESTS=1 or CI=true")
    t.skip("no Chrome binary found")
    return null
  }
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  return browser
}

/** Makes `model` the fixture kernel's model, with a medium variant and a fast speed, both on. */
function fastModel(kernel: FakeKernel, model: string) {
  kernel.agentSettings = { model, effort: "medium", service_tier: "priority" }
  kernel.catalogFor = () => {
    const reply = kernel.catalogReply()
    const codex = reply.ClientCatalogSnapshot.snapshot.provider_catalog.all.find((entry: { id: string }) => entry.id === "codex")!
    codex.models[model] = { ...codex.models["demo-model"], id: model, name: model, variants: { medium: {} } }
    // Every model of the fixture has the fast speed, also the one a new Room starts with.
    for (const provider of reply.ClientCatalogSnapshot.snapshot.provider_catalog.all) for (const entry of Object.values(provider.models) as Record<string, unknown>[]) entry.service_tiers = [{ id: "priority", name: "Fast" }]
    return reply
  }
}

/** The phone shell's typing prompt, as a page a browser can lay out. */
async function phonePage(t: test.TestContext, model: string) {
  const shell = await mount(t, { compact: true, beforeStart: ({ kernel }) => fastModel(kernel, model) })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1200 }) })
  await shell.openRoom()
  await appears(() => shell.doc.querySelector(".nav-row-count"), "the Room lists its counts")
  const sheets = () => [...shell.doc.querySelectorAll("head style")].map(style => style.textContent ?? "")
  for (let tries = 0; tries < 50 && !sheets().some(text => text.includes("--phone-prompt-reserve")); tries++) await act(async () => { await new Promise(resolve => setTimeout(resolve, 10)) })
  await act(async () => { shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!.focus() })
  await appears(() => shell.doc.querySelector(".phone-model-trigger .prompt-speed-bolt"), "the chip says the variant and fast mode")
  return `<!doctype html><html data-theme="light"><head><meta name="viewport" content="width=device-width, initial-scale=1"><style>${terminalOsStyles}</style>${[...shell.doc.head.querySelectorAll("style")].map(style => style.outerHTML).join("")}</head>${shell.doc.body.outerHTML}</html>`
}

test("row 2992: from 320 to 390 px the phone button always shows provider icon, model, variant and fast mode, and centers single-line models", async t => {
  const browser = await chrome(t)
  if (!browser) return
  for (const model of ["o3", "Opus 5.5", "Sonnet 5.5 Extended", "Opus 5.5 with 1M context (extended preview)"]) {
    const html = await phonePage(t, model)
    for (const width of [320, 350, 360, 375, 390]) {
      const tab = await browser.newPage({ viewport: { width, height: 700 }, isMobile: true, hasTouch: true })
      await tab.setContent(html)
      const seen = await tab.evaluate(() => {
        const at = (selector: string) => document.querySelector<HTMLElement>(`.prompt-bar ${selector}`)!
        const rect = (selector: string) => at(selector).getBoundingClientRect()
        const button = rect(".phone-model-trigger"), name = rect(".phone-model-trigger-name"), variant = rect(".phone-model-variant"), icon = rect(".phone-model-trigger .provider-icon")
        // What of an element is on the screen: nothing that clips it, above the button's lower edge.
        const onScreen = (selector: string) => {
          let { left, right } = rect(selector)
          for (let box = at(selector).parentElement; box; box = box.parentElement) {
            const style = getComputedStyle(box)
            if (style.display !== "contents" && style.overflowX !== "visible") { left = Math.max(left, box.getBoundingClientRect().left); right = Math.min(right, box.getBoundingClientRect().right) }
          }
          return rect(selector).top < button.bottom - 1 ? right - left : 0
        }
        const others = [...document.querySelectorAll<HTMLElement>(".prompt-bar .prompt-plus, .prompt-toolbar button")].map(other => other.getBoundingClientRect())
        return {
          name: onScreen(".phone-model-trigger-name"), natural: at(".phone-model-trigger-name").scrollWidth, em: parseFloat(getComputedStyle(at(".phone-model-trigger-name")).fontSize),
          variant: onScreen(".phone-model-variant"), variantNeeds: at(".phone-model-variant").scrollWidth, below: variant.top >= name.bottom - 2,
          bolt: onScreen(".phone-model-trigger .prompt-speed-bolt"), boltAfter: rect(".phone-model-trigger .prompt-speed-bolt").left - variant.right,
          icon: icon.top >= button.top - 1 && icon.bottom <= button.bottom + 1 && icon.width > 0,
          iconLeftOfName: icon.right <= name.left + 1 && Math.abs((icon.top + icon.bottom) / 2 - (button.top + button.bottom) / 2) <= 4,
          iconBesideVariant: Math.abs((icon.top + icon.bottom) / 2 - (variant.top + variant.bottom) / 2) < 4 && icon.right <= variant.left + 1,
          height: button.height, targets: others.map(other => other.width),
          // The row's buttons from left to right.
          row: [...document.querySelectorAll<HTMLElement>(".prompt-bar .prompt-controls button")].map(element => ({ label: element.getAttribute("aria-label"), left: element.getBoundingClientRect().left, right: element.getBoundingClientRect().right, width: element.getBoundingClientRect().width })).filter(item => item.width > 0).sort((a, b) => a.left - b.left),
        }
      })
      await tab.close()
      const where = `${model} at ${width}: ${JSON.stringify(seen)}`
      assert.ok(seen.name >= Math.min(seen.natural, 3.2 * seen.em) - 1, `the model's name is on the screen, ${where}`)
      assert.ok(seen.variant >= seen.variantNeeds - 1 && seen.below, `the variant is whole, under the name, ${where}`)
      assert.ok(seen.bolt > 0 && seen.boltAfter >= -0.5, `the lightning stands after the variant, not on it, ${where}`)
      assert.ok(seen.icon, `the provider icon stays visible on every phone width, ${where}`)
      assert.ok(width >= 350 ? seen.iconLeftOfName : (seen.iconLeftOfName || seen.iconBesideVariant), `the icon stands at the left on 350-390px and stays visible on 320px, ${where}`)
      if (model === "Opus 5.5") assert.ok(seen.name >= seen.natural - 1, `"Opus 5.5" is whole, ${where}`)
      assert.ok(seen.height >= 44 && seen.targets.every(size => size >= 44), `every button keeps its touch size, ${where}`)
      assert.ok(seen.row.length >= 6 && seen.row.every(item => item.width >= 44), `the six buttons of the row are each 44 px wide, ${where}`)
      // A tap on a button's edge starts that button, never its neighbour.
      seen.row.slice(1).forEach((next, index) => assert.ok(seen.row[index]!.right <= next.left + 0.5, `${seen.row[index]!.label} and ${next.label} do not overlap, ${where}`))
    }
  }

  // Model without variant or fast mode (e.g. Haiku 5.5): single line, vertically centered with provider icon visible.
  const shellPlain = await mount(t, {
    compact: true,
    beforeStart: ({ kernel }) => {
      kernel.agentSettings = { model: "Haiku 5.5", effort: "", service_tier: "" }
      kernel.catalogFor = () => {
        const reply = kernel.catalogReply()
        const codex = reply.ClientCatalogSnapshot.snapshot.provider_catalog.all.find((entry: { id: string }) => entry.id === "codex")!
        codex.models["Haiku 5.5"] = { id: "Haiku 5.5", name: "Haiku 5.5", status: "active", variants: {} }
        return reply
      }
    },
  })
  await act(async () => { shellPlain.kernel.setStatus({ state: "ready", protocol: 1200 }) })
  await shellPlain.openRoom()
  await appears(() => shellPlain.doc.querySelector(".nav-row-count"), "the plain Room lists its counts")
  await act(async () => { shellPlain.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!.focus() })
  await appears(() => shellPlain.doc.querySelector(".phone-model-trigger-name")?.textContent === "Haiku 5.5" ? {} : null, "Haiku 5.5 renders")
  const htmlPlain = `<!doctype html><html data-theme="light"><head><meta name="viewport" content="width=device-width, initial-scale=1"><style>${terminalOsStyles}</style>${[...shellPlain.doc.head.querySelectorAll("style")].map(style => style.outerHTML).join("")}</head>${shellPlain.doc.body.outerHTML}</html>`
  for (const width of [320, 360, 375, 390]) {
    const tab = await browser.newPage({ viewport: { width, height: 700 }, isMobile: true, hasTouch: true })
    await tab.setContent(htmlPlain)
    const centered = await tab.evaluate(() => {
      const btn = document.querySelector<HTMLElement>(".prompt-bar .phone-model-trigger")!.getBoundingClientRect()
      const name = document.querySelector<HTMLElement>(".prompt-bar .phone-model-trigger-name")!.getBoundingClientRect()
      const icon = document.querySelector<HTMLElement>(".prompt-bar .phone-model-trigger .provider-icon")!.getBoundingClientRect()
      return {
        btnMidY: Math.round(((btn.top + btn.bottom) / 2) * 10) / 10,
        nameMidY: Math.round(((name.top + name.bottom) / 2) * 10) / 10,
        iconVisible: icon.width > 0 && icon.top >= btn.top - 1 && icon.bottom <= btn.bottom + 1,
        iconMidY: Math.round(((icon.top + icon.bottom) / 2) * 10) / 10,
      }
    })
    await tab.close()
    assert.ok(centered.iconVisible, `Haiku 5.5 provider icon visible at ${width}: ${JSON.stringify(centered)}`)
    assert.ok(Math.abs(centered.nameMidY - centered.btnMidY) <= 2, `Haiku 5.5 centered vertically at ${width}: ${JSON.stringify(centered)}`)
    assert.ok(Math.abs(centered.iconMidY - centered.btnMidY) <= 2, `Haiku 5.5 icon centered vertically at ${width}: ${JSON.stringify(centered)}`)
  }
})

/** A desktop shell's prompt: the New Room line, or (in an open Room) the line folded. */
async function deskPage(t: test.TestContext, room: boolean) {
  const shell = await mount(t, {
    entries: [{ kernelId: "k1" as KernelId, displayName: "ws1234567 (AB12)", issuer: "cloud", presence: "online" }],
    // jsdom lays nothing out: a full line wider than its row is what folds it.
    beforeStart: ({ doc, kernel }) => {
      fastModel(kernel, "Opus 5.5")
      if (!room) return
      const element = doc.defaultView!.HTMLElement.prototype
      Object.defineProperty(element, "clientWidth", { configurable: true, get: () => 300 })
      Object.defineProperty(element, "offsetWidth", { configurable: true, get: () => 900 })
    },
  })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1026 }) })
  if (room) await shell.openRoom()
  await appears(() => shell.doc.querySelector(room ? ".prompt-settings-collapsed .prompt-compact-variant" : '[data-new-room-config-field="variant"]'), "the line says the variant")
  if (!room) {
    // Fast mode of a new Room is the person's pick.
    await act(async () => { shell.doc.querySelector<HTMLElement>('[data-new-room-config-field="variant"]')!.click() })
    const fast = () => [...shell.doc.querySelectorAll<HTMLElement>('[role="menuitemradio"], [role="menuitem"], [role="option"], button')].filter(item => /^Fast/.test(item.textContent ?? "")).at(-1)
    await appears(fast, "the menu offers fast mode")
    await act(async () => { fast()!.click() })
    await appears(() => shell.doc.querySelector(".prompt-settings-new-room .prompt-speed-word"), "the line says Fast")
  }
  return `<!doctype html><html data-theme="light"><head><style>${terminalOsStyles}${promptBarStyles}${phonePromptStyles}</style>${[...shell.doc.head.querySelectorAll("style")].map(style => style.outerHTML).join("")}</head>${shell.doc.body.outerHTML}</html>`
}

test("row 2992: at every width a name has room for about four letters or is not shown, by the style sheet alone", async t => {
  const browser = await chrome(t)
  if (!browser) return
  for (const room of [false, true]) {
    const tab = await browser.newPage({ viewport: { width: 1200, height: 800 } })
    await tab.setContent(await deskPage(t, room))
    let dropped = 0
    for (let width = 700; width >= 220; width -= 7) {
      const seen = await tab.evaluate(width => {
        const row = document.querySelector<HTMLElement>(".prompt-bar .prompt-controls-settings")!
        row.style.flex = "0 0 auto"; row.style.width = `${width}px`
        const line = row.querySelector<HTMLElement>(".prompt-settings-collapsed") ?? row.querySelector<HTMLElement>(".prompt-settings-full")!
        const names = [...line.querySelectorAll<HTMLElement>(".prompt-fit > span, .machine-name-base")].map(name => {
          const box = name.parentElement!.getBoundingClientRect(), own = name.getBoundingClientRect()
          const kept = name.parentElement!.querySelector(".machine-name-suffix")?.getBoundingClientRect().width ?? 0
          return { text: name.textContent, shown: own.top < box.bottom - 1, room: box.width - kept, width: own.width, needs: name.scrollWidth, em: parseFloat(getComputedStyle(name).fontSize) }
        })
        const code = line.querySelector<HTMLElement>(".machine-name-suffix")
        return { names, code: code ? { width: code.getBoundingClientRect().width, needs: code.scrollWidth, top: code.getBoundingClientRect().top - code.parentElement!.getBoundingClientRect().top } : null }
      }, width)
      assert.ok(seen.names.length > 0, "the line has names")
      for (const name of seen.names) {
        if (!name.shown) dropped += 1
        else assert.ok(name.width >= Math.min(name.needs, 3.2 * name.em) - 1, `no stump of "${name.text}" at ${width}: ${name.width} of ${name.needs}`)
      }
      // A name that is not shown may still hold space beside its icon; only one button at a time may.
      const gaps = seen.names.filter(name => !name.shown && name.room > 2).map(name => name.text)
      assert.ok(gaps.length <= 1, `one gap at most at ${width}: ${gaps.join(", ")}`)
      // The machine's code is never cut and never leaves its line.
      if (seen.code) assert.ok(seen.code.width >= seen.code.needs - 1 && seen.code.top < 4, `the code is whole at ${width}: ${JSON.stringify(seen.code)}`)
    }
    assert.ok(dropped > 0, "the narrow widths drop names")
    await tab.close()
  }
})

test("row 2992: choosing Speed = Fast in the New Room popup immediately shows the lightning in the prompt bar below", async t => {
  const shell = await mount(t, {
    entries: [{ kernelId: "k1" as KernelId, displayName: "ws1234567 (AB12)", issuer: "cloud", presence: "online" }],
    beforeStart: ({ kernel }) => fastModel(kernel, "Opus 5.5"),
  })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1026 }) })
  const folderButton = await appears(
    () => shell.doc.querySelector<HTMLButtonElement>('[data-new-room-config-field="workspace"]'),
    "New Room prompt bar is shown",
  )
  await appears(
    () => shell.doc.querySelector<HTMLButtonElement>('[data-new-room-config-field="variant"]'),
    "New Room variant chip is shown",
  )
  assert.equal(shell.doc.querySelector('.prompt-settings-new-room .prompt-speed-bolt'), null, "no lightning before Speed = Fast")

  await act(async () => { folderButton.click() })
  const speedRow = await appears(
    () => shell.doc.querySelector<HTMLButtonElement>('[data-new-room] [data-row="serviceTier"]'),
    "New Room popup shows Speed row",
  )
  await act(async () => { speedRow.click() })
  const fastChoice = await appears(
    () => shell.doc.querySelector<HTMLButtonElement>('[data-new-room-choices] [data-value="priority"]'),
    "Speed menu offers Fast",
  )
  await act(async () => { fastChoice.click() })
  await appears(
    () => shell.doc.querySelector('.prompt-settings-new-room [data-new-room-config-field="variant"] .prompt-speed-bolt'),
    "New Room prompt bar immediately shows lightning when Speed = Fast is chosen in New Room popup",
  )
  assert.equal(shell.doc.querySelector('.prompt-settings-new-room .prompt-speed-word')?.textContent, "Fast")

  // Switching back to Standard removes the lightning from the prompt bar below.
  await act(async () => { speedRow.click() })
  const standardChoice = await appears(
    () => shell.doc.querySelector<HTMLButtonElement>('[data-new-room-choices] [data-value="standard"]'),
    "Speed menu offers Standard",
  )
  await act(async () => { standardChoice.click() })
  await appears(
    () => shell.doc.querySelector('.prompt-settings-new-room .prompt-speed-bolt') === null ? {} : null,
    "switching Speed to Standard clears the lightning from the New Room prompt bar",
  )
})

test("row 2992: FitName shares one observer per host and avoids subtree characterData observation on .system-bar", async t => {
  const dom = new JSDOM("<!doctype html><body></body>", { pretendToBeVisual: true, url: "https://chariox.test/" })
  let resizeInstances = 0
  let mutationInstances = 0
  const mutationOptions: MutationObserverInit[] = []
  class FakeResizeObserver {
    constructor(_cb: ResizeObserverCallback) { resizeInstances += 1 }
    observe() {}
    unobserve() {}
    disconnect() {}
  }
  class FakeMutationObserver {
    constructor(_cb: MutationCallback) { mutationInstances += 1 }
    observe(_target: Node, opts?: MutationObserverInit) { if (opts) mutationOptions.push(opts) }
    disconnect() {}
    takeRecords() { return [] }
  }
  Object.defineProperty(dom.window, "ResizeObserver", { configurable: true, writable: true, value: FakeResizeObserver })
  Object.defineProperty(dom.window, "MutationObserver", { configurable: true, writable: true, value: FakeMutationObserver })
  const values: Record<string, unknown> = { window: dom.window, document: dom.window.document, HTMLElement: dom.window.HTMLElement, Node: dom.window.Node, IS_REACT_ACT_ENVIRONMENT: true }
  const before = new Map(Object.keys(values).map(key => [key, Object.getOwnPropertyDescriptor(globalThis, key)]))
  for (const [key, value] of Object.entries(values)) Object.defineProperty(globalThis, key, { configurable: true, writable: true, value })
  const host = dom.window.document.body.appendChild(dom.window.document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    for (const [key, old] of before) {
      if (old) Object.defineProperty(globalThis, key, old)
      else delete (globalThis as Record<string, unknown>)[key]
    }
    dom.window.close()
  })
  const { FitName } = await import("./fit-name.js")
  await act(async () => {
    root.render(
      <div className="system-bar">
        <button type="button"><FitName>work</FitName></button>
        <button type="button"><FitName>main</FitName></button>
        <button type="button"><FitName>drill</FitName></button>
      </div>,
    )
  })
  assert.equal(resizeInstances, 1, "multiple FitName instances in one host share a single ResizeObserver")
  assert.equal(mutationInstances, 1, "multiple FitName instances in one host share a single MutationObserver")
  assert.equal(mutationOptions.length, 1)
  assert.equal(Boolean(mutationOptions[0]!.subtree), false, "host MutationObserver must not enable subtree observation on .system-bar")
  assert.equal(Boolean(mutationOptions[0]!.characterData), false, "host MutationObserver must not enable characterData observation on .system-bar")
})

test("row 2992: mounted folded Room bar yields account (word then sign), branch, folder, then machine, never narrower than main, with zero empty gap", async t => {
  const browser = await chrome(t)
  if (!browser) return
  const { build } = await import("esbuild")
  const { fileURLToPath } = await import("node:url")
  const distDir = fileURLToPath(new URL(".", import.meta.url))
  const liveSrc = `
    import { createElement } from "react"
    import { createRoot } from "react-dom/client"
    import { flushSync } from "react-dom"
    import { createStore, setProviderRegistry } from "@chariox/terminal-domain"
    import { builtInLook } from "@chariox/terminal-os-model"
    import { paintLook } from "./theme-paint.js"
    import { PromptSettings } from "./prompt-settings.js"
    setProviderRegistry([{ id: "codex", display_name: "Codex", hosts_third_party_models: false, backends: [{ id: "codex", label: "Codex" }] }])
    const catalog = {
      connected: ["codex"],
      default: { codex: "sonnet-ext" },
      all: [{
        id: "codex",
        name: "Codex",
        models: {
          "claude-short": { id: "claude-short", name: "Claude", status: "active" },
          "sonnet-ext": { id: "sonnet-ext", name: "Sonnet 5.5 Extended", status: "active", variants: { high: {} }, service_tiers: [{ id: "priority", name: "Fast" }] },
        },
      }],
    }
    const account = { owner_user_id: "u", provider: "codex", profile_id: "drill", label: "drill", origin: "default", is_default: true, auth_state: "authenticated" }
    const empty = createStore(new Map())
    let root = null
    export function mount(modelId, includeAccount) {
      const config = modelId === "claude-short"
        ? { provider: "codex", accountProfile: includeAccount ? "drill" : null, model: "claude-short", effort: null, serviceTier: null, mode: "build", permission: "yolo", worktree: "/tmp/work", workspaceId: "/tmp/work" }
        : { provider: "codex", accountProfile: includeAccount ? "drill" : null, model: "sonnet-ext", effort: "high", serviceTier: "priority", mode: "build", permission: "yolo", worktree: "/tmp/work", workspaceId: "/tmp/work" }
      const navigator = {
        launch: createStore({ byKernel: { k1: { catalog: { catalog, accounts: includeAccount ? [account] : [], revisions: null } } } }),
        kernels: createStore({ byId: { k1: { id: "k1", name: "studio-worker-eu-west (20A7)", link: { state: "ready", protocol: 9999 }, connectivity: { state: "connected", protocol: 9999 } } }, order: ["k1"] }),
        warmLaunch: () => {},
        rememberAgentConfiguration: () => {},
        prompts: {
          configurationSnapshot: () => config,
          configuration: async () => config,
          withPendingSettings: (_agent, value) => value,
          pendingSettings: empty,
          afterTurn: empty,
          configurationChanges: createStore(null),
          appliesAfterTurn: () => false,
        },
      }
      const agent = { kernelId: "k1", sessionId: "r1", agentId: "a1" }
      root ??= createRoot(document.querySelector("#mount"))
      flushSync(() => {
        root.render(createElement("div", { className: "terminal-os" },
          createElement("div", { className: "shell" },
            createElement("div", { className: "prompt-bar" },
              createElement("div", { className: "prompt-controls" },
                createElement("div", { className: "prompt-controls-settings", style: { flex: "0 0 auto", width: "660px" } },
                  createElement(PromptSettings, { navigator, agent, kernelName: "studio-worker-eu-west (20A7)", workspaceLocation: { kind: "branch", label: "main" }, working: false }),
                ),
              ),
            ),
          ),
        ))
      })
      paintLook(document.querySelector(".terminal-os"), builtInLook("original"))
    }
  `
  const bundled = await build({ stdin: { contents: liveSrc, resolveDir: distDir }, bundle: true, write: false, format: "iife", globalName: "liveFoldedPrompt", platform: "browser", define: { "process.env.NODE_ENV": '"production"' }, logLevel: "silent" })
  // Main's shrink weights without account chip, for strict >= main comparison across 740..1000 equivalents.
  const mainBaselineOverride = `
    .terminal-os .prompt-settings-collapsed .prompt-setting-account { display: none !important; }
    .terminal-os .prompt-settings-collapsed .prompt-setting-worktree { flex: 0 1e18 auto !important; }
    .terminal-os .prompt-settings-collapsed .prompt-workspace-slot { flex: 0 1e12 auto !important; }
    .terminal-os .prompt-settings-collapsed .prompt-setting-kernel { flex: 0 1e6 auto !important; }
  `

  const sweepBuild = async (modelId: "claude-short" | "sonnet-ext", asMainBaseline: boolean) => {
    const tab = await browser.newPage({ viewport: { width: 1200, height: 800 } })
    await tab.setContent(`<!doctype html><html data-theme="light"><head><style>${stylesheet}${terminalOsStyles}${prototypeStyles}${promptBarStyles}${phonePromptStyles}${asMainBaseline ? mainBaselineOverride : ""}</style></head><body><div id="mount"></div></body></html>`)
    await tab.addScriptTag({ content: bundled.outputFiles[0]!.text })
    await tab.evaluate(() => document.fonts.ready)
    await tab.evaluate(([m, inc]) => {
      (globalThis as unknown as { liveFoldedPrompt: { mount(a: string, b: boolean): void } }).liveFoldedPrompt.mount(m, inc)
    }, [modelId, !asMainBaseline] as const)
    await tab.evaluate(() => new Promise<void>(r => requestAnimationFrame(() => requestAnimationFrame(() => r()))))
    const out: Record<number, {
      machine: { text: string; suffixOnly: boolean; drawnW: number; needsW: number; truncated: boolean; gapPx: number }
      folder: { text: string; suffixOnly: boolean; drawnW: number; needsW: number; truncated: boolean; gapPx: number }
      branch: { text: string; suffixOnly: boolean; drawnW: number; needsW: number; truncated: boolean; gapPx: number }
      account: { text: string; chipVisible: boolean; drawnW: number; needsW: number; truncated: boolean; gapPx: number } | null
    }> = {}
    for (let rowW = 660; rowW >= 300; rowW -= 20) {
      await tab.evaluate(width => {
        const row = document.querySelector<HTMLElement>(".prompt-bar .prompt-controls-settings")!
        row.style.width = `${width}px`
      }, rowW)
      await tab.evaluate(() => new Promise<void>(r => setTimeout(() => requestAnimationFrame(() => requestAnimationFrame(() => r())), 25)))
      out[rowW] = await tab.evaluate(() => {
        const settingsRoot = document.querySelector<HTMLElement>(".prompt-bar .prompt-settings")!
        const collapsed = settingsRoot.classList.contains("collapsed")
        const line = (collapsed
          ? settingsRoot.querySelector<HTMLElement>(".prompt-settings-collapsed")
          : settingsRoot.querySelector<HTMLElement>(".prompt-settings-full")) ?? settingsRoot
        const measureChip = (sel: string, textSel: string) => {
          const btn = line.querySelector<HTMLElement>(sel)
          if (!btn) return null
          const cs = getComputedStyle(btn)
          const chipVisible = cs.display !== "none" && btn.getBoundingClientRect().width > 0
          if (!chipVisible) return { text: "", chipVisible: false, suffixOnly: false, drawnW: 0, needsW: 0, truncated: false, gapPx: 0 }
          const br = btn.getBoundingClientRect()
          const padX = parseFloat(cs.paddingLeft) + parseFloat(cs.paddingRight)
          const gap = parseFloat(cs.columnGap || cs.gap || "0") || 0
          const icon = btn.querySelector<HTMLElement>(":scope > .icon, :scope > .kernel-status-dot")
          const ics = icon ? getComputedStyle(icon) : null
          const iconW = icon ? icon.getBoundingClientRect().width + (parseFloat(ics!.marginLeft) || 0) + (parseFloat(ics!.marginRight) || 0) : 0
          const fit = btn.querySelector<HTMLElement>(".prompt-fit")
          const split = btn.querySelector<HTMLElement>(".machine-name-split")
          const suffix = split?.querySelector<HTMLElement>(".machine-name-suffix")
          const textEl = btn.querySelector<HTMLElement>(textSel)
          if (split?.dataset.suffixOnly === "true") {
            const suffixW = suffix ? suffix.getBoundingClientRect().width : 0
            return { text: textEl?.textContent?.trim() ?? "", chipVisible: true, suffixOnly: true, drawnW: 0, needsW: 0, truncated: false, gapPx: Math.round((br.width - (iconW + (suffixW > 0 ? gap + suffixW : 0) + padX)) * 10) / 10 }
          }
          if (!textEl || fit?.dataset.hidden === "true") {
            return { text: textEl?.textContent?.trim() ?? "", chipVisible: true, suffixOnly: false, drawnW: 0, needsW: 0, truncated: false, gapPx: Math.round((br.width - (iconW + padX)) * 10) / 10 }
          }
          const clip = (fit ?? textEl.parentElement ?? btn).getBoundingClientRect()
          const tr = textEl.getBoundingClientRect()
          const onLine1 = tr.height > 0 && tr.top < clip.bottom - 1 && tr.bottom > clip.top + 1
          const drawnW = onLine1 ? Math.max(0, Math.round((Math.min(tr.right, clip.right, br.right) - Math.max(tr.left, clip.left, br.left)) * 10) / 10) : 0
          const needsW = Math.round(textEl.scrollWidth * 10) / 10
          const truncated = onLine1 && textEl.scrollWidth > textEl.clientWidth + 1
          const gapPx = drawnW === 0 ? Math.round((br.width - (iconW + padX)) * 10) / 10 : 0
          return { text: textEl.textContent?.trim() ?? "", chipVisible: true, suffixOnly: false, drawnW, needsW, truncated, gapPx }
        }
        return {
          machine: measureChip('[data-prompt-config-field="kernel"]', ".machine-name-base, .prompt-fit > span")!,
          folder: measureChip('[data-prompt-config-field="workspace"]', ".prompt-fit > span")!,
          branch: measureChip('[data-prompt-config-field="worktree"]', ".prompt-fit > span")!,
          account: measureChip('[data-prompt-config-field="account"]', ".prompt-fit > span, :scope > span"),
        }
      })
    }
    await tab.close()
    return out
  }

  for (const modelId of ["claude-short", "sonnet-ext"] as const) {
    const mainRows = await sweepBuild(modelId, true)
    const draftRows = await sweepBuild(modelId, false)
    let sawAccountYield = false
    let sawZeroGap = false
    for (let rowW = 660; rowW >= 300; rowW -= 20) {
      const m = mainRows[rowW]!
      const d = draftRows[rowW]!
      assert.ok(d.machine && d.folder && d.branch && d.account, `${modelId} rowW=${rowW}: all chips present`)
      // Strict >= main invariant: never give any name less drawn width than main shows.
      assert.ok(d.machine.drawnW >= m.machine.drawnW - 1, `${modelId} rowW=${rowW}: machine (${d.machine.drawnW}) narrower than main (${m.machine.drawnW}): draft=${JSON.stringify(d)} main=${JSON.stringify(m)}`)
      assert.ok(d.folder.drawnW >= m.folder.drawnW - 1, `${modelId} rowW=${rowW}: folder (${d.folder.drawnW}) narrower than main (${m.folder.drawnW}): draft=${JSON.stringify(d)} main=${JSON.stringify(m)}`)
      assert.ok(d.branch.drawnW >= m.branch.drawnW - 1, `${modelId} rowW=${rowW}: branch (${d.branch.drawnW}) narrower than main (${m.branch.drawnW}): draft=${JSON.stringify(d)} main=${JSON.stringify(m)}`)
      // Shrink order: 1. account (word then sign) -> 2. branch -> 3. folder -> 4. machine.
      if (d.account.drawnW === 0) sawAccountYield = true
      if (d.branch.drawnW === 0) {
        assert.equal(d.account.drawnW, 0, `${modelId} rowW=${rowW}: branch dropped while account word shown: ${JSON.stringify(d)}`)
        assert.equal(d.account.chipVisible, false, `${modelId} rowW=${rowW}: branch dropped while account sign still takes room: ${JSON.stringify(d)}`)
      }
      if (d.folder.drawnW === 0) {
        assert.equal(d.branch.drawnW, 0, `${modelId} rowW=${rowW}: folder dropped while branch still shown: ${JSON.stringify(d)}`)
      }
      if (d.machine.truncated || d.machine.suffixOnly) {
        assert.equal(d.folder.drawnW, 0, `${modelId} rowW=${rowW}: machine shortened while folder still shown: ${JSON.stringify(d)}`)
        assert.equal(d.branch.drawnW, 0, `${modelId} rowW=${rowW}: machine shortened while branch still shown: ${JSON.stringify(d)}`)
      }
      for (const [name, chip] of [["machine", d.machine], ["folder", d.folder], ["branch", d.branch], ["account", d.account]] as const) {
        if (chip.drawnW === 0) {
          sawZeroGap = true
          assert.ok(chip.gapPx <= 2, `${modelId} rowW=${rowW}: ${name} left ${chip.gapPx}px empty gap when hidden: ${JSON.stringify(d)}`)
        }
      }
    }
    assert.ok(sawAccountYield, `${modelId}: sweep observed account yielding first`)
    assert.ok(sawZeroGap, `${modelId}: sweep observed zero empty gap on hidden word`)
  }
})

test("row 2992: mounted phone bar at 390 and 360 keeps main order, main letter size and left margins, shrinks only to phone caption size (12px), and wraps long names to 2 lines inside 44px", async t => {
  const browser = await chrome(t)
  if (!browser) return
  const { build } = await import("esbuild")
  const { fileURLToPath } = await import("node:url")
  const { phoneShellStyles } = await import("./phone-shell-styles.js")
  const distDir = fileURLToPath(new URL(".", import.meta.url))
  const liveSrc = `
    import { createElement } from "react"
    import { createRoot } from "react-dom/client"
    import { flushSync } from "react-dom"
    import { createStore, setProviderRegistry } from "@chariox/terminal-domain"
    import { builtInLook } from "@chariox/terminal-os-model"
    import { paintLook } from "./theme-paint.js"
    import { PromptSettings } from "./prompt-settings.js"
    import { NewRoomPromptSettings } from "./new-room-prompt-settings.js"
    setProviderRegistry([{ id: "claude", display_name: "Claude", hosts_third_party_models: false, backends: [{ id: "claude-p", label: "Claude" }] }])
    const catalog = {
      connected: ["claude-p"],
      default: { "claude-p": "opus" },
      all: [{
        id: "claude-p",
        name: "Claude",
        models: {
          "opus": { id: "opus", name: "Opus 5.5", status: "active", variants: { high: {} }, service_tiers: [{ id: "fast", name: "Fast" }] },
          "sonnet": { id: "sonnet", name: "Sonnet 5.5", status: "active", variants: { high: {} } },
          "haiku": { id: "haiku", name: "Haiku 5.5", status: "active", variants: { high: {} } },
          "sonnet-ext": { id: "sonnet-ext", name: "Sonnet 5.5 Extended", status: "active", variants: { high: {} }, service_tiers: [{ id: "fast", name: "Fast" }] },
          "longest": { id: "longest", name: "DeepSeek V4.1 Flash 1214 Free", status: "active", variants: { high: {} } },
          "hyphen": { id: "hyphen", name: "MiMo-V2.6-Flash", status: "active", variants: { high: {} }, service_tiers: [{ id: "fast", name: "Fast" }] },
          "raw-id": { id: "raw-id", name: "claude_sonnet_5_5_20260101_raw", status: "active", variants: { high: {} }, service_tiers: [{ id: "fast", name: "Fast" }] },
          "mimo-free": { id: "mimo-free", name: "MiMo-V2.6-Flash Free", status: "active", variants: {} },
        },
      }],
    }
    const account = { owner_user_id: "u", provider: "claude", profile_id: "drill", label: "drill", origin: "default", is_default: true, auth_state: "authenticated" }
    const empty = createStore(new Map())
    let root = null
    export function mount(surface, modelId, fastOn) {
      const hasEffort = modelId !== "mimo-free"
      const serviceTier = fastOn ? "fast" : (hasEffort ? "standard" : null)
      const effort = hasEffort ? "high" : null
      const config = { provider: "claude-p", accountProfile: "drill", model: modelId, effort, serviceTier, mode: "build", permission: "yolo", worktree: "/tmp/work", workspaceId: "/tmp/work" }
      const launch = {
        target: { workspace_id: "/tmp/work", worktree_id: "/tmp/work", directory: "/tmp/work", repository_state: "ready" },
        defaults: { provider: "claude-p", model: modelId, effort },
        catalog: { catalog, accounts: [account], revisions: null },
        projects: [{ id: "p1", name: "work", kind: "default", workspace_id: "/tmp/work", status: "active" }],
        worktrees: { workspaceId: "/tmp/work", list: [{ path: "/tmp/work", branch: "main", label: null, current: true }], empty: false },
      }
      const navigator = {
        launch: createStore({ byKernel: { k1: launch } }),
        kernels: createStore({ byId: { k1: { id: "k1", name: "studio-worker-eu-west (20A7)", link: { state: "ready", protocol: 9999 }, connectivity: { state: "connected", protocol: 9999 } } }, order: ["k1"] }),
        directoryPhase: createStore({ state: "ready" }),
        warmLaunch: () => {},
        rememberAgentConfiguration: () => {},
        prompts: {
          configurationSnapshot: () => config,
          configuration: async () => config,
          withPendingSettings: (_agent, value) => value,
          pendingSettings: empty,
          afterTurn: empty,
          configurationChanges: createStore(null),
          appliesAfterTurn: () => false,
        },
      }
      const agent = { kernelId: "k1", sessionId: "r1", agentId: "a1" }
      const settingsEl = surface === "newRoom"
        ? createElement(NewRoomPromptSettings, { navigator, preferred: "k1", selection: { kernel: "k1", picks: { provider: "claude-p", model: modelId, variant: effort, serviceTier } }, change: () => {}, picked: () => {}, openNewRoom: () => {}, phone: true, assistantMode: true })
        : createElement(PromptSettings, { navigator, agent, kernelName: "studio-worker-eu-west (20A7)", working: false, phone: true, assistantMode: surface === "assistant" })
      root ??= createRoot(document.querySelector("#mount"))
      flushSync(() => {
        root.render(createElement("div", { className: "terminal-os", "data-density": "comfortable" },
          createElement("div", { className: "shell variant-a" },
            createElement("div", { className: "prompt-bar", "data-phone-expanded": "true" },
              createElement("div", { className: "prompt-box" },
                createElement("textarea", { className: "prompt-composer", placeholder: "Message agent..." }),
                createElement("div", { className: "prompt-controls" },
                  createElement("button", { type: "button", className: "prompt-icon-button prompt-plus", "aria-label": "Add" }, "+"),
                  createElement("div", { className: "prompt-controls-settings" }, settingsEl),
                  createElement("div", { className: "prompt-toolbar" },
                    createElement("button", { type: "button", className: "prompt-icon-button", "aria-label": "Mute" }, "m"),
                    createElement("button", { type: "button", className: "prompt-icon-button", "aria-label": "Talk" }, "t"),
                    createElement("button", { type: "button", className: "prompt-icon-button", "aria-label": "Mic" }, "i"),
                    createElement("button", { type: "button", className: "send-button", "aria-label": "Send" }, "s"),
                  ),
                ),
              ),
            ),
          ),
        ))
      })
      paintLook(document.querySelector(".terminal-os"), builtInLook("original"))
    }
  `
  const built = await build({
    stdin: { contents: liveSrc, resolveDir: distDir, loader: "js" },
    bundle: true,
    format: "iife",
    globalName: "Row2992PhoneLive",
    write: false,
    platform: "browser",
  })
  const script = built.outputFiles[0]!.text
  const pageHtml = `<!doctype html><html data-theme="light"><head><meta name="viewport" content="width=device-width,initial-scale=1"><style>${terminalOsStyles}\n${phoneShellStyles}</style></head><body style="margin:0"><div id="mount"></div><script>${script}</script></body></html>`

  const tab = await browser.newPage({ viewport: { width: 390, height: 700 }, isMobile: true, hasTouch: true })
  await tab.setContent(pageHtml)

  for (const width of [390, 360]) {
    await tab.setViewportSize({ width, height: 700 })
    for (const surface of ["agent", "assistant", "newRoom"] as const) {
      for (const [modelId, fastOn, expectsMainSize, allowsEllipsis] of [
        ["opus", true, true, false],
        ["opus", false, true, false],
        ["sonnet", false, true, false],
        ["haiku", false, true, false],
        ["sonnet-ext", true, false, false],
        ["longest", false, false, false],
        ["hyphen", true, false, false],
        ["raw-id", true, false, true],
      ] as const) {
        await tab.evaluate(([s, m, f]) => {
          (window as unknown as { Row2992PhoneLive: { mount: (s: string, m: string, f: boolean) => void } }).Row2992PhoneLive.mount(s, m, f)
        }, [surface, modelId, fastOn] as const)
        await tab.evaluate(() => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r))))
        const r = await tab.evaluate(() => {
          const box = document.querySelector<HTMLElement>(".prompt-box")!
          const comp = document.querySelector<HTMLElement>(".prompt-composer")!
          const plus = document.querySelector<HTMLElement>(".prompt-plus")!
          const slot = document.querySelector<HTMLElement>(".prompt-controls-settings")!
          const btn = document.querySelector<HTMLElement>(".phone-model-trigger")!
          const icon = btn.querySelector<HTMLElement>(".provider-icon")!
          const name = btn.querySelector<HTMLElement>(".phone-model-trigger-name")!
          const vari = btn.querySelector<HTMLElement>(".phone-model-variant")!
          const bolt = btn.querySelector<HTMLElement>(".prompt-speed-bolt")
          const br = btn.getBoundingClientRect()
          const ir = icon.getBoundingClientRect()
          const nr = name.getBoundingClientRect()
          const vr = vari.getBoundingClientRect()
          const bcs = getComputedStyle(box)
          const ccs = getComputedStyle(comp)
          const ncs = getComputedStyle(name)
          const range = document.createRange()
          range.selectNodeContents(name)
          const lineTops = [...range.getClientRects()].filter(rect => rect.width > 0.5 && rect.height > 0.5).map(rect => Math.round(rect.top))
          const nameLines = new Set(lineTops).size
          const row = [...document.querySelectorAll<HTMLElement>(".prompt-controls button")]
            .map(el => ({ label: el.getAttribute("aria-label"), l: el.getBoundingClientRect().left, r: el.getBoundingClientRect().right, w: el.getBoundingClientRect().width }))
            .filter(item => item.w > 0).sort((a, b) => a.l - b.l)
          return {
            boxPL: parseFloat(bcs.paddingLeft),
            compPL: parseFloat(ccs.paddingLeft),
            plusL: plus.getBoundingClientRect().left,
            slotW: slot.getBoundingClientRect().width,
            btnTop: br.top,
            btnBottom: br.bottom,
            btnH: br.height,
            nameFS: parseFloat(ncs.fontSize),
            nameFW: ncs.fontWeight,
            nameTextOverflow: ncs.textOverflow,
            nameWrap: name.dataset.wrap === "true",
            nameLines,
            nameClientW: name.clientWidth,
            nameScrollW: name.scrollWidth,
            nameClientH: name.clientHeight,
            nameScrollH: name.scrollHeight,
            nameTop: nr.top,
            iconR: ir.right,
            iconMidY: (ir.top + ir.bottom) / 2,
            btnMidY: (br.top + br.bottom) / 2,
            nameL: nr.left,
            nameBottom: nr.bottom,
            variL: vr.left,
            variTop: vr.top,
            variBottom: vr.bottom,
            hasBolt: bolt !== null && bolt.getBoundingClientRect().width > 0,
            boltAfter: bolt ? bolt.getBoundingClientRect().left - vr.right : null,
            row,
          }
        })
        const ctx = `${width}px ${surface} ${modelId} fast=${fastOn}: ${JSON.stringify(r)}`
        // 1. Main's left margins for "Message ..." and "+" are restored (not shifted 4px left).
        assert.equal(r.boxPL, 12, `prompt-box left padding matches main (12px), ${ctx}`)
        assert.equal(r.compPL, 0, `prompt-composer left padding matches main (0px), ${ctx}`)
        // 2. Main's order: provider sign at the left (vertically spanning), model name beside it, effort + lightning below the name.
        assert.ok(r.iconR <= r.nameL + 1, `provider icon stands at the left of model name, ${ctx}`)
        assert.ok(Math.abs(r.iconMidY - r.btnMidY) <= 3, `provider icon is vertically centered on the left, ${ctx}`)
        assert.ok(r.variTop >= r.nameBottom - 2, `effort stands below model name, ${ctx}`)
        assert.ok(Math.abs(r.variL - r.nameL) <= 2, `effort aligns under the start of model name, ${ctx}`)
        assert.equal(r.hasBolt, fastOn, `lightning matches fast mode, ${ctx}`)
        if (fastOn) assert.ok(r.boltAfter !== null && r.boltAfter >= -0.5, `lightning stands after effort, ${ctx}`)
        // 3. Main's letter size when the name fits; shrinks only down to phone caption size (12px), then wraps to at most 2 lines inside 44px with zero cut.
        assert.equal(r.nameFW, "400", `model name weight matches main (400), ${ctx}`)
        assert.ok(r.nameFS >= 12 - 0.05, `model name never shrinks below phone caption floor (12px), ${ctx}`)
        if (expectsMainSize) {
          assert.equal(r.nameFS, 16, `short model name keeps main phone text size (16px), ${ctx}`)
          assert.equal(r.nameLines, 1, `short model name stays on 1 line, ${ctx}`)
          assert.equal(r.nameWrap, false, `short model name does not wrap, ${ctx}`)
        } else {
          assert.ok(r.nameFS <= 16 && r.nameFS >= 12 - 0.05, `long model name stays between 12px and 16px, ${ctx}`)
          assert.ok(r.nameLines >= 1 && r.nameLines <= 2, `long model name fits in at most 2 lines at >=12px, ${ctx}`)
        }
        if (allowsEllipsis) {
          assert.equal(r.nameTextOverflow, "ellipsis", `unbreakable raw id ends in ellipsis (never clip), ${ctx}`)
        } else {
          assert.ok(r.nameScrollW <= r.nameClientW + 1, `model name is never cut horizontally (scrollWidth <= clientWidth), ${ctx}`)
        }
        assert.ok(r.nameScrollH <= r.nameClientH + 1, `model name is never cut vertically (scrollHeight <= clientHeight), ${ctx}`)
        assert.ok(r.nameTop >= r.btnTop - 1 && r.variBottom <= r.btnBottom + 1, `model name and effort/lightning fit vertically inside the 44px button, ${ctx}`)
        // 4. Touch targets & zero overlap (button height stays 44px).
        assert.ok(r.btnH >= 44 && r.btnH <= 44.5 && r.row.every(item => item.w >= 44), `every control keeps exact 44px touch size, ${ctx}`)
        r.row.slice(1).forEach((next, i) => assert.ok(r.row[i]!.r <= next.l + 0.5, `no overlap between ${r.row[i]!.label} and ${next.label}, ${ctx}`))
      }
    }
  }

  // Two-line phone model name without an effort line ("MiMo-V2.6-Flash Free"): left-aligned beside the provider icon on Room agent, Assistant, and New Room alike.
  await tab.setViewportSize({ width: 390, height: 700 })
  for (const surface of ["agent", "assistant", "newRoom"] as const) {
    await tab.evaluate(([s, m, f]) => {
      (window as unknown as { Row2992PhoneLive: { mount: (s: string, m: string, f: boolean) => void } }).Row2992PhoneLive.mount(s, m, f)
    }, [surface, "mimo-free", false] as const)
    await tab.evaluate(() => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r))))
    const align = await tab.evaluate(() => {
      const btn = document.querySelector<HTMLElement>(".phone-model-trigger")!
      const icon = btn.querySelector<HTMLElement>(".provider-icon")!
      const name = btn.querySelector<HTMLElement>(".phone-model-trigger-name")!
      const range = document.createRange()
      range.selectNodeContents(name)
      const rects = [...range.getClientRects()].filter(rect => rect.width > 0.5 && rect.height > 0.5)
      const byLine = new Map<number, { left: number; right: number }>()
      for (const rect of rects) {
        const y = Math.round(rect.top)
        const prev = byLine.get(y)
        byLine.set(y, prev ? { left: Math.min(prev.left, rect.left), right: Math.max(prev.right, rect.right) } : { left: rect.left, right: rect.right })
      }
      const lines = [...byLine.entries()].sort((a, b) => a[0] - b[0]).map(([, v]) => v)
      return {
        textAlign: getComputedStyle(name).textAlign,
        iconR: icon.getBoundingClientRect().right,
        nameL: name.getBoundingClientRect().left,
        lines,
        btnH: btn.getBoundingClientRect().height,
      }
    })
    const ctx = `390px ${surface} mimo-free: ${JSON.stringify(align)}`
    assert.equal(align.lines.length, 2, `MiMo-V2.6-Flash Free wraps to 2 lines without an effort line, ${ctx}`)
    assert.equal(align.textAlign, "left", `2-line phone name without effort line is left-aligned, ${ctx}`)
    assert.ok(align.iconR <= align.lines[0]!.left + 1, `line 1 stands beside the provider icon, ${ctx}`)
    assert.ok(Math.abs(align.lines[1]!.left - align.lines[0]!.left) <= 1, `line 2 starts at the same left edge as line 1 (not centered), ${ctx}`)
    assert.ok(align.btnH >= 44 && align.btnH <= 44.5, `button keeps 44px height, ${ctx}`)
  }
  await tab.close()
})
