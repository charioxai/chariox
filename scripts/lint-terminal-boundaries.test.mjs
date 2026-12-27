// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { connectionErrors, connectionReads, viewActionViolations, violations } from "./lint-terminal-boundaries.mjs"

test("shared terminal packages reach the page and services through platform ports", () => {
  const cases = [
    'window.location.href', 'globalThis["localStorage"]', 'sessionStorage.clear()',
    'document.cookie', 'window.document.cookie', 'fetch("/browser/relay-kernel/bootstrap")',
    'import type { Account } from "@chariox-cloud/auth"', 'import("@chariox-cloud/control-plane-instance")',
    'export * from "../../../apps/web/src/terminal/api.js"',
  ]
  for (const code of cases) assert.equal(violations("packages/terminal-domain/src/example.ts", code).length, 1, code)
  assert.deepEqual(violations("view.ts", 'const target = { location: service.location, cookie: result.cookie }'), [])
})

test("a window does not read the connection to a machine", () => {
  const window = "packages/ui-shell/src/terminal-os/settings-cloud-account.tsx"
  // The account settings once asked for the account only while the machine was connected.
  const reads = {
    'const connected = kernels.some(kernel => kernel.id === localKernelId && kernel.connectivity.state === "connected")': ".connectivity",
    "const { connectivity } = kernel": ".connectivity",
    "const { connectivity: connection } = kernel": ".connectivity",
    "const state = kernelConnectivity(kernel)": "kernelConnectivity",
    'if (kernelLink.status().state === "ready") load()': "link.status()",
    "let last: KernelConnectivity": "KernelConnectivity",
  }
  for (const [code, name] of Object.entries(reads)) assert.deepEqual(connectionReads(window, code).map(read => read.name), [name], code)
  for (const code of ['import type { KernelConnectivity } from "x"', "<KernelStatus kernel={kernel} />", "response.status()"]) assert.deepEqual(connectionReads(window, code), [], code)
  for (const file of ["kernel-status.tsx", "data/use-person-inbox.ts", "room-window.test.tsx", "../terminal/window.tsx"]) {
    assert.deepEqual(connectionReads(`packages/ui-shell/src/terminal-os/${file}`, "kernel.connectivity"), [], file)
  }
})

test("the list of known connection reads only shrinks", () => {
  const file = "packages/ui-shell/src/terminal-os/window.tsx"
  const known = count => new Map([[`${file} .connectivity`, count]])
  const read = "kernel.connectivity\n"
  assert.deepEqual(connectionErrors([[file, read]], known(1)), [])
  assert.deepEqual(connectionErrors([[file, read + read]], known(2)), [])
  assert.match(connectionErrors([[file, read]], new Map())[0], /window\.tsx:1:1 connection-branch: 1 reads of \.connectivity, 0 known/)
  assert.match(connectionErrors([[file, read + read]], known(1))[0], /window\.tsx:1:1, .*window\.tsx:2:1 connection-branch: 2 reads of \.connectivity, 1 known/)
  assert.match(connectionErrors([[file, read]], known(2))[0], /1 reads left; lower the number/)
  assert.match(connectionErrors([[file, ""]], known(1))[0], /0 reads left; delete the line/)
})

test("row 1600: views cannot send direct kernel mutations outside terminal-os/data/ (view-action)", () => {
  const view = "packages/ui-shell/src/terminal-os/example-view.tsx"
  assert.equal(viewActionViolations(view, 'navigator.requestKernel(id, { SetMachineName: { name: "x" } })').length, 1)
  assert.equal(viewActionViolations(view, 'deleteAgent(kernel, id)').length, 1)
  assert.deepEqual(viewActionViolations(view, 'navigator.requestKernel(id, { GetMachineInfo: {} })'), [])
  assert.deepEqual(viewActionViolations("packages/ui-shell/src/terminal-os/data/use-machine.ts", 'navigator.requestKernel(id, { SetMachineName: { name: "x" } })'), [])
})
