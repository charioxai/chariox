import { isDeepStrictEqual } from "node:util"

import {
  listConnectorsRequest,
  listCredentialsRequest,
  listMcpServersRequest,
  listScriptsRequest,
} from "@chariox/kernel-client/ipc-requests"
import {
  validateWorkflowPublicationDeploymentExtensions,
  type WorkflowPublicationDeploymentExtensionRequirement,
} from "@chariox/kernel-client/workflow-publication-deployment-contract"

import type {
  KernelLookupClient,
  WorkflowPublicationRequirements,
} from "./publication-types.js"

export async function validatePublicationRequirements(
  requirements: WorkflowPublicationRequirements,
  client: KernelLookupClient,
  workspaceId?: string,
) {
  const record = objectRecord(requirements, "publication requirements")
  if (record.schema_version === 1) {
    return validateLegacyRequirements(requirements as Extract<WorkflowPublicationRequirements, { schema_version: 1 }>, client, workspaceId)
  }
  if (record.schema_version === 2) {
    return validateExactExtensionRequirements(requirements as Extract<WorkflowPublicationRequirements, { schema_version: 2 }>, client, workspaceId)
  }
  throw new Error(`unsupported publication requirements schema_version ${record.schema_version}`)
}

async function validateLegacyRequirements(
  requirements: Extract<WorkflowPublicationRequirements, { schema_version: 1 }>,
  client: KernelLookupClient,
  workspaceId?: string,
) {
  const mcps = optionalRequirementArray(requirements.mcps, "publication requirements mcps")
  const skills = optionalRequirementArray(requirements.skills, "publication requirements skills")
  const scripts = optionalRequirementArray(requirements.scripts, "publication requirements scripts")
  const connectors = optionalRequirementArray(requirements.connectors, "publication requirements connectors")
  const credentials = optionalRequirementArray(requirements.credentials, "publication requirements credentials")
  const missing = [
    ...await missingNamedRequirements("mcp", mcps, () => listKernelNames(client, listMcpServersRequest(workspaceId), "McpServersListed", "mcps"), "publication requirements mcps"),
    ...await missingNamedRequirements("skill", skills, noInstalledSkillExtensions, "publication requirements skills"),
    ...await missingNamedRequirements("script", scripts, () => listKernelNames(client, listScriptsRequest(workspaceId), "ScriptsListed", "scripts"), "publication requirements scripts"),
    ...await missingNamedRequirements("connector", connectors, () => listKernelNames(client, listConnectorsRequest(), "ConnectorsListed", "connectors"), "publication requirements connectors"),
    ...await missingNamedRequirements("credential", credentials, () => listKernelNames(client, listCredentialsRequest(), "CredentialsListed", "credentials"), "publication requirements credentials"),
  ]
  if (missing.length > 0) {
    throw new Error(`publication requirements are missing: ${missing.join(", ")}`)
  }
}

async function validateExactExtensionRequirements(
  requirements: Extract<WorkflowPublicationRequirements, { schema_version: 2 }>,
  client: KernelLookupClient,
  workspaceId?: string,
) {
  const record = objectRecord(requirements, "publication requirements")
  requireExactKeys(
    record,
    ["schema_version", "extensions", "credential_slots", "network_destinations"],
    "publication requirements",
  )
  const extensions = validateWorkflowPublicationDeploymentExtensions(
    requireArray(record.extensions, "publication requirements extensions"),
  )
  const credentialSlots = requireArray(record.credential_slots, "publication requirements credential_slots")
  const expectedCredentialSlots = extensions
    .flatMap((extension) => extension.credential_slots)
    .sort(compareCredentialSlotIds)
  if (!isDeepStrictEqual([...credentialSlots].sort(compareCredentialSlotIds), expectedCredentialSlots)) {
    throw new Error("publication requirements credential_slots do not match the exact extension requirements")
  }
  const networkDestinations = requireArray(record.network_destinations, "publication requirements network_destinations")
  const expectedNetworkDestinations = extensions
    .flatMap((extension) => extension.network_destinations)
    .sort(compareRequirementIds)
  if (!isDeepStrictEqual([...networkDestinations].sort(compareRequirementIds), expectedNetworkDestinations)) {
    throw new Error("publication requirements network_destinations do not match the exact extension requirements")
  }

  const missing = [
    ...await missingExactExtensionKind("mcp", extensions, () => listKernelNames(client, listMcpServersRequest(workspaceId), "McpServersListed", "mcps")),
    ...await missingExactExtensionKind("script", extensions, () => listKernelNames(client, listScriptsRequest(workspaceId), "ScriptsListed", "scripts")),
    ...await missingExactExtensionKind("connector", extensions, () => listKernelNames(client, listConnectorsRequest(), "ConnectorsListed", "connectors")),
  ]
  if (missing.length > 0) {
    throw new Error(`publication requirements are missing: ${missing.join(", ")}`)
  }
}

async function missingExactExtensionKind(
  kind: WorkflowPublicationDeploymentExtensionRequirement["kind"],
  requirements: readonly WorkflowPublicationDeploymentExtensionRequirement[],
  loadAvailable: () => Promise<Set<string>>,
) {
  return missingNamedRequirements(
    kind,
    requirements.filter((requirement) => requirement.kind === kind),
    loadAvailable,
  )
}

function objectRecord(value: unknown, label: string): Record<string, unknown> {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    throw new Error(`${label} must be an object`)
  }
  return value as Record<string, unknown>
}

function requireArray(value: unknown, label: string): unknown[] {
  if (!Array.isArray(value)) throw new Error(`${label} must be an array`)
  return value
}

function optionalRequirementArray(value: unknown, label: string): readonly { name?: unknown }[] | undefined {
  if (value === undefined) return undefined
  return requireArray(value, label) as readonly { name?: unknown }[]
}

function requireExactKeys(record: Record<string, unknown>, keys: readonly string[], label: string) {
  const expected = new Set(keys)
  if (Object.keys(record).some((key) => !expected.has(key)) || Object.keys(record).length !== expected.size) {
    throw new Error(`${label} fields are invalid`)
  }
}

function compareRequirementIds(left: unknown, right: unknown) {
  return requirementId(left).localeCompare(requirementId(right))
}

function compareCredentialSlotIds(left: unknown, right: unknown) {
  return credentialSlotId(left).localeCompare(credentialSlotId(right))
}

function requirementId(value: unknown) {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return ""
  const id = (value as Record<string, unknown>).id
  return typeof id === "string" ? id : ""
}

function credentialSlotId(value: unknown) {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return ""
  const slotId = (value as Record<string, unknown>).slot_id
  return typeof slotId === "string" ? slotId : ""
}

async function missingNamedRequirements(
  kind: string,
  requirements: readonly { name?: unknown }[] | undefined,
  loadAvailable: () => Promise<Set<string>>,
  label = `publication requirements ${kind}`,
) {
  const required = uniqueNames(requirements, label)
  if (required.length === 0) return []
  const available = await loadAvailable()
  return required
    .filter((name) => !available.has(name))
    .map((name) => `${kind}:${name}`)
}

async function listKernelNames(
  client: KernelLookupClient,
  request: Record<string, unknown>,
  variant: string,
  field: string,
) {
  const response = await client.send(request)
  if (!response || typeof response !== "object" || Array.isArray(response)) {
    throw new Error(`publication requirements kernel lookup failed (${variant}): invalid response`)
  }
  if (Object.hasOwn(response, "Error")) {
    const errorPayload = response.Error
    const detail = errorPayload && typeof errorPayload === "object" && typeof (errorPayload as { message?: unknown }).message === "string"
      ? (errorPayload as { message: string }).message
      : String(errorPayload)
    throw new Error(`publication requirements kernel lookup failed (${variant}): ${detail}`)
  }
  const payload = response[variant] as Record<string, unknown> | undefined
  const items = Array.isArray(payload?.[field]) ? payload[field] as unknown[] : []
  return new Set(items.flatMap((item) => itemNames(item)))
}

function itemNames(item: unknown) {
  if (!item || typeof item !== "object" || Array.isArray(item)) return []
  const record = item as Record<string, unknown>
  return [record.name, record.id]
    .filter((value): value is string => typeof value === "string" && value.trim().length > 0)
    .map((value) => value.trim())
}

function uniqueNames(requirements: readonly { name?: unknown }[] | undefined, label: string) {
  const seen = new Set<string>()
  const names: string[] = []
  const entries = requirements ?? []
  for (let index = 0; index < entries.length; index += 1) {
    const requirement = objectRecord(entries[index], `${label}[${index}]`)
    const name = typeof requirement.name === "string" ? requirement.name.trim() : ""
    if (!name || seen.has(name)) continue
    seen.add(name)
    names.push(name)
  }
  return names
}

// Skills v2 are instruction packages in the home catalog, not installed Extensions: a
// legacy publication requirement for a skill can never be satisfied.
async function noInstalledSkillExtensions(): Promise<Set<string>> {
  return new Set()
}
