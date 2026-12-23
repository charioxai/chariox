// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The eight owner requests of the Project Environment and the answers to them.
import { variantPayload } from "../platform/kernel-response.js"
import { environmentOperationView, projectEnvironmentView, type EnvironmentEntryRef, type EnvironmentOperationView, type ProjectEnvironmentDraft, type ProjectEnvironmentView } from "./project-environment.js"

export const getProjectEnvironmentRequest = (projectId: string) => ({ GetProjectEnvironment: { projectId } }) as const

export const saveProjectEnvironmentRequest = (projectId: string, expectedRevision: number, draft: ProjectEnvironmentDraft) => ({ SaveProjectEnvironment: { projectId, expectedRevision, ...draft } }) as const

/** The value goes into the Vault of the kernel that receives the request; the name must already be a Secret row of the Environment. */
export const setProjectEnvironmentSecretRequest = (projectId: string, name: string, value: string) => ({ SetProjectEnvironmentSecret: { projectId, name, source: { value } } }) as const

/** The value moves from an entry of the same kernel's Vault, named by its id, to the Secret inside the kernel: no value is sent. */
export const setProjectEnvironmentSecretFromVaultRequest = (projectId: string, name: string, vaultEntryId: string) => ({ SetProjectEnvironmentSecret: { projectId, name, source: { vaultEntry: vaultEntryId } } }) as const

/** The client chooses the operation id, so a repeated request answers the operation that is running. */
export const runProjectEnvironmentSetupRequest = (projectId: string, operationId: string) => ({ RunProjectEnvironmentSetup: { projectId, operationId } }) as const

/** Brings entries from another kernel of the same user; without `entries` it brings everything this kernel lacks. */
export const importProjectEnvironmentEntriesRequest = (projectId: string, operationId: string, sourceKernelId: string, entries?: readonly EnvironmentEntryRef[]) =>
  ({ ImportProjectEnvironmentEntries: { projectId, operationId, sourceKernelId, ...(entries ? { entries } : {}) } }) as const

/** An idle agent of the Project on that kernel reads its files and writes the Environment fields as revision 1. */
export const draftProjectEnvironmentRequest = (projectId: string, operationId: string) =>
  ({ DraftProjectEnvironment: { projectId, operationId } }) as const

/** The kernel compares what the Project's files declare with the saved Environment and proposes changes; with `withAgent` an idle agent of the Project adds its own. */
export const checkProjectEnvironmentRequest = (projectId: string, operationId: string, withAgent: boolean) =>
  ({ CheckProjectEnvironment: { projectId, operationId, withAgent } }) as const

/** Accept applies the proposal as a Save; dismissing keeps it from being proposed again. */
export const resolveEnvironmentProposalRequest = (projectId: string, proposalId: string, accept: boolean) =>
  ({ ResolveEnvironmentProposal: { projectId, proposalId, accept } }) as const

/** With `waitAfterUpdates` the kernel holds the answer until the operation has more updates than that, or has ended. */
export const getEnvironmentOperationRequest = (operationId: string, waitAfterUpdates?: number) =>
  ({ GetEnvironmentOperation: { operationId, ...(waitAfterUpdates === undefined ? {} : { waitAfterUpdates }) } }) as const

export const cancelEnvironmentOperationRequest = (operationId: string) => ({ CancelEnvironmentOperation: { operationId } }) as const

const payload = (response: unknown, variant: string): Record<string, unknown> | null => response !== null && typeof response === "object" ? variantPayload<Record<string, unknown>>(response as Record<string, unknown>, variant) : null

export function projectEnvironmentRead(response: unknown): ProjectEnvironmentView {
  const read = payload(response, "ProjectEnvironment")
  if (!read) throw Error("The machine did not answer with the Project Environment")
  return projectEnvironmentView(read.environment)
}

/** `conflict` carries the current record: nothing was written. */
export type ProjectEnvironmentSaveAnswer = { readonly kind: "saved" | "conflict"; readonly environment: ProjectEnvironmentView }

export function projectEnvironmentSaveAnswer(response: unknown): ProjectEnvironmentSaveAnswer {
  const saved = payload(response, "ProjectEnvironmentSaved")
  if (saved) return { kind: "saved", environment: projectEnvironmentView(saved.environment) }
  const conflict = payload(response, "ProjectEnvironmentConflict")
  if (conflict) return { kind: "conflict", environment: projectEnvironmentView(conflict.environment) }
  throw Error("The machine did not confirm the save")
}

export function environmentOperationAnswer(response: unknown): EnvironmentOperationView {
  const answer = payload(response, "EnvironmentOperation")
  if (!answer) throw Error("The machine did not answer with the operation")
  return environmentOperationView(answer.operation)
}
