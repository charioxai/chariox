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
    },
  }],
}

interface Shown { readonly model?: string; readonly effort?: string; readonly serviceTier?: string; readonly supported?: boolean; readonly assistantMode?: boolean; readonly phone?: boolean }

function navigatorFor({ model = "gpt-fast", effort = "high", serviceTier = "priority", supported = true }: Shown): Navigator {
  const config = { provider: "codex", accountProfile: "default", model, effort, serviceTier, mode: "build", permission: "yolo", worktree: "", workspaceId: "" }
  const empty = createStore(new Map())
  return {
    launch: createStore({ byKernel: { k1: { catalog: { catalog, accounts: null, revisions: null } } } }),
    kernels: createStore({ byId: { k1: { id: "k1", name: "ns3042610 (20A7)", link: { state: "ready", protocol: 9999 }, connectivity: { state: "connected", protocol: supported ? 9999 : 1 } } }, order: ["k1"] }),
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
    root.render(line ?? <PromptSettings navigator={navigatorFor(shown)} agent={agent} kernelName="ns3042610 (20A7)" working={false} assistantMode={shown.assistantMode ?? false} phone={shown.phone ?? false} />)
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
  assert.match(blocks("120px"), /\.prompt-recipient \{ display: none; \}/)
  // A desktop row keeps the machine's code whole and drops the rest of its name.
  assert.match(blocks("308px"), /\.prompt-settings-collapsed \.machine-name-base \{ display: none; \}/)
  assert.match(blocks("308px"), /\.prompt-setting-kernel:has\(\.machine-name-split\) \{ min-width: max-content; \}/)
})

test("row 2992: no fixed width cuts a machine, folder, worktree or model name while the row has room", () => {
  const rules = `${prototypeStyles}\n${terminalOsStyles}\n${promptBarStyles}`.split("\n")
  const capped = rules.filter(rule => /max-width:(?!\s*(?:100%|none))/.test(rule) && (
    /\.prompt-settings-collapsed /.test(rule)
    || /\.prompt-settings-full \.prompt-setting-kernel/.test(rule)
    || /\.prompt-settings-new-room \.prompt-setting-model/.test(rule)
  ))
  assert.deepEqual(capped, [])
  // Names give way one after another: worktree, folder, machine, the model last.
  const weight = (selector: RegExp) => {
    const rule = rules.find(rule => selector.test(rule) && /flex:\s*0 [\d.e+]+ /.test(rule))
    assert.ok(rule, `a shrink weight for ${selector}`)
    return Number(/flex:\s*0 ([\d.e+]+) /.exec(rule)![1])
  }
  const order = [/\.prompt-settings-collapsed \.prompt-setting-worktree/, /\.prompt-settings-collapsed \.prompt-workspace-slot \{/, /\.prompt-settings-collapsed \.prompt-setting-kernel/, /\.prompt-settings-collapsed > \.prompt-compact-slot/].map(weight)
  assert.deepEqual([...order].sort((left, right) => right - left), order)
  assert.ok(rules.some(rule => /\.prompt-settings-collapsed \.prompt-settings-compact \{[^}]*flex: 0 1 auto/.test(rule)), "the model's button shrinks inside its slot, so the model name gives way last")
  order.slice(1).forEach((next, index) => assert.ok(order[index]! / next >= 1000, `weights far enough apart to act in turn: ${order.join(", ")}`))
})
