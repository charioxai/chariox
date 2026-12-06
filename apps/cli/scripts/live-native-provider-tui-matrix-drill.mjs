#!/usr/bin/env node
import path from "node:path"
import { fileURLToPath } from "node:url"
import { SORTED_PROVIDER_IDS, partitionDrillProviders } from "../../../scripts/lib/provider-registry.mjs"
import {
  defaultDrillMatrixArtifactIndexPath,
  defaultDrillMatrixReportPath,
  parseDrillScenarioIds,
  runDrillMatrix,
  selectDrillMatrixScenarios,
} from "./lib/drill-matrix-runner.mjs"
import {
  appendRemoteKernelPassthrough,
  drillDeploymentPresetMetadata,
  parseRemoteKernelPassthroughArg,
} from "./lib/drill-environment-presets.mjs"
import {
  applyProviderAccountAlias,
  providerProfileMetadata,
} from "./lib/drill-provider-profiles.mjs"

const scriptDir = path.dirname(fileURLToPath(import.meta.url))
const repoRoot = path.resolve(scriptDir, "..", "..", "..")
const localCommandDrill = path.join(scriptDir, "live-native-tui-provider-command-drill.mjs")
const localPermissionDrill = path.join(scriptDir, "live-native-tui-permission-drill.mjs")
const remoteNativeDrill = path.join(scriptDir, "live-remote-native-tui-drill.mjs")

const IMPLEMENTED_PROVIDERS = Object.freeze(["claude", "codex", "opencode"])
const ALL_PROVIDERS = IMPLEMENTED_PROVIDERS.join(",")
const LOCAL_COMMAND_PROVIDERS = "codex,opencode"

const MATRIX = [
  scenario({
    id: "local-native-tui",
    description: "local native provider TUI command path",
    script: localCommandDrill,
    args: ["--providers", LOCAL_COMMAND_PROVIDERS],
    classification: "provider-error",
    runtimeSignals: ["provider-run-lifecycle", "session-authority"],
    deployment: "local",
    providers: ["codex", "opencode"],
    exitCriteria: [
      "native provider TUI commands enter the kernel-owned prompt path",
      "provider output is visible through the normal session history path",
    ],
  }),
  scenario({
    id: "permission-visibility",
    description: "native provider permission prompts surface through kernel interactions",
    script: localPermissionDrill,
    args: ["--providers", ALL_PROVIDERS],
    classification: "kernel-authority",
    runtimeSignals: ["permission-interaction", "session-authority"],
    deployment: "local",
    providers: [...IMPLEMENTED_PROVIDERS],
    exitCriteria: [
      "provider-native permission requests create kernel-owned runtime interactions",
      "Chariox observers can resolve the interaction without a provider-specific client path",
    ],
  }),
  scenario({
    id: "provider-auth-health",
    description: "native provider auth/profile readiness across supported providers",
    script: localPermissionDrill,
    args: ["--providers", ALL_PROVIDERS],
    classification: "provider-auth",
    runtimeSignals: ["provider-run-lifecycle"],
    deployment: "local",
    providers: [...IMPLEMENTED_PROVIDERS],
    exitCriteria: [
      "provider profiles selected by native TUI drills are authenticated",
      "auth failures are classified before native runtime behavior is treated as failed",
    ],
  }),
  scenario({
    id: "remote-native-tui",
    description: "same-host remote native provider TUI via standard home/worker relay path",
    script: remoteNativeDrill,
    args: ["--standard-home-worker", "--providers", ALL_PROVIDERS],
    classification: "relay-runtime",
    runtimeSignals: ["provider-run-lifecycle", "session-authority"],
    deployment: "same-host-remote",
    providers: [...IMPLEMENTED_PROVIDERS],
    exitCriteria: [
      "remote native TUIs attach to the home kernel session",
      "worker provider runs execute through the leased-agent relay protocol",
    ],
  }),
  scenario({
    id: "slice-native-tui",
    description: "home-managed slice-backed native provider TUI",
    script: remoteNativeDrill,
    args: ["--home-managed-slice-local-docker", "--providers", ALL_PROVIDERS],
    classification: "worker-execution",
    runtimeSignals: ["provider-run-lifecycle", "session-authority"],
    deployment: "local",
    providers: [...IMPLEMENTED_PROVIDERS],
    exitCriteria: [
      "slice selection remains a home-managed worker execution environment",
      "native TUIs still attach through the normal home kernel session path",
    ],
  }),
  scenario({
    id: "transcript-parity",
    description: "native provider and Chariox observers share transcript projection",
    script: remoteNativeDrill,
    args: ["--standard-home-worker", "--providers", ALL_PROVIDERS, "--include-attachments"],
    classification: "ui-client-projection",
    runtimeSignals: ["client-projection-health", "runtime-projection-health", "session-authority"],
    deployment: "same-host-remote",
    providers: [...IMPLEMENTED_PROVIDERS],
    exitCriteria: [
      "native-origin and Chariox-origin turns render in one session transcript",
      "attachment and output projection are observed through normal terminal events",
    ],
  }),
  scenario({
    id: "remote-kernel-native-tui",
    description: "remote kernel worker native provider TUI relay path",
    script: remoteNativeDrill,
    args: ["--remote-kernel-worker", "--providers", ALL_PROVIDERS],
    classification: "worker-execution",
    runtimeSignals: ["provider-run-lifecycle", "session-authority"],
    deployment: "remote-kernel",
    providers: [...IMPLEMENTED_PROVIDERS],
    requires: ["remote-kernel"],
    exitCriteria: [
      "remote worker on remote kernel accepts native TUI leased-agent execution",
      "relay remains transport-only while home kernel owns session authority",
    ],
  }),
]

function scenario(definition) {
  return {
    ...definition,
    requires: definition.requires ?? [],
  }
}

function printHelp() {
  console.log([
    "Usage: node apps/cli/scripts/live-native-provider-tui-matrix-drill.mjs [options]",
    "",
    "Runs native provider TUI validation scenarios through the existing live drills.",
    "By default this runs local and same-host scenarios. remote kernel is opt-in.",
    "",
    "Options:",
    "  --include-remote-kernel        Include remote kernel worker scenarios",
    "  --only IDS               Comma-separated scenario ids",
    "  --dry-run                Print selected commands without running drills",
    "  --continue-on-failure    Run every selected scenario before exiting non-zero",
    "  --providers P1,P2        Limit selected scenarios to supported providers",
    "  --report PATH            Write a machine-readable matrix report; defaults under .artifacts/drill-matrices",
    "  --artifact-index PATH    Write a verifiable artifact index for the matrix report",
    "  --provider-account P=A   Label the provider account/profile used by this matrix without exposing credentials",
    "  --remote-kernel-host HOST      Forwarded to remote kernel drill scenarios",
    "  --remote-kernel-key PATH       Forwarded to remote kernel drill scenarios",
    "  --remote-kernel-repo PATH      Forwarded to remote kernel drill scenarios",
    "",
    "Scenario ids:",
    ...MATRIX.map((scenarioItem) => `  ${scenarioItem.id.padEnd(23)} ${scenarioItem.description}`),
  ].join("\n"))
}

function readValue(argv, index, flag) {
  const value = argv[index + 1]
  if (!value || value.startsWith("--")) throw new Error(`${flag} requires a value`)
  return value
}

function parseArgs(argv) {
  const options = {
    includeRemoteKernel: false,
    only: null,
    dryRun: false,
    continueOnFailure: false,
    reportPath: null,
    artifactIndexPath: null,
    providers: null,
    providerAccounts: {},
    passthrough: [],
    help: false,
  }
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index]
    if (arg === "--") continue
    else if (arg === "--include-remote-kernel") options.includeRemoteKernel = true
    else if (arg === "--dry-run") options.dryRun = true
    else if (arg === "--continue-on-failure") options.continueOnFailure = true
    else if (arg === "--providers") options.providers = parseProviders(readValue(argv, index++, arg))
    else if (arg.startsWith("--providers=")) options.providers = parseProviders(arg.slice("--providers=".length))
    else if (arg === "--report") options.reportPath = readValue(argv, index++, arg)
    else if (arg.startsWith("--report=")) options.reportPath = arg.slice("--report=".length)
    else if (arg === "--artifact-index") options.artifactIndexPath = readValue(argv, index++, arg)
    else if (arg.startsWith("--artifact-index=")) options.artifactIndexPath = arg.slice("--artifact-index=".length)
    else if (arg === "--provider-account") applyProviderAccountAlias(options.providerAccounts, readValue(argv, index++, arg))
    else if (arg.startsWith("--provider-account=")) applyProviderAccountAlias(options.providerAccounts, arg.slice("--provider-account=".length))
    else if (arg === "--help" || arg === "-h") options.help = true
    else if (arg === "--only") options.only = parseDrillScenarioIds(readValue(argv, index++, arg))
    else if (arg.startsWith("--only=")) options.only = parseDrillScenarioIds(arg.slice("--only=".length))
    else {
      const remoteKernelArg = parseRemoteKernelPassthroughArg(argv, index)
      if (remoteKernelArg) {
        options.passthrough.push(...remoteKernelArg.args)
        index = remoteKernelArg.nextIndex
        continue
      }
      throw new Error(`unknown argument: ${arg}`)
    }
  }
  return options
}

function resolveRequestedProviders(requested) {
  return partitionDrillProviders(
    requested ?? SORTED_PROVIDER_IDS,
    IMPLEMENTED_PROVIDERS,
    { reason: (provider) => `${provider}: no native TUI drill implemented` },
  )
}

function selectScenarios(options, runnableProviders) {
  const selected = selectDrillMatrixScenarios({
    scenarios: MATRIX,
    requestedIds: options.only,
    enabledRequirements: new Set(options.includeRemoteKernel ? ["remote-kernel"] : []),
    requirementLabels: { "remote-kernel": "--include-remote-kernel" },
  })
  return options.providers
    ? selected.map((scenarioItem) => selectScenarioProviders(scenarioItem, runnableProviders))
    : selected
}

function parseProviders(value) {
  const providers = [...new Set(String(value).split(",").map((provider) => provider.trim()).filter(Boolean))].sort()
  if (providers.length === 0) throw new Error("--providers requires at least one provider")
  partitionDrillProviders(providers, IMPLEMENTED_PROVIDERS)
  return providers
}

function selectScenarioProviders(scenarioItem, requestedProviders) {
  const providers = scenarioItem.providers.filter((provider) => requestedProviders.includes(provider))
  if (providers.length === 0) {
    throw new Error(`${scenarioItem.id} does not support requested providers: ${requestedProviders.join(",")}`)
  }
  const args = [...scenarioItem.args]
  const providersIndex = args.indexOf("--providers")
  if (providersIndex < 0 || providersIndex + 1 >= args.length) {
    throw new Error(`${scenarioItem.id} is missing its provider argument`)
  }
  args[providersIndex + 1] = providers.join(",")
  return { ...scenarioItem, args, providers }
}

function commandForScenario(scenarioItem, passthrough) {
  return {
    command: process.execPath,
    args: appendRemoteKernelPassthrough([
      scenarioItem.script,
      ...scenarioItem.args,
      "--keep-artifacts-on-failure",
    ], scenarioItem, passthrough),
  }
}

function metadataFor(selected, options, skippedProviders) {
  const providers = [...new Set(selected.flatMap((scenarioItem) => scenarioItem.providers ?? []))].sort()
  const deploymentPresets = [
    "local",
    "same-host-remote",
    "self-hosted-relay",
    ...(options.includeRemoteKernel ? ["remote-kernel"] : []),
  ]
  return {
    includeRemoteKernel: options.includeRemoteKernel,
    generatedMatrixNames: "native-provider-tui-matrix",
    generatedMatrixRepos: "oss",
    ...(skippedProviders.length > 0 ? {
      skippedProviders: skippedProviders.map((entry) => entry.provider).sort().join(","),
      skippedProviderReasons: Object.fromEntries(skippedProviders.map((entry) => [entry.provider, entry.reason])),
    } : {}),
    ...providerProfileMetadata({
      providers,
      skippedProviders: skippedProviders.map((entry) => entry.provider),
      defaultModel: "provider-default",
      providerAccounts: options.providerAccounts,
    }),
    ...drillDeploymentPresetMetadata(deploymentPresets, { remoteKernelPassthrough: options.passthrough }),
  }
}

async function main() {
  const options = parseArgs(process.argv.slice(2))
  if (options.help) {
    printHelp()
    return
  }
  const { runnable, skipped } = resolveRequestedProviders(options.providers)
  for (const entry of skipped) {
    console.log(`[native-provider-tui-matrix] skip provider ${entry.provider}: ${entry.reason}`)
  }
  if (runnable.length === 0) {
    return
  }
  const selected = selectScenarios(options, runnable)
  const reportPath = options.reportPath ?? defaultDrillMatrixReportPath("native-provider-tui-matrix", { rootDir: repoRoot })
  const artifactIndexPath = options.artifactIndexPath ?? defaultDrillMatrixArtifactIndexPath(reportPath)
  const results = await runDrillMatrix({
    matrixName: "native-provider-tui-matrix",
    scenarios: selected,
    commandForScenario: (scenarioItem) => commandForScenario(scenarioItem, options.passthrough),
    cwd: repoRoot,
    continueOnFailure: options.continueOnFailure,
    dryRun: options.dryRun,
    reportPath,
    artifactIndexPath,
    metadata: metadataFor(selected, options, skipped),
  })
  if (results.some((result) => !result.ok)) process.exitCode = 1
}

main().catch((error) => {
  console.error(`[native-provider-tui-matrix] ${error.stack ?? error.message}`)
  process.exitCode = 1
})
