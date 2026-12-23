// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createStore, type KernelId, type Navigator, type RoomBanner } from "@chariox/terminal-domain"
import { phoneWorkSheetStyles } from "./phone-work-sheet-styles.js"
import { prototypeStyles } from "./prototype-styles.js"
import { RoomWork, STEER_REFUSAL_HOLD_MS } from "./room-work.js"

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

test("row 1781: phone Steer closes sheet at once, hides Queued while Sending…, and shows a plain refusal sentence before returning to actions", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  const agent = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "a1" }

  type QueueChangeEntry = {
    readonly agent: typeof agent
    readonly promptId: string
    readonly kind: "edit" | "cancel" | "steer"
    readonly seq: number
    readonly answered: boolean
  }
  type RefusalEntry = {
    readonly agent: typeof agent
    readonly field: "queue"
    readonly stays: "deferred" | "steer"
    readonly promptId?: string
  }

  const queueChanges = createStore<readonly QueueChangeEntry[]>([])
  const settingRefusals = createStore<readonly RefusalEntry[]>([])
  let resolveSteer: (() => void) | null = null
  const nav = {
    kernels: createStore({ order: [], byId: {} }),
    prompts: {
      queueChanges,
      settingRefusals,
      sendQueued: async (_agent: typeof agent, promptId: string) => {
        queueChanges.update(() => [{ agent, promptId, kind: "steer", seq: 1, answered: false }])
        await new Promise<void>(resolve => { resolveSteer = resolve })
      },
      cancelQueued: async () => {},
      updateQueued: async () => {},
    },
    remoteJobs: { processes: createStore<Record<string, never>>({}) },
    requestKernel: async () => ({}),
  } as unknown as Navigator

  const restore = setCompactViewport(true)
  try {
    await act(async () => {
      root.render(<RoomWork key="phone-steer" navigator={nav} agent={agent} name="Writer" banners={[queuedBanner]} />)
    })

    // 1. Open phone detail sheet and tap Steer.
    const rowBtn = host.querySelector<HTMLButtonElement>('.pane-work-status button.work-copy[data-action="inspect-work"]')
    assert.ok(rowBtn, "phone queued row renders inspect button")
    await act(async () => { rowBtn.click() })
    const steerBtn = document.body.querySelector<HTMLButtonElement>('[data-work-detail] button[data-action="send-queued-prompt"]')
    assert.ok(steerBtn, "phone sheet renders Steer button")

    await act(async () => { steerBtn.click() })

    // Sheet closes at once so the conversation and Stop stay unobstructed.
    assert.equal(document.body.querySelector("[data-work-detail]"), null, "Steer closes the phone detail sheet immediately")

    // Row shows Sending… with "Queued" (.work-kind) and trailing chevron removed (one state at a time).
    const sendingRow = host.querySelector<HTMLElement>('.pane-work-status[data-banner-id="queue:p-1"]')
    assert.ok(sendingRow, "steered prompt stays visible as a row while sending")
    assert.equal(sendingRow.getAttribute("data-sending"), "true")
    assert.equal(sendingRow.querySelector(".work-kind"), null, "Queued label is omitted while row says Sending…")
    assert.equal(sendingRow.querySelector("svg.icon-chevron"), null, "chevron is omitted while sending")
    assert.equal(sendingRow.querySelector('button[data-action="inspect-work"]'), null, "row cannot reopen an empty sheet while sending")
    assert.match(sendingRow.textContent ?? "", /Sending…/)
    assert.doesNotMatch(sendingRow.textContent ?? "", /\bQueued\b/)

    // 2. Provider refuses hand-over: row shows one short plain sentence before restoring Edit/Steer/Remove.
    await act(async () => {
      queueChanges.update(() => [])
      settingRefusals.update(() => [{ agent, field: "queue", stays: "deferred", promptId: "p-1" }])
      resolveSteer?.()
      await Promise.resolve()
    })

    const refusedRow = host.querySelector<HTMLElement>('.pane-work-status[data-banner-id="queue:p-1"]')
    assert.ok(refusedRow, "refused prompt stays visible as a row")
    assert.equal(refusedRow.getAttribute("data-steer-refused"), "true")
    assert.equal(refusedRow.querySelector(".work-kind"), null, "Queued label stays hidden during the refusal sentence")
    assert.equal(refusedRow.querySelector('button[data-action="inspect-work"]'), null, "sheet actions stay held back during the refusal sentence")
    const note = refusedRow.querySelector<HTMLElement>("[data-steer-refusal-note]")
    assert.ok(note, "row renders the plain refusal sentence")
    assert.equal(note.textContent, "Couldn’t send now; it stays in the queue.")

    // 3. After the brief hold, the row returns cleanly to Queued + tappable sheet with Edit/Steer/Remove.
    await act(async () => {
      t.mock.timers.tick(STEER_REFUSAL_HOLD_MS)
    })
    const restoredRow = host.querySelector<HTMLElement>('.pane-work-status[data-banner-id="queue:p-1"]')
    assert.ok(restoredRow, "queued row remains after refusal hold")
    assert.equal(restoredRow.getAttribute("data-steer-refused"), null)
    assert.equal(restoredRow.querySelector(".work-kind")?.textContent, "Queued")
    const restoredBtn = restoredRow.querySelector<HTMLButtonElement>('button.work-copy[data-action="inspect-work"]')
    assert.ok(restoredBtn, "row returns to tappable queued state")
    await act(async () => { restoredBtn.click() })
    const restoredDetail = document.body.querySelector<HTMLElement>("[data-work-detail]")
    assert.ok(restoredDetail?.querySelector('button[data-action="edit-queued-prompt"]'), "Edit restored in sheet")
    assert.ok(restoredDetail?.querySelector('button[data-action="send-queued-prompt"]'), "Steer restored in sheet")
    assert.ok(restoredDetail?.querySelector('button[data-action="cancel-queued-prompt"]'), "Remove restored in sheet")
  } finally {
    restore()
    await act(async () => { root.unmount() })
    host.remove()
  }

  // Styles switch sending and refused rows to 2-column / 1-column grids when .work-kind is omitted.
  assert.match(prototypeStyles, /\.pane-work-status\[data-sending="true"\]\s*\{\s*grid-template-columns:\s*minmax\(0,\s*1fr\)\s+auto;/)
  assert.match(prototypeStyles, /\.pane-work-status\[data-steer-refused="true"\]\s*\{\s*grid-template-columns:\s*minmax\(0,\s*1fr\);/)
})

test("row 1781: rejected steer shows plain refusal sentence on the row before restoring actions", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  const agent = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "a1" }
  const settingRefusals = createStore<readonly { readonly agent: typeof agent; readonly field: "queue"; readonly stays: "steer" }[]>([])
  const nav = {
    kernels: createStore({ order: [], byId: {} }),
    prompts: {
      queueChanges: createStore<readonly never[]>([]),
      settingRefusals,
      sendQueued: async () => {
        settingRefusals.update(() => [{ agent, field: "queue", stays: "steer" }])
        throw new Error("hand-over refused")
      },
      cancelQueued: async () => {},
      updateQueued: async () => {},
    },
    remoteJobs: { processes: createStore<Record<string, never>>({}) },
    requestKernel: async () => ({}),
  } as unknown as Navigator

  const restore = setCompactViewport(true)
  try {
    await act(async () => {
      root.render(<RoomWork key="phone-reject" navigator={nav} agent={agent} name="Writer" banners={[queuedBanner]} />)
    })
    const rowBtn = host.querySelector<HTMLButtonElement>('.pane-work-status button.work-copy[data-action="inspect-work"]')
    assert.ok(rowBtn)
    await act(async () => { rowBtn.click() })
    const steerBtn = document.body.querySelector<HTMLButtonElement>('[data-work-detail] button[data-action="send-queued-prompt"]')
    assert.ok(steerBtn)
    await act(async () => {
      steerBtn.click()
      await Promise.resolve()
      await Promise.resolve()
    })

    assert.equal(document.body.querySelector("[data-work-detail]"), null, "sheet stays closed after refused steer")
    const refusedRow = host.querySelector<HTMLElement>('.pane-work-status[data-banner-id="queue:p-1"]')
    assert.equal(refusedRow?.getAttribute("data-steer-refused"), "true")
    assert.equal(refusedRow?.querySelector(".work-kind"), null)
    assert.equal(
      refusedRow?.querySelector("[data-steer-refusal-note]")?.textContent,
      "Delivery wasn’t confirmed; it stays in the queue.",
    )

    await act(async () => { t.mock.timers.tick(STEER_REFUSAL_HOLD_MS) })
    assert.equal(host.querySelector('.pane-work-status[data-banner-id="queue:p-1"]')?.getAttribute("data-steer-refused"), null)
    assert.ok(host.querySelector('.pane-work-status button.work-copy[data-action="inspect-work"]'))
  } finally {
    restore()
    await act(async () => { root.unmount() })
    host.remove()
  }
})

test("row 1781: remounting RoomWork does not replay an expired deferred steer refusal and unconfirmed rejection defaults to steer wording", async t => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] })
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  const agent = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "a1" }
  const refusalObj = { agent, field: "queue" as const, stays: "deferred" as const, promptId: "p-1" }
  const settingRefusals = createStore<readonly (typeof refusalObj)[]>([refusalObj])
  const nav = {
    kernels: createStore({ order: [], byId: {} }),
    prompts: {
      queueChanges: createStore<readonly never[]>([]),
      settingRefusals,
      sendQueued: async () => { throw new Error("network dropped") },
      cancelQueued: async () => {},
      updateQueued: async () => {},
    },
    remoteJobs: { processes: createStore<Record<string, never>>({}) },
    requestKernel: async () => ({}),
  } as unknown as Navigator

  const restore = setCompactViewport(true)
  try {
    await act(async () => {
      root.render(<RoomWork key="mount-1" navigator={nav} agent={agent} name="Writer" banners={[queuedBanner]} />)
    })
    assert.equal(host.querySelector('.pane-work-status[data-banner-id="queue:p-1"]')?.getAttribute("data-steer-refused"), "true")

    await act(async () => { t.mock.timers.tick(STEER_REFUSAL_HOLD_MS) })
    assert.equal(host.querySelector('.pane-work-status[data-banner-id="queue:p-1"]')?.getAttribute("data-steer-refused"), null)

    // Remount RoomWork while the same refusal object remains in settingRefusals: must not replay!
    await act(async () => {
      root.render(<RoomWork key="mount-2" navigator={nav} agent={agent} name="Writer" banners={[queuedBanner]} />)
    })
    const remounted = host.querySelector<HTMLElement>('.pane-work-status[data-banner-id="queue:p-1"]')
    assert.equal(remounted?.getAttribute("data-steer-refused"), null, "expired deferred refusal must not replay after RoomWork remounts")
    assert.equal(remounted?.querySelector(".work-kind")?.textContent, "Queued")

    // Unconfirmed rejection without a matching settingRefusals entry must default to steer (not deferred) wording.
    await act(async () => { settingRefusals.update(() => []) })
    const btn = host.querySelector<HTMLButtonElement>('.pane-work-status button.work-copy[data-action="inspect-work"]')!
    await act(async () => { btn.click() })
    const steerBtn = document.body.querySelector<HTMLButtonElement>('[data-work-detail] button[data-action="send-queued-prompt"]')!
    await act(async () => {
      steerBtn.click()
      await Promise.resolve()
      await Promise.resolve()
    })
    assert.equal(
      host.querySelector("[data-steer-refusal-note]")?.textContent,
      "Delivery wasn’t confirmed; it stays in the queue.",
    )
  } finally {
    restore()
    await act(async () => { root.unmount() })
    host.remove()
  }
})
