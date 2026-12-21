// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What a Cloud machine launch does for the Project's Environment once the new machine's kernel answers: Update from the machine it launched from, then Setup.
// A step that cannot finish stops with the sentence the launch popup shows; launching again repeats only what is not done.
import type { KernelLink } from "../platform/kernel-link.js"
import { environmentOperationAnswer, getEnvironmentOperationRequest, getProjectEnvironmentRequest, importProjectEnvironmentEntriesRequest, projectEnvironmentRead, runProjectEnvironmentSetupRequest } from "./project-environment-requests.js"
import type { EnvironmentEntryRef, EnvironmentOperationView } from "./project-environment.js"

/** The Environment step failed for good, so the launch cannot continue; the message says what happened and is meant to be shown as it is. An operation still running past its limit is a plain error: launching again keeps waiting for it. */
export class EnvironmentPreparationFailed extends Error {}

export interface EnvironmentPreparation {
  /** The new machine's kernel. */
  readonly link: Pick<KernelLink, "send">
  readonly newId: () => string
  readonly wait: (ms: number) => Promise<void>
  readonly now: () => number
}

/** Progress belongs to one retained launch, including an import whose response was lost. */
export interface EnvironmentPreparationProgress {
  entriesImported: boolean
  importOperationId?: string
}

const pollMs = 1_000
const importLimitMs = 10 * 60_000
const setupLimitMs = 30 * 60_000

async function finish(deps: EnvironmentPreparation, started: EnvironmentOperationView, limitMs: number, what: string): Promise<EnvironmentOperationView> {
  const deadline = deps.now() + limitMs
  let operation = started
  while (operation.state === "running") {
    if (deps.now() >= deadline) throw new Error(`${what} is still running on the new machine. Launch again to keep waiting.`)
    await deps.wait(pollMs)
    operation = environmentOperationAnswer(await deps.link.send(getEnvironmentOperationRequest(operation.operationId)))
  }
  return operation
}

async function bringEntries(deps: EnvironmentPreparation, projectId: string, source: { readonly kernelId: string; readonly name: string }, progress: EnvironmentPreparationProgress, entries?: readonly EnvironmentEntryRef[]): Promise<void> {
  progress.importOperationId ??= deps.newId()
  const operation = await finish(deps, environmentOperationAnswer(await deps.link.send(importProjectEnvironmentEntriesRequest(projectId, progress.importOperationId, source.kernelId, entries))), importLimitMs, "Bringing the Environment")
  // A terminal answer permits a fresh attempt; an uncertain answer keeps following this operation.
  delete progress.importOperationId
  const failed = operation.entries.filter(entry => entry.state === "failed")
  if (failed.length > 0) throw new EnvironmentPreparationFailed(`${failed.map(entry => entry.name).join(", ")} could not be brought from ${source.name}: ${[...new Set(failed.map(entry => entry.reason ?? "it failed"))].join("; ")}.`)
  if (operation.state !== "succeeded") throw new EnvironmentPreparationFailed(`The Environment could not be brought from ${source.name}: ${operation.reason ?? "the import did not finish"}.`)
}

async function runSetup(deps: EnvironmentPreparation, projectId: string): Promise<void> {
  const view = projectEnvironmentRead(await deps.link.send(getProjectEnvironmentRequest(projectId)))
  if (!view.exists || view.setupState.state === "ok") return
  if (view.setupState.state !== "running" && view.setup.script.trim() === "") return
  const started = environmentOperationAnswer(await deps.link.send(view.setupState.state === "running"
    ? getEnvironmentOperationRequest(view.setupState.operationId)
    : runProjectEnvironmentSetupRequest(projectId, deps.newId())))
  const operation = await finish(deps, started, setupLimitMs, "Setup")
  if (operation.state !== "succeeded") throw new EnvironmentPreparationFailed(`Setup failed on the new machine${operation.exitCode !== null ? ` (exit code ${operation.exitCode})` : ""}${operation.reason ? `: ${operation.reason}` : ""}.`)
}

/** `entries` brings only those entries; without it, everything the new machine does not have yet. */
export async function prepareEnvironment(deps: EnvironmentPreparation, projectId: string, source: { readonly kernelId: string; readonly name: string }, progress: EnvironmentPreparationProgress = { entriesImported: false }, entries?: readonly EnvironmentEntryRef[]): Promise<void> {
  if (!progress.entriesImported) {
    await bringEntries(deps, projectId, source, progress, entries)
    progress.entriesImported = true
  }
  await runSetup(deps, projectId)
}
