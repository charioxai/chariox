// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { AgentSettingRows, ReadOnlySettingRows } from "./agent-setting-rows.js"
import { prototypeStyles } from "./prototype-styles.js"

test("Row 2485: AgentSettingRows and ReadOnlySettingRows wrap values in .agent-option-value matching the truncation rule", async () => {
  const host = document.createElement("div")
  host.className = "terminal-os"
  document.body.appendChild(host)
  const root = createRoot(host)
  const settings = {
    config: { provider: "opencode", accountProfile: "opencode-1", model: "opencode/big-pickle", effort: "default", mode: "build", permission: "yolo" },
    launch: null,
    supportsServiceTier: false,
    open: null,
    label: (field: string) => field === "account" ? "Free model · no sign-in needed" : field,
    afterTurn: () => false,
    show: () => {},
  } as unknown as Parameters<typeof AgentSettingRows>[0]["settings"]

  try {
    await act(async () => {
      root.render(
        <>
          <div className="agent-option-list"><AgentSettingRows settings={settings} menu /></div>
          <div className="agent-option-list"><ReadOnlySettingRows settings={{ provider: "opencode", model: "opencode/big-pickle", effort: "default", mode: "build", permission: "yolo" }} /></div>
        </>,
      )
    })
    const accountVal = host.querySelector<HTMLElement>('[data-agent-config-field="account"] strong > .agent-option-value')
    assert.ok(accountVal, "Account row renders value inside strong > .agent-option-value")
    assert.equal(accountVal.textContent, "Free model · no sign-in needed")

    const valueSelector = prototypeStyles.match(/^(\.terminal-os \.agent-option-row strong > \.agent-option-value) \{[^}]*text-overflow:\s*ellipsis/m)?.[1]
    assert.ok(valueSelector, "prototypeStyles defines ellipsis truncation selector for .agent-option-value")
    assert.equal(accountVal.matches(valueSelector), true, "rendered Account value matches the truncation selector")

    const readOnlyVal = host.querySelector<HTMLElement>('[aria-disabled="true"][data-agent-config-field="model"] strong > .agent-option-value')
    assert.ok(readOnlyVal && readOnlyVal.matches(valueSelector), "ReadOnlySettingRows value also matches the truncation selector")
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
  }
})
