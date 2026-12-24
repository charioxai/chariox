// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { createDataStore, type KernelsState, type Navigator, type OutlineKernel } from "@chariox/terminal-domain"
import { uiSurfaceMinimumProtocolVersion } from "@chariox/terminal-domain/dist/ui-surface/ui-surface-minimum.js"
import { renderToStaticMarkup } from "react-dom/server"
import { DataProvider } from "../data/data-context.js"
import type { MachineRow } from "./machine-rows.js"
import { MachineTable, MachineTree } from "./machine-tree.js"
import { machineTree, TreeOrder } from "./process-tree.js"

const table = (afterRows?: React.ReactNode) => renderToStaticMarkup(
  <DataProvider store={createDataStore({ principal: "person", persistence: null })}>
    <MachineTree rows={[]} machines={[]} offline={[{ machineId: "m1", name: "Old laptop", lastSeenMs: 0 }]} kernels={{ order: [], byId: {} } as unknown as KernelsState}
      navigator={{} as Navigator} busy={new Set()} onAction={() => {}} onRemove={() => {}} onRemoveKernel={() => {}} notify={() => {}} afterRows={afterRows} />
  </DataProvider>,
)

test("a host's extra rows stand in the Machines table, after the Offline group", () => {
  const body = /<tbody.*<\/tbody>/s.exec(table(<tr data-extra><th>Released (1)</th></tr>))?.[0] ?? ""
  assert.ok(body.includes("data-offline-machines"), "the Offline group stays")
  assert.ok(body.indexOf("data-extra") > body.indexOf("data-offline-machines"), "the extra rows come last")
  assert.ok(!table().includes("data-extra"))
})

test("a connected machine whose agents cannot use this screen says so and how to update it", () => {
  const kernel = (id: string, protocol: number, shared?: true) => ({ id, name: id, machineName: id, connectivity: { state: "connected", protocol }, connectivityLabel: "Connected", projects: [], ...(shared ? { shared } : {}) }) as unknown as OutlineKernel
  const kernels = { order: [], byId: {} } as unknown as KernelsState
  const nodes = machineTree([kernel("old", uiSurfaceMinimumProtocolVersion - 1), kernel("new", uiSurfaceMinimumProtocolVersion), kernel("lent", uiSurfaceMinimumProtocolVersion - 1, true)], kernels, {}, new Map(), {}, new TreeOrder())
  const rows = nodes.map(node => ({ id: node.id, name: node.label, node, actions: [] }) as unknown as MachineRow)
  const props = { rows, machines: nodes, offline: [], kernels, navigator: {} as Navigator, busy: new Set<string>(), onRemove: () => {}, onRemoveKernel: () => {}, notify: () => {} }
  const drawn = (tree: React.ReactNode) => renderToStaticMarkup(<DataProvider store={createDataStore({ principal: "person", persistence: null })}>{tree}</DataProvider>)
  // A narrow window keeps only a row's name cell and its menu.
  const notes = (html: string) => [...html.replaceAll(/<td[ >].*?<\/td>/g, "").matchAll(/data-screen-needs-update="([^"]+)">([^<]*(?:<!-- -->[^<]*)*)</g)].map(match => [match[1], match[2]!.replaceAll("<!-- -->", "")])
  assert.deepEqual(notes(drawn(<MachineTree {...props} onAction={() => {}} />)), [["old", "Agents on old cannot use this screen yet. Update Chariox on that machine and restart it."]])
  assert.deepEqual(notes(drawn(<MachineTable {...props} detail={() => ""} state={() => null} menu={() => null} updateAdvice={() => "Restart it from this page."} />)), [["old", "Agents on old cannot use this screen yet. Restart it from this page."]])
})
