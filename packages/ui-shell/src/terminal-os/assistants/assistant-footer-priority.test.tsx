// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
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

test("row 3055: Assistants footer prioritizes assistant name over machine name so machine shrinks first and assistant name shrinks last", async t => {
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
        kernels={kernels}
        assistants={[assistant]}
        selectedKey={assistantKey(assistant)}
        focused
        onSelect={() => {}}
        onCreate={() => {}}
        onSetDefault={() => {}}
        sessionFor={() => null}
      />,
    )
  })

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
  const phoneMediaStart = assistantsStyles.indexOf("@media (max-width: 700px)")
  assert.notEqual(phoneMediaStart, -1, "defines a phone @media (max-width: 700px) block")
  const openBrace = assistantsStyles.indexOf("{", phoneMediaStart)
  let depth = 0
  let closeBrace = -1
  for (let i = openBrace; i < assistantsStyles.length; i += 1) {
    if (assistantsStyles[i] === "{") depth += 1
    else if (assistantsStyles[i] === "}") {
      depth -= 1
      if (depth === 0) { closeBrace = i; break }
    }
  }
  assert.notEqual(closeBrace, -1, "closes the phone @media (max-width: 700px) block")
  const phoneMediaBlock = assistantsStyles.slice(openBrace + 1, closeBrace)
  assert.match(
    phoneMediaBlock,
    /\.assistants-window\s*\{[^}]*padding-bottom:\s*var\(--phone-prompt-reserve/,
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
