// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { initialShellState } from "@chariox/terminal-os-model"
import type { LinkCarrier, LinkCarriers } from "./link-developer-tool.js"
import { arrangement, mount } from "./shell-test-support.js"
import { shellUiState } from "./ui-actions/shell-ui-state.js"

function fakeCarriers(initial: readonly LinkCarrier[]): LinkCarriers {
  let current = initial
  const listeners = new Set<() => void>()
  return {
    snapshot: () => current,
    subscribe: listener => { listeners.add(listener); return () => listeners.delete(listener) },
    setMode: async (kernelId, mode) => {
      current = current.map(entry => entry.kernelId === kernelId ? { ...entry, mode } : entry)
      for (const listener of listeners) listener()
    },
  }
}

test("row 2117: F8 opens and closes Machine links from an empty desktop without a Room window", async t => {
  const carriers = fakeCarriers([{ kernelId: "k1", carrier: "direct", mode: "auto", detail: "LAN 10.0.0.2" }])
  const shell = await mount(t, { shell: arrangement([]), linkCarriers: carriers })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1041 }) })
  assert.equal(shell.doc.querySelector("[data-link-developer-tool]"), null)

  await shell.press({ key: "F8" })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
  const panel = shell.doc.querySelector("[data-link-developer-tool]")
  assert.ok(panel, "F8 must open Machine links even when no Room window is open or focused")
  assert.match(panel!.textContent ?? "", /Machine links/)
  assert.match(panel!.textContent ?? "", /studio/)
  assert.match(panel!.textContent ?? "", /Direct/)

  await shell.press({ key: "F8" })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })
  assert.equal(shell.doc.querySelector("[data-link-developer-tool]"), null, "a second F8 closes Machine links")
})

test("row 2117: shellUiState includes each machine's link carrier so an agent reads the same view as F8", () => {
  const snapshot = shellUiState({
    state: initialShellState(),
    outline: [{ id: "k1" as never, name: "studio", availability: { listed: true, launchable: true }, connectivity: { state: "connected", protocol: 1041 }, projects: [] }] as never,
    identity: { name: "Linux · Chrome", kind: "desktop" },
    focusedAtMs: 1,
    dock: { kept: [], hidden: false },
    panel: { open: false, pinned: false, width: "compact", shows: null },
    viewport: { width: 1440, height: 900, dpr: 1 },
    theme: "original",
    linkCarriers: [{ kernelId: "k1", carrier: "relay", mode: "auto", detail: "via EU relay" }],
  })
  const machines = snapshot.machines as readonly { readonly id: string; readonly link?: { readonly carrier: string; readonly label: string; readonly mode?: string; readonly detail?: string } }[]
  assert.deepEqual(machines[0]?.link, { carrier: "relay", label: "Relay", mode: "auto", detail: "via EU relay" })
})
