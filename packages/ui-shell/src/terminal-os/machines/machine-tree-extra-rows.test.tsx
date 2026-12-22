// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { createDataStore, type KernelsState, type Navigator } from "@chariox/terminal-domain"
import { renderToStaticMarkup } from "react-dom/server"
import { DataProvider } from "../data/data-context.js"
import { MachineTree } from "./machine-tree.js"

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
