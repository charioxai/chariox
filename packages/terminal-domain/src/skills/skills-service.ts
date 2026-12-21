// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What the Skills window and the prompt may ask the kernel, and what a reply must carry before it is believed.
import { SKILLS_V2_RUNTIME_CAPABILITY, skillsV2Request, type NativeSkillDetails, type SkillCatalogMutation, type SkillLoadRecord, type SkillReviewReceipt, type SkillSelection, type SkillsV2Request, type SkillsV2Response } from "../requests/skills-v2-requests.js"
import type { KernelId, KernelLink } from "../platform/kernel-link.js"
import type { Navigator } from "../navigator/navigator.js"
import { skillCatalogView, type SkillCatalogView } from "./skills-catalog.js"

export type SkillsSend = (request: SkillsV2Request) => Promise<SkillsV2Response>
export type SkillPreview = Extract<SkillsV2Response, { kind: "preview" }>
export type SkillDetail = Extract<SkillsV2Response, { kind: "detail" | "native_details" }>
export type RepositoryUpdate = Extract<SkillsV2Response, { kind: "repository_update" }>
export type RepositoryListing = Extract<SkillsV2Response, { kind: "repository" }> & { readonly url: string }

/** One Skills request on a kernel's shared connection; the kernel's refusal reaches the person as the sentence it gave. */
export function skillsSend(navigator: Navigator, kernelId: KernelId): SkillsSend {
  return async request => {
    const reply = await navigator.requestKernel(kernelId, skillsV2Request(request)) as { SkillsV2?: { result?: SkillsV2Response }; Error?: { message?: string } }
    if (reply.Error) throw new Error(reply.Error.message || "The machine refused the Skills request.")
    if (!reply.SkillsV2?.result) throw new Error("This machine did not answer with Skills. Update or reconnect it.")
    return reply.SkillsV2.result
  }
}

/** Protocol support does not mean a runnable Skills service: the kernel lists the capability once its service is up. */
export async function skillsRuntimeAvailable(navigator: Navigator, kernelId: KernelId): Promise<boolean> {
  const reply = await navigator.requestKernel(kernelId, { RelayStatus: null }) as { RelayStatus?: { status?: { capabilities?: unknown } } }
  const capabilities = reply.RelayStatus?.status?.capabilities
  return Array.isArray(capabilities) && capabilities.includes(SKILLS_V2_RUNTIME_CAPABILITY)
}

export async function readSkillCatalog(send: SkillsSend, projectId: string | null, agentId: string | null): Promise<SkillCatalogView> {
  const result = await send({ action: "catalog", project_id: projectId, agent_id: agentId })
  const catalog = skillCatalogView(result)
  if (!catalog) throw new Error("The machine did not return a skills catalog. Refresh and try again.")
  return catalog
}

export async function readSkillLoads(send: SkillsSend, sessionId: string, agentId: string): Promise<SkillLoadRecord[]> {
  const result = await send({ action: "loads", session_id: sessionId, agent_id: agentId })
  if (result.kind !== "loads") throw new Error("The machine did not return the skill load history.")
  return result.records
}

export async function readSkillDetail(send: SkillsSend, skillId: string, projectId: string | null): Promise<Extract<SkillDetail, { kind: "detail" }>> {
  const result = await send({ action: "get", skill_id: skillId, project_id: projectId })
  if (result.kind !== "detail") throw new Error("The machine did not return this skill. Refresh and open it again.")
  return result
}

/** A provider's own skill, read for the focused agent or, with no agent, from the installed provider; the kernel's answer must be the entry that was asked for. */
export async function readNativeSkill(send: SkillsSend, agentId: string | null, selection: SkillSelection): Promise<NativeSkillDetails> {
  if (selection.source !== "native") throw new Error("Choose a skill From a provider.")
  const result = await send({ action: "native_details", agent_id: agentId, selection })
  if (result.kind !== "native_details") throw new Error("The machine did not return this provider skill.")
  const actual = result.details.entry.selection
  if (actual.source !== "native" || actual.entry_id !== selection.entry_id || actual.provider !== selection.provider || actual.account_profile !== selection.account_profile
    || actual.execution_id !== selection.execution_id || actual.inventory_revision !== selection.inventory_revision || actual.name !== selection.name)
    throw new Error("The provider skill changed. Refresh and choose it again.")
  return result.details
}

export async function resolveRepository(send: SkillsSend, url: string): Promise<RepositoryListing> {
  const result = await send({ action: "resolve_repository", url })
  if (result.kind !== "repository") throw new Error("The machine did not return the repository's skills.")
  return { ...result, url }
}

/** What a source-backed package would change at its repository's current commit, as the change to review; nothing is changed. */
export async function resolveRepositoryUpdate(send: SkillsSend, packageId: string): Promise<RepositoryUpdate> {
  const result = await send({ action: "resolve_repository_update", package_id: packageId })
  if (result.kind !== "repository_update" || result.package_id !== packageId) throw new Error("The machine did not return this package's update.")
  return result
}

export function requireReview(receipt: SkillReviewReceipt | undefined, now = Date.now()): SkillReviewReceipt {
  if (!receipt?.id?.trim() || !receipt.mutation_sha256?.trim() || !Number.isFinite(receipt.expires_at_ms) || receipt.expires_at_ms <= now)
    throw new Error("Review the changes again: the home review receipt is missing or expired.")
  return receipt
}

/** The kernel's own preview of what a change touches, the collisions it would cause and the receipt that lets it be published. */
export async function previewSkillChange(send: SkillsSend, mutation: SkillCatalogMutation): Promise<SkillPreview> {
  const result = await send({ action: "preview", mutation })
  if (result.kind !== "preview") throw new Error("The machine did not return the affected skills.")
  if (result.expected_revision !== mutation.expected_revision) throw new Error("The skills changed while you were reviewing. Refresh and repeat the action.")
  if (result.collisions.length) throw new Error(`${result.collisions.join("; ")}. Rename or explicitly replace the installed skill.`)
  requireReview(result.review_receipt)
  return result
}

export async function publishSkillChange(send: SkillsSend, mutation: SkillCatalogMutation, receipt: SkillReviewReceipt): Promise<void> {
  const result = await send({ action: "mutate", mutation, review_receipt_id: requireReview(receipt).id })
  if (result.kind !== "published") throw new Error("The machine did not publish the change. Refresh and repeat the action.")
}

/** A prompt with `$skill` references goes to the kernel's Skills service, which resolves them; the reply is shaped like a plain prompt's so one path confirms both. */
export async function submitWithSkills(link: Pick<KernelLink, "send">, submit: Extract<SkillsV2Request, { action: "submit" }>): Promise<Record<string, unknown>> {
  const status = await link.send<{ RelayStatus?: { status?: { capabilities?: unknown } } }>({ RelayStatus: null })
  const capabilities = status.RelayStatus?.status?.capabilities
  if (!Array.isArray(capabilities) || !capabilities.includes(SKILLS_V2_RUNTIME_CAPABILITY))
    throw new Error("This machine has no Skills service, so a $skill cannot be sent. Update the machine or remove the $skill; your draft is kept.")
  const reply = await link.send<{ SkillsV2?: { result?: SkillsV2Response } }>(skillsV2Request(submit), { expectedFailure: (_message, code) => code === "attachment_not_found" })
  const result = reply.SkillsV2?.result
  if (result?.kind !== "submitted") throw new Error("The machine did not confirm this prompt. Your draft is kept; check the Room before retrying.")
  return { PromptSubmitted: { outcome: result.outcome, session_id: result.session_id } }
}
