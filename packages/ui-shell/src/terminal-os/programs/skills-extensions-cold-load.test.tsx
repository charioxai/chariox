// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createDataStore, type KernelId, type Navigator, type RoomApp } from "@chariox/terminal-domain"
import { initialShellState } from "@chariox/terminal-os-model"
import { DataProvider } from "../data/data-context.js"
import { ExtensionsWindow } from "./extensions-window.js"
import { SkillsWindow } from "./skills-window.js"
import { skillsStyles } from "./skills-styles.js"

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
const kernelId = "k1" as KernelId
const flush = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 0)) })

test("SkillsWindow surfaces cold catalog failure with Try again and recovers on retry", async t => {
  let catalogAttempts = 0
  let failCatalog = true
  const kernelsSnap = { order: [kernelId], byId: { [kernelId]: { link: { state: "ready" } } } }
  const roomsSnap = { [kernelId]: { rooms: [], phase: { state: "ready" } } }
  const agentsSnap = { byRoom: {} }
  const navigator = {
    kernels: {
      get: () => kernelsSnap,
      subscribe: () => () => {},
    },
    rooms: {
      get: () => roomsSnap,
      subscribe: () => () => {},
    },
    agents: {
      get: () => agentsSnap,
      subscribe: () => () => {},
    },
    requestKernel: async (_k: unknown, request: unknown) => {
      const name = typeof request === "string" ? request : Object.keys(request as object)[0]!
      if (name === "RelayStatus") return { RelayStatus: { status: { capabilities: ["skills_v2_runtime"] } } }
      if (name === "SkillsV2") {
        catalogAttempts += 1
        if (failCatalog) throw new Error("Skills catalog unavailable")
        return {
          SkillsV2: {
            result: {
              kind: "catalog",
              revision: 1,
              metadata_budget_percent: 0,
              skills: [],
              native: [],
              packages: [],
            },
          },
        }
      }
      throw new Error(`unexpected ${name}`)
    },
    onSkillsChanged: () => () => {},
  } as unknown as Navigator

  const host = document.body.appendChild(document.createElement("div"))
  host.className = "terminal-os"
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  const store = createDataStore({ principal: "person", persistence: null })
  await act(async () => {
    root.render(
      <DataProvider store={store}>
        <SkillsWindow navigator={navigator} shell={initialShellState()} kernelId={kernelId} title="Skills" current />
      </DataProvider>,
    )
  })
  await flush()
  await flush()

  const errEl = host.querySelector("[data-skills-load-error]")
  assert.ok(errEl, "expected cold skills load failure alert instead of infinite LoadingMark")
  assert.match(errEl.textContent ?? "", /Couldn’t load skills\./)
  assert.equal(host.querySelector(".loading-mark"), null, "spinner must clear when cold skills load fails")

  const retryBtn = host.querySelector<HTMLButtonElement>('[data-action="skills-retry"]')
  assert.ok(retryBtn, "expected Try again button on skills failure")
  assert.match(skillsStyles, /@media \(max-width: 700px\)[^}]*\.skills-load-error > button\.button-secondary\.button-secondary \{[^}]*height:\s*auto;[^}]*min-height:\s*var\(--touch-target\)/, "phone Try again button must override .button-secondary.button-secondary to reach 44px")

  failCatalog = false
  await act(async () => { retryBtn.click() })
  await flush()
  await flush()
  assert.ok(catalogAttempts >= 2, "Try again should re-read skills catalog")
  assert.equal(host.querySelector("[data-skills-load-error]"), null, "error clears once catalog loads")
})

test("ExtensionsWindow stays quiet while room apps are loading instead of flashing No extensions yet", async t => {
  let deliverApps: ((apps: readonly RoomApp[]) => void) | null = null
  const store = createDataStore({ principal: "person", persistence: null })
  const extRoomsSnap = {
    [kernelId]: {
      rooms: [{ id: "r1", title: "Room 1", projectId: null }],
      phase: { state: "ready" },
    },
  }
  const navigator = {
    data: store,
    rooms: {
      get: () => extRoomsSnap,
      subscribe: () => () => {},
    },
    watchKernelResource: (_k: unknown, _r: unknown, _p: unknown, _o: unknown, onValue: (apps: readonly RoomApp[]) => void) => {
      deliverApps = onValue
      return () => {}
    },
  } as unknown as Navigator

  const host = document.body.appendChild(document.createElement("div"))
  host.className = "terminal-os"
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  await act(async () => {
    root.render(
      <DataProvider store={store}>
        <ExtensionsWindow navigator={navigator} shell={initialShellState()} kernelId={kernelId} title="Extensions" current open={() => {}} />
      </DataProvider>,
    )
  })
  await flush()

  // Before the kernel answers, ExtensionsWindow must NOT flash "No extensions yet".
  assert.doesNotMatch(host.textContent ?? "", /No extensions yet/, "must not flash false empty state before roomApps settles")
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 400)) })
  assert.doesNotMatch(host.textContent ?? "", /No extensions yet/, "still must not flash empty state after delay")
  assert.ok(host.querySelector(".loading-mark"), "renders DelayedLoadingMark after delay while room apps load")

  // Once the kernel answers with an empty list, the real empty placeholder appears cleanly.
  assert.ok(deliverApps, "expected watchKernelResource listener")
  await act(async () => { deliverApps!([]) })
  await flush()
  assert.match(host.textContent ?? "", /No extensions yet/, "shows empty placeholder once kernel confirms 0 apps")
})
