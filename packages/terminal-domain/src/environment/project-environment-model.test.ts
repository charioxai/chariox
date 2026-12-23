// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { KernelRefusal, type KernelRequest } from "../platform/kernel-link.js"
import { environmentReadMs, ProjectEnvironmentModel, type EnvironmentModelDeps } from "./project-environment-model.js"
import { projectEnvironmentResource } from "./remembered-environment.js"
import type { EnvironmentOperationView, ProjectEnvironmentView, SetupState } from "./project-environment.js"

const view = (patch: Partial<ProjectEnvironmentView> = {}): ProjectEnvironmentView => ({
  projectId: "p1", exists: true, revision: 1, setup: { script: "pnpm install" }, variables: "A=1", secrets: [{ name: "TOKEN", presence: "missing" }], files: [],
  mcps: [], skills: [], changedAtMs: 0, machineLabel: "b3", checkoutPath: "/work/p1", setupState: { state: "notRun" }, proposals: [], ...patch,
})
const operation = (patch: Partial<EnvironmentOperationView> = {}): EnvironmentOperationView => ({
  operationId: "op-1", projectId: "p1", checkoutPath: "/work/p1", kind: "setup", entries: [], sourceLabel: null, state: "running", startedAtMs: 1, endedAtMs: null, exitCode: null, reason: null, updates: 0, outputTail: "", ...patch,
})
const running = (id = "op-1"): SetupState => ({ state: "running", operationId: id, startedAtMs: 1 })

/** A kernel that answers each request through `answer`; the timers are held until the test fires them, and a held read of an operation (`waitAfterUpdates`) stays open until the test calls `release`. */
function harness(answer: (request: KernelRequest, sent: readonly KernelRequest[]) => unknown, newOperationId: () => string = () => "op-1") {
  const sent: KernelRequest[] = []
  const timers: { callback: () => void; milliseconds: number; cancelled: boolean }[] = []
  const reports: unknown[] = []
  const deps: EnvironmentModelDeps = {
    newOperationId,
    setTimer: (callback, milliseconds) => { const timer = { callback, milliseconds, cancelled: false }; timers.push(timer); return timer },
    clearTimer: timer => { (timer as { cancelled: boolean }).cancelled = true },
    report: (_scope, error) => { reports.push(error) },
  }
  const held: { request: KernelRequest; resolve: (value: unknown) => void }[] = []
  const link = {
    send: async <T,>(request: KernelRequest) => {
      sent.push(request)
      if ((request as { GetEnvironmentOperation?: { waitAfterUpdates?: number } }).GetEnvironmentOperation?.waitAfterUpdates !== undefined) return await new Promise<T>(resolve => held.push({ request, resolve: resolve as (value: unknown) => void }))
      return await answer(request, sent) as T
    },
  }
  const model = new ProjectEnvironmentModel(link, "p1", deps)
  const live = () => timers.filter(timer => !timer.cancelled)
  const tick = async () => { const timer = live().at(-1)!; timer.cancelled = true; timer.callback(); await new Promise(resolve => setImmediate(resolve)) }
  /** The kernel answers the oldest held read with the operation as it is now. */
  const release = async () => { const read = held.shift()!; read.resolve(await answer(read.request, sent)); await new Promise(resolve => setImmediate(resolve)); await new Promise(resolve => setImmediate(resolve)) }
  const flush = () => new Promise(resolve => setImmediate(resolve))
  return { model, sent, timers, reports, live, tick, release, flush, held }
}
const read = (environment: ProjectEnvironmentView) => ({ ProjectEnvironment: { environment } })
const saved = (environment: ProjectEnvironmentView) => ({ ProjectEnvironmentSaved: { environment } })
const conflict = (environment: ProjectEnvironmentView) => ({ ProjectEnvironmentConflict: { environment } })
const operationAnswer = (value: EnvironmentOperationView) => ({ EnvironmentOperation: { operation: value } })
const name = (request: KernelRequest) => Object.keys(request)[0]!

const handleIds = (model: ProjectEnvironmentModel): readonly string[] => model.operationHandles().map(handle => handle.id)

test("dataplane W5 a remembered Environment is drawn before the kernel answers, and each answer is remembered", async () => {
  const kept: ProjectEnvironmentView[] = []
  let answer: (value: unknown) => void = () => {}
  const model = new ProjectEnvironmentModel({ send: async <T,>() => await new Promise<T>(resolve => { answer = resolve as (value: unknown) => void }) }, "p1", {
    newOperationId: () => "op-1", setTimer: () => null, clearTimer: () => {}, report: () => {},
    remembered: { environment: view({ variables: "REMEMBERED=1" }), save: environment => { kept.push(environment) } },
  })
  assert.equal(model.state.get().environment?.variables, "REMEMBERED=1", "the first state already holds the remembered record")
  assert.equal(model.state.get().read, "loading")
  model.start()
  await new Promise(resolve => setImmediate(resolve))
  answer(read(view({ revision: 2, variables: "A=2" })))
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(model.state.get().environment?.variables, "A=2")
  assert.deepEqual(kept.map(environment => environment.revision), [2], "the kernel's answer is what the next reload draws")
  model.close()
})

test("dataplane W5 a remembered record of another Project is not drawn", () => {
  const model = new ProjectEnvironmentModel({ send: async () => { throw new Error("unused") } }, "p1", { newOperationId: () => "op-1", setTimer: () => null, clearTimer: () => {}, report: () => {}, remembered: { environment: view({ projectId: "p2" }), save: () => {} } })
  assert.equal(model.state.get().environment, null)
})

test("a read that does not answer keeps the last record and only marks the read failed", async () => {
  let fail = false
  const { model } = harness(() => { if (fail) throw Error("kernel request timed out"); return read(view()) })
  await model.refresh()
  assert.equal(model.state.get().read, "ready")
  fail = true
  await assert.rejects(model.refresh())
  assert.equal(model.state.get().read, "failed")
  assert.equal(model.state.get().environment?.revision, 1, "the last record stays")
})

test("pausing a closed window stops polling and retains its record until the resumed read answers", async () => {
  let environment = view()
  const h = harness(() => read(environment))
  h.model.start()
  await h.flush()
  assert.equal(h.live().length, 1)
  h.model.pause()
  assert.equal(h.live().length, 0)
  environment = view({ revision: 2, setup: { script: "make check" } })
  h.model.start()
  assert.equal(h.model.state.get().environment?.revision, 1)
  await h.flush()
  assert.equal(h.model.state.get().environment?.revision, 2)
  assert.equal(h.live().length, 1)
  h.model.close()
  assert.equal(h.live().length, 0)
})

test("a text change is one Save of the whole record against the revision the kernel reported", async () => {
  const { model, sent } = harness(request => name(request) === "GetProjectEnvironment" ? read(view({ revision: 4 })) : saved(view({ revision: 5, setup: { script: "make" } })))
  await model.refresh()
  assert.deepEqual(await model.saveText({ script: "make" }), { ok: true })
  assert.deepEqual(sent[1], { SaveProjectEnvironment: { projectId: "p1", expectedRevision: 4, setup: { script: "make" }, variables: "A=1", secrets: [{ name: "TOKEN" }], files: [], mcps: [], skills: [] } })
  assert.equal(model.state.get().environment?.revision, 5)
})

test("a change that changes nothing sends nothing", async () => {
  const { model, sent } = harness(() => read(view()))
  await model.refresh()
  assert.deepEqual(await model.saveText({ script: "pnpm install", variables: "A=1" }), { ok: true })
  assert.deepEqual(await model.addSecret("TOKEN", ""), { ok: true })
  assert.equal(sent.length, 1)
})

test("a conflict reloads from the answer and applies the same change on top of it", async () => {
  const elsewhere = view({ revision: 6, files: [{ path: ".env", presence: "present", sizeBytes: 3 }] })
  const { model, sent } = harness(request => {
    if (name(request) === "GetProjectEnvironment") return read(view({ revision: 5 }))
    const save = (request as { SaveProjectEnvironment: { expectedRevision: number } }).SaveProjectEnvironment
    return save.expectedRevision === 5 ? conflict(elsewhere) : saved(view({ revision: 7, files: elsewhere.files, secrets: [{ name: "TOKEN", presence: "missing" }, { name: "KEY", presence: "missing" }] }))
  })
  await model.refresh()
  assert.deepEqual(await model.addSecret("KEY", ""), { ok: true })
  const saves = sent.filter(request => name(request) === "SaveProjectEnvironment").map(request => (request as { SaveProjectEnvironment: { expectedRevision: number; files: unknown; secrets: unknown } }).SaveProjectEnvironment)
  assert.deepEqual(saves.map(save => save.expectedRevision), [5, 6])
  assert.deepEqual(saves[1]!.files, [{ path: ".env" }], "what the other writer saved is kept")
  assert.deepEqual(saves[1]!.secrets, [{ name: "TOKEN" }, { name: "KEY" }])
})

test("a second conflict leaves the newest record and says the change did not land", async () => {
  const { model } = harness(request => name(request) === "GetProjectEnvironment" ? read(view({ revision: 1 })) : conflict(view({ revision: 9 })))
  await model.refresh()
  const outcome = await model.saveText({ script: "make" })
  assert.equal(outcome.ok, false)
  assert.equal(model.state.get().environment?.revision, 9)
})

test("a secret is named by a Save, then its value goes to the Vault and never into the model", async () => {
  const { model, sent } = harness(request => {
    if (name(request) === "GetProjectEnvironment") return read(view({ secrets: [] }))
    if (name(request) === "SaveProjectEnvironment") return saved(view({ revision: 2, secrets: [{ name: "KEY", presence: "missing" }] }))
    return saved(view({ revision: 2, secrets: [{ name: "KEY", presence: "present" }] }))
  })
  await model.refresh()
  assert.deepEqual(await model.addSecret("KEY", "s3cr3t-value"), { ok: true })
  assert.deepEqual(sent.map(name), ["GetProjectEnvironment", "SaveProjectEnvironment", "SetProjectEnvironmentSecret"])
  assert.deepEqual(sent[2], { SetProjectEnvironmentSecret: { projectId: "p1", name: "KEY", source: { value: "s3cr3t-value" } } })
  assert.equal(model.state.get().environment?.secrets[0]?.presence, "present")
  assert.ok(!JSON.stringify(model.state.get()).includes("s3cr3t-value"))
})

test("a secret takes its value from a Vault entry by id: only the id is sent, and only entries made for that variable are offered", async () => {
  const entry = (id: string, variable: string) => ({ id, description: id, source: { type: "vault", key: id }, injection: { kind: "env" }, metadata: { use_binding: { target: { kind: "command_environment", name: variable, origin: "https://github.com" }, value_kind: "secret" } } })
  const { model, sent } = harness(request => {
    if (name(request) === "GetProjectEnvironment") return read(view({ secrets: [] }))
    if (name(request) === "ListCredentials") return { CredentialsListed: { credentials: [entry("cap-gh", "GH_TOKEN"), entry("cap-other", "OTHER")] } }
    if (name(request) === "SaveProjectEnvironment") return saved(view({ revision: 2, secrets: [{ name: "GH_TOKEN", presence: "missing" }] }))
    return saved(view({ revision: 2, secrets: [{ name: "GH_TOKEN", presence: "present" }] }))
  })
  await model.refresh()
  assert.deepEqual((await model.vaultEntriesFor("GH_TOKEN")).map(found => found.id), ["cap-gh"])
  assert.deepEqual(await model.addSecretFromVault("GH_TOKEN", "cap-gh"), { ok: true })
  assert.deepEqual(sent.map(name).slice(-2), ["SaveProjectEnvironment", "SetProjectEnvironmentSecret"])
  assert.deepEqual(sent.at(-1), { SetProjectEnvironmentSecret: { projectId: "p1", name: "GH_TOKEN", source: { vaultEntry: "cap-gh" } } })
  assert.equal(model.state.get().environment?.secrets[0]?.presence, "present")
})

test("a Vault list that does not answer offers no entry and says nothing", async () => {
  const { model } = harness(request => { if (name(request) === "ListCredentials") throw new Error("gone"); return read(view()) })
  await model.refresh()
  assert.deepEqual(await model.vaultEntriesFor("GH_TOKEN"), [])
})

test("a name that cannot be an environment variable, and a path outside the project, are refused before the kernel is asked", async () => {
  const { model, sent } = harness(() => read(view()))
  await model.refresh()
  assert.equal((await model.addSecret("not a name", "v")).ok, false)
  assert.equal((await model.addFile("/etc/passwd")).ok, false)
  assert.equal((await model.addFile("../x")).ok, false)
  assert.equal(sent.length, 1)
})

test("removing a row is a Save without it", async () => {
  const { model, sent } = harness(request => name(request) === "GetProjectEnvironment" ? read(view({ files: [{ path: ".env", presence: "present", sizeBytes: 1 }] })) : saved(view({ revision: 2 })))
  await model.refresh()
  await model.removeFile(".env")
  await model.removeSecret("TOKEN")
  const [first, second] = sent.slice(1).map(request => (request as { SaveProjectEnvironment: { files: unknown; secrets: unknown } }).SaveProjectEnvironment)
  assert.deepEqual(first!.files, [])
  assert.deepEqual(second!.secrets, [])
})

test("Run setup waits for the save of the script just typed, then follows the operation by held reads until it ends", async () => {
  let state: SetupState = { state: "notRun" }
  let op = operation()
  let script = view().setup.script
  const { model, sent, live, release, flush } = harness(request => {
    switch (name(request)) {
      case "GetProjectEnvironment": return read(view({ setupState: state, setup: { script } }))
      case "SaveProjectEnvironment": script = (request as { SaveProjectEnvironment: { setup: { script: string } } }).SaveProjectEnvironment.setup.script; return saved(view({ revision: 2, setup: { script } }))
      case "RunProjectEnvironmentSetup": state = running(); return operationAnswer(op)
      case "GetEnvironmentOperation": return operationAnswer(op)
      default: throw Error("unexpected")
    }
  })
  model.start()
  await flush()
  const typed = model.saveText({ script: "make" })
  const run = model.runSetup({ script: "make", variables: view().variables })
  await Promise.all([typed, run])
  await flush()
  assert.deepEqual(sent.map(name).slice(0, 4), ["GetProjectEnvironment", "SaveProjectEnvironment", "RunProjectEnvironmentSetup", "GetProjectEnvironment"])
  assert.equal(model.state.get().environment?.setupState.state, "running")
  assert.deepEqual(sent.at(-1), { GetEnvironmentOperation: { operationId: "op-1", waitAfterUpdates: 0 } }, "a running setup is read by a held read, not polled")
  assert.equal(live().length, 0, "no timer runs while the operation is followed")
  op = operation({ updates: 1, outputTail: "installing\n" })
  await release()
  assert.equal(model.state.get().operation?.outputTail, "installing\n")
  assert.deepEqual(sent.at(-1), { GetEnvironmentOperation: { operationId: "op-1", waitAfterUpdates: 1 } })
  state = { state: "ok", operationId: "op-1", endedAtMs: 9 }
  op = operation({ state: "succeeded", updates: 2, endedAtMs: 9, exitCode: 0, outputTail: "done\n" })
  await release()
  assert.equal(model.state.get().operation?.state, "succeeded")
  assert.equal(model.state.get().environment?.setupState.state, "ok", "the record is read again when the operation ends")
  assert.equal(live().at(-1)!.milliseconds, environmentReadMs, "back to the idle read")
  assert.equal(model.state.get().operation?.outputTail, "done\n", "the output stays after the run")
  model.close()
  assert.equal(live().length, 0)
})

test("a held read that fails is reported and the operation is followed again after the idle interval", async () => {
  let fail = true
  const { model, reports, live, tick, flush, sent } = harness(request => {
    switch (name(request)) {
      case "GetProjectEnvironment": return read(view({ setupState: running("op-9") }))
      case "GetEnvironmentOperation": if (fail) throw Error("connection dropped"); return operationAnswer(operation({ operationId: "op-9" }))
      default: throw Error("unexpected")
    }
  })
  model.start()
  await flush()
  assert.equal(reports.length, 1)
  assert.equal(live().at(-1)!.milliseconds, environmentReadMs)
  fail = false
  await tick()
  assert.deepEqual(sent.at(-1), { GetEnvironmentOperation: { operationId: "op-9", waitAfterUpdates: 0 } })
  model.close()
})

test("a setup found running on the kernel is followed too, and Stop cancels it", async () => {
  let state: SetupState = running("op-9")
  const { model, sent, live, release, flush } = harness(request => {
    switch (name(request)) {
      case "GetProjectEnvironment": return read(view({ setupState: state }))
      case "GetEnvironmentOperation": return operationAnswer(state.state === "cancelled" ? operation({ operationId: "op-9", state: "cancelled", endedAtMs: 5, updates: 1 }) : operation({ operationId: "op-9", outputTail: "x" }))
      case "CancelEnvironmentOperation": state = { state: "cancelled", operationId: "op-9", endedAtMs: 5 }; return operationAnswer(operation({ operationId: "op-9", state: "cancelled", endedAtMs: 5 }))
      default: throw Error("unexpected")
    }
  })
  model.start()
  await flush()
  assert.deepEqual(sent.at(-2), { GetEnvironmentOperation: { operationId: "op-9" } }, "the first read is not held")
  assert.deepEqual(sent.at(-1), { GetEnvironmentOperation: { operationId: "op-9", waitAfterUpdates: 0 } })
  assert.deepEqual(await model.stop(), { ok: true })
  await release()
  assert.deepEqual(sent.find(request => name(request) === "CancelEnvironmentOperation"), { CancelEnvironmentOperation: { operationId: "op-9" } })
  assert.equal(model.state.get().environment?.setupState.state, "cancelled")
  assert.equal(live().at(-1)!.milliseconds, environmentReadMs)
  model.close()
})

test("a failed background read is reported for the log and the next read is scheduled", async () => {
  let fail = false
  const { model, reports, live, tick } = harness(() => { if (fail) throw Error("timed out"); return read(view()) })
  model.start()
  await new Promise(resolve => setImmediate(resolve))
  fail = true
  await tick()
  assert.equal(reports.length, 1)
  assert.equal(live().length, 1)
  model.close()
})

test("the output of the last finished run is read once on the first read, and a finished run is never polled", async () => {
  const finished = operation({ state: "failed", endedAtMs: 8, exitCode: 2, outputTail: "boom\n" })
  const { model, sent, live, tick } = harness(request => name(request) === "GetProjectEnvironment" ? read(view({ setupState: { state: "failed", operationId: "op-1", endedAtMs: 8, exitCode: 2, reason: null } })) : operationAnswer(finished))
  model.start()
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(model.state.get().operation?.outputTail, "boom\n")
  await tick()
  await tick()
  assert.deepEqual(sent.map(name), ["GetProjectEnvironment", "GetEnvironmentOperation", "GetProjectEnvironment", "GetProjectEnvironment"], "the operation was fetched once")
  assert.equal(live().at(-1)!.milliseconds, environmentReadMs)
  model.close()
})

test("a finished run whose output cannot be read is reported and does not fail the read", async () => {
  const { model, reports } = harness(request => { if (name(request) === "GetEnvironmentOperation") throw Error("gone"); return read(view({ setupState: { state: "ok", operationId: "op-1", endedAtMs: 8 } })) })
  await model.refresh()
  assert.equal(model.state.get().read, "ready")
  assert.equal(reports.length, 1)
})

test("Update sends one import with no entries, follows that operation by its id, and reads the record again when it ends", async () => {
  let transfer = operation({ operationId: "op-1", kind: "import", sourceLabel: "Mac", entries: [{ kind: "secret", name: "TOKEN", state: "pending", reason: null }] })
  const { model, sent, live, release, flush } = harness(request => {
    switch (name(request)) {
      case "GetProjectEnvironment": return read(view())
      case "ImportProjectEnvironmentEntries": return operationAnswer(transfer)
      case "GetEnvironmentOperation": return operationAnswer(transfer)
      default: throw Error(`unexpected ${name(request)}`)
    }
  })
  model.start()
  await new Promise(resolve => setImmediate(resolve))
  assert.deepEqual(await model.importEntries("kernel-a"), { ok: true })
  assert.deepEqual(sent[1], { ImportProjectEnvironmentEntries: { projectId: "p1", operationId: "op-1", sourceKernelId: "kernel-a" } })
  assert.equal(model.state.get().transfer?.sourceLabel, "Mac")
  await flush()
  assert.deepEqual(sent.at(-1), { GetEnvironmentOperation: { operationId: "op-1", waitAfterUpdates: 0 } }, "a running import is followed by a held read")
  transfer = { ...transfer, state: "succeeded", updates: 3, endedAtMs: 5, entries: [{ kind: "secret", name: "TOKEN", state: "imported", reason: null }] }
  await release()
  assert.equal(model.state.get().transfer?.state, "succeeded")
  assert.deepEqual(sent.map(name).slice(-2), ["GetEnvironmentOperation", "GetProjectEnvironment"])
  assert.equal(model.state.get().operation, null, "the setup output is not replaced by an import")
})

test("one entry is imported by name, and Stop cancels the import that is running", async () => {
  const transfer = operation({ operationId: "op-1", kind: "import" })
  const { model, sent } = harness(request => name(request) === "GetProjectEnvironment" ? read(view()) : operationAnswer(name(request) === "CancelEnvironmentOperation" ? { ...transfer, state: "cancelled" } : transfer))
  await model.refresh()
  await model.importEntries("kernel-a", [{ kind: "file", name: ".env" }])
  assert.deepEqual(sent[1], { ImportProjectEnvironmentEntries: { projectId: "p1", operationId: "op-1", sourceKernelId: "kernel-a", entries: [{ kind: "file", name: ".env" }] } })
  await model.stop()
  assert.deepEqual(sent.find(request => name(request) === "CancelEnvironmentOperation"), { CancelEnvironmentOperation: { operationId: "op-1" } })
  assert.equal(model.state.get().transfer?.state, "cancelled")
})

test("Draft with agent sends the Project and keeps its operation apart from the setup run", async () => {
  const drafted = operation({ operationId: "op-1", kind: "draft" })
  const { model, sent } = harness(request => name(request) === "GetProjectEnvironment" ? read(view({ exists: false, revision: 0 })) : operationAnswer(drafted))
  await model.refresh()
  assert.deepEqual(await model.draftWithAgent(), { ok: true })
  assert.deepEqual(sent[1], { DraftProjectEnvironment: { projectId: "p1", operationId: "op-1" } })
  assert.equal(model.state.get().draft?.kind, "draft")
  assert.equal(model.state.get().operation, null)
})

test("a refused import is the person's to read, and changes nothing", async () => {
  const { model } = harness(request => { if (name(request) === "GetProjectEnvironment") return read(view()); throw Error("The kernel does not know Owner's Mac") })
  await model.refresh()
  assert.deepEqual(await model.importEntries("gone"), { ok: false, message: "The kernel does not know Owner's Mac" })
  assert.equal(model.state.get().transfer, null)
})

test("Check with agent sends the Project, keeps its operation with the agent's, and Accept or dismiss answers with the record", async () => {
  const proposal = { id: "p1", field: "secret" as const, change: "add" as const, text: "STRIPE_SECRET_KEY", evidence: { path: "lib/billing.ts", excerpt: "process.env.STRIPE_SECRET_KEY" } }
  const checking = operation({ operationId: "op-1", kind: "check" })
  const { model, sent } = harness(request => {
    switch (name(request)) {
      case "GetProjectEnvironment": return read(view())
      case "CheckProjectEnvironment": return operationAnswer(checking)
      case "ResolveEnvironmentProposal": return saved(view({ revision: 2, secrets: [{ name: "TOKEN", presence: "missing" }, { name: "STRIPE_SECRET_KEY", presence: "missing" }] }))
      default: throw Error(`unexpected ${name(request)}`)
    }
  })
  await model.refresh()
  assert.deepEqual(await model.checkWithAgent(), { ok: true })
  assert.deepEqual(sent[1], { CheckProjectEnvironment: { projectId: "p1", operationId: "op-1", withAgent: true } })
  assert.equal(model.state.get().draft?.kind, "check")
  assert.equal(model.state.get().operation, null)
  assert.deepEqual(await model.resolveProposal(proposal.id, true), { ok: true })
  assert.deepEqual(sent[2], { ResolveEnvironmentProposal: { projectId: "p1", proposalId: "p1", accept: true } })
  assert.equal(model.state.get().environment?.revision, 2)
})


for (const kind of ["setup", "import", "draft", "check"] as const) test(`a returned browser follows and stops its original ${kind} operation`, async () => {
  let current = operation({ kind })
  const h = harness(request => {
    if (name(request) === "GetProjectEnvironment") return read(view())
    if (name(request) === "CancelEnvironmentOperation") current = { ...current, state: "cancelled", updates: 1 }
    return operationAnswer(current)
  })
  h.model.start(); await h.flush()
  const slot = kind === "import" ? "transfer" : kind === "setup" ? "operation" : "draft"
  await h.model.resumeOperations("opener", [{ id: current.operationId, slot }])
  assert.equal(h.model.state.get()[slot]?.operationId, "op-1")
  assert.equal(h.held.length, 1, "the receiving browser watches the original operation")
  await h.model.stop()
  assert.equal(h.model.state.get()[slot]?.state, "cancelled")
  assert.deepEqual(h.sent.find(request => name(request) === "CancelEnvironmentOperation"), { CancelEnvironmentOperation: { operationId: "op-1" } })
  h.model.close()
})

test("an operation handed over from another Project cannot enter the model", async () => {
  const h = harness(() => operationAnswer(operation({ projectId: "other" })))
  await h.model.resumeOperations("opener", [{ id: "op-1", slot: "transfer" }])
  assert.equal(h.model.state.get().operation, null)
  assert.equal(h.reports.length, 1)
})


test("a transferred operation is read again after a temporary disconnection", async () => {
  let disconnected = true
  const h = harness(request => {
    if (name(request) === "GetProjectEnvironment") return read(view())
    if (disconnected) throw Error("disconnected")
    return operationAnswer(operation({ kind: "import" }))
  })
  h.model.start(); await h.flush()
  await h.model.resumeOperations("opener", [{ id: "op-1", slot: "transfer" }])
  assert.equal(h.model.state.get().transfer, null)
  disconnected = false
  await h.tick()
  assert.equal(h.model.state.get().transfer?.operationId, "op-1")
  h.model.close()
})


test("returning before the first Import reply retains the requested identity", async () => {
  let release!: (answer: unknown) => void
  const h = harness(request => name(request) === "GetProjectEnvironment" ? read(view()) : new Promise(resolve => { release = resolve }))
  await h.model.refresh()
  const importing = h.model.importEntries("source")
  await h.flush()
  assert.deepEqual(handleIds(h.model), ["op-1"])
  release(operationAnswer(operation({ kind: "import" })))
  await importing
  assert.deepEqual(handleIds(h.model), ["op-1"])
  h.model.close()
})


test("an Import queued behind a Save has its identity from the click, and the queued start sends that ID", async () => {
  let releaseSave!: (answer: unknown) => void
  let ids = 0
  const h = harness(request => {
    if (name(request) === "GetProjectEnvironment") return read(view())
    if (name(request) === "SaveProjectEnvironment") return new Promise(resolve => { releaseSave = resolve })
    return operationAnswer(operation({ operationId: "op-1", kind: "import" }))
  }, () => `op-${++ids}`)
  await h.model.refresh()
  const saving = h.model.saveText({ variables: "B=2" })
  await h.flush()
  const importing = h.model.importEntries("source")
  const again = h.model.importEntries("source")
  assert.deepEqual(handleIds(h.model), ["op-1"])
  releaseSave(saved(view({ revision: 2, variables: "B=2" })))
  await saving; await importing; await again
  const started = h.sent.filter(request => name(request) === "ImportProjectEnvironmentEntries")
  assert.equal(started.length, 1)
  assert.equal(JSON.stringify(started[0]).includes("op-1"), true)
  assert.deepEqual(handleIds(h.model), ["op-1"])
  h.model.close()
})

test("a queued Run setup whose Save fails sends nothing and leaves no identity behind", async () => {
  let ids = 0
  const h = harness(request => {
    if (name(request) === "GetProjectEnvironment") return read(view())
    if (name(request) === "SaveProjectEnvironment") throw Error("refused")
    return operationAnswer(operation())
  }, () => `op-${++ids}`)
  await h.model.refresh()
  const running = h.model.runSetup({ script: "make", variables: "A=1" })
  assert.deepEqual(handleIds(h.model), ["op-1"])
  const result = await running
  assert.equal(result.ok, false)
  assert.deepEqual(handleIds(h.model), [])
  assert.equal(h.model.hasUnfinishedOperations(), false)
  assert.equal(h.sent.some(request => name(request) === "RunProjectEnvironmentSetup"), false)
  h.model.close()
})

test("a handed-over start its sender owns is read again until the kernel shows it; an identity no sender owns is released at its first refusal", async () => {
  let known = false
  const h = harness(request => {
    if (name(request) === "GetProjectEnvironment") return read(view())
    if (!known) throw new KernelRefusal("unknown operation")
    return operationAnswer(operation({ kind: "import" }))
  })
  h.model.start(); await h.flush()
  await h.model.resumeOperations("opener", [{ id: "op-1", slot: "transfer", pending: true }])
  assert.equal(h.model.state.get().transfer, null)
  assert.equal(h.model.hasUnfinishedOperations(), true)
  known = true
  await h.tick()
  assert.equal(h.model.state.get().transfer?.operationId, "op-1")
  h.model.close()

  known = false
  const gone = harness(request => { if (name(request) === "GetProjectEnvironment") return read(view()); throw new KernelRefusal("unknown operation") })
  gone.model.start(); await gone.flush()
  await gone.model.resumeOperations("opener", [{ id: "op-2", slot: "transfer" }])
  assert.equal(gone.model.hasUnfinishedOperations(), false)
  gone.model.close()
})

test("an older transferred operation cannot replace the newer operation of its slot", async () => {
  const h = harness(request => {
    const id = (request as { GetEnvironmentOperation: { operationId: string } }).GetEnvironmentOperation.operationId
    return operationAnswer(operation({ kind: "import", operationId: id, startedAtMs: id === "new" ? 2 : 1 }))
  })
  await h.model.resumeOperations("opener", [{ id: "new", slot: "transfer" }, { id: "old", slot: "transfer" }])
  assert.equal(h.model.state.get().transfer?.operationId, "new")
  h.model.close()
})

// MP-08 / MP-09 / MP-10 / MP-11: ownership starts synchronously, before a queued Save or initial reply.
for (const succeeds of [false, true]) test(`a queued Setup owns its prerequisite Save until ${succeeds ? "the operation finishes" : "the Save fails"}`, async () => {
  let release!: (answer: unknown) => void
  const h = harness(request => {
    if (name(request) === "GetProjectEnvironment") return read(view())
    if (name(request) === "SaveProjectEnvironment") return new Promise(resolve => { release = resolve })
    return operationAnswer(operation({ state: "succeeded", endedAtMs: 2 }))
  })
  await h.model.refresh()
  const running = h.model.runSetup({ script: "changed", variables: "A=1" })
  assert.equal(h.model.runSetup({ script: "changed", variables: "A=1" }), running, "a repeated start shares the pending result")
  assert.equal(h.model.hasUnfinishedOperations(), true, "ownership exists before the queue starts")
  await h.flush()
  assert.equal(h.model.hasUnfinishedOperations(), true, "the prerequisite Save belongs to the operation")
  release(succeeds ? saved(view({ setup: { script: "changed" } })) : { Error: { message: "Save refused" } })
  await running
  assert.equal(h.model.hasUnfinishedOperations(), false)
  assert.equal(h.sent.filter(request => name(request) === "RunProjectEnvironmentSetup").length, succeeds ? 1 : 0)
  h.model.close()
})

for (const action of ["Setup", "Import", "Draft", "Check"] as const) test(`a ${action} whose start reply was lost keeps its ID until the kernel says what became of it`, async () => {
  const started = new Map<string, EnvironmentOperationView>()
  let lose = true, known = true
  let ids = 0
  const kind = action === "Setup" ? "setup" : action === "Import" ? "import" : action === "Draft" ? "draft" : "check"
  const h = harness(request => {
    const method = name(request)
    if (method === "GetProjectEnvironment") return read(view())
    const body = (request as Record<string, { operationId: string }>)[method]!
    if (["RunProjectEnvironmentSetup", "ImportProjectEnvironmentEntries", "DraftProjectEnvironment", "CheckProjectEnvironment"].includes(method)) {
      if (!started.has(body.operationId)) started.set(body.operationId, operation({ operationId: body.operationId, kind }))
      if (lose) throw Error("kernel request timed out")
      return operationAnswer(started.get(body.operationId)!)
    }
    if (method === "GetEnvironmentOperation" || method === "CancelEnvironmentOperation") {
      if (lose) throw Error("kernel request timed out")
      const found = started.get(body.operationId)
      if (!found || !known) throw new KernelRefusal("this operation is unknown")
      return operationAnswer(method === "CancelEnvironmentOperation" ? { ...found, state: "cancelled", endedAtMs: 2, updates: 1 } : found)
    }
    return read(view())
  }, () => `op-${++ids}`)
  await h.model.refresh()
  const start = () => action === "Setup" ? h.model.runSetup({ script: "pnpm install", variables: "A=1" }) : action === "Import" ? h.model.importEntries("k2") : action === "Draft" ? h.model.draftWithAgent() : h.model.checkWithAgent()
  assert.equal((await start()).ok, false)
  await h.flush()
  assert.equal(h.model.hasUnfinishedOperations(), true, "an uncertain start keeps its model")
  assert.deepEqual(handleIds(h.model), ["op-1"], "a closed window hands the uncertain ID over")
  assert.equal((await start()).ok, false)
  assert.deepEqual([...started.keys()], ["op-1"], "a repeated start reuses the uncertain ID")
  lose = false
  assert.deepEqual(await h.model.stop(), { ok: true })
  assert.deepEqual(h.sent.filter(request => name(request) === "CancelEnvironmentOperation"), [{ CancelEnvironmentOperation: { operationId: "op-1" } }], "Stop ends the original ID")
  assert.equal(h.model.hasUnfinishedOperations(), false)
  // A start the kernel never began is dropped once the kernel says so.
  lose = true
  await start(); await h.flush()
  assert.deepEqual(handleIds(h.model).includes("op-2"), true)
  lose = false; known = false
  await h.model.refresh()
  assert.equal(handleIds(h.model).includes("op-2"), false)
  assert.equal(h.model.hasUnfinishedOperations(), false)
  h.model.close()
})

// A start queued behind a Save in another window is unknown to the kernel until that Save is done; the receiving window reserves its slot meanwhile.
const startMethods = { operation: "RunProjectEnvironmentSetup", transfer: "ImportProjectEnvironmentEntries", draft: "CheckProjectEnvironment" } as const
for (const slot of ["operation", "transfer", "draft"] as const) {
  const kind = slot === "operation" ? "setup" : slot === "transfer" ? "import" : "check"
  const begin = (model: ProjectEnvironmentModel) => slot === "operation" ? model.runSetup({ script: "pnpm install", variables: "A=1" }) : slot === "transfer" ? model.importEntries("k2") : model.checkWithAgent()
  const kernel = (queuedUnknown: { value: boolean }) => {
    const started = new Map<string, EnvironmentOperationView>()
    return {
      started,
      answer: (request: KernelRequest) => {
        const method = name(request)
        if (method === "GetProjectEnvironment") return read(view())
        const id = (request as Record<string, { operationId: string }>)[method]!.operationId
        if (method === startMethods[slot]) {
          if (!started.has(id)) started.set(id, operation({ operationId: id, kind }))
          return operationAnswer(started.get(id)!)
        }
        const found = started.get(id)
        if (!found) throw new KernelRefusal("this operation is unknown")
        return operationAnswer(method === "CancelEnvironmentOperation" ? { ...found, state: "cancelled", endedAtMs: 2, updates: 1 } : found)
      },
    }
  }

  test(`a ${kind} start its sender still owns stays reserved through any number of refused reads, then is the original ID with progress and Stop`, async () => {
    const k = kernel({ value: true })
    const h = harness(k.answer)
    h.model.start(); await h.flush()
    const queued = [{ id: "queued-1", slot, pending: true }] as const
    await h.model.resumeOperations("opener", queued)
    assert.deepEqual(h.model.state.get().starting, [slot], "the slot is busy")
    // The opener's Save stays pending far beyond its 600 s request timeout, and the opener keeps reporting the start it owns.
    for (let read = 0; read < 2 * 600_000 / environmentReadMs; read++) { await h.model.resumeOperations("opener", queued); await h.tick() }
    assert.deepEqual(h.model.state.get().starting, [slot], "still reserved: an unknown ID only means the start has not reached the kernel")
    assert.equal(h.model.hasUnfinishedOperations(), true)
    assert.deepEqual(await begin(h.model), { ok: true }, "a click is a no-op")
    await h.flush()
    assert.deepEqual([...k.started.keys()], [], "nothing started beside the queued operation")
    // The opener's Save is done and its start reaches the kernel with the same ID; the opener now reports it as a view.
    k.started.set("queued-1", operation({ operationId: "queued-1", kind }))
    await h.model.resumeOperations("opener", [{ id: "queued-1", slot }])
    assert.deepEqual(h.model.state.get().starting, [], "the slot is free once the operation is a view")
    assert.equal(h.model.state.get()[slot]?.operationId, "queued-1")
    assert.deepEqual(await h.model.stop(), { ok: true })
    assert.deepEqual(h.sent.filter(request => name(request) === "CancelEnvironmentOperation"), [{ CancelEnvironmentOperation: { operationId: "queued-1" } }], "Stop ends the original ID")
    assert.deepEqual([...k.started.keys()], ["queued-1"])
    h.model.close()
  })

  test(`a ${kind} start its sender reports ended without beginning (its Save failed) is released at the next refused read, and one click then starts exactly one`, async () => {
    const k = kernel({ value: true })
    let ids = 0
    const h = harness(k.answer, () => `new-${++ids}`)
    h.model.start(); await h.flush()
    const queued = [{ id: "queued-1", slot, pending: true }] as const
    await h.model.resumeOperations("opener", queued)
    for (let read = 0; read < 40; read++) { await h.model.resumeOperations("opener", queued); await h.tick() }
    assert.deepEqual(h.model.state.get().starting, [slot], "still reserved while the opener owns the start")
    assert.deepEqual(await begin(h.model), { ok: true })
    assert.deepEqual([...k.started.keys()], [], "still no second start")
    // A report from another window that does not hold the start says nothing about it.
    await h.model.resumeOperations("other-window", [])
    assert.deepEqual(h.model.state.get().starting, [slot])
    await h.model.resumeOperations("opener", [])
    assert.deepEqual(h.model.state.get().starting, [], "the abandoned start is released")
    assert.equal(h.model.hasUnfinishedOperations(), false)
    await begin(h.model); await h.flush()
    assert.deepEqual([...k.started.keys()], ["new-1"], "exactly one new operation")
    h.model.close()
  })

  test(`a ${kind} start whose sender stops reporting is held for longer than the Save's request timeout, then released`, async () => {
    const k = kernel({ value: true })
    let ids = 0
    const h = harness(k.answer, () => `new-${++ids}`)
    h.model.start(); await h.flush()
    const queued = [{ id: "queued-1", slot, pending: true }] as const
    await h.model.resumeOperations("opener", queued)
    // A report part-way resets the wait: only silence counts.
    for (let read = 0; read < 100; read++) await h.tick()
    await h.model.resumeOperations("opener", queued)
    let reads = 0
    while (h.model.state.get().starting.length > 0 && reads < 1_000) { await h.tick(); reads++ }
    assert.ok(reads * environmentReadMs > 600_000, `held for ${reads} reads after the opener's last report`)
    assert.deepEqual(h.model.state.get().starting, [], "released once the opener is gone")
    await begin(h.model); await h.flush()
    assert.deepEqual([...k.started.keys()], ["new-1"], "exactly one new operation")
    h.model.close()
  })
}

test("a handed-over start does not reserve the slots of the other kinds", async () => {
  const h = harness(request => name(request) === "GetProjectEnvironment" ? read(view()) : operationAnswer(operation({ kind: "check" })))
  await h.model.refresh()
  void h.model.resumeOperations("opener", [{ id: "queued-1", slot: "transfer" }])
  assert.deepEqual(h.model.state.get().starting, ["transfer"])
  h.model.close()
})

test("a settled handover is not reserved again when a window hands it over again", async () => {
  const h = harness(request => name(request) === "GetProjectEnvironment" ? read(view()) : operationAnswer(operation({ kind: "import" })))
  await h.model.refresh()
  await h.model.resumeOperations("opener", [{ id: "op-1", slot: "transfer" }])
  assert.deepEqual(h.model.state.get().starting, [])
  await h.model.resumeOperations("opener", [{ id: "op-1", slot: "transfer" }])
  assert.deepEqual(h.model.state.get().starting, [], "an operation the kernel showed does not reserve its slot again")
  h.model.close()
})

/** A field blur queues a Save whose reply is held; Stop must reach the kernel for the original operation before that reply, and the draft survives it. */
for (const kind of ["setup", "import", "draft", "check"] as const) test(`Stop ends the running ${kind} operation without waiting for a field Save`, async () => {
  let current = operation({ operationId: "op-9", kind })
  let env = view()
  let releaseSave!: () => void
  const saveReply = new Promise<void>(resolve => { releaseSave = resolve })
  const h = harness(async request => {
    switch (name(request)) {
      case "GetProjectEnvironment": return read(kind === "setup" ? { ...env, setupState: current.state === "running" ? running("op-9") : { state: "cancelled", operationId: "op-9", endedAtMs: 5 } } : env)
      case "SaveProjectEnvironment": await saveReply; env = view({ revision: 2, setup: { script: "make" } }); return saved(env)
      case "GetEnvironmentOperation": return operationAnswer(current)
      case "CancelEnvironmentOperation": current = { ...current, state: "cancelled", endedAtMs: 5, updates: 1 }; return operationAnswer(current)
      default: throw Error("unexpected")
    }
  })
  const slot = kind === "import" ? "transfer" : kind === "setup" ? "operation" : "draft"
  h.model.start(); await h.flush()
  if (kind !== "setup") await h.model.resumeOperations("opener", [{ id: "op-9", slot }])
  assert.equal(h.model.state.get()[slot]?.state ?? h.model.state.get().environment?.setupState.state, "running")
  const blurred = h.model.saveText({ script: "make" })
  await h.flush()
  assert.equal(h.sent.some(request => name(request) === "SaveProjectEnvironment"), true, "the blur Save is waiting for its reply")
  const stopped = h.model.stop()
  await h.flush()
  assert.deepEqual(h.sent.filter(request => name(request) === "CancelEnvironmentOperation"), [{ CancelEnvironmentOperation: { operationId: "op-9" } }], "the cancel is sent before the Save is answered")
  releaseSave()
  assert.deepEqual(await blurred, { ok: true })
  assert.deepEqual(await stopped, { ok: true })
  assert.equal(h.model.state.get()[slot]?.state, "cancelled")
  assert.equal(h.model.state.get().environment?.setup.script, "make", "the draft is kept")
  assert.notEqual(h.model.state.get().environment?.setupState.state, "running")
  assert.equal(h.sent.filter(request => name(request) === "CancelEnvironmentOperation").length, 1)
  h.model.close()
})

test("Stop ends an uncertain start without waiting for a field Save", async () => {
  let lose = true
  let env = view()
  let releaseSave!: () => void
  const saveReply = new Promise<void>(resolve => { releaseSave = resolve })
  const h = harness(async request => {
    switch (name(request)) {
      case "GetProjectEnvironment": return read(env)
      case "ImportProjectEnvironmentEntries": if (lose) throw Error("connection lost"); return operationAnswer(operation({ operationId: "op-1", kind: "import" }))
      case "GetEnvironmentOperation": throw Error("connection lost")
      case "SaveProjectEnvironment": await saveReply; env = view({ revision: 2, setup: { script: "make" } }); return saved(env)
      case "CancelEnvironmentOperation": return operationAnswer(operation({ operationId: "op-1", kind: "import", state: "cancelled", endedAtMs: 5, updates: 1 }))
      default: throw Error("unexpected")
    }
  })
  await h.model.refresh()
  assert.equal((await h.model.importEntries("k2")).ok, false)
  await h.flush()
  lose = false
  const blurred = h.model.saveText({ script: "make" })
  await h.flush()
  const stopped = h.model.stop()
  await h.flush()
  assert.deepEqual(h.sent.filter(request => name(request) === "CancelEnvironmentOperation"), [{ CancelEnvironmentOperation: { operationId: "op-1" } }])
  releaseSave()
  await blurred
  assert.deepEqual(await stopped, { ok: true })
  assert.equal(h.model.hasUnfinishedOperations(), false)
  assert.equal(h.model.state.get().environment?.setup.script, "make")
  h.model.close()
})

test("dataplane W5 the remembered Environment keeps every list it draws, Secrets by name and presence only", () => {
  const kept = projectEnvironmentResource.sanitize({ ...view({ secrets: [{ name: "TOKEN", presence: "present" }], files: [{ path: ".env", presence: "missing", sizeBytes: null }] }), api_key: "x" })!
  assert.deepEqual(kept.secrets, [{ name: "TOKEN", presence: "present" }])
  assert.deepEqual([kept.files.length, kept.mcps.length, kept.skills.length, kept.proposals.length], [1, 0, 0, 0])
  assert.equal((kept as unknown as Record<string, unknown>).api_key, undefined)
  assert.equal(projectEnvironmentResource.sanitize({ ...view(), secrets: [{ name: "TOKEN", presence: "present", value: "v" }] })!.secrets[0]!.name, "TOKEN")
  assert.equal(projectEnvironmentResource.sanitize({ ...view(), files: undefined }), undefined)
})
