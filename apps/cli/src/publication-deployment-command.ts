import {
  changePublicationDeployment,
  createPublicationDeploymentFromPackage,
  getPublicationDeployment,
  listPublicationDeploymentLogs,
  listPublicationDeployments,
  reuploadPublicationDeploymentPackage,
  type PublicationDeploymentMode,
  type PublicationDeploymentSummary,
} from "./publication-deployment-api.js"
import { loadCloudClientControlProfile } from "./cloud-client.js"
import type { CloudControlProfile } from "./cloud-control-auth.js"

export async function runPublicationDeploymentCommand(argv: readonly string[]): Promise<boolean> {
  if (argv[0] !== "publication") return false
  const command = argv[1]
  if (command === "deploy") {
    const packagePath = argv[2]
    if (!packagePath || !packagePath.trim() || packagePath.startsWith("--")) {
      throw new Error("usage: chariox publication deploy <package-dir|publication.json> --mode local-runtime|hosted-container")
    }
    const options = parseDeployOptions(argv.slice(3))
    const profile = await loadCloudClientControlProfile()
    const deployment = await createPublicationDeploymentFromPackage({
      profile,
      packagePath,
      mode: options.mode,
      ...(options.slug !== undefined ? { slug: options.slug } : {}),
      ...(options.credentialProfile !== undefined ? { credentialProfile: options.credentialProfile } : {}),
      ...(options.start !== undefined ? { start: options.start } : {}),
    })
    process.stdout.write(formatPublicationDeploymentDeployOutput(deployment, {
      packagePath,
      includeServeInstruction: options.mode === "local_runtime",
    }) + "\n")
    return true
  }
  if (command === "deployments") {
    await runDeploymentsCommand(argv.slice(2))
    return true
  }
  throw new Error("usage: chariox publication deploy|deployments")
}

async function runDeploymentsCommand(
  argv: readonly string[],
): Promise<void> {
  const command = argv[0] ?? "list"
  if (command === "list") {
    if (argv.length > 1) throw new Error("usage: chariox publication deployments list")
    const profile = await loadCloudClientControlProfile()
    const deployments = await listPublicationDeployments(profile)
    for (const deployment of deployments) {
      process.stdout.write(formatPublicationDeploymentListRow(deployment) + "\n")
    }
    return
  }
  if (!["show", "logs", "stop", "restart", "reupload"].includes(command)) {
    throw new Error("usage: chariox publication deployments list|show|logs|stop|restart|reupload")
  }
  const deploymentId = argv[1]
  if (!deploymentId || !deploymentId.trim()) {
    throw new Error("usage: chariox publication deployments show|logs|stop|restart <deployment-id>; reupload <deployment-id> <package-dir|publication.json>")
  }
  if (command === "reupload") {
    const packagePath = argv[2]
    if (!packagePath || !packagePath.trim()) {
      throw new Error("usage: chariox publication deployments reupload <deployment-id> <package-dir|publication.json>")
    }
    const profile = await loadCloudClientControlProfile()
    const deployment = await reuploadPublicationDeploymentPackage({ profile, deploymentId, packagePath })
    process.stdout.write([
      `package reuploaded for ${deployment.id}`,
      ...formatPublicationDeploymentSummary(deployment),
    ].join("\n") + "\n")
    return
  }
  const profile = await loadCloudClientControlProfile()
  if (command === "show") {
    process.stdout.write(JSON.stringify(await getPublicationDeployment(profile, deploymentId), null, 2) + "\n")
    return
  }
  if (command === "logs") {
    const logs = await listPublicationDeploymentLogs(profile, deploymentId)
    for (const entry of logs) {
      process.stdout.write(`${entry.occurredAt}\t${entry.level}\t${entry.message}\n`)
    }
    return
  }
  await changePublicationDeployment(profile, deploymentId, command as "stop" | "restart")
  process.stdout.write(`${command} requested for ${deploymentId}\n`)
}

export function formatPublicationDeploymentListRow(deployment: PublicationDeploymentSummary): string {
  return [
    deployment.id,
    deployment.mode,
    deployment.status,
    deployment.health ?? "health_unknown",
    deployment.transport,
    replicaSummary(deployment),
    queueSummary(deployment),
    deployment.publicBaseUrl,
    errorSummary(deployment),
  ].join("\t")
}

export function formatPublicationDeploymentSummary(deployment: PublicationDeploymentSummary): string[] {
  return [
    `deployment ${deployment.id}`,
    `mode ${deployment.mode}`,
    `status ${deployment.status}`,
    deployment.health ? `health ${deployment.health}` : null,
    `transport ${deployment.transport}`,
    `url ${deployment.publicBaseUrl}`,
    deployment.credentialProfile ? `credential_profile ${deployment.credentialProfile}` : null,
    `replicas ${replicaSummary(deployment)}`,
    `queue ${queueSummary(deployment)}`,
    deployment.lastErrorCode ? `last_error_code ${deployment.lastErrorCode}` : null,
    deployment.lastError ? `last_error ${deployment.lastError}` : null,
  ].filter((line): line is string => Boolean(line))
}

export function formatPublicationDeploymentDeployOutput(
  deployment: PublicationDeploymentSummary,
  options: { readonly packagePath: string; readonly includeServeInstruction?: boolean },
): string {
  return [
    ...formatPublicationDeploymentSummary(deployment),
    publicDeploymentWarning(),
    options.includeServeInstruction ? `serve chariox serve ${options.packagePath} <port> --cloud-deployment ${deployment.id}` : null,
  ].filter(Boolean).join("\n")
}

function publicDeploymentWarning(): string {
  return "warning public_unmanaged_access anyone with the generated URL can invoke this deployment; put external auth in front when access should be restricted"
}

function replicaSummary(deployment: PublicationDeploymentSummary): string {
  const ready = typeof deployment.readyReplicaCount === "number" && Number.isFinite(deployment.readyReplicaCount) ? deployment.readyReplicaCount : null
  const active = typeof deployment.activeReplicaCount === "number" && Number.isFinite(deployment.activeReplicaCount) ? deployment.activeReplicaCount : null
  if (ready === null && active === null) return "unknown"
  return `${ready ?? "?"} ready/${active ?? "?"} active`
}

function queueSummary(deployment: PublicationDeploymentSummary): string {
  return typeof deployment.queueDepth === "number" && Number.isFinite(deployment.queueDepth) ? String(deployment.queueDepth) : "unknown"
}

function errorSummary(deployment: PublicationDeploymentSummary): string {
  if (deployment.lastErrorCode && deployment.lastError) return `${deployment.lastErrorCode}: ${deployment.lastError}`
  return deployment.lastErrorCode ?? deployment.lastError ?? ""
}

function parseDeployOptions(argv: readonly string[]): {
  readonly mode: PublicationDeploymentMode
  readonly slug?: string
  readonly credentialProfile?: string
  readonly start?: boolean
} {
  let mode: PublicationDeploymentMode | undefined
  let slug: string | undefined
  let credentialProfile: string | undefined
  let start = false
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index]
    if (arg === "--mode") {
      if (mode !== undefined) throw new Error("duplicate publication deploy option --mode")
      const value = argv[++index]
      if (value === "local-runtime" || value === "local_runtime") mode = "local_runtime"
      else if (value === "hosted-container" || value === "hosted_container") mode = "hosted_container"
      else throw new Error("--mode must be local-runtime or hosted-container")
    } else if (arg === "--slug") {
      if (slug !== undefined) throw new Error("duplicate publication deploy option --slug")
      const value = argv[++index]
      if (!value || !value.trim() || value.startsWith("--")) throw new Error("--slug requires a non-empty value")
      slug = value
    } else if (arg === "--credential-profile") {
      if (credentialProfile !== undefined) throw new Error("duplicate publication deploy option --credential-profile")
      const value = argv[++index]
      if (!value || !value.trim() || value.startsWith("--")) throw new Error("--credential-profile requires a non-empty value")
      credentialProfile = value
    } else if (arg === "--start") {
      start = true
    } else {
      throw new Error(`unknown publication deploy option ${arg}`)
    }
  }
  if (!mode) throw new Error("chariox publication deploy requires --mode local-runtime|hosted-container")
  return {
    mode,
    ...(slug !== undefined ? { slug } : {}),
    ...(credentialProfile !== undefined ? { credentialProfile } : {}),
    start,
  }
}
