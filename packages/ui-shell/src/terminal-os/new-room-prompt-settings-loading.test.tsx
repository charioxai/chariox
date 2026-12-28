// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createStore, noKernels, noLaunchState, type DirectoryPhase, type KernelId, type Navigator } from "@chariox/terminal-domain"
import { NewRoomPromptSettings, resolveLoadingPromptField } from "./new-room-prompt-settings.js"

test("Row 1600: resolveLoadingPromptField assigns Loading… to at most one pending prompt chip", () => {
  const pendingRows = [
    { key: "model", display: null },
    { key: "account", display: null },
  ]
  assert.equal(resolveLoadingPromptField(["model", "account"], pendingRows, true), "model")
  assert.equal(resolveLoadingPromptField(["model", "account"], pendingRows, false), null)
  assert.equal(
    resolveLoadingPromptField(
      ["model", "account"],
      [{ key: "model", display: "Big Pickle" }, { key: "account", display: null }],
      true,
    ),
    "account",
  )
  assert.equal(
    resolveLoadingPromptField(
      ["workspace", "worktree", "model", "account", "variant", "access"],
      [
        { key: "workspace", display: null },
        { key: "worktree", display: null },
        { key: "model", display: null },
        { key: "account", display: null },
        { key: "variant", display: null },
      ],
      true,
    ),
    "workspace",
  )
})

test("Row 1600: desktop NewRoomPromptSettings never renders duplicate adjacent Loading… chips on cold open", async t => {
  const k1 = "k1" as KernelId
  const kernels = createStore({
    ...noKernels,
    order: [k1],
    byId: {
      [k1]: {
        id: k1,
        name: "box-1",
        link: { state: "ready", protocol: 1117 },
        roomList: { state: "loading" },
        remembered: false,
      },
    },
  } as unknown as ReturnType<Navigator["kernels"]["get"]>)
  const launch = createStore(noLaunchState)
  const directoryPhase = createStore<DirectoryPhase>({ state: "ready" })
  const navigator = {
    kernels,
    launch,
    directoryPhase,
    warmLaunch: () => {},
  } as unknown as Navigator

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })

  // 1) Assistant mode on desktop: model + account both pending -> at most one "Loading…" chip, never "Loading… Loading…".
  await act(async () => {
    root.render(
      <NewRoomPromptSettings
        navigator={navigator}
        preferred={k1}
        selection={{ kernel: k1, picks: {} }}
        change={() => {}}
        picked={() => {}}
        openNewRoom={() => {}}
        assistantMode
      />,
    )
  })
  const assistantButtons = [...host.querySelectorAll<HTMLButtonElement>("[data-new-room-config-field]")]
  const assistantLoading = assistantButtons.filter(btn => btn.textContent?.includes("Loading…"))
  assert.equal(assistantLoading.length, 1, `expected at most 1 Loading… chip in Assistant prompt bar, got: ${assistantButtons.map(b => b.textContent).join(" | ")}`)
  const accountChip = host.querySelector<HTMLButtonElement>("[data-new-room-config-field='account']")
  assert.ok(accountChip, "account chip stays rendered")
  assert.doesNotMatch(accountChip.textContent ?? "", /Loading…/, "secondary pending chip keeps its calm field label instead of repeating Loading…")

  // 2) Full New Room mode on desktop: multiple pending fields -> still at most one "Loading…" chip.
  await act(async () => {
    root.render(
      <NewRoomPromptSettings
        navigator={navigator}
        preferred={k1}
        selection={{ kernel: k1, picks: {} }}
        change={() => {}}
        picked={() => {}}
        openNewRoom={() => {}}
        assistantMode={false}
      />,
    )
  })
  const roomButtons = [...host.querySelectorAll<HTMLButtonElement>("[data-new-room-config-field]")]
  const roomLoading = roomButtons.filter(btn => btn.textContent?.includes("Loading…"))
  assert.equal(roomLoading.length, 1, `expected at most 1 Loading… chip in New Room prompt bar, got: ${roomButtons.map(b => b.textContent).join(" | ")}`)
})
