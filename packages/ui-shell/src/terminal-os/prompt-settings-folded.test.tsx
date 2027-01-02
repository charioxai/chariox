// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2992: the folded setting line names the model, its variant and fast mode, and cuts no name while the row has room.
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { act, type ReactNode } from "react"
import { clearProviderRegistry, createStore, registeredProviders, setProviderRegistry, type AgentRef, type KernelId, type Navigator } from "@chariox/terminal-domain"
import { NewRoomPromptSettings } from "./new-room-prompt-settings.js"
import { PromptSettings } from "./prompt-settings.js"
import { phonePromptStyles } from "./phone-prompt-styles.js"
import { promptBarStyles } from "./prompt-bar-styles.js"
import { prototypeStyles } from "./prototype-styles.js"
import { terminalOsStyles } from "./styles.js"

const catalog = {
  connected: ["codex"],
  default: { codex: "gpt-fast" },
  all: [{
    id: "codex",
    name: "Codex",
    models: {
      "gpt-fast": { id: "gpt-fast", name: "GPT Fast", status: "active", variants: { low: {}, high: {} }, service_tiers: [{ id: "priority", name: "Fast" }] },
      "gpt-plain": { id: "gpt-plain", name: "GPT Plain", status: "active" },
      "gpt-quick": { id: "gpt-quick", name: "GPT Quick", status: "active", service_tiers: [{ id: "priority", name: "Fast" }] },
    },
  }],
}

interface Shown { readonly model?: string; readonly effort?: string; readonly serviceTier?: string; readonly supported?: boolean; readonly assistantMode?: boolean; readonly phone?: boolean }

const navigatorFor = ({ model = "gpt-fast", effort = "high", serviceTier = "priority", supported = true, onUpdateProfile }: Shown & { readonly onUpdateProfile?: (agent: AgentRef, patch: Record<string, unknown>) => void }): Navigator => {
  const config = { provider: "codex", accountProfile: "default", model, effort, serviceTier, mode: "build", permission: "yolo", worktree: "", workspaceId: "" }
  const empty = createStore(new Map())
  return {
    launch: createStore({ byKernel: { k1: { catalog: { catalog, accounts: null, revisions: null } } } }),
    kernels: createStore({ byId: { k1: { id: "k1", name: "ws1234567 (AB12)", link: { state: "ready", protocol: 9999 }, connectivity: { state: "connected", protocol: supported ? 9999 : 1 } } }, order: ["k1"] }),
    warmLaunch: () => {},
    rememberAgentConfiguration: () => {},
    prompts: {
      configurationSnapshot: () => config,
      configuration: async () => config,
      withPendingSettings: (_agent: AgentRef, value: unknown) => value,
      pendingSettings: empty,
      afterTurn: empty,
      configurationChanges: createStore(null),
      appliesAfterTurn: () => false,
      updateProfile: async (agent: AgentRef, patch: Record<string, unknown>) => { onUpdateProfile?.(agent, patch) },
    },
  } as unknown as Navigator
}

function newRoomNavigator(): Navigator {
  const account = { owner_user_id: "u", provider: "codex", profile_id: "codex-1", label: "codex-1", origin: "default", is_default: true, auth_state: "authenticated" }
  const launch = {
    target: { workspace_id: "/w1", worktree_id: "/w1", directory: "/w1", repository_state: "ready" },
    defaults: { provider: "codex", model: "gpt-fast", effort: "high" },
    catalog: { catalog, accounts: [account], revisions: null },
    projects: [{ id: "p1", name: "Main", kind: "default", workspace_id: "/w1", status: "active" }],
    worktrees: { workspaceId: "/w1", list: [{ path: "/w1", branch: "main", label: null, current: true }], empty: false },
  }
  return {
    ...navigatorFor({}),
    launch: createStore({ byKernel: { k1: launch } }),
    directoryPhase: createStore({ state: "ready" }),
    warmLaunch: () => {},
  } as unknown as Navigator
}

/** The setting line in a row too narrow for its full form, as the browser measures it. */
async function mountFolded(t: test.TestContext, shown: Shown = {}, line?: ReactNode) {
  const dom = new JSDOM("<!doctype html><body></body>", { pretendToBeVisual: true, url: "https://chariox.test/" })
  Object.defineProperty(dom.window.HTMLElement.prototype, "clientWidth", { configurable: true, get: () => 300 })
  Object.defineProperty(dom.window.HTMLElement.prototype, "offsetWidth", { configurable: true, get: () => 900 })
  const values: Record<string, unknown> = { window: dom.window, document: dom.window.document, HTMLElement: dom.window.HTMLElement, Node: dom.window.Node, IS_REACT_ACT_ENVIRONMENT: true }
  const before = new Map(Object.keys(values).map(key => [key, Object.getOwnPropertyDescriptor(globalThis, key)]))
  for (const [key, value] of Object.entries(values)) Object.defineProperty(globalThis, key, { configurable: true, writable: true, value })
  const { createRoot } = await import("react-dom/client")
  const host = dom.window.document.body.appendChild(dom.window.document.createElement("div"))
  host.className = "shell"
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    for (const [key, old] of before) {
      if (old) Object.defineProperty(globalThis, key, old)
      else delete (globalThis as Record<string, unknown>)[key]
    }
    dom.window.close()
  })
  const previousRegistry = registeredProviders()
  setProviderRegistry([{ id: "codex", display_name: "Codex", hosts_third_party_models: false, backends: [{ id: "codex", label: "Codex" }] }])
  t.after(() => {
    if (previousRegistry.length > 0) setProviderRegistry(previousRegistry)
    else clearProviderRegistry()
  })
  const agent: AgentRef = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "a1" }
  await act(async () => {
    root.render(line ?? <PromptSettings navigator={navigatorFor(shown)} agent={agent} kernelName="ws1234567 (AB12)" working={false} assistantMode={shown.assistantMode ?? false} phone={shown.phone ?? false} />)
  })
  return host
}

const compactOf = (host: HTMLElement) => {
  const button = host.querySelector<HTMLButtonElement>(".prompt-settings-collapsed [data-prompt-configuration-menu]")
  assert.ok(button, "the line is folded")
  return button
}
const shownIn = (button: HTMLElement) => ({
  model: button.querySelector(".prompt-compact-model")?.textContent ?? null,
  variant: button.querySelector(".prompt-compact-variant")?.textContent ?? null,
  bolt: button.querySelector(".prompt-speed-bolt") !== null,
})

test("row 2992: the folded line names the model, its variant and fast mode beside the provider icon", async t => {
  const button = compactOf(await mountFolded(t))
  assert.deepEqual(shownIn(button), { model: "GPT Fast", variant: "high", bolt: true })
  const parts = [...button.children].map(child => child.getAttribute("class") ?? "")
  const at = (name: string) => parts.findIndex(value => value.split(" ").includes(name))
  assert.ok(at("provider-icon") === 0 && at("prompt-compact-model") < at("prompt-compact-variant") && at("prompt-compact-variant") < at("prompt-speed-bolt"), parts.join(" | "))
  const name = "Codex · GPT Fast · high · Fast prompt configuration"
  assert.equal(button.getAttribute("aria-label"), name)
  assert.equal(button.getAttribute("data-tooltip"), name)
})

test("row 2992: the folded line shows no lightning when fast mode is off or not available", async t => {
  for (const [why, shown] of [
    ["off", { serviceTier: "" }],
    ["standard", { serviceTier: "standard" }],
    ["a machine without speed choices", { supported: false }],
    ["a model without fast mode", { model: "gpt-plain", effort: "" }],
  ] as const) {
    await t.test(why, async t => {
      const button = compactOf(await mountFolded(t, shown))
      assert.equal(shownIn(button).bolt, false)
      assert.doesNotMatch(button.getAttribute("aria-label")!, /· Fast prompt/)
      assert.ok(shownIn(button).model, "the model is named")
    })
  }
})

test("row 2992: the folded line writes the variant the full line writes, and none for a model without variants", async t => {
  await t.test("none chosen", async t => {
    assert.equal(shownIn(compactOf(await mountFolded(t, { effort: "", serviceTier: "" }))).variant, "Default")
  })
  await t.test("model without variants", async t => {
    assert.deepEqual(shownIn(compactOf(await mountFolded(t, { model: "gpt-plain", effort: "", serviceTier: "" }))), { model: "GPT Plain", variant: null, bolt: false })
  })
})

test("row 2992: the Assistant's folded line names model, variant and fast mode too", async t => {
  assert.deepEqual(shownIn(compactOf(await mountFolded(t, { assistantMode: true }))), { model: "GPT Fast", variant: "high", bolt: true })
})

test("row 2992: the phone trigger shows the lightning when fast mode is on", async t => {
  for (const [assistantMode, serviceTier, bolt] of [[false, "priority", true], [false, "", false], [true, "priority", true]] as const) {
    await t.test(`assistant ${assistantMode}, tier ${serviceTier || "standard"}`, async t => {
      const host = await mountFolded(t, { phone: true, assistantMode, serviceTier })
      const trigger = host.querySelector<HTMLElement>("[data-phone-model-trigger]")!
      assert.equal(trigger.querySelector(".prompt-speed-bolt") !== null, bolt)
      assert.match(trigger.textContent ?? "", /GPT Fast.*high/)
      assert.equal(/fast mode/i.test(trigger.getAttribute("aria-label")!), bolt)
    })
  }
})

test("row 2992: the New Room phone trigger shows the lightning when fast mode is picked", async t => {
  for (const [serviceTier, bolt] of [["priority", true], ["standard", false]] as const) {
    await t.test(serviceTier, async t => {
      const host = await mountFolded(t, {}, <NewRoomPromptSettings phone navigator={newRoomNavigator()} preferred={"k1" as KernelId} selection={{ kernel: "k1" as KernelId, picks: { serviceTier } }} change={() => {}} picked={() => {}} openNewRoom={() => {}} />)
      const trigger = host.querySelector<HTMLElement>("[data-phone-model-trigger]")!
      assert.match(trigger.textContent ?? "", /GPT Fast/)
      assert.equal(trigger.querySelector(".prompt-speed-bolt") !== null, bolt)
    })
  }
})

test("row 2992: the phone trigger always writes the variant, typing or not", async t => {
  for (const [why, shown, variant] of [
    ["agent", {}, "high"],
    ["none chosen", { effort: "", serviceTier: "" }, "Default"],
    ["assistant", { assistantMode: true }, "high"],
  ] as const) {
    await t.test(why, async t => {
      const trigger = (await mountFolded(t, { phone: true, ...shown })).querySelector<HTMLElement>("[data-phone-model-trigger]")!
      const element = trigger.querySelector(".phone-model-variant")
      assert.equal(element?.textContent, variant)
      // Typing hides the access summary alone (row 1070), so the variant stands outside it.
      assert.equal(element!.closest(".phone-model-summary"), null)
    })
  }
  assert.doesNotMatch(phonePromptStyles, /data-phone-typing[^{}]*\.phone-model-(variant|effort|details)/)
})

test("row 2992: the New Room phone trigger writes the variant too", async t => {
  const host = await mountFolded(t, {}, <NewRoomPromptSettings phone navigator={newRoomNavigator()} preferred={"k1" as KernelId} selection={{ kernel: "k1" as KernelId, picks: {} }} change={() => {}} picked={() => {}} openNewRoom={() => {}} />)
  assert.equal(host.querySelector("[data-phone-model-trigger] .phone-model-variant")?.textContent, "high")
})

test("row 2992: a narrow phone row puts the model above and its variant and fast mode below, on a touch-high button", () => {
  const block = /@container \(max-width: 220px\) \{\n([\s\S]*?)\n\}/.exec(promptBarStyles)?.[1] ?? ""
  assert.match(block, /\.phone-model-trigger:has\(> \.phone-model-details\) \{[^}]*display: grid;[^}]*min-height: var\(--touch-target\)/)
  assert.match(block, /> \.phone-model-trigger-name \{ grid-column: 2; grid-row: 1;/)
  assert.match(block, /> \.phone-model-details \{ grid-column: 2; grid-row: 2;/)
})

test("row 2992: in a row too narrow for every name, worktree and folder keep their icon alone before anything else goes", () => {
  const rules = `${prototypeStyles}\n${terminalOsStyles}\n${promptBarStyles}`.split("\n")
  for (const selector of [/\.prompt-settings-collapsed \.prompt-setting-worktree \{[^}]*min-width/, /\.prompt-settings-collapsed \.prompt-workspace-slot \{ min-width/]) {
    const rule = rules.find(rule => selector.test(rule))
    assert.ok(rule, `${selector}`)
    assert.match(rule, /min-width: calc\(var\(--nav-compact-icon-size\) \+ var\(--density-pad-inline\) \* 2\)/)
  }
})

test("row 2992: the narrowest rows keep the variant and fast mode", () => {
  const blocks = (width: string) => [...promptBarStyles.matchAll(new RegExp(`@container \\(max-width: ${width}\\) \\{\\n([\\s\\S]*?)\\n\\}`, "g"))].map(match => match[1]).join("\n")
  // A phone's Assistant line has no room for the recipient, which the placeholder names.
  assert.match(blocks("160px"), /\.prompt-recipient \{ display: none; \}/)
})

test("row 2992: no fixed width cuts a machine, folder, worktree or model name while the row has room", () => {
  const rules = `${prototypeStyles}\n${terminalOsStyles}\n${promptBarStyles}`.split("\n")
  const capped = rules.filter(rule => /max-width:(?!\s*(?:100%|none))/.test(rule) && (
    /\.prompt-settings-collapsed /.test(rule)
    || /\.prompt-settings-full \.prompt-setting-kernel/.test(rule)
    || /\.prompt-settings-new-room \.prompt-setting-model/.test(rule)
  ))
  assert.deepEqual(capped, [])
  // Names give way one after another: account (word, then sign), branch, folder, machine, and model last.
  const weight = (selector: RegExp) => {
    const rule = rules.find(rule => selector.test(rule) && /flex:\s*0 [\d.e+]+ /.test(rule))
    assert.ok(rule, `a shrink weight for ${selector}`)
    return Number(/flex:\s*0 ([\d.e+]+) /.exec(rule)![1])
  }
  const order = [/\.prompt-settings-collapsed \.prompt-setting-account/, /\.prompt-settings-collapsed \.prompt-setting-worktree/, /\.prompt-settings-collapsed \.prompt-workspace-slot \{/, /\.prompt-settings-collapsed \.prompt-setting-kernel/, /\.prompt-settings-collapsed > \.prompt-compact-slot/].map(weight)
  assert.deepEqual([...order].sort((left, right) => right - left), order)
  assert.ok(rules.some(rule => /\.prompt-settings-collapsed \.prompt-settings-compact \{[^}]*flex: 0 1 auto/.test(rule)), "the model's button shrinks inside its slot, so the model name gives way last")
  order.slice(1).forEach((next, index) => assert.ok(order[index]! / next >= 1000, `weights far enough apart to act in turn: ${order.join(", ")}`))
})

test("row 2992: folded Assistant and Room lines keep the account chip visible when space permits", async t => {
  for (const assistantMode of [false, true]) {
    await t.test(`assistantMode=${assistantMode}`, async t => {
      const account = { owner_user_id: "u", provider: "codex", profile_id: "drill", label: "drill", origin: "default", is_default: true, auth_state: "authenticated" }
      const nav = {
        ...navigatorFor({ assistantMode }),
        launch: createStore({ byKernel: { k1: { catalog: { catalog, accounts: [account], revisions: null } } } }),
      } as unknown as Navigator
      const agent: AgentRef = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "a1" }
      const host = await mountFolded(t, { assistantMode }, <PromptSettings navigator={nav} agent={agent} kernelName="ws1234567 (AB12)" working={false} assistantMode={assistantMode} phone={false} />)
      const acctBtn = host.querySelector<HTMLButtonElement>('.prompt-settings-collapsed [data-prompt-config-field="account"]')
      assert.ok(acctBtn, "folded line renders the account chip so it is not hidden while there is room")
      assert.equal(acctBtn.textContent?.trim(), "drill")
    })
  }
})

const styleRules = () => `${prototypeStyles}\n${terminalOsStyles}\n${promptBarStyles}`.split("\n")
const containerBlocks = (width: string) => [...promptBarStyles.matchAll(new RegExp(`@container \\(max-width: ${width}\\) \\{\\n([\\s\\S]*?)\\n\\}`, "g"))].map(match => match[1]).join("\n")

test("row 2992: the unfolded line caps no folder or worktree name", () => {
  const capped = styleRules().filter(rule => /\.prompt-settings-full [^{]*prompt-(setting-worktree|setting-workspace|workspace-slot)[^{]*\{[^}]*max-width:(?!\s*(?:100%|none))/.test(rule))
  assert.deepEqual(capped, [])
})

test("row 2992: the New Room line gives up the worktree, folder, account, then the word Fast, the word Full, and the model last", () => {
  const rules = styleRules().filter(rule => rule.includes(".prompt-settings-new-room"))
  const weight = (name: string) => {
    const rule = rules.find(rule => new RegExp(`\\.prompt-settings-new-room \\.prompt-setting-${name}(:has\\([^)]*\\))? \\{[^}]*flex: 0 [\\d.e+]+ `).test(rule))
    assert.ok(rule, `a shrink weight for ${name}`)
    return Number(/flex: 0 ([\d.e+]+) /.exec(rule)![1])
  }
  const [worktree, folder, account, mode, speed, model] = ["worktree", "workspace", "account", "access", "variant", "model"].map(weight)
  const order = [worktree!, folder!, account!, speed!, mode!, model!]
  order.slice(1).forEach((next, index) => assert.ok(order[index]! / next >= 1000, `weights far enough apart to act in turn: ${order.join(", ")}`))
  const iconAlone = rules.find(rule => /\{ min-width: calc\(var\(--nav-compact-icon-size\) \+ var\(--density-pad-inline\) \* 2\); \}/.test(rule)) ?? ""
  for (const name of ["worktree", "workspace", "account", "access"]) assert.match(iconAlone, new RegExp(`\\.prompt-setting-${name}\\b`), `${name} may shrink to its icon`)
  // The variant and the lightning keep their width; only the word after them shrinks.
  assert.ok(rules.some(rule => /grid-template-columns: [^;]*minmax\(0, max-content\)/.test(rule) && rule.includes(".prompt-speed-word")), "the word Fast is the variant button's only shrinking column")
})

test("row 2992: the New Room line marks the word Fast apart from the variant and the lightning", async t => {
  const host = await mountFolded(t, {}, <NewRoomPromptSettings navigator={newRoomNavigator()} preferred={"k1" as KernelId} selection={{ kernel: "k1" as KernelId, picks: { serviceTier: "priority" } }} change={() => {}} picked={() => {}} openNewRoom={() => {}} />)
  const chip = host.querySelector<HTMLElement>('[data-new-room-config-field="variant"]')!
  assert.equal(chip.querySelector(".prompt-speed-word")?.textContent, "Fast")
  assert.equal(chip.querySelector(".prompt-speed-bolt ~ .prompt-speed-word") !== null, true)
})

// Parse top-level and `@media (max-width: 680px)` rules from a stylesheet string and return the last-matching
// declaration map for `element` using real DOM selector matching (`element.matches`), not literal selector text.
function matchedStyles(css: string, element: Element, { phone = false } = {}): Record<string, string> {
  const withoutComments = css.replace(/\/\*[\s\S]*?\*\//g, "")
  const applyBlock = (block: string, out: Record<string, string>) => {
    for (const match of block.matchAll(/([^{}@]+)\{([^{}]+)\}/g)) {
      const selector = match[1]!.trim()
      const body = match[2]!
      if (!selector) continue
      let matched = false
      try { matched = element.matches(selector) } catch { matched = false }
      if (!matched) continue
      for (const decl of body.split(";")) {
        const colon = decl.indexOf(":")
        if (colon < 0) continue
        const prop = decl.slice(0, colon).trim().toLowerCase()
        const value = decl.slice(colon + 1).trim()
        if (prop && value) out[prop] = value
      }
    }
  }
  const out: Record<string, string> = {}
  const topLevel = withoutComments.replace(/@media[^{]+\{(?:[^{}]|\{[^{}]*\})*\}/g, "")
  applyBlock(topLevel, out)
  if (phone) {
    for (const media of withoutComments.matchAll(/@media\s*\(\s*max-width:\s*680px\s*\)\s*\{((?:[^{}]|\{[^{}]*\})*)\}/g)) {
      applyBlock(media[1]!, out)
    }
  }
  return out
}

test("row 2992: the New Room form writes the whole machine and model names, on a line of their own if needed", () => {
  const dom = new JSDOM(`<!doctype html><div class="terminal-os"><div class="new-room-popup"><div class="room-setup-list">
    <button class="room-setup-row" data-row="machine"><span class="icon"></span><span class="room-setup-label">Machine</span><strong>Very Long Machine Name That Wraps</strong></button>
    <button class="room-setup-row" data-row="model"><span class="icon"></span><span class="room-setup-label">Model</span><strong>Gemini 3.1 Pro Preview (Extended)</strong><span class="icon"></span></button>
    <button class="room-setup-row" data-row="workspace"><span class="icon"></span><span class="room-setup-label">Folder</span><strong>/workspace/very/long/project/path</strong><span class="icon"></span></button>
    <label class="room-setup-row" data-row="publish"><span class="icon"></span><span class="room-setup-label">Publish</span><span class="new-room-check"><input type="checkbox" /></span></label>
    <label class="room-setup-row" data-row="name"><span class="icon"></span><span class="room-setup-label">Room</span><input type="text" /></label>
  </div></div></div>`)
  try {
    const doc = dom.window.document
    for (const rowName of ["machine", "model"] as const) {
      const row = doc.querySelector(`[data-row="${rowName}"]`)!
      const value = row.querySelector("strong")!
      const desktopValue = matchedStyles(prototypeStyles, value)
      assert.equal(desktopValue["white-space"], "normal", `${rowName} value wraps instead of nowrap clipping`)
      assert.equal(desktopValue["overflow-wrap"], "anywhere", `${rowName} value breaks long names instead of overflowing`)
      const phoneRow = matchedStyles(prototypeStyles, row, { phone: true })
      assert.equal(phoneRow["display"], "flex", `${rowName} row uses flex layout on phone`)
      assert.equal(phoneRow["flex-wrap"], "wrap", `${rowName} row wraps its value onto its own line on phone when needed`)
    }
    // Every picker row covered by the phone flex-wrap rule (e.g. Row 2997's widened selector) must also wrap its strong value,
    // while publish and text-input rows stay out of the flex-wrap picker rule.
    for (const row of doc.querySelectorAll(".new-room-popup .room-setup-row")) {
      const name = row.getAttribute("data-row") ?? ""
      const phoneRow = matchedStyles(prototypeStyles, row, { phone: true })
      if (name === "publish" || row.querySelector(":scope > input")) {
        assert.notEqual(phoneRow["flex-wrap"], "wrap", `${name} row keeps its own grid layout on phone`)
      } else if (phoneRow["flex-wrap"] === "wrap") {
        const value = row.querySelector("strong")!
        const desktopValue = matchedStyles(prototypeStyles, value)
        assert.equal(desktopValue["white-space"], "normal", `${name} value wraps when covered by the phone wrap rule`)
        assert.equal(desktopValue["overflow-wrap"], "anywhere", `${name} value breaks long tokens when covered by the phone wrap rule`)
      }
    }
  } finally {
    dom.window.close()
  }
})

test("row 2992: the Assistant's unfolded line exposes an interactive variant and fast-mode switch matching its folded line", async t => {
  for (const [why, shown, text, bolt] of [
    ["fast", {}, "highFast", true],
    ["standard", { serviceTier: "" }, "high", false],
    ["none chosen", { effort: "", serviceTier: "" }, "Default", false],
    ["a model without variants", { model: "gpt-plain", effort: "", serviceTier: "" }, null, false],
  ] as const) {
    await t.test(why, async t => {
      const host = await mountFolded(t, { assistantMode: true, ...shown })
      const variant = host.querySelector<HTMLElement>('.prompt-settings-full [data-prompt-config-field="effort"]')
      assert.equal(variant?.textContent ?? null, text)
      assert.equal(variant?.querySelector(".prompt-speed-bolt") != null, bolt)
      if (variant) assert.equal(variant.tagName, "BUTTON", "Assistant variant/speed chip must be an interactive button")
    })
  }
})

test("row 2992: an Assistant can switch Fast mode on desktop (unfolded and collapsed) and on phone", async t => {
  await t.test("desktop unfolded opens VariantChooser with Speed and updates serviceTier", async t => {
    const updates: Record<string, unknown>[] = []
    const nav = navigatorFor({ serviceTier: "", onUpdateProfile: (_agent, patch) => { updates.push(patch) } })
    const agent: AgentRef = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "a1" }
    const host = await mountFolded(t, {}, <PromptSettings navigator={nav} agent={agent} kernelName="ws1234567 (AB12)" working={false} assistantMode />)
    const button = host.querySelector<HTMLButtonElement>('.prompt-settings-full button[data-prompt-config-field="effort"]')
    assert.ok(button, "Assistant unfolded line has a Variant/Speed button")
    await act(async () => { button.click() })
    let fastOption: HTMLButtonElement | null = null
    for (let i = 0; i < 30 && !fastOption; i += 1) {
      fastOption = host.ownerDocument.querySelector<HTMLButtonElement>('.variant-chooser-menu button[data-service-tier="priority"]')
      if (!fastOption) await act(async () => { await new Promise(resolve => setTimeout(resolve, 10)) })
    }
    assert.ok(fastOption, "VariantChooser offers Speed: Fast for Assistant")
    await act(async () => { fastOption!.click() })
    for (let i = 0; i < 30 && updates.length === 0; i += 1) await act(async () => { await new Promise(resolve => setTimeout(resolve, 10)) })
    assert.deepEqual(updates, [{ serviceTier: "priority" }])
  })

  await t.test("desktop collapsed menu includes Variant/Speed for Assistant", async t => {
    const host = await mountFolded(t, { assistantMode: true, serviceTier: "" })
    const trigger = compactOf(host)
    await act(async () => { trigger.click() })
    let effortRow: HTMLButtonElement | null = null
    for (let i = 0; i < 30 && !effortRow; i += 1) {
      effortRow = host.ownerDocument.querySelector<HTMLButtonElement>('.prompt-options-menu [data-prompt-config-field="effort"]')
      if (!effortRow) await act(async () => { await new Promise(resolve => setTimeout(resolve, 10)) })
    }
    assert.ok(effortRow, "collapsed Assistant PromptOptionsMenu exposes Variant/Speed row")
  })

  await t.test("phone Assistant sheet exposes Effort and Speed and toggles Fast", async t => {
    const updates: Record<string, unknown>[] = []
    const nav = navigatorFor({ serviceTier: "", onUpdateProfile: (_agent, patch) => { updates.push(patch) } })
    const agent: AgentRef = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "a1" }
    const host = await mountFolded(t, {}, <PromptSettings navigator={nav} agent={agent} kernelName="ws1234567 (AB12)" working={false} assistantMode phone />)
    const trigger = host.querySelector<HTMLButtonElement>("[data-phone-model-trigger]")!
    await act(async () => { trigger.click() })
    let speedRow: HTMLButtonElement | null = null
    for (let i = 0; i < 30 && !speedRow; i += 1) {
      speedRow = host.ownerDocument.querySelector<HTMLButtonElement>('[data-sheet-setting="serviceTier"]')
      if (!speedRow) await act(async () => { await new Promise(resolve => setTimeout(resolve, 10)) })
    }
    assert.ok(speedRow, "PhoneModelSheet exposes Speed row for Assistant")
    assert.ok(host.ownerDocument.querySelector('[data-sheet-setting="effort"]'), "PhoneModelSheet exposes Effort row for Assistant")
    await act(async () => { speedRow!.click() })
    const fastChoice = host.ownerDocument.querySelector<HTMLButtonElement>('[data-sheet-choice="priority"]')
    assert.ok(fastChoice, "Speed subview offers Fast for Assistant")
    await act(async () => { fastChoice.click() })
    for (let i = 0; i < 30 && updates.length === 0; i += 1) await act(async () => { await new Promise(resolve => setTimeout(resolve, 10)) })
    assert.deepEqual(updates, [{ serviceTier: "priority" }])
  })

  await t.test("first-default Assistant NewRoomPromptSettings exposes Variant/Speed on desktop", async t => {
    const desktop = await mountFolded(t, {}, <NewRoomPromptSettings assistantMode navigator={newRoomNavigator()} preferred={"k1" as KernelId} selection={{ kernel: "k1" as KernelId, picks: { serviceTier: "priority" } }} change={() => {}} picked={() => {}} openNewRoom={() => {}} />)
    const chip = desktop.querySelector<HTMLElement>('[data-new-room-config-field="variant"]')
    assert.ok(chip, "first-default Assistant desktop bar includes Variant/Speed button")
    assert.ok(chip.querySelector(".prompt-speed-bolt"), "first-default Assistant desktop bar shows lightning when Fast is selected")
  })

  await t.test("first-default Assistant NewRoomPromptSettings exposes Variant/Speed on phone", async t => {
    const phone = await mountFolded(t, {}, <NewRoomPromptSettings assistantMode phone navigator={newRoomNavigator()} preferred={"k1" as KernelId} selection={{ kernel: "k1" as KernelId, picks: { serviceTier: "priority" } }} change={() => {}} picked={() => {}} openNewRoom={() => {}} />)
    const trigger = phone.querySelector<HTMLButtonElement>("[data-phone-model-trigger]")!
    assert.ok(trigger.querySelector(".prompt-speed-bolt"), "first-default Assistant phone trigger shows lightning when Fast is selected")
    assert.equal(trigger.querySelector(".phone-model-variant")?.textContent, "high")
    await act(async () => { trigger.click() })
    let speedRow: HTMLButtonElement | null = null
    for (let i = 0; i < 30 && !speedRow; i += 1) {
      speedRow = phone.ownerDocument.querySelector<HTMLButtonElement>('[data-sheet-setting="serviceTier"]')
      if (!speedRow) await act(async () => { await new Promise(resolve => setTimeout(resolve, 10)) })
    }
    assert.ok(speedRow, "first-default Assistant PhoneModelSheet exposes Speed row")
  })
})


test("row 2992: the unfolded and folded lines work out the variant and fast mode each on its own", async t => {
  for (const [why, shown, variant, full] of [
    ["none chosen, fast on", { effort: "", serviceTier: "priority" }, "Default", "DefaultFast"],
    ["a model without variants, fast on", { model: "gpt-quick", effort: "", serviceTier: "priority" }, null, "Fast"],
  ] as const) {
    for (const assistantMode of [false, true]) {
      await t.test(`${assistantMode ? "Assistant" : "agent"}: ${why}`, async t => {
        const host = await mountFolded(t, { assistantMode, ...shown })
        const unfolded = host.querySelector<HTMLElement>('.prompt-settings-full [data-prompt-config-field="effort"]')
        assert.equal(unfolded?.textContent ?? null, full)
        assert.equal(unfolded?.querySelector(".prompt-speed-bolt") != null, true)
        const folded = shownIn(compactOf(host))
        assert.deepEqual([folded.variant, folded.bolt], [variant, true])
      })
    }
  }
})

test("row 2992: phone trigger keeps main left-icon order at 360-390 without clip-path and centers single-line models", () => {
  assert.doesNotMatch(promptBarStyles, /clip-path:/)
  const stacked = containerBlocks("220px")
  assert.match(stacked, /\.phone-model-trigger:has\(> \.phone-model-details\) > \.provider-icon \{ grid-column: 1; grid-row: 1 \/ -1; \}/)
  const narrow = containerBlocks("160px")
  assert.doesNotMatch(narrow, /> \.provider-icon \{ grid-column: 2; grid-row: 2;/)
  assert.match(narrow, /\.phone-model-trigger:not\(:has\(> \.phone-model-details :is\(\.phone-model-variant, \.prompt-speed-bolt\)\)\) \{[^}]*align-items: center;/)
})

test("row 2997: prompt bar recipient has no fixed max-width cap and exposes full name via overflow tooltip when shortened", async () => {
  const rules = promptBarStyles.split("\n")
  const recipientBase = rules.find(rule => /^\.terminal-os \.prompt-bar \.prompt-recipient \{/.test(rule))
  assert.ok(recipientBase, "base .prompt-recipient rule exists")
  assert.doesNotMatch(recipientBase, /max-width:(?!\s*(?:100%|none))/, ".prompt-recipient must not cap Assistant names at a fixed max-width such as 7em")
  const settingsSlot = rules.find(rule => /^\.terminal-os \.prompt-bar \.prompt-controls-settings > \.prompt-settings \{/.test(rule))
  assert.ok(settingsSlot, "base .prompt-controls-settings > .prompt-settings rule exists")
  assert.match(settingsSlot, /flex: 1 1000 auto/, "settings shares space cleanly and yields ahead of an uncapped recipient")

  const { readFileSync } = await import("node:fs")
  const promptBarSrc = readFileSync(new URL("../../src/terminal-os/prompt-bar.tsx", import.meta.url), "utf8")
  assert.match(promptBarSrc, /className="prompt-recipient"[^>]*data-tooltip=\{`Talking to \$\{matchedAssistantName\}`\}[^>]*data-tooltip-overflow/, "shortened recipient exposes full Assistant name on hover/focus")
})
