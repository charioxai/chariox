// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { KernelId, Navigator, OwnerViewStatus } from "@chariox/terminal-domain"
import { OwnerViewIndicator } from "./owner-view-indicator.js"

test("OwnerViewIndicator attaches followPromptBar so phone typing state and keyboard inset mirror onto the indicator", async t => {
  const shell = document.createElement("div")
  shell.className = "shell"
  const bar = document.createElement("div")
  bar.className = "prompt-bar"
  const mountHost = document.createElement("div")
  shell.append(mountHost, bar)
  document.body.append(shell)
  const root = createRoot(mountHost)
  t.after(async () => {
    await act(async () => root.unmount())
    shell.remove()
  })

  let pushStatus: ((status: OwnerViewStatus) => void) | null = null
  const navigator = {
    watchKernelResource: (_kernelId: KernelId, _resource: unknown, _params: unknown, _opts: unknown, cb: (value: OwnerViewStatus) => void) => {
      pushStatus = cb
      return () => { pushStatus = null }
    },
    requestKernel: async () => ({}),
  } as unknown as Navigator

  await act(async () => {
    root.render(
      <OwnerViewIndicator
        navigator={navigator}
        kernelIds="k-1"
        principal="person-1"
        host={shell}
        tabIdentity={() => "tab-1"}
      />,
    )
  })
  assert.ok(shell.querySelector(".owner-view-indicator") === null, "no indicator before an agent watches")

  await act(async () => {
    pushStatus?.({ watchers: [{ agentId: "a-1", name: "Helper" }], boundTabId: "tab-1", snapshotWanted: null } as unknown as OwnerViewStatus)
  })
  const indicator = shell.querySelector<HTMLElement>(".owner-view-indicator")
  assert.ok(indicator !== null, "indicator mounts once an agent watches")
  assert.equal(shell.dataset.ownerView, "true", "shell receives data-owner-view='true' while watching")
  assert.equal(indicator.dataset.promptTyping, undefined)

  await act(async () => {
    bar.dataset.phoneTyping = "true"
    bar.style.setProperty("--phone-keyboard-inset", "260px")
    await new Promise(resolve => setTimeout(resolve, 10))
  })
  assert.equal(indicator.dataset.promptTyping, "native", "OwnerViewIndicator mirrors native typing state from .prompt-bar")
  assert.equal(indicator.style.getPropertyValue("--phone-keyboard-inset"), "260px", "OwnerViewIndicator mirrors --phone-keyboard-inset from .prompt-bar")

  await act(async () => {
    bar.dataset.inappKeyboard = "true"
    await new Promise(resolve => setTimeout(resolve, 10))
  })
  assert.equal(indicator.dataset.promptTyping, "inapp", "OwnerViewIndicator mirrors in-app keyboard state from .prompt-bar")

  await act(async () => {
    delete bar.dataset.phoneTyping
    delete bar.dataset.inappKeyboard
    bar.style.removeProperty("--phone-keyboard-inset")
    await new Promise(resolve => setTimeout(resolve, 10))
  })
  assert.equal(indicator.dataset.promptTyping, undefined, "OwnerViewIndicator clears data-prompt-typing when typing ends")
  assert.equal(indicator.style.getPropertyValue("--phone-keyboard-inset"), "", "OwnerViewIndicator clears --phone-keyboard-inset when keyboard closes")

  await act(async () => {
    pushStatus?.({ watchers: [], boundTabId: null, snapshotWanted: null } as unknown as OwnerViewStatus)
  })
  assert.equal(shell.querySelector(".owner-view-indicator"), null, "indicator unmounts immediately once kernel detaches watchers")
  assert.equal(shell.dataset.ownerView, undefined, "shell clears data-owner-view when no agent is watching")
})

test("row 3336: desktop OwnerViewIndicator portals into .system-bar-notice-slot with zero window jump and cleans up when watching ends", async t => {
  const shell = document.createElement("div")
  shell.className = "shell"
  const bar = document.createElement("header")
  bar.className = "system-bar"
  const slot = document.createElement("div")
  slot.className = "system-bar-notice-slot"
  bar.append(slot)
  const mountHost = document.createElement("div")
  shell.append(bar, mountHost)
  document.body.append(shell)
  const root = createRoot(mountHost)
  t.after(async () => {
    await act(async () => root.unmount())
    shell.remove()
  })

  let pushStatus: ((status: OwnerViewStatus) => void) | null = null
  const navigator = {
    watchKernelResource: (_kernelId: KernelId, _resource: unknown, _params: unknown, _opts: unknown, cb: (value: OwnerViewStatus) => void) => {
      pushStatus = cb
      return () => { pushStatus = null }
    },
    requestKernel: async () => ({}),
  } as unknown as Navigator

  await act(async () => {
    root.render(
      <OwnerViewIndicator
        navigator={navigator}
        kernelIds="k-1"
        principal="person-1"
        host={shell}
        tabIdentity={() => "tab-1"}
      />,
    )
  })
  await act(async () => {
    pushStatus?.({ watchers: [{ agentId: "a-1", name: "Scout" }], boundTabId: "tab-1", snapshotWanted: null } as unknown as OwnerViewStatus)
  })
  assert.ok(slot.querySelector(".owner-view-indicator"), "desktop indicator must portal into .system-bar > .system-bar-notice-slot")
  assert.equal(bar.dataset.ownerView, "true", "desktop .system-bar receives data-owner-view='true'")
  assert.equal(shell.dataset.ownerView, undefined, "desktop .shell must not shift windows via data-owner-view")

  await act(async () => {
    pushStatus?.({ watchers: [], boundTabId: null, snapshotWanted: null } as unknown as OwnerViewStatus)
  })
  assert.equal(slot.querySelector(".owner-view-indicator"), null, "desktop indicator unmounts when watchers clear")
  assert.equal(bar.dataset.ownerView, undefined, "desktop .system-bar clears data-owner-view when watchers clear")
})

test("row 3336: two and three watchers render one line with full screen-reader names and one End view button that ends every view", async t => {
  const shell = document.createElement("div")
  shell.className = "shell"
  const bar = document.createElement("header")
  bar.className = "system-bar"
  const slot = document.createElement("div")
  slot.className = "system-bar-notice-slot"
  bar.append(slot)
  const mountHost = document.createElement("div")
  shell.append(bar, mountHost)
  document.body.append(shell)
  const root = createRoot(mountHost)
  t.after(async () => {
    await act(async () => root.unmount())
    shell.remove()
  })

  const statusByKernel = new Map<string, (status: OwnerViewStatus) => void>()
  const endedCalls: Array<{ readonly kernelId: string; readonly agentId: string }> = []
  const navigator = {
    watchKernelResource: (kernelId: KernelId, _resource: unknown, _params: unknown, _opts: unknown, cb: (value: OwnerViewStatus) => void) => {
      statusByKernel.set(kernelId, cb)
      return () => { statusByKernel.delete(kernelId) }
    },
    requestKernel: async (kernelId: KernelId, request: { OwnerView?: { operation?: string; agent_id?: string } }) => {
      if (request.OwnerView?.operation === "end" && request.OwnerView.agent_id) {
        endedCalls.push({ kernelId, agentId: request.OwnerView.agent_id })
        return { OwnerViewStatus: { watchers: [], boundTabId: null, snapshotWanted: null } }
      }
      return {}
    },
  } as unknown as Navigator

  await act(async () => {
    root.render(
      <OwnerViewIndicator
        navigator={navigator}
        kernelIds={"k-1\nk-2"}
        principal="person-1"
        host={shell}
        tabIdentity={() => "tab-1"}
      />,
    )
  })

  // Two watchers (across two kernels): one row, "Scout and Worker are watching", one End view button.
  await act(async () => {
    statusByKernel.get("k-1")?.({ watchers: [{ agentId: "a-1", name: "Scout" }], boundTabId: "tab-1", snapshotWanted: null } as unknown as OwnerViewStatus)
    statusByKernel.get("k-2")?.({ watchers: [{ agentId: "a-2", name: "Worker" }], boundTabId: "tab-1", snapshotWanted: null } as unknown as OwnerViewStatus)
  })
  const indicator2 = slot.querySelector<HTMLElement>(".owner-view-indicator")
  assert.ok(indicator2 !== null, "indicator mounts inside desktop slot for two watchers")
  assert.equal(indicator2.querySelectorAll(":scope > div").length, 1, "two watchers render on one line")
  const status2 = indicator2.querySelector<HTMLElement>("[role='status']")
  assert.equal(status2?.textContent, "Scout and Worker are watching")
  assert.equal(status2?.getAttribute("aria-label"), "Scout and Worker are watching")
  const buttons2 = indicator2.querySelectorAll<HTMLButtonElement>("button")
  assert.equal(buttons2.length, 1, "two watchers share one End view button")
  assert.equal(buttons2[0]!.textContent, "End view")
  assert.equal(buttons2[0]!.getAttribute("aria-label"), "End view for Scout and Worker")

  // Three watchers: one row, "Scout and 2 more are watching", full names in screen-reader labels.
  await act(async () => {
    statusByKernel.get("k-1")?.({
      watchers: [
        { agentId: "a-1", name: "Scout" },
        { agentId: "a-2", name: "Worker" },
      ],
      boundTabId: "tab-1",
      snapshotWanted: null,
    } as unknown as OwnerViewStatus)
    statusByKernel.get("k-2")?.({
      watchers: [{ agentId: "a-3", name: "Helper" }],
      boundTabId: "tab-1",
      snapshotWanted: null,
    } as unknown as OwnerViewStatus)
  })
  const indicator3 = slot.querySelector<HTMLElement>(".owner-view-indicator")
  assert.ok(indicator3 !== null, "indicator stays mounted for three watchers")
  assert.equal(indicator3.querySelectorAll(":scope > div").length, 1, "three watchers render on one line")
  const status3 = indicator3.querySelector<HTMLElement>("[role='status']")
  assert.equal(status3?.textContent, "Scout and 2 more are watching")
  assert.equal(status3?.getAttribute("aria-label"), "Scout, Worker, and Helper are watching")
  const buttons3 = indicator3.querySelectorAll<HTMLButtonElement>("button")
  assert.equal(buttons3.length, 1, "three watchers share one End view button")
  assert.equal(buttons3[0]!.getAttribute("aria-label"), "End view for Scout, Worker, and Helper")

  // Clicking End view ends every active view across every kernel.
  await act(async () => {
    buttons3[0]!.click()
  })
  assert.deepEqual(endedCalls, [
    { kernelId: "k-1", agentId: "a-1" },
    { kernelId: "k-1", agentId: "a-2" },
    { kernelId: "k-2", agentId: "a-3" },
  ])
})
