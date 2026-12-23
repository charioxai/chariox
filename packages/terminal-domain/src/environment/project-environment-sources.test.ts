// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { KernelId } from "../platform/kernel-link.js"
import { importSourceFor, missingEntries, updateSource, type MachineEnvironment } from "./project-environment-sources.js"
import type { ProjectEnvironmentView, SetupState } from "./project-environment.js"

const id = (value: string) => value as KernelId
const machine = (name: string, patch: Partial<ProjectEnvironmentView> = {}): MachineEnvironment => ({
  id: id(name),
  environment: {
    projectId: "p", exists: true, revision: 2, setup: { script: "make" }, variables: "",
    secrets: [{ name: "TOKEN", presence: "present" }, { name: "DB", presence: "present" }], files: [{ path: ".env", presence: "present", sizeBytes: 3 }],
    mcps: [], skills: [], changedAtMs: 0, machineLabel: name, checkoutPath: "/w", setupState: { state: "notRun" }, proposals: [], ...patch,
  },
})
const ran = (endedAtMs: number): SetupState => ({ state: "ok", operationId: "o", endedAtMs })

test("what a machine lacks is its Secrets and Files marked missing", () => {
  const here = machine("b", { secrets: [{ name: "TOKEN", presence: "missing" }, { name: "DB", presence: "locked" }], files: [{ path: ".env", presence: "missing", sizeBytes: null }] })
  assert.deepEqual(missingEntries(here.environment!), [{ kind: "secret", name: "TOKEN" }, { kind: "file", name: ".env" }])
})

test("an entry comes from the machine the person is on when it has it, else from the machine set up most recently", () => {
  const here = machine("b", { secrets: [{ name: "TOKEN", presence: "missing" }] })
  const mac = machine("mac", { setupState: ran(10) }), vps = machine("vps", { setupState: ran(99) })
  const entry = { kind: "secret", name: "TOKEN" } as const
  assert.equal(importSourceFor([here, mac, vps], id("b"), entry, id("mac")), id("mac"))
  assert.equal(importSourceFor([here, mac, vps], id("b"), entry, id("elsewhere")), id("vps"))
  assert.equal(importSourceFor([here, machine("empty", { secrets: [{ name: "TOKEN", presence: "missing" }] })], id("b"), entry, id("mac")), null, "a machine that lacks it too is no source")
  assert.equal(importSourceFor([here, { id: id("loading"), environment: null }], id("b"), entry, id("loading")), null)
})

test("Update comes from a machine with a newer record, else from the one that holds most of what is missing", () => {
  const empty = machine("b", { exists: false, revision: 0, secrets: [], files: [] })
  assert.equal(updateSource([empty, machine("a")], id("b"), id("a")), id("a"), "the record travels first")
  const here = machine("b", { secrets: [{ name: "TOKEN", presence: "missing" }, { name: "DB", presence: "missing" }], files: [{ path: ".env", presence: "present", sizeBytes: 1 }] })
  const partial = machine("p", { secrets: [{ name: "TOKEN", presence: "present" }, { name: "DB", presence: "missing" }] })
  const full = machine("f")
  assert.equal(updateSource([here, partial, full], id("b"), id("p")), id("f"))
  assert.equal(updateSource([here, partial], id("b"), id("p")), id("p"))
  assert.equal(updateSource([here, machine("n", { secrets: [], files: [] })], id("b"), id("n")), null, "nothing to give")
  assert.equal(updateSource([machine("only")], id("only"), id("only")), null)
  const older = machine("o", { revision: 1 })
  assert.equal(updateSource([machine("b", { revision: 3 }), older], id("b"), id("o")), null, "an older record is never the source")
})
