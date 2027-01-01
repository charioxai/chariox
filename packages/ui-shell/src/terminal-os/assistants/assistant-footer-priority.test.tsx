// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { existsSync } from "node:fs"
import { stylesheet } from "../../styles.js"
import { terminalOsStyles } from "../styles.js"
import { phoneShellStyles } from "../phone-shell-styles.js"
import { act } from "react"
import { createRoot } from "react-dom/client"
import {
  assistantKey,
  createStore,
  type KernelId,
  type Navigator,
  type OutlineKernel,
  type PersonAssistantRow,
} from "@chariox/terminal-domain"
import type { WindowTab } from "@chariox/terminal-os-model"
import { assistantsStyles } from "./assistants-styles.js"
import { AssistantsWindow } from "./assistants-window.js"
import { promptBarStyles } from "../prompt-bar-styles.js"

const kLong = "k-long" as KernelId
const kernels: readonly OutlineKernel[] = [
  {
    id: kLong,
    name: "box-node-d2d69f71a98c4412",
    machineName: "box-node-d2d69f71a98c4412",
    availability: { listed: true, reachable: true, status: "connected" },
    rooms: [],
  } as unknown as OutlineKernel,
]

const assistant: PersonAssistantRow = {
  id: "a-sage",
  kernel_id: kLong,
  machine: "box-node-d2d69f71a98c4412",
  unreachable: false,
  name: "Sage",
  is_default: true,
  default_since_ms: 1_000,
  status: "idle",
  provider: "codex",
  model: "gpt-5",
  account_profile: null,
  last_active_ms: 1_000,
  session_id: null,
  agent_id: null,
}

const stubNavigator = {
  kernels: createStore({ order: [kLong], byId: {} }),
  launch: createStore({ byKernel: {} }),
  stops: { turns: createStore([]) },
  prompts: {
    creationIssues: createStore({}),
    pending: createStore([]),
    failures: createStore([]),
    settingRefusals: createStore([]),
    shown: () => {},
    dismissFailure: () => {},
  },
  openRoom: () => { throw new Error("unexpected openRoom") },
} as unknown as Navigator

const tab: WindowTab = {
  id: "t-asst-footer",
  kind: "feature",
  feature: { id: "assistants" },
  title: "Assistants",
}

async function mountAssistant(t: TestContext, name: string, machine = assistant.machine) {
  const prevRaf = window.requestAnimationFrame
  const prevCaf = window.cancelAnimationFrame
  window.requestAnimationFrame = cb => Number(setTimeout(() => cb(Date.now()), 0))
  window.cancelAnimationFrame = id => clearTimeout(id)
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    window.requestAnimationFrame = prevRaf
    window.cancelAnimationFrame = prevCaf
  })

  await act(async () => {
    root.render(
      <AssistantsWindow
        tab={tab}
        navigator={stubNavigator}
        kernels={kernels.map(kernel => ({ ...kernel, name: machine, machineName: machine }))}
        assistants={[{ ...assistant, name, machine }]}
        selectedKey={assistantKey(assistant)}
        focused
        onSelect={() => {}}
        onCreate={() => {}}
        onSetDefault={() => {}}
        onClearDefault={() => {}}
        onRename={() => {}}
        onDelete={() => {}}
        sessionFor={() => null}
      />,
    )
  })

  return host
}

const chromePath = [process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"].find(path => path && existsSync(path))

test("3055: the default assistant and machine remain readable beside the phone footer actions", { skip: chromePath ? false : "No local browser installed" }, async t => {
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ executablePath: chromePath, args: ["--no-sandbox"] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true })
  const styles = [stylesheet, terminalOsStyles, phoneShellStyles, assistantsStyles].join("\n")
  const longName = "Principal Architecture Reviewer"
  for (const [name, machine] of [["abcd", assistant.machine], [longName, assistant.machine], [longName, "Mac"]] as const) {
    const host = await mountAssistant(t, name, machine)
    await page.setContent(`<!doctype html><meta name="viewport" content="width=device-width,initial-scale=1">
      <style>${styles} body { margin: 0; }</style>
      <div class="terminal-os" data-compact="true"><div class="shell variant-a" data-phone-window="true">
        <div class="desktop"><div class="window-frame" style="width:100vw;height:100dvh">${host.innerHTML}</div></div>
      </div></div>`)
    const footer = page.locator("[data-assistants-footer]")
    const identity = await footer.evaluate(el => {
      const field = (selector: string) => {
        const value = el.querySelector<HTMLElement>(selector + " .room-footer-value")!
        return { width: value.clientWidth, full: value.scrollWidth, text: value.textContent }
      }
      const group = el.querySelector(".assistants-footer-identity")!
      const machineValue = group.querySelector("[data-assistant-footer-machine] .room-footer-value")!
      const unused = group.getBoundingClientRect().right - machineValue.getBoundingClientRect().right
      return { unused, width: el.clientWidth, assistant: field("[data-assistant-footer-name]"), machine: field("[data-assistant-footer-machine]"), overflow: el.scrollWidth - el.clientWidth }
    })
    assert.equal(identity.width, 390, "footer spans the phone window")
    assert.equal(identity.assistant.text, name)
    if (name === "abcd") assert.ok(identity.assistant.width > 0 && identity.assistant.width >= identity.assistant.full, "abcd must fit in full")
    else assert.ok(identity.assistant.width > 0)
    assert.equal(identity.machine.text, machine)
    if (machine === "Mac") {
      assert.equal(identity.machine.width, identity.machine.full)
      assert.ok(identity.assistant.width >= identity.assistant.full || identity.unused <= 1, "a clipped assistant must use the space left by a short machine name")
    } else assert.ok(identity.machine.width >= 48, "the beginning of the machine name must be visible")
    assert.equal(identity.overflow, 0)
    for (const action of ["clear-default-assistant", "rename-assistant", "delete-assistant"]) {
      const box = await footer.locator(`[data-action="${action}"]`).boundingBox()
      assert.ok(box && box.width >= 44 && box.height >= 44 && box.x >= 0 && box.x + box.width <= 390, action)
    }
  }
})

test("row 3055: Assistants footer prioritizes assistant name over machine name so machine shrinks first and assistant name shrinks last", async t => {
  const host = await mountAssistant(t, "Sage")
  const footer = host.querySelector<HTMLElement>("[data-assistants-footer]")
  assert.ok(footer, "renders assistants footer")
  const identity = footer.querySelector<HTMLElement>(".assistants-footer-identity")
  assert.ok(identity, "groups assistant name and machine into .assistants-footer-identity")
  const nameField = identity.querySelector<HTMLElement>("[data-assistant-footer-name]")
  const machineField = identity.querySelector<HTMLElement>("[data-assistant-footer-machine]")
  assert.ok(nameField, "assistant name field sits inside .assistants-footer-identity")
  assert.ok(machineField, "machine field sits inside .assistants-footer-identity")
  assert.equal(nameField.querySelector(".room-footer-value")?.textContent, "Sage")
  assert.equal(machineField.querySelector(".room-footer-value")?.textContent, "box-node-d2d69f71a98c4412")

  assert.match(
    assistantsStyles,
    /\.assistants-footer-identity\s*\{[^}]*display:\s*grid[^}]*grid-template-columns:\s*minmax\(0,\s*max-content\)\s+minmax\(0,\s*1fr\)/,
    "assistant name track uses minmax(0, max-content) and machine track uses minmax(0, 1fr) so machine shrinks first",
  )
  assert.match(
    assistantsStyles,
    /\.assistants-footer-meta\s*\{[^}]*flex:\s*0\s+0\s+auto[^}]*white-space:\s*nowrap/,
    "footer actions stay single-line and do not wrap or collapse",
  )
  assert.match(
    assistantsStyles,
    /@container\s+assistant-footer-machine\s*\(max-width:/,
    "hides clipped machine dot/fragment cleanly once machine shrinks past minimum readable width",
  )
  assert.match(
    assistantsStyles,
    /@media\s*\(max-width:\s*700px\)\s*\{[^}]*\.assistants-window\s*\{[^}]*padding-bottom:\s*var\(--phone-prompt-reserve/,
    "reserves phone prompt bar height below .assistants-window so the Assistants footer sits visible above the floating prompt bar on phones",
  )
})

test("row 3055 follow-up: Prompt bar assistant name is uncapped, machine shrinks first, and baselines align", () => {
  // Point 1: .prompt-recipient must NOT have a fixed max-width cap (e.g. 7em) cutting the assistant name when the bar has free space,
  // and .prompt-settings must shrink ahead of .prompt-recipient (matching the Assistants footer order: machine yields before assistant name).
  const recipientLine = promptBarStyles.split("\n").find(l => l.includes(".prompt-bar .prompt-recipient {")) ?? ""
  assert.ok(recipientLine.length > 0, "prompt-recipient base rule exists")
  assert.doesNotMatch(recipientLine, /max-width:/, "prompt-recipient must not have a fixed max-width cutting names in a wide prompt bar")
  const settingsSlotLine = promptBarStyles.split("\n").find(l => l.includes(".prompt-controls-settings > .prompt-settings {")) ?? ""
  assert.match(settingsSlotLine, /flex:\s*1\s+1000\s+auto/, "prompt-settings shrinks before prompt-recipient so machine gives way first")

  // Point 2: .prompt-fit and .machine-name-split must use inherited line-height / 1lh instead of hardcoded 1.4em so the machine name does not sit 1px higher.
  const fitLine = promptBarStyles.split("\n").find(l => /\.prompt-setting.*\.prompt-fit \{/.test(l)) ?? ""
  const splitLine = promptBarStyles.split("\n").find(l => /\.prompt-setting-kernel.*\.machine-name-split \{/.test(l)) ?? ""
  assert.match(fitLine, /height:\s*1lh;\s*line-height:\s*inherit;/, "prompt-fit matches sibling line-height via 1lh")
  assert.match(splitLine, /height:\s*1lh;\s*line-height:\s*inherit;/, "machine-name-split matches sibling line-height via 1lh")
})
