// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { KernelId, Navigator, NotificationSource } from "@chariox/terminal-domain"
import { NotificationSourceMenu, notificationSourcePlace } from "./notification-source-menu.js"

function makeNavigator() {
  const kernels = {
    order: ["k-orchard", "k-willow", "k-cedar"] as KernelId[],
    byId: {
      "k-orchard": { id: "k-orchard", name: "Orchard" },
      "k-willow": { id: "k-willow", name: "Willow" },
      "k-cedar": { id: "k-cedar", name: "Cedar" },
    },
  }
  const rooms = {
    byKernel: {
      "k-orchard": { rooms: [{ id: "room-garden", title: "Garden" }] },
      "k-willow": { rooms: [{ id: "room-releases", title: "Releases" }] },
    },
  }
  return {
    kernels: { get: () => kernels },
    rooms: { get: () => rooms },
  } as unknown as Navigator
}

test("row 3395: NotificationSourceMenu groups Apps, Workflows, Machines without raw IDs and drills into a machine", async t => {
  const scope = globalThis as unknown as Record<string, unknown>
  const prevAct = scope.IS_REACT_ACT_ENVIRONMENT
  scope.IS_REACT_ACT_ENVIRONMENT = true
  const host = document.createElement("div")
  const shell = document.createElement("div")
  shell.className = "shell"
  const anchor = document.createElement("button")
  shell.append(anchor, host)
  document.body.append(shell)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    shell.remove()
    scope.IS_REACT_ACT_ENVIRONMENT = prevAct
  })

  const nav = makeNavigator()
  const sources: readonly NotificationSource[] = [
    {
      id: "app:inst-1/pr_opened",
      source: { app: { installation_id: "inst-1", event_name: "pr_opened" } },
      kind: "app",
      group: "Apps",
      name: "GitHub · Pull request opened",
      appName: "GitHub",
      eventLabel: "Pull request opened",
      icon: "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24'><circle cx='12' cy='12' r='10' fill='%23222'/></svg>",
      kernelId: "k-orchard",
      kernelName: "Orchard",
      roomId: "room-garden",
      roomTitle: "Garden",
      available: true,
    },
    {
      id: "app:inst-2/generic",
      source: { app: { installation_id: "inst-2", event_name: "ping" } },
      kind: "app",
      group: "Apps",
      name: "Notes · Updated",
      appName: "Notes",
      eventLabel: "Updated",
      kernelId: "k-orchard",
      kernelName: "Orchard",
      roomId: "room-garden",
      roomTitle: "Garden",
      available: true,
    },
    {
      id: "wf-long",
      source: { workflow: { source_id: "wf-long" } },
      kind: "workflow_exit",
      group: "Workflows",
      name: "Review new library versions and summarize weekly changes",
      kernelId: "k-orchard",
      kernelName: "Orchard",
      roomId: "room-garden",
      roomTitle: "Garden",
      available: true,
    },
    {
      id: "dev-cedar",
      source: { workflow: { source_id: "dev-cedar" } },
      kind: "device",
      group: "Machines",
      name: "Device events",
      kernelId: "k-cedar",
      kernelName: "Cedar",
      roomId: "k-cedar",
      roomTitle: "",
      available: false,
    },
    {
      id: "dev-orchard",
      source: { workflow: { source_id: "dev-orchard" } },
      kind: "device",
      group: "Machines",
      name: "Device events",
      kernelId: "k-orchard",
      kernelName: "Orchard",
      roomId: "k-orchard",
      roomTitle: "",
      available: true,
    },
    {
      id: "cards-orchard",
      source: { workflow: { source_id: "cards-orchard" } },
      kind: "person_cards",
      group: "Machines",
      name: "Cards that need you",
      kernelId: "k-orchard",
      kernelName: "Orchard",
      roomId: "k-orchard",
      roomTitle: "",
      available: true,
    },
    {
      id: "presence-orchard",
      source: { workflow: { source_id: "presence-orchard" } },
      kind: "kernel_presence",
      group: "Machines",
      name: "Kernel presence",
      kernelId: "k-orchard",
      kernelName: "Orchard",
      roomId: "kernel_presence",
      roomTitle: "",
      available: true,
    },
    {
      id: "cards-unknown",
      source: { workflow: { source_id: "cards-unknown" } },
      kind: "person_cards",
      group: "Machines",
      name: "Cards that need you",
      kernelId: "kernel-9999deadbeef",
      kernelName: "",
      roomId: "kernel-9999deadbeef",
      roomTitle: "",
      available: false,
    },
  ]

  const picked: NotificationSource[] = []
  await act(async () => {
    root.render(
      <NotificationSourceMenu
        anchor={anchor}
        load={async () => sources}
        choose={async source => { picked.push(source) }}
        close={() => {}}
        label={source => notificationSourcePlace(nav, "k-orchard" as KernelId, source)}
      />,
    )
    await Promise.resolve()
    await Promise.resolve()
  })

  const menu = shell.querySelector<HTMLElement>(".notification-source-menu")
  assert.ok(menu, "menu should mount")
  const search = menu.querySelector<HTMLInputElement>(".notification-source-search")
  assert.equal(search?.placeholder, "Search notifications")
  const headings = [...menu.querySelectorAll(".notification-menu-label")].map(el => el.textContent?.trim())
  assert.deepEqual(headings, ["Apps", "Workflows", "Machines"], "must render Apps, Workflows, Machines in order without empty Feeds heading")
  assert.ok(!menu.textContent?.includes("kernel-9999deadbeef"), `must never render raw kernel IDs: ${menu.textContent}`)

  // Apps row uses 2-line layout: App name on line 1, Event · Machine in <small> on line 2;
  // Apps with an icon render AppIconArtwork, and Apps without one fall back to icon-chariox-app.
  const appGroup = menu.querySelector<HTMLElement>('[data-group="Apps"]')!
  const appRows = [...appGroup.querySelectorAll<HTMLButtonElement>(".notification-source-row")]
  assert.equal(appRows.length, 2)
  assert.equal(appRows[0]?.querySelector(".notification-source-title")?.textContent, "GitHub")
  const appSub = appRows[0]?.querySelector(".notification-source-sub")
  assert.equal(appSub?.tagName, "SMALL", "second line must use <small> for --ui-text-small typography")
  assert.equal(appSub?.textContent, "Pull request opened · Orchard")
  assert.ok(appRows[0]?.querySelector(".notification-source-app-icon"), "App with icon must render its own icon artwork")
  assert.equal(appRows[0]?.querySelector(".icon-chariox-app"), null, "App with icon must not render generic fallback icon")
  assert.ok(appRows[1]?.querySelector(".icon-chariox-app"), "App without icon falls back to generic chariox-app icon")

  // Workflows row preserves full readable name on line 1 and Room · Machine in <small> on line 2.
  const wfGroup = menu.querySelector<HTMLElement>('[data-group="Workflows"]')!
  assert.equal(wfGroup.querySelector(".notification-source-title")?.textContent, "Review new library versions and summarize weekly changes")
  const wfSub = wfGroup.querySelector(".notification-source-sub")
  assert.equal(wfSub?.tagName, "SMALL", "workflow second line must use <small> for --ui-text-small typography")
  assert.equal(wfSub?.textContent, "Garden · Orchard")

  // Machines appear once per machine (Orchard online first, Cedar offline disabled, unnamed offline without raw ID).
  const machineRows = [...menu.querySelectorAll<HTMLButtonElement>("[data-machine-row]")]
  assert.equal(machineRows.length, 3, "one row per machine (Orchard, Cedar, unnamed offline)")
  assert.ok(machineRows[0]?.textContent?.includes("Orchard"), "online machine Orchard must come first")
  assert.equal(machineRows[0]?.disabled, false)
  assert.ok(machineRows[1]?.textContent?.includes("Cedar") && machineRows[1]?.textContent?.includes("Offline"))
  assert.equal(machineRows[1]?.disabled, true, "offline machine must be disabled")
  assert.ok(machineRows[2]?.textContent?.includes("Unnamed machine"), "unnamed machine must not show raw kernel ID")
  assert.equal(machineRows[2]?.disabled, true)

  // Click Orchard to drill into its sources, then go back via Machines button.
  await act(async () => {
    machineRows[0]!.click()
    await Promise.resolve()
  })
  assert.equal(menu.dataset.machineDetail, "true")
  assert.ok(menu.textContent?.includes("Device events"), "machine drill-down shows Device events")
  assert.ok(menu.textContent?.includes("Cards that need you"), "machine drill-down shows Cards that need you")
  assert.ok(menu.textContent?.includes("Kernel presence"), "machine drill-down shows Kernel presence")

  const backBtn = menu.querySelector<HTMLButtonElement>(".notification-source-back")
  assert.ok(backBtn?.textContent?.includes("Machines"), "desktop drill-down has Machines back button")
  await act(async () => {
    backBtn!.click()
    await Promise.resolve()
  })
  assert.equal(menu.dataset.machineDetail, undefined)

  // Drill back in and pick Device events.
  await act(async () => {
    menu.querySelector<HTMLButtonElement>("[data-machine-row]")!.click()
    await Promise.resolve()
  })
  const deviceButton = [...menu.querySelectorAll<HTMLButtonElement>("button[role='menuitem']")].find(b => b.textContent?.includes("Device events"))
  assert.ok(deviceButton, "Device events row must be clickable")
  await act(async () => {
    deviceButton.click()
    await Promise.resolve()
  })
  assert.equal(picked.length, 1)
  assert.equal(picked[0]?.id, "dev-orchard")
})

test("row 3395: notificationSourcePlace prefers kernel-supplied names when remote stores are unloaded and hides raw IDs", () => {
  const emptyNav = {
    kernels: { get: () => ({ order: [], byId: {} }) },
    rooms: { get: () => ({ byKernel: {} }) },
  } as unknown as Navigator
  assert.equal(
    notificationSourcePlace(emptyNav, "kernel-home-12345678" as KernelId, {
      group: "Workflows",
      kernelId: "kernel-remote-12345678",
      kernelName: "Garden laptop",
      roomId: "session-opaque-123",
      roomTitle: "Releases",
    }),
    "Releases · Garden laptop",
  )
  assert.equal(
    notificationSourcePlace(emptyNav, "kernel-home-12345678" as KernelId, {
      group: "Machines",
      kernelId: "kernel-deadbeef1234",
      kernelName: "",
      roomId: "kernel-deadbeef1234",
    }),
    "",
  )
})

test("row 3395: Feeds group stands first when a feed exists and is absent without one", async t => {
  const scope = globalThis as unknown as Record<string, unknown>
  const prevAct = scope.IS_REACT_ACT_ENVIRONMENT
  scope.IS_REACT_ACT_ENVIRONMENT = true
  const host = document.createElement("div")
  const shell = document.createElement("div")
  shell.className = "shell"
  const anchor = document.createElement("button")
  shell.append(anchor, host)
  document.body.append(shell)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    shell.remove()
    scope.IS_REACT_ACT_ENVIRONMENT = prevAct
  })

  const nav = makeNavigator()
  const base: readonly NotificationSource[] = [
    {
      id: "app:inst-1/pr_opened",
      source: { app: { installation_id: "inst-1", event_name: "pr_opened" } },
      kind: "app",
      group: "Apps",
      name: "GitHub · Pull request opened",
      appName: "GitHub",
      eventLabel: "Pull request opened",
      kernelId: "k-orchard",
      kernelName: "Orchard",
      roomId: "room-garden",
      roomTitle: "Garden",
      available: true,
    },
    {
      id: "wf-1",
      source: { workflow: { source_id: "wf-1" } },
      kind: "workflow_exit",
      group: "Workflows",
      name: "review-new-library-versions",
      kernelId: "k-orchard",
      kernelName: "Orchard",
      roomId: "room-garden",
      roomTitle: "Garden",
      available: true,
    },
    {
      id: "dev-orchard",
      source: { workflow: { source_id: "dev-orchard" } },
      kind: "device",
      group: "Machines",
      name: "Device events",
      kernelId: "k-orchard",
      kernelName: "Orchard",
      roomId: "k-orchard",
      available: true,
    },
  ]
  const feed: NotificationSource = {
    id: "feed:software-updates",
    source: { workflow: { source_id: "feed:software-updates" } },
    kind: "feed",
    group: "Feeds",
    name: "Software updates",
    kernelId: "k-orchard",
    kernelName: "Orchard",
    roomId: "",
    available: true,
  }

  // Without a feed: Feeds heading must be absent.
  await act(async () => {
    root.render(
      <NotificationSourceMenu
        anchor={anchor}
        load={async () => base}
        choose={async () => {}}
        close={() => {}}
        label={source => notificationSourcePlace(nav, "k-orchard" as KernelId, source)}
      />,
    )
    await Promise.resolve()
    await Promise.resolve()
  })
  const withoutFeedHeadings = [...shell.querySelectorAll(".notification-source-menu .notification-menu-label")].map(el => el.textContent?.trim())
  assert.deepEqual(withoutFeedHeadings, ["Apps", "Workflows", "Machines"])

  // With a feed: Feeds group must stand first.
  const anchor2 = document.createElement("button")
  shell.append(anchor2)
  await act(async () => {
    root.render(
      <NotificationSourceMenu
        anchor={anchor2}
        load={async () => [feed, ...base]}
        choose={async () => {}}
        close={() => {}}
        label={source => notificationSourcePlace(nav, "k-orchard" as KernelId, source)}
      />,
    )
    await Promise.resolve()
    await Promise.resolve()
  })
  const withFeedHeadings = [...shell.querySelectorAll(".notification-source-menu .notification-menu-label")].map(el => el.textContent?.trim())
  assert.deepEqual(withFeedHeadings, ["Feeds", "Apps", "Workflows", "Machines"])
  const feedGroup = shell.querySelector('.notification-source-menu [data-group="Feeds"]')
  assert.ok(feedGroup?.textContent?.includes("Software updates"), "Feeds group must render feed rows")
  assert.ok(feedGroup?.querySelector(".icon-bell"), "Feeds row must render bell icon")

  // Offline second machine workflow renders disabled with "Offline" in the Workflows group.
  const offlinePeerWf: NotificationSource = {
    id: "wf-cedar-offline",
    source: { workflow: { source_id: "wf-cedar-offline" } },
    kind: "workflow_exit",
    group: "Workflows",
    name: "cedar-nightly",
    kernelId: "k-cedar",
    kernelName: "Cedar",
    roomId: "room-cedar",
    roomTitle: "Nightly",
    available: false,
  }
  const anchor3 = document.createElement("button")
  shell.append(anchor3)
  await act(async () => {
    root.render(
      <NotificationSourceMenu
        anchor={anchor3}
        load={async () => [...base, offlinePeerWf]}
        choose={async () => {}}
        close={() => {}}
        label={source => notificationSourcePlace(nav, "k-orchard" as KernelId, source)}
      />,
    )
    await Promise.resolve()
    await Promise.resolve()
  })
  const wfButtons = [...shell.querySelectorAll<HTMLButtonElement>('.notification-source-menu [data-group="Workflows"] button[role="menuitem"]')]
  const offlineBtn = wfButtons.find(btn => btn.textContent?.includes("cedar-nightly"))
  assert.ok(offlineBtn, "offline peer workflow must stay visible in Workflows group")
  assert.equal(offlineBtn?.disabled, true, "offline peer workflow must be disabled/greyed")
  assert.ok(offlineBtn?.textContent?.includes("Offline"), "offline peer workflow must display Offline")
})
