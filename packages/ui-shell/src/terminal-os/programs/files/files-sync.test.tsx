// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"

import { loadPhoneSheetControls } from "../../phone-sheet.js"
import { FilesPanel } from "./files-popups.js"
import { FilesSyncPanel, syncPillLabel, syncPillToneClass, syncPillTooltip } from "./files-sync.js"

const noop = async () => {}

test("unsynced FilesSyncPanel shows a Cancel button alongside Sync folder and calls close", async t => {
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })

  let closed = 0
  await act(async () => {
    root.render(
      <FilesSyncPanel
        folder="/home/user/Notes"
        activeSync={null}
        syncs={[]}
        peerMachines={["studio-mac"]}
        createSync={noop}
        setPaused={noop}
        removeSync={noop}
        openFolder={() => {}}
        revealFile={() => {}}
        keepConflict={noop}
        trashConflict={noop}
        close={() => { closed += 1 }}
      />,
    )
  })

  const createButton = host.querySelector<HTMLButtonElement>("[data-files-sync-create]")
  const cancelButton = host.querySelector<HTMLButtonElement>("[data-files-sync-create-cancel]")
  assert.ok(createButton, "Sync folder submit button should render")
  assert.ok(cancelButton, "Cancel button should render next to Sync folder")
  assert.equal(cancelButton.textContent?.trim(), "Cancel")

  await act(async () => { cancelButton.click() })
  assert.equal(closed, 1, "clicking Cancel should close the sync panel")
})

test("unsynced FilesSyncPanel with no paired machines shows a Close button that calls close", async t => {
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })

  let closed = 0
  await act(async () => {
    root.render(
      <FilesSyncPanel
        folder="/home/user/Notes"
        activeSync={null}
        syncs={[]}
        peerMachines={[]}
        createSync={noop}
        setPaused={noop}
        removeSync={noop}
        openFolder={() => {}}
        revealFile={() => {}}
        keepConflict={noop}
        trashConflict={noop}
        close={() => { closed += 1 }}
      />,
    )
  })

  const closeButton = host.querySelector<HTMLButtonElement>("[data-files-sync-close]")
  assert.ok(closeButton, "Close button should render when no peer machines are paired")
  assert.equal(closeButton.textContent?.trim(), "Close")

  await act(async () => { closeButton.click() })
  assert.equal(closed, 1, "clicking Close should close the sync panel")
})

test("on a phone, FilesPanel with sheet='content' renders a PhoneSheet Back button that closes it", async t => {
  await loadPhoneSheetControls()
  const before = { matchMedia: window.matchMedia, innerWidth: window.innerWidth, innerHeight: window.innerHeight }
  window.matchMedia = ((query: string) => ({ matches: query.includes("max-width: 700px"), media: query, addEventListener() {}, removeEventListener() {} })) as unknown as typeof window.matchMedia
  Object.assign(window, { innerWidth: 390, innerHeight: 844 })

  const shell = document.body.appendChild(document.createElement("div"))
  shell.className = "shell"
  const anchor = shell.appendChild(document.createElement("button"))
  const mount = shell.appendChild(document.createElement("div"))
  const root = createRoot(mount)
  t.after(async () => {
    await act(async () => { root.unmount() })
    shell.remove()
    Object.assign(window, before)
  })

  let closed = 0
  await act(async () => {
    root.render(
      <FilesPanel anchor={anchor} sheet="content" revision="1" close={() => { closed += 1 }} data-files-sync-popover="">
        <div data-files-sync-panel>Sync body</div>
      </FilesPanel>,
    )
  })

  const panel = shell.querySelector<HTMLElement>("[data-files-sync-popover]")
  assert.ok(panel, "FilesPanel should mount in the shell")
  assert.equal(panel.getAttribute("data-files-sheet"), "content")
  assert.equal(panel.hasAttribute("data-phone-sheet"), true, "content sheet on phone should render PhoneSheet")
  const backButton = panel.querySelector<HTMLButtonElement>("[data-sheet-back]")
  assert.ok(backButton, "PhoneSheet Back button should render inside the phone Sync sheet")

  await act(async () => { backButton.click() })
  assert.equal(closed, 1, "clicking PhoneSheet Back should close the Sync sheet")
})

test("a stopped folder shows which machine stopped syncing and why", async t => {
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })

  const reason = "This machine no longer syncs this folder."
  await act(async () => {
    root.render(
      <FilesSyncPanel
        folder="/notes"
        activeSync={{
          syncId: "notes", name: "Notes", path: "/notes", state: "paused", paused: true,
          machineCount: 2, conflicts: [], pendingFiles: 0, lastSyncedMs: null,
          peers: [{ machine: "studio", path: "/archive", state: "paused", lastSyncedMs: null, error: reason }],
        }}
        syncs={[]}
        peerMachines={["studio"]}
        createSync={noop}
        setPaused={noop}
        removeSync={noop}
        openFolder={() => {}}
        revealFile={() => {}}
        keepConflict={noop}
        trashConflict={noop}
        close={() => {}}
      />,
    )
  })
  const peer = host.querySelector('[data-files-sync-peer="studio"]')
  assert.ok(peer?.textContent?.includes(reason))
})

test("row2965: peer-stopped folder says the other machine stopped without green mark and offers Sync again or End sync", async t => {
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })

  const stoppedSync = {
    syncId: "notes", name: "Notes", path: "/notes", state: "paused" as const, paused: true,
    machineCount: 2, conflicts: [], pendingFiles: 0, lastSyncedMs: 1_000,
    peers: [{ machine: "studio", path: "/archive", state: "paused" as const, lastSyncedMs: 1_000, error: "studio stopped syncing this folder." }],
  }

  assert.equal(syncPillLabel(stoppedSync), "studio stopped")
  assert.equal(syncPillToneClass(stoppedSync), "files-sync-tone-warn")
  assert.equal(syncPillTooltip(stoppedSync), "studio stopped syncing this folder.")

  const partialStopped = {
    ...stoppedSync,
    state: "paused" as const,
    paused: false,
    machineCount: 3,
    peers: [
      stoppedSync.peers[0]!,
      { machine: "laptop", path: "/notes", state: "synced" as const, lastSyncedMs: 1_000, error: null },
    ],
  }
  assert.equal(syncPillLabel(partialStopped), "studio stopped")
  assert.equal(syncPillToneClass(partialStopped), "files-sync-tone-warn")

  const resumed: Array<[string, boolean]> = []
  const removed: string[] = []
  await act(async () => {
    root.render(
      <FilesSyncPanel
        folder="/notes"
        activeSync={stoppedSync}
        syncs={[stoppedSync]}
        peerMachines={["studio"]}
        createSync={noop}
        setPaused={async (id, paused) => { resumed.push([id, paused]) }}
        removeSync={async id => { removed.push(id) }}
        openFolder={() => {}}
        revealFile={() => {}}
        keepConflict={noop}
        trashConflict={noop}
        close={() => {}}
      />,
    )
  })

  const peerState = host.querySelector('[data-files-sync-peer="studio"] .files-sync-peer-state')
  assert.equal(peerState?.textContent?.trim(), "Stopped")
  assert.ok(peerState?.classList.contains("files-sync-tone-warn"), "stopped peer must use warn tone, not green")

  const syncAgain = host.querySelector<HTMLButtonElement>("[data-files-sync-pause]")
  const endSync = host.querySelector<HTMLButtonElement>("[data-files-sync-remove]")
  assert.equal(syncAgain?.textContent?.trim(), "Sync again")
  assert.equal(endSync?.textContent?.trim(), "End sync")

  await act(async () => { syncAgain?.click() })
  assert.deepEqual(resumed, [["notes", false]])

  await act(async () => { endSync?.click() })
  assert.deepEqual(removed, ["notes"])
})
