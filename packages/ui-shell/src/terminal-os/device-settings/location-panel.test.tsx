// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createDataStore, deviceLocationResource, type Navigator } from "@chariox/terminal-domain"
import { ActionNoticeProvider, DataProvider } from "../data/data-context.js"
import { id } from "../shell-test-support.js"
import { terminalOsStyles } from "../styles.js"
import { LocationPanel } from "./location-panel.js"

async function renderLocation(t: TestContext, inUse = false) {
  const locationState = {
    enabled: true,
    allow_agents: true,
    in_use: inUse,
    actor: inUse ? "Assistant" : null,
    tracking: inUse,
    interval_s: inUse ? 60 : null,
    issue: null,
  }
  const navigator = {
    watchKernelResource: (_kernelId: unknown, resource: unknown, _params: unknown, _options: unknown, onValue: (value: unknown) => void) => {
      if (resource === deviceLocationResource) onValue(locationState)
      return () => {}
    },
    requestKernel: async () => ({}),
  } as unknown as Navigator

  const data = createDataStore({ principal: "user-1", persistence: null })
  data.put(deviceLocationResource, id("k1"), undefined, locationState)
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  await act(async () => root.render(
    <DataProvider store={data}>
      <ActionNoticeProvider notify={() => {}}>
        <LocationPanel navigator={navigator} kernelId={id("k1")} unavailableReason={null} />
      </ActionNoticeProvider>
    </DataProvider>,
  ))
  return host
}

test("Settings > Location rows wrap helper descriptions instead of truncating them with ellipsis", async t => {
  const host = await renderLocation(t, true)
  const rows = [...host.querySelectorAll<HTMLElement>("[data-device-panel='location'] .settings-kernel")]
  assert.equal(rows.length, 3, "Location toggle, Allow agents toggle, and active Location in use row")
  for (const row of rows) {
    assert.ok(
      row.classList.contains("settings-row-wraps"),
      `row "${row.textContent?.slice(0, 40)}" must carry settings-row-wraps so descriptions wrap instead of cutting off`,
    )
  }
  assert.match(terminalOsStyles, /\.settings-kernel\.settings-row-wraps \.kernel-choice-name > small \{[^}]*white-space:\s*normal/)
})
