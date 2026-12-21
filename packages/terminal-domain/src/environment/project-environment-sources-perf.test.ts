// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { KernelId } from "../platform/kernel-link.js"
import type { ProjectEnvironmentView } from "./project-environment.js"
import { missingEntries, updateSource, type MachineEnvironment } from "./project-environment-sources.js"

const id = (value: string) => value as KernelId

function makeEnv(name: string, patch: Partial<ProjectEnvironmentView> = {}): ProjectEnvironmentView {
  return {
    projectId: "p",
    exists: true,
    revision: 2,
    setup: { script: "make" },
    variables: "",
    secrets: [],
    files: [],
    mcps: [],
    skills: [],
    changedAtMs: 0,
    machineLabel: name,
    checkoutPath: "/w",
    setupState: { state: "notRun" },
    proposals: [],
    ...patch,
  }
}

test("updateSource indexes present entries once per candidate and avoids sorting in bestOf", () => {
  const missingSecrets = Array.from({ length: 10 }, (_, i) => ({ name: `SECRET_${i}`, presence: "missing" as const }))
  const here: MachineEnvironment = { id: id("here"), environment: makeEnv("here", { secrets: missingSecrets }) }

  let candidateSecretNameReads = 0
  const candidateSecrets = Array.from({ length: 10 }, (_, i) => ({
    get name() {
      candidateSecretNameReads += 1
      return `SECRET_${i}`
    },
    presence: "present" as const,
  }))
  const candidateA: MachineEnvironment = {
    id: id("cand-a"),
    environment: makeEnv("cand-a", {
      secrets: candidateSecrets,
      setupState: { state: "ok", operationId: "o1", endedAtMs: 100 },
    }),
  }
  const candidateB: MachineEnvironment = {
    id: id("cand-b"),
    environment: makeEnv("cand-b", {
      secrets: Array.from({ length: 10 }, (_, i) => ({ name: `SECRET_${i}`, presence: "present" as const })),
      setupState: { state: "ok", operationId: "o2", endedAtMs: 200 },
    }),
  }

  const originalSort = Array.prototype.sort
  let sortCalls = 0
  Array.prototype.sort = function (...args: Parameters<typeof originalSort>) {
    sortCalls += 1
    return originalSort.apply(this, args)
  }

  try {
    assert.equal(missingEntries(here.environment!).length, 10)
    const chosen = updateSource([here, candidateA, candidateB], id("here"), id("other"))
    assert.equal(chosen, id("cand-b"))
    // Indexing candidateA's secrets into a Set reads each secret.name once (10 reads, vs ~110-200 reads from nested .some() + double supplies()).
    assert.equal(candidateSecretNameReads, 10)
    // Finding the most recently set-up machine must not sort the candidate array.
    assert.equal(sortCalls, 0)
  } finally {
    Array.prototype.sort = originalSort
  }
})
