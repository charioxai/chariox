// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"

import type { ComponentUpdateEntry, ComponentUpdateLine, KernelId } from "@chariox/terminal-domain"
import type { ComponentUpdates } from "./data/use-component-updates.js"
import { NotSavingContext, OlderMachineUpdateContext } from "./kernel-status.js"
import { SelectedMachineContext } from "./selected-machine.js"
import { SoftwareUpdate } from "./software-update.js"

const kernel = { id: "k1" as KernelId, name: "studio", machineName: "studio", protocol: 1094, status: "ready" }

function makeLine(
  installId: string,
  componentId: string,
  extra: Partial<ComponentUpdateEntry> = {},
): ComponentUpdateLine {
  return {
    entry: {
      installId,
      machineId: "m1",
      componentId,
      servingKernelIds: ["k1" as KernelId],
      installedVersion: "1.0.0",
      availableVersion: "2.0.0",
      status: "available",
      manualInstruction: null,
      failure: null,
      revision: 1,
      ...extra,
    },
    reportedBy: "k1" as KernelId,
    machineName: "studio",
  }
}

async function mountSoftwareUpdate(
  t: { after(fn: () => Promise<void>): void },
  lines: readonly ComponentUpdateLine[],
  applyCalls: Array<readonly ComponentUpdateLine[]> = [],
  olderMachines: ReadonlySet<string> = new Set(),
) {
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })
  const updates: ComponentUpdates = {
    view: { lines, machines: [{ machineId: "m1", name: "studio" }], count: lines.length },
    reported: true,
    ownMachinesCount: 1,
    machineIdForKernel: () => "m1",
    reportedForMachine: () => true,
    pendingForMachine: () => false,
    countForKernel: () => lines.length,
    outcomes: new Map(),
    check: () => {},
    apply: batch => { applyCalls.push(batch) },
    skip: () => {},
  }
  await act(async () =>
    root.render(
      <SelectedMachineContext.Provider value={{ kernel: kernel as never, select: () => {} }}>
        <NotSavingContext.Provider value={new Set()}>
          <OlderMachineUpdateContext.Provider value={olderMachines}>
            <SoftwareUpdate updates={updates} />
          </OlderMachineUpdateContext.Provider>
        </NotSavingContext.Provider>
      </SelectedMachineContext.Provider>,
    ),
  )
  return host
}

test("row 2581 mixed automatic and manual provider updates do not count the manual row as ready and explain it inline with a copyable command", async t => {
  const copied: string[] = []
  const prevClipboard = navigator.clipboard
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { writeText: async (value: string) => { copied.push(value) } },
  })
  t.after(async () => {
    Object.defineProperty(navigator, "clipboard", { configurable: true, value: prevClipboard })
  })

  const applied: Array<readonly ComponentUpdateLine[]> = []
  const opencodeCmd = "npm uninstall -g opencode-ai && npm install -g @opencode/cli@2.6.7"
  const host = await mountSoftwareUpdate(t, [
    makeLine("claude-1", "claude", { installedVersion: "2.1.355", availableVersion: "2.1.358", status: "available" }),
    makeLine("codex-1", "codex", { installedVersion: "0.177.3", availableVersion: "0.180.0", status: "available" }),
    makeLine("opencode-1", "opencode", {
      installedVersion: "1.19.0",
      availableVersion: "2.6.7",
      status: "manual",
      manualInstruction: opencodeCmd,
    }),
  ], applied)

  const summary = host.querySelector("[data-update-summary]")
  assert.ok(summary, "providers summary row is rendered")
  assert.match(summary.textContent ?? "", /2 updates ready · 1 manual/, "summary must not count manual row in updates ready")
  assert.doesNotMatch(summary.textContent ?? "", /3 updates ready/)

  const opencodeRow = host.querySelector("[data-update-line='opencode-1']")
  assert.ok(opencodeRow, "OpenCode row is rendered")
  assert.equal(opencodeRow.getAttribute("data-update-status"), "manual")
  assert.equal(opencodeRow.querySelector("[data-action='update-component']"), null, "manual row does not offer a broken Update button")

  const manualDetail = opencodeRow.querySelector("[data-update-manual='opencode-1']")
  assert.ok(manualDetail, "manual row explains how to update inline")
  assert.match(manualDetail.textContent ?? "", /Update manually:/)
  assert.ok((manualDetail.textContent ?? "").includes(opencodeCmd), "manual instruction command is shown inline")

  const copyBtn = opencodeRow.querySelector<HTMLButtonElement>("[data-action='copy-manual-update']")
  assert.ok(copyBtn, "manual row with a command offers Copy command")
  await act(async () => { copyBtn.click() })
  assert.deepEqual(copied, [opencodeCmd])
  assert.equal(copyBtn.textContent, "Copied")

  const updateAllBtn = summary.querySelector<HTMLButtonElement>("[data-action='update-all-components']")
  assert.ok(updateAllBtn)
  await act(async () => { updateAllBtn.click() })
  assert.equal(applied.length, 1)
  assert.deepEqual(applied[0]!.map(line => line.entry.installId), ["claude-1", "codex-1"])
})

test("row 2581 a manual provider update without a command explains inline why there is no Update button and shows a manual summary", async t => {
  const host = await mountSoftwareUpdate(t, [
    makeLine("opencode-standalone", "opencode", {
      installedVersion: "1.19.0",
      availableVersion: "2.6.7",
      status: "manual",
      manualInstruction: null,
    }),
  ])

  const summary = host.querySelector("[data-update-summary]")
  assert.ok(summary)
  assert.match(summary.textContent ?? "", /1 manual update/)
  assert.doesNotMatch(summary.textContent ?? "", /1 update ready/)
  assert.equal(summary.querySelector("[data-action='update-all-components']"), null)

  const row = host.querySelector("[data-update-line='opencode-standalone']")
  assert.ok(row)
  const detail = row.querySelector("[data-update-manual='opencode-standalone']")
  assert.ok(detail, "manual row without a command still explains inline why it cannot update here")
  assert.match(detail.textContent ?? "", /Update manually on this machine/)
  assert.equal(row.querySelector("[data-action='copy-manual-update']"), null)
})

test("row 2581 a manual Chariox update shows its manual instruction instead of claiming an automatic restart", async t => {
  const host = await mountSoftwareUpdate(t, [
    makeLine("chariox-manual", "chariox", {
      installedVersion: "0.1.0",
      availableVersion: "0.1.1",
      status: "manual",
      manualInstruction: "chariox setup --upgrade",
    }),
  ])

  const system = host.querySelector("[data-chariox-update]")
  assert.ok(system)
  assert.doesNotMatch(system.textContent ?? "", /The machine restarts Chariox/)
  const detail = system.querySelector("[data-update-manual='chariox-manual']")
  assert.ok(detail)
  assert.ok((detail.textContent ?? "").includes("chariox setup --upgrade"))
  assert.ok(system.querySelector("[data-action='copy-manual-update']"))
})

test("row 1600: when the selected machine is flagged older than the page by UiSurface, Software Update never contradicts ReloadNotice with 'Everything is up to date.'", async t => {
  const host = await mountSoftwareUpdate(t, [], [], new Set(["k1"]))
  assert.doesNotMatch(host.textContent ?? "", /Everything is up to date/, "must not claim up to date when ReloadNotice says the machine needs an update")
  const notice = host.querySelector("[data-older-machine-update='true']")
  assert.ok(notice, "must render older-machine update row from the same source as ReloadNotice")
  assert.ok(notice.classList.contains("settings-row-wraps"), "must wrap cleanly on narrow phone widths without right-edge clipping")
  assert.match(notice.textContent ?? "", /Update needed/)
  assert.match(notice.textContent ?? "", /needs an update, and can’t be updated from here/)
})

test("row 1600: older-machine update row still appears alongside provider updates when no Chariox update is listed", async t => {
  const host = await mountSoftwareUpdate(
    t,
    [makeLine("codex-1", "codex", { installedVersion: "0.177.3", availableVersion: "0.180.0", status: "available" })],
    [],
    new Set(["k1"]),
  )
  const notice = host.querySelector("[data-older-machine-update='true']")
  assert.ok(notice, "must keep older-machine notice visible above provider updates")
  assert.ok(host.querySelector("[data-update-line='codex-1']"), "provider updates remain listed below")
})
