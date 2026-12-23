// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { EnvironmentPreparationFailed, prepareEnvironment, type EnvironmentPreparation } from "./prepare-environment.js"

const operation = (patch: Record<string, unknown>) => ({ EnvironmentOperation: { operation: { updates: 1, operationId: "op", projectId: "p", checkoutPath: "/w", kind: "import", state: "succeeded", startedAtMs: 1, endedAtMs: 2, exitCode: null, reason: null, outputTail: "", entries: [], sourceLabel: "Laptop", ...patch } } })
const environment = (patch: Record<string, unknown> = {}) => ({ ProjectEnvironment: { environment: { projectId: "p", exists: true, revision: 1, setup: { script: "make" }, variables: "", secrets: [], files: [], mcps: [], skills: [], changedAtMs: 0, machineLabel: "New", checkoutPath: "/w", setupState: { state: "notRun" }, proposals: [], ...patch } } })

function kernel(answers: Record<string, (request: any, count: number) => unknown>) {
  const sent: any[] = []
  let ids = 0, clock = 0
  const deps: EnvironmentPreparation = {
    link: { send: async request => {
      sent.push(request)
      const [name] = Object.keys(request)
      const answer = answers[name!]
      if (!answer) throw new Error(`unexpected ${name}`)
      return answer(request, sent.filter(candidate => name! in candidate).length) as never
    } },
    newId: () => `id-${++ids}`,
    wait: async ms => { clock += ms },
    now: () => clock,
  }
  return { deps, sent }
}
const source = { kernelId: "home", name: "Laptop" }

test("a launch brings what the new machine lacks from the machine it launched from, then runs Setup", async () => {
  const { deps, sent } = kernel({
    ImportProjectEnvironmentEntries: () => operation({ state: "running", endedAtMs: null }),
    GetEnvironmentOperation: (request, count) => request.GetEnvironmentOperation.operationId === "id-1"
      ? operation({ operationId: "id-1", entries: [{ kind: "secret", name: "STRIPE_KEY", state: "imported", reason: null }] })
      : operation({ operationId: "id-2", kind: "setup" }),
    GetProjectEnvironment: () => environment(),
    RunProjectEnvironmentSetup: () => operation({ operationId: "id-2", kind: "setup", state: "running", endedAtMs: null }),
  })
  await prepareEnvironment(deps, "p", source)
  assert.deepEqual(sent.map(request => Object.keys(request)[0]), ["ImportProjectEnvironmentEntries", "GetEnvironmentOperation", "GetProjectEnvironment", "RunProjectEnvironmentSetup", "GetEnvironmentOperation"])
  assert.deepEqual(sent[0], { ImportProjectEnvironmentEntries: { projectId: "p", operationId: "id-1", sourceKernelId: "home" } })
})

test("an entry that could not be brought stops the launch and names it", async () => {
  const { deps, sent } = kernel({
    ImportProjectEnvironmentEntries: () => operation({ state: "failed", reason: null, entries: [{ kind: "secret", name: "STRIPE_KEY", state: "failed", reason: "Not on Laptop" }, { kind: "file", name: ".env", state: "imported", reason: null }] }),
  })
  await assert.rejects(prepareEnvironment(deps, "p", source), error => error instanceof EnvironmentPreparationFailed && error.message === "STRIPE_KEY could not be brought from Laptop: Not on Laptop.")
  assert.equal(sent.length, 1, "Setup does not run on a machine that lacks a Secret")
})

test("a source that answers nothing about the entries still ends with its reason", async () => {
  const { deps } = kernel({ ImportProjectEnvironmentEntries: () => operation({ state: "failed", reason: "Source offline" }) })
  await assert.rejects(prepareEnvironment(deps, "p", source), error => error instanceof EnvironmentPreparationFailed && error.message === "The Environment could not be brought from Laptop: Source offline.")
})

test("Setup that fails says so with its exit code and reason, and an Environment without Setup needs no run", async () => {
  const failing = kernel({
    ImportProjectEnvironmentEntries: () => operation({}),
    GetProjectEnvironment: () => environment(),
    RunProjectEnvironmentSetup: () => operation({ kind: "setup", state: "failed", exitCode: 2, reason: "pnpm install failed" }),
  })
  await assert.rejects(prepareEnvironment(failing.deps, "p", source), error => error instanceof EnvironmentPreparationFailed && error.message === "Setup failed on the new machine (exit code 2): pnpm install failed.")
  const quiet = kernel({ ImportProjectEnvironmentEntries: () => operation({}), GetProjectEnvironment: () => environment({ setup: { script: "  " } }) })
  await prepareEnvironment(quiet.deps, "p", source)
  assert.equal(quiet.sent.length, 2)
  const done = kernel({ ImportProjectEnvironmentEntries: () => operation({}), GetProjectEnvironment: () => environment({ setupState: { state: "ok", operationId: "x", endedAtMs: 1 } }) })
  await prepareEnvironment(done.deps, "p", source)
  assert.equal(done.sent.length, 2, "launching again after a late failure repeats only what is not done")
})

test("an import that never finishes ends with a sentence instead of waiting for ever", async () => {
  const { deps } = kernel({ ImportProjectEnvironmentEntries: () => operation({ state: "running", endedAtMs: null }), GetEnvironmentOperation: () => operation({ state: "running", endedAtMs: null }) })
  await assert.rejects(prepareEnvironment(deps, "p", source), error => !(error instanceof EnvironmentPreparationFailed) && /still running on the new machine/.test((error as Error).message), "a launch that is still waiting has not failed")
})

// MP-08 / MP-09 / MP-10 / MP-11: a running Setup is the attempt to resume.
test("an already running Setup is polled by its reported operation id", async () => {
  const {deps, sent} = kernel({
    ImportProjectEnvironmentEntries: () => operation({}),
    GetProjectEnvironment: () => environment({setupState: {state: "running", operationId: "existing-setup", startedAtMs: 1}}),
    GetEnvironmentOperation: request => { assert.equal(request.GetEnvironmentOperation.operationId, "existing-setup"); return operation({operationId: "existing-setup", kind: "setup"}) },
    RunProjectEnvironmentSetup: () => { throw Error("Setup is already running here") },
  })
  await prepareEnvironment(deps, "p", source)
  assert.equal(sent.some(request => "RunProjectEnvironmentSetup" in request), false)
})

// MP-08 / MP-09 / MP-10 / MP-11: a lost reply retains the kernel operation.
for (const lost of ["initial", "poll", "deadline"] as const) {
  test(`retry follows the retained import after a lost ${lost} response`, async () => {
    let completed = false
    const ids: string[] = []
    const { deps, sent } = kernel({
      ImportProjectEnvironmentEntries: request => {
        ids.push(request.ImportProjectEnvironmentEntries.operationId)
        if (!completed && lost === "initial") throw Error("connection lost")
        return operation({ operationId: ids[0], state: completed ? "succeeded" : "running", endedAtMs: completed ? 2 : null })
      },
      GetEnvironmentOperation: () => {
        if (!completed && lost === "poll") throw Error("connection lost")
        return operation({ operationId: ids[0], state: completed ? "succeeded" : "running", endedAtMs: completed ? 2 : null })
      },
      GetProjectEnvironment: () => environment({ setup: { script: "" } }),
    })
    const progress = { entriesImported: false }
    await assert.rejects(prepareEnvironment(deps, "p", source, progress), lost === "deadline" ? /still running/ : /connection lost/)
    completed = true
    await prepareEnvironment(deps, "p", source, progress)
    assert.deepEqual(ids, ["id-1", "id-1"], "retry reuses the first operation id, so the kernel cannot start another import")
    assert.equal(progress.entriesImported, true)
    assert.equal(sent.filter(request => "GetProjectEnvironment" in request).length, 1)
  })
}
