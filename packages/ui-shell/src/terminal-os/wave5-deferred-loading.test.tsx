// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import {
  createDataStore,
  type KernelAccessGrantsService,
  type KernelId,
  type Navigator,
  type OutlineKernel,
} from "@chariox/terminal-domain"
import type { RoomBrowserHost } from "@chariox/ui-web-platform/room-browser-host"
import { ActionNoticeProvider, DataProvider } from "./data/data-context.js"
import { OptionChooser } from "./option-chooser.js"
import { RoomCollaborators } from "./room-collaborators.js"
import { RoomExtensions } from "./room-extensions.js"
import { SelectedMachineContext } from "./selected-machine.js"
import { SettingsAgentAccess } from "./settings-agent-access.js"
import { AppsSettings } from "./settings-apps.js"
import { id } from "./shell-test-support.js"

function connectedKernel(kernelId: KernelId): OutlineKernel {
  return {
    id: kernelId,
    name: "studio",
    shared: false,
    connectivity: { state: "connected", protocol: 1050 },
    availability: { listed: true, machineUp: true },
    roomList: { state: "ready" },
    projects: [],
    heartbeatAt: Date.now(),
    lastSeenAt: Date.now(),
  } as unknown as OutlineKernel
}

test("Wave 5: inline loading rows in Collaborators, External agent access, Settings > Apps, OptionChooser, and Room Extensions defer visual reveal", async t => {
  const host = document.createElement("div")
  host.className = "terminal-os"
  const shell = document.createElement("div")
  shell.className = "shell"
  const anchor = document.createElement("button")
  anchor.type = "button"
  shell.appendChild(anchor)
  host.appendChild(shell)
  document.body.appendChild(host)
  const root = createRoot(shell)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })

  const kernelId = id("k-wave5")
  const kernel = connectedKernel(kernelId)
  const store = createDataStore({ principal: "u-wave5", persistence: null })
  const pendingAccess: KernelAccessGrantsService = {
    list: () => new Promise(() => {}),
    revoke: async () => {},
  }
  const pendingHost = {
    open: () => ({ client: new Promise(() => {}), close: async () => {} }),
  } as unknown as RoomBrowserHost
  const pendingNavigator = {
    kernels: { get: () => ({ byId: {} }), subscribe: () => () => {} },
    watchKernelResource: () => () => {},
    openViewLink: () => ({
      kernelId,
      status: () => ({ state: "ready" }),
      onStatus: () => () => {},
      onEvent: () => () => {},
      watchRoomList: async () => {},
      watchResources: async () => {},
      watchSession: async () => {},
      unwatchSession: async () => {},
      send: () => new Promise(() => {}),
      close: async () => {},
    }),
    requestKernel: () => new Promise(() => {}),
  } as unknown as Navigator

  await act(async () => root.render(
    <ActionNoticeProvider notify={() => {}}>
      <DataProvider store={store}>
        <SelectedMachineContext.Provider value={{ kernel, select: () => undefined }}>
          <RoomCollaborators
            navigator={pendingNavigator}
            kernelId={kernelId}
            roomId="r-1"
            title="Design"
            names={null}
            canInvite={false}
          />
          <SettingsAgentAccess kernels={[kernel]} access={pendingAccess} />
          <AppsSettings kernels={[kernel]} host={pendingHost} navigator={pendingNavigator} openApp={() => {}} />
          <OptionChooser
            anchor={anchor}
            label="Effort"
            choices={null}
            selected=""
            onClose={() => {}}
            onChoose={() => {}}
          />
          <RoomExtensions navigator={pendingNavigator} kernelId={kernelId} roomId="r-1" agentId="a-1" />
        </SelectedMachineContext.Provider>
      </DataProvider>
    </ActionNoticeProvider>,
  ))

  const collabLoading = shell.querySelector("[data-collaborators-loading]")
  assert.ok(collabLoading, "Collaborators loading row should mount")
  assert.equal(collabLoading.getAttribute("data-deferred-loading"), "true", "Collaborators loading row must defer reveal")

  const accessLoading = shell.querySelector("[data-agent-access-loading]")
  assert.ok(accessLoading, "External agent access loading row should mount")
  assert.equal(accessLoading.getAttribute("data-deferred-loading"), "true", "External agent access loading row must defer reveal")

  const browserState = shell.querySelector('[data-settings-app="browser"] [data-settings-app-state]')
  assert.ok(browserState, "Browser state label should mount")
  assert.equal(browserState.textContent?.trim(), "", "Settings > Apps keeps Browser state quiet (empty until slow) instead of flashing Checking…")
  assert.equal(browserState.getAttribute("data-deferred-loading"), "true", "Settings > Apps loading state must defer reveal")

  const sitesLoading = shell.querySelector("[data-signed-in-sites-loading]")
  assert.ok(sitesLoading, "Signed-in sites loading row should mount")
  assert.equal(sitesLoading.getAttribute("data-deferred-loading"), "true", "Signed-in sites Checking… row must defer reveal")

  const chooserLoading = shell.querySelector(".agent-option-choices [role='status']")
  assert.ok(chooserLoading, "OptionChooser loading status should mount")
  assert.equal(chooserLoading.getAttribute("data-deferred-loading"), "true", "OptionChooser Loading… must defer reveal")

  const extensionsLoading = shell.querySelector(".workflow-extensions-loading")
  assert.ok(extensionsLoading, "RoomExtensions loading row should mount")
  assert.equal(extensionsLoading.getAttribute("data-deferred-loading"), "true", "RoomExtensions loading row must defer reveal")
})
