import { lstat, readFile, realpath, stat, writeFile } from "node:fs/promises"
import { basename, dirname, isAbsolute, relative, resolve as resolvePath, sep } from "node:path"

import type { WorkflowPublicationSnapshot } from "./kernel-types.js"
import {
  resolveWorkflowPublicationDeploymentContract,
  workflowPublicationAllowedProviders,
  workflowPublicationDeploymentContractPath,
  type WorkflowPublicationPackageContractMetadata,
  type WorkflowPublicationDeploymentContract,
} from "./workflow-publication-deployment-contract.js"

export type PublicationProviderModelProfile = {
  provider: string
  model?: string | null
  effort?: string | null
}

export type PublicationProviderModelOverride = {
  agent_id: string
  node_ids?: string[]
  captured: PublicationProviderModelProfile
  replacement?: PublicationProviderModelProfile | null
}

export type WorkflowPublicationBindings = {
  schema_version: number
  provider_model_overrides?: PublicationProviderModelOverride[]
}

export type WorkflowPublicationBindingsPackage = {
  root: string
  publicationJsonPath: string
  snapshotPath: string
  bindingsPath: string
  snapshot: WorkflowPublicationSnapshot
  bindings: WorkflowPublicationBindings
  bindingsExisted: boolean
  deploymentContract: WorkflowPublicationDeploymentContract | null
}

export async function loadWorkflowPublicationBindingsPackage(
  packagePath: string,
): Promise<WorkflowPublicationBindingsPackage> {
  const target = resolvePath(packagePath)
  const targetStat = await stat(target)
  const publicationJsonPath = targetStat.isFile() ? target : resolvePath(target, "publication.json")
  const root = targetStat.isFile() ? dirname(target) : target
  const publicationPackage = parseJsonObject(await readFile(publicationJsonPath, "utf8"), publicationJsonPath)
  const bindingsName = typeof publicationPackage.default_bindings_path === "string" && publicationPackage.default_bindings_path.trim()
    ? publicationPackage.default_bindings_path.trim()
    : "bindings.local.json"
  const snapshotPath = await resolveContainedExistingFile(root, "workflow.snapshot.json", "workflow snapshot path")
  const bindingsPath = await resolveContainedPackagePath(root, bindingsName, "publication bindings path")
  const snapshot = parseJsonObject(await readFile(snapshotPath, "utf8"), snapshotPath) as WorkflowPublicationSnapshot
  const loaded = await readBindingsOrDefault(bindingsPath, snapshot)
  const deploymentContract = await loadDeploymentContract(root, publicationPackage)
  validatePackageProviderBindings(snapshot, loaded.bindings, deploymentContract)
  return {
    root,
    publicationJsonPath,
    snapshotPath,
    bindingsPath,
    snapshot,
    bindings: loaded.bindings,
    bindingsExisted: loaded.existed,
    deploymentContract,
  }
}

export function formatWorkflowPublicationBindings(packageState: WorkflowPublicationBindingsPackage) {
  const overrides = packageState.bindings.provider_model_overrides ?? []
  const lines = [
    `publication bindings ${displayPath(packageState.bindingsPath)}`,
    `package ${displayPath(packageState.root)}`,
  ]
  if (overrides.length === 0) {
    lines.push("no provider/model bindings")
    return lines.join("\n")
  }
  for (const override of overrides) {
    const nodes = override.node_ids?.length ? override.node_ids.join(",") : "-"
    lines.push(`${override.agent_id} nodes=${nodes} captured=${profileLabel(override.captured)} replacement=${override.replacement ? profileLabel(override.replacement) : "default"}`)
  }
  if (!packageState.bindingsExisted) {
    lines.push("local bindings file has not been created yet")
  }
  return lines.join("\n")
}

export async function setWorkflowPublicationBinding(
  packagePath: string,
  agentId: string,
  replacement: PublicationProviderModelProfile,
) {
  const packageState = await loadWorkflowPublicationBindingsPackage(packagePath)
  const binding = bindingForAgent(packageState.bindings, packageState.snapshot, agentId)
  const normalized = normalizeProfile(replacement)
  if (packageState.deploymentContract) {
    const allowed = workflowPublicationAllowedProviders(
      packageState.deploymentContract,
      agentId,
      binding.captured.provider,
    )
    if (!allowed.includes(normalized.provider)) {
      throw new Error(`provider ${normalized.provider} is not packaged for agent ${agentId}`)
    }
  }
  binding.replacement = normalized
  await saveWorkflowPublicationBindings(packageState)
  return packageState
}

async function loadDeploymentContract(
  root: string,
  publicationPackage: Record<string, unknown>,
): Promise<WorkflowPublicationDeploymentContract | null> {
  if (publicationPackage.package_version !== 4) return null
  const metadata = publicationPackage as WorkflowPublicationPackageContractMetadata
  const path = workflowPublicationDeploymentContractPath(metadata)
  if (!path) throw new Error("publication package v4 is missing deployment_contract")
  const contractPath = await resolveContainedExistingFile(root, path, "deployment contract path")
  const value = parseJsonObject(await readFile(contractPath, "utf8"), path)
  return resolveWorkflowPublicationDeploymentContract(metadata, value).contract
}

function validatePackageProviderBindings(
  snapshot: WorkflowPublicationSnapshot,
  bindings: WorkflowPublicationBindings,
  contract: WorkflowPublicationDeploymentContract | null,
): void {
  if (!contract) return
  const agents = new Map((snapshot.agents ?? []).map((agent) => [agent.id, agent] as const))
  const overrides = bindings.provider_model_overrides ?? []
  if (overrides.length !== agents.size || new Set(overrides.map((binding) => binding.agent_id)).size !== agents.size) {
    throw new Error("publication bindings template does not match workflow agents")
  }
  for (const binding of overrides) {
    const agent = agents.get(binding.agent_id)
    if (!agent || agent.provider !== binding.captured.provider) {
      throw new Error(`publication bindings captured provider does not match workflow agent ${binding.agent_id}`)
    }
    workflowPublicationAllowedProviders(contract, binding.agent_id, binding.captured.provider)
  }
}

export async function clearWorkflowPublicationBinding(packagePath: string, agentId: string) {
  const packageState = await loadWorkflowPublicationBindingsPackage(packagePath)
  const binding = bindingForAgent(packageState.bindings, packageState.snapshot, agentId)
  binding.replacement = null
  await saveWorkflowPublicationBindings(packageState)
  return packageState
}

function parseJsonObject(content: string, filePath: string): Record<string, unknown> {
  const parsed = JSON.parse(content)
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    throw new Error(`${basename(filePath)} must contain a JSON object`)
  }
  return parsed as Record<string, unknown>
}

async function readBindingsOrDefault(
  bindingsPath: string,
  snapshot: WorkflowPublicationSnapshot,
): Promise<{ bindings: WorkflowPublicationBindings; existed: boolean }> {
  try {
    const bindings = parseJsonObject(await readFile(bindingsPath, "utf8"), bindingsPath) as WorkflowPublicationBindings
    if (bindings.schema_version !== 1) {
      throw new Error(`unsupported publication bindings schema_version ${bindings.schema_version}`)
    }
    return { bindings, existed: true }
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error
  }
  return { bindings: defaultWorkflowPublicationBindings(snapshot), existed: false }
}

function defaultWorkflowPublicationBindings(snapshot: WorkflowPublicationSnapshot): WorkflowPublicationBindings {
  return {
    schema_version: 1,
    provider_model_overrides: (snapshot.agents ?? []).map((agent) => ({
      agent_id: agent.id,
      node_ids: (snapshot.workflow.nodes ?? [])
        .filter((node) => node.agent_id === agent.id)
        .map((node) => node.id),
      captured: {
        provider: agent.provider,
        model: agent.model ?? null,
        effort: agent.effort ?? null,
      },
      replacement: null,
    })),
  }
}

function bindingForAgent(
  bindings: WorkflowPublicationBindings,
  snapshot: WorkflowPublicationSnapshot,
  agentId: string,
) {
  bindings.provider_model_overrides ??= []
  let binding = bindings.provider_model_overrides.find((candidate) => candidate.agent_id === agentId)
  if (binding) return binding
  const agent = (snapshot.agents ?? []).find((candidate) => candidate.id === agentId)
  if (!agent) {
    throw new Error(`agent ${agentId} was not found in workflow trigger snapshot`)
  }
  binding = {
    agent_id: agent.id,
    node_ids: (snapshot.workflow.nodes ?? [])
      .filter((node) => node.agent_id === agent.id)
      .map((node) => node.id),
    captured: {
      provider: agent.provider,
      model: agent.model ?? null,
      effort: agent.effort ?? null,
    },
    replacement: null,
  }
  bindings.provider_model_overrides.push(binding)
  return binding
}

function normalizeProfile(profile: PublicationProviderModelProfile): PublicationProviderModelProfile {
  return {
    provider: profile.provider,
    model: optionalValue(profile.model),
    effort: optionalValue(profile.effort),
  }
}

function optionalValue(value: string | null | undefined) {
  if (value == null) return null
  const trimmed = value.trim()
  if (!trimmed || trimmed === "-") return null
  return trimmed
}

async function saveWorkflowPublicationBindings(packageState: WorkflowPublicationBindingsPackage) {
  await writeFile(packageState.bindingsPath, `${JSON.stringify(packageState.bindings, null, 2)}\n`)
  packageState.bindingsExisted = true
}

function profileLabel(profile: PublicationProviderModelProfile) {
  const model = profile.model ? `/${profile.model}` : ""
  const effort = profile.effort ? ` effort=${profile.effort}` : ""
  return `${profile.provider}${model}${effort}`
}

async function resolveContainedPackagePath(root: string, candidate: string, label: string): Promise<string> {
  if (!candidate || candidate.includes("\0")) {
    throw new Error(`${label} must stay inside the package directory`)
  }
  const fullPath = resolvePath(root, candidate)
  const rel = relative(root, fullPath)
  if (!rel || isAbsolute(rel) || rel === ".." || rel.startsWith(`..${sep}`)) {
    throw new Error(`${label} must stay inside the package directory`)
  }
  const realRoot = await realpath(root)
  const parentReal = await realpath(dirname(fullPath)).catch(() => null)
  if (parentReal) {
    const parentRel = relative(realRoot, parentReal)
    if (isAbsolute(parentRel) || parentRel === ".." || parentRel.startsWith(`..${sep}`)) {
      throw new Error(`${label} must stay inside the package directory`)
    }
  }
  const linkInfo = await lstat(fullPath).catch((error: NodeJS.ErrnoException) => {
    if (error.code === "ENOENT") return null
    throw error
  })
  if (linkInfo?.isSymbolicLink()) {
    const realTarget = await realpath(fullPath)
    const realRel = relative(realRoot, realTarget)
    if (!realRel || isAbsolute(realRel) || realRel === ".." || realRel.startsWith(`..${sep}`)) {
      throw new Error(`${label} must stay inside the package directory`)
    }
  }
  return fullPath
}

async function resolveContainedExistingFile(root: string, candidate: string, label: string): Promise<string> {
  const fullPath = await resolveContainedPackagePath(root, candidate, label)
  const realRoot = await realpath(root)
  const realTarget = await realpath(fullPath)
  const realRel = relative(realRoot, realTarget)
  if (!realRel || isAbsolute(realRel) || realRel === ".." || realRel.startsWith(`..${sep}`)) {
    throw new Error(`${label} must stay inside the package directory`)
  }
  return realTarget
}

function displayPath(filePath: string) {
  return filePath
}
