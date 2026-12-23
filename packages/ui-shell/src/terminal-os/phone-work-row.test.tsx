// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createStore, type KernelId, type Navigator, type RoomBanner } from "@chariox/terminal-domain"
import { phoneWorkSheetStyles } from "./phone-work-sheet-styles.js"
import { RoomWork } from "./room-work.js"

function stubNavigator(): Navigator {
  const emptyList = createStore<readonly never[]>([])
  const emptyRecord = createStore<Record<string, never>>({})
  return {
    kernels: createStore({ order: [], byId: {} }),
    prompts: {
      queueChanges: emptyList,
      sendQueued: async () => {},
      cancelQueued: async () => {},
      updateQueued: async () => {},
    },
    remoteJobs: {
      processes: emptyRecord,
    },
    requestKernel: async () => ({}),
  } as unknown as Navigator
}

function setCompactViewport(compact: boolean): () => void {
  const view = document.defaultView!
  const previous = view.matchMedia
  view.matchMedia = ((query: string) => ({
    matches: compact && query.includes("700px"),
    media: query,
    onchange: null,
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia
  return () => { view.matchMedia = previous }
}

const queuedBanner: RoomBanner = {
  id: "queue:p-1",
  label: "Queued",
  text: "Also summarize the failing cases when finished.",
  queuedPromptId: "p-1",
  canSteer: true,
  canCancel: true,
}

test("row 1780: phone queued row shows trailing chevron, 44px touch targets, and left-aligned sheet actions while desktop stays unchanged", async () => {
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  const agent = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "a1" }

  // Phone (390px): queued row button has a trailing chevron and opens the detail sheet with Edit, Steer, and Remove.
  let restore = setCompactViewport(true)
  try {
    await act(async () => {
      root.render(<RoomWork key="phone" navigator={stubNavigator()} agent={agent} name="Writer" banners={[queuedBanner]} />)
    })
    const rowBtn = host.querySelector<HTMLButtonElement>('.pane-work-status button.work-copy[data-action="inspect-work"]')
    assert.ok(rowBtn, "phone queued row renders inspect button")
    assert.ok(rowBtn.querySelector("svg.icon-chevron"), "phone queued row shows trailing chevron press affordance")
    assert.equal(host.querySelector(".pane-work-status .work-actions"), null, "phone queued row keeps actions inside the sheet")

    await act(async () => { rowBtn.click() })
    const detail = document.body.querySelector<HTMLElement>("[data-work-detail]")
    assert.ok(detail, "tapping phone queued row opens detail sheet")
    assert.ok(detail.querySelector('button[data-action="edit-queued-prompt"]'), "sheet renders Edit button")
    assert.ok(detail.querySelector('button[data-action="send-queued-prompt"]'), "sheet renders Steer button")
    assert.ok(detail.querySelector('button[data-action="cancel-queued-prompt"]'), "sheet renders Remove button")
  } finally {
    restore()
  }

  // Desktop (1440px): queued row keeps inline Steer + Remove actions and no trailing chevron.
  restore = setCompactViewport(false)
  try {
    await act(async () => {
      root.render(<RoomWork key="desktop" navigator={stubNavigator()} agent={agent} name="Writer" banners={[queuedBanner]} />)
    })
    const desktopBtn = host.querySelector<HTMLButtonElement>('.pane-work-status button.work-copy[data-action="edit-queued-prompt"]')
    assert.ok(desktopBtn, "desktop queued row keeps direct edit button")
    assert.equal(desktopBtn.querySelector("svg.icon-chevron"), null, "desktop queued row does not add phone chevron")
    assert.ok(host.querySelector('.pane-work-status .work-actions button[data-action="send-queued-prompt"]'), "desktop keeps inline Steer button")
  } finally {
    restore()
    await act(async () => { root.unmount() })
    host.remove()
  }

  // Phone stylesheet rules (<= 700px): >= 44px (--touch-target) row and sheet buttons, plus left-aligned Edit and Steer labels.
  assert.match(phoneWorkSheetStyles, /\.pane-work-status\s*\{[^}]*min-height:\s*var\(--touch-target\);/)
  assert.match(phoneWorkSheetStyles, /\.pane-work-status\s*>\s*\.work-copy[^}]*min-height:\s*var\(--touch-target\);[^}]*justify-content:\s*space-between;/)
  assert.match(phoneWorkSheetStyles, /\[data-work-detail\]\s+\.work-actions\s+button\)\s*\{\s*min-height:\s*var\(--touch-target\);/)
  assert.match(phoneWorkSheetStyles, /\[data-work-detail\]\s+\.work-icon-action\s*\{\s*min-width:\s*var\(--touch-target\);/)
  assert.match(phoneWorkSheetStyles, /\[data-work-detail\]\s+\[data-action="edit-queued-prompt"\]\s*\{[^}]*justify-items:\s*start;/)
  assert.match(phoneWorkSheetStyles, /\[data-work-detail\]\s+\.work-actions\s+\.button-ghost\.button-compact\s*\{[^}]*min-width:\s*var\(--touch-target\);[^}]*justify-content:\s*flex-start;[^}]*padding-inline:\s*0\s+var\(--density-pad-inline\);[^}]*border-inline-start-width:\s*0;/)
})
