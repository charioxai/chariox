// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { execFile } from "node:child_process"
import { existsSync } from "node:fs"
import { rm, writeFile } from "node:fs/promises"
import { dirname, join } from "node:path"
import { fileURLToPath } from "node:url"
import { promisify } from "node:util"
import test from "node:test"
import { connectionErrors, connectionReads, violations } from "./lint-terminal-boundaries.mjs"

const execFileAsync = promisify(execFile)
const scriptsDir = dirname(fileURLToPath(import.meta.url))
const repoRoot = join(scriptsDir, "..")
const scriptPath = join(scriptsDir, "lint-terminal-boundaries.mjs")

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

test("terminal-connection-branch baseline is gone and any planted violation fails directly", async (t) => {
  assert.equal(existsSync(join(scriptsDir, "terminal-connection-branch.baseline")), false, "empty baseline file must be deleted")
  const file = "packages/ui-shell/src/terminal-os/window.tsx"
  const read = "kernel.connectivity\n"
  assert.match(connectionErrors([[file, read]])[0], /window\.tsx:1:1 connection-branch: 1 reads of \.connectivity/)
  assert.match(connectionErrors([[file, read + read]])[0], /window\.tsx:1:1, .*window\.tsx:2:1 connection-branch: 2 reads of \.connectivity/)
  assert.deepEqual(connectionErrors([[file, "const ok = 1\n"]]), [])

  const planted = join(repoRoot, "packages", "ui-shell", "src", "terminal-os", "__planted-connection-violation.tsx")
  t.after(() => rm(planted, { force: true }))
  await writeFile(planted, "export const bad = (kernel: { connectivity: { state: string } }) => kernel.connectivity.state\n")
  await assert.rejects(
    execFileAsync(process.execPath, [scriptPath, join(repoRoot, "packages", "ui-shell", "src", "terminal-os")]),
    (error) => {
      assert.equal(error.code, 1)
      assert.match(error.stderr, /__planted-connection-violation\.tsx:1:\d+ connection-branch/)
      return true
    },
  )
})
