#!/usr/bin/env node
import { mkdtemp, rm } from "node:fs/promises"
import os from "node:os"
import path from "node:path"
import { fileURLToPath } from "node:url"

import { SORTED_PROVIDER_IDS } from "../../../scripts/lib/provider-registry.mjs"
import {
  parseDrillMaxDepth,
  parseDrillNonNegativeInteger,
} from "./lib/drill-cli-args.mjs"
import { verifyDrillChaosContractRegistryParity } from "./lib/drill-chaos-contract-registry-parity.mjs"
import { writeDrillJsonArtifactOutput } from "./lib/drill-artifacts.mjs"
import {
  distributedRuntimeGeneratedEvidenceSummaryFor,
  distributedRuntimeMatrixArtifactIndexPathsFor,
  runDistributedRuntimeMatrixReportsFor,
  runDistributedRuntimeValidationSuitesFor,
} from "./lib/drill-distributed-runtime-evidence.mjs"
import { verifyDrillFailureTaxonomyRegistryParity } from "./lib/drill-failure-taxonomy-registry-parity.mjs"
import { verifyDrillGeneratedMatrixRegistryParity } from "./lib/drill-generated-matrix-registry-parity.mjs"
import { verifyDrillRuntimeAuthorityRegistryParity } from "./lib/drill-runtime-authority-registry-parity.mjs"
import { verifyDrillRuntimeSignalRegistryParity } from "./lib/drill-runtime-signal-registry-parity.mjs"
import {
  parseValidationGateRequirementArg,
  validationGateRequirementOptionDefaults,
} from "./lib/drill-validation-gate-args.mjs"
import {
  applyProviderAccountAlias,
  validateDrillProvider,
} from "./lib/drill-provider-profiles.mjs"
import { redactDrillSecretText } from "./lib/drill-secrets.mjs"
import {
  drillValidationGateExitCode,
  formatDrillValidationGateSummary,
  runDrillValidationGate,
} from "./lib/drill-validation-gate.mjs"
import { diagnosticMetadataForValidationGateReport } from "./lib/drill-validation-gate-runtime-signal-metadata.mjs"
import { validationGateEvidenceSourceMetadata } from "./lib/drill-validation-gate-source-metadata.mjs"
import { writeDrillPlatformBundle } from "./lib/drill-platform-bundle.mjs"

const scriptDir = path.dirname(fileURLToPath(import.meta.url))
const defaultOssRoot = path.resolve(scriptDir, "..", "..", "..")
const defaultCloudRoot = path.resolve(defaultOssRoot, "..", "chariox-cloud")
const DISTRIBUTED_RUNTIME_PROVIDER_ACCOUNT_PROVIDERS = SORTED_PROVIDER_IDS

function printHelp() {
  console.log([
    "Usage: node apps/cli/scripts/drill-distributed-runtime-gate.mjs [options]",
    "",
    "Runs the release-level distributed-runtime validation gate across chariox and chariox-cloud matrix artifacts.",
    "This is a focused wrapper for --preset distributed-runtime; it generates a platform bundle unless one is supplied.",
    "",
    "Options:",
    "  --oss-root DIR          OSS repo root; defaults to this script's repo root",
    "  --cloud-root DIR        Cloud repo root; defaults to ../chariox-cloud",
    "  --no-default-roots      Only use matrix roots passed explicitly with --matrix-root",
    "  --matrix-root ROOT      Discover matrix reports below ROOT; repeatable",
    "  --artifact-index PATH   Read and verify a specific artifact index; repeatable",
    "  --artifact-root ROOT    Discover artifact indexes below ROOT; repeatable",
    "  --include-default-artifacts",
    "                         Discover artifact indexes under each repo's .artifacts root",
    "  --include-default-failures",
    "                         Discover failure manifests under each repo's .artifacts root",
    "  --require-generated-matrix-registry-parity",
    "                         Fail when OSS and Cloud generated matrix registries drift",
    "  --require-chaos-contract-registry-parity",
    "                         Fail when OSS and Cloud chaos replay contracts drift",
    "  --require-failure-taxonomy-registry-parity",
    "                         Fail when Cloud failure classifications drift from OSS diagnostics",
  "  --require-runtime-signal-registry-parity",
  "                         Fail when OSS and Cloud runtime signal registries drift",
  "  --require-runtime-authority-registry-parity",
  "                         Fail when OSS and Cloud runtime authority invariant registries drift",
    "  --failure-manifest PATH",
    "                         Read a specific failure manifest or preserved root; repeatable",
    "  --failure-root ROOT     Discover failure manifests below ROOT; repeatable",
    "  --run-validation-suites",
    "                         Run OSS and Cloud validation suites and feed their artifact indexes into this gate",
    "  --validation-suite-output-root DIR",
    "                         Write generated validation-suite evidence below DIR; defaults to each repo's .artifacts",
    "  --run-matrix-reports",
    "                         Run distributed runtime matrix scripts and feed their reports into this gate",
    "  --matrix-output-root DIR",
    "                         Write generated matrix reports below DIR; defaults to each repo's .artifacts",
    "  --provider-account P=A",
    "                         Label provider account/profile metadata for generated matrix reports; repeatable",
    "  --matrix-dry-run       Forward --dry-run to generated matrix reports",
    "  --matrix-continue-on-failure",
    "                         Forward --continue-on-failure to generated matrix reports",
    "  --platform-bundle DIR   Use an existing drill platform bundle instead of generating one",
    "  --max-depth N           Limit artifact discovery depth; defaults to 8",
  "  --require-complete      Fail when matrix reports include skipped/dry-run scenarios or unresolved exit criteria",
  "  --require-platform-coverage-area ID[,ID]",
  "  --require-artifact-coverage-area ID[,ID]",
  "  --require-artifact-schema SCHEMA[,SCHEMA]",
  "  --require-artifact-kind KIND[,KIND]",
  "  --require-artifact-generated-evidence-kind KIND[,KIND]",
  "  --require-artifact-generated-evidence-repo REPO[,REPO]",
  "  --require-artifact-generated-matrix-artifact-index PATH[,PATH]",
  "  --require-artifact-generated-matrix-limitation KIND[,KIND]",
  "  --require-artifact-generated-matrix-name NAME[,NAME]",
  "  --require-artifact-generated-matrix-repo REPO[,REPO]",
  "  --require-artifact-generated-validation-suite-artifact-index PATH[,PATH]",
  "  --require-artifact-generated-validation-suite-failure-root ROOT[,ROOT]",
  "  --require-artifact-evidence-repo REPO[,REPO]",
  "  --require-artifact-provider-account-alias P=A[,P=A]",
  "  --require-artifact-validation-preset NAME[,NAME]",
  "  --require-artifact-runtime-authority-invariant ID[,ID]",
  "  --require-artifact-runtime-signal ID[,ID]",
  "  --require-artifact-runtime-signal-owner OWNER[,OWNER]",
  "  --require-artifact-owner OWNER[,OWNER]",
  "  --require-artifact-classification KIND[,KIND]",
  "  --require-artifact-failure-classification KIND[,KIND]",
  "  --require-artifact-planned-owner OWNER[,OWNER]",
  "  --require-artifact-planned-classification KIND[,KIND]",
  "  --require-artifact-exit-criterion-status STATUS[,STATUS]",
  "  --require-artifact-incomplete-exit-criterion-status STATUS[,STATUS]",
  "  --require-artifact-max-age-ms MS",
    "  --require-failure-max-age-ms MS",
    "  --require-runtime-signal ID[,ID]",
    "  --require-runtime-signal-owner OWNER[,OWNER]",
    "  --require-failure-classification KIND[,KIND]",
    "  --require-matrix NAME[,NAME]",
    "  --require-matrix-classification KIND[,KIND]",
    "  --require-matrix-runtime-signal ID[,ID]",
    "  --require-deployment-preset NAME[,NAME]",
    "  --require-provider NAME[,NAME]",
    "  --require-scenario ID[,ID]",
    "  --require-matrix-max-age-ms MS",
    "  --json                  Print gate report JSON",
    "  --output PATH           Write gate report JSON to PATH",
    "  --output-artifact-index PATH",
    "                          Write an artifact index for --output",
  ].join("\n"))
}

async function main() {
  const options = parseArgs(process.argv.slice(2))
  if (options.help) {
    printHelp()
    return
  }
  if (options.requireGeneratedMatrixRegistryParity) {
    await verifyDrillGeneratedMatrixRegistryParity(options)
  }
  if (options.requireChaosContractRegistryParity) {
    await verifyDrillChaosContractRegistryParity(options)
  }
  if (options.requireFailureTaxonomyRegistryParity) {
    await verifyDrillFailureTaxonomyRegistryParity(options)
  }
  if (options.requireRuntimeSignalRegistryParity) {
    await verifyDrillRuntimeSignalRegistryParity(options)
  }
  if (options.requireRuntimeAuthorityRegistryParity) {
    await verifyDrillRuntimeAuthorityRegistryParity(options)
  }
  const generatedBundleDir = options.platformBundleDir ? null : await mkdtemp(path.join(os.tmpdir(), "chariox-distributed-runtime-platform-"))
  try {
    const platformBundleDir = options.platformBundleDir ?? generatedBundleDir
    if (!options.platformBundleDir) {
      await writeDrillPlatformBundle(platformBundleDir)
    }
    const validationSuiteArtifactIndexes = await runDistributedRuntimeValidationSuitesFor(options)
    const generatedMatrixRoots = await runDistributedRuntimeMatrixReportsFor(options)
    const generatedMatrixArtifactIndexes = distributedRuntimeMatrixArtifactIndexPathsFor(options)
    const generatedEvidence = distributedRuntimeGeneratedEvidenceSummaryFor(options, {
      generatedMatrixRoots,
      validationSuiteArtifactIndexes,
    })
    const report = await runDrillValidationGate({
      artifactIndexes: [...options.artifactIndexes, ...validationSuiteArtifactIndexes, ...generatedMatrixArtifactIndexes],
      artifactRoots: artifactRootsFor(options, generatedMatrixRoots),
      failureInputs: options.failureInputs,
      failureRoots: failureRootsFor(options),
      matrixRoots: matrixRootsFor(options, generatedMatrixRoots),
      maxDepth: options.maxDepth,
      platformBundleDir,
      presets: ["distributed-runtime"],
      requireComplete: options.requireComplete,
      requiredPlatformCoverageAreas: options.requiredPlatformCoverageAreas,
      requiredArtifactCoverageAreas: options.requiredArtifactCoverageAreas,
      requiredArtifactSchemas: options.requiredArtifactSchemas,
      requiredArtifactKinds: options.requiredArtifactKinds,
      requiredArtifactGeneratedEvidenceKinds: options.requiredArtifactGeneratedEvidenceKinds,
      requiredArtifactGeneratedEvidenceRepos: options.requiredArtifactGeneratedEvidenceRepos,
      requiredArtifactGeneratedMatrixArtifactIndexes: options.requiredArtifactGeneratedMatrixArtifactIndexes,
      requiredArtifactGeneratedMatrixLimitations: options.requiredArtifactGeneratedMatrixLimitations,
      requiredArtifactGeneratedMatrixNames: options.requiredArtifactGeneratedMatrixNames,
      requiredArtifactGeneratedMatrixRepos: options.requiredArtifactGeneratedMatrixRepos,
      requiredArtifactGeneratedValidationSuiteArtifactIndexes: options.requiredArtifactGeneratedValidationSuiteArtifactIndexes,
      requiredArtifactGeneratedValidationSuiteFailureRoots: options.requiredArtifactGeneratedValidationSuiteFailureRoots,
      requiredArtifactEvidenceRepos: options.requiredArtifactEvidenceRepos,
      requiredArtifactProviderAccountAliases: options.requiredArtifactProviderAccountAliases,
      requiredArtifactValidationPresets: options.requiredArtifactValidationPresets,
      requiredArtifactRuntimeAuthorityInvariants: options.requiredArtifactRuntimeAuthorityInvariants,
      requiredArtifactRuntimeSignals: options.requiredArtifactRuntimeSignals,
      requiredArtifactRuntimeSignalOwners: options.requiredArtifactRuntimeSignalOwners,
      requiredArtifactOwners: options.requiredArtifactOwners,
      requiredArtifactClassifications: options.requiredArtifactClassifications,
      requiredArtifactFailureClassifications: options.requiredArtifactFailureClassifications,
      requiredArtifactPlannedOwners: options.requiredArtifactPlannedOwners,
      requiredArtifactPlannedClassifications: options.requiredArtifactPlannedClassifications,
      requiredArtifactExitCriterionStatuses: options.requiredArtifactExitCriterionStatuses,
      requiredArtifactIncompleteExitCriterionStatuses: options.requiredArtifactIncompleteExitCriterionStatuses,
      requiredArtifactMaxAgeMs: options.requiredArtifactMaxAgeMs,
      requiredFailureMaxAgeMs: options.requiredFailureMaxAgeMs,
      requiredRuntimeSignals: options.requiredRuntimeSignals,
      requiredRuntimeSignalOwners: options.requiredRuntimeSignalOwners,
      requiredFailureClassifications: options.requiredFailureClassifications,
      requiredMatrices: options.requiredMatrices,
      requiredMatrixClassifications: options.requiredMatrixClassifications,
      requiredMatrixRuntimeSignals: options.requiredMatrixRuntimeSignals,
      requiredDeploymentPresets: options.requiredDeploymentPresets,
      requiredProviders: options.requiredProviders,
      requiredScenarios: options.requiredScenarios,
      requiredMatrixMaxAgeMs: options.requiredMatrixMaxAgeMs,
      suppressedPresetRequirements: suppressedPresetRequirementsForGeneratedEvidence(generatedEvidence),
    })
    const outputReport = {
      ...report,
      generatedEvidence,
    }
    if (options.outputPath) {
      await writeDrillJsonArtifactOutput({
        outputPath: options.outputPath,
        artifactIndexPath: options.outputArtifactIndexPath,
        value: outputReport,
        metadata: {
          drill: "distributed-runtime-gate",
          status: report.status,
          preset: "distributed-runtime",
          ...generatedEvidenceMetadataFor(generatedEvidence),
          ossRoot: options.ossRoot,
          cloudRoot: options.cloudRoot,
          ...validationGateEvidenceSourceMetadata(outputReport, {
            ossRoot: options.ossRoot,
            cloudRoot: options.cloudRoot,
          }),
          ...diagnosticMetadataForValidationGateReport(outputReport),
        },
      })
    }
    if (options.json) {
      console.log(JSON.stringify(outputReport, null, 2))
    } else {
      console.log(formatDrillValidationGateSummary(outputReport))
    }
    process.exitCode = drillValidationGateExitCode(outputReport)
  } finally {
    if (generatedBundleDir) {
      await rm(generatedBundleDir, { recursive: true, force: true }).catch(() => {})
    }
  }
}

function parseArgs(argv) {
  const options = {
    cloudRoot: defaultCloudRoot,
    artifactIndexes: [],
    artifactRoots: [],
    defaultRoots: true,
    failureInputs: [],
    failureRoots: [],
    help: false,
    includeDefaultArtifacts: false,
    includeDefaultFailures: false,
    json: false,
    matrixContinueOnFailure: false,
    matrixDryRun: false,
    matrixOutputRoot: null,
    matrixRoots: [],
    maxDepth: 8,
    ossRoot: defaultOssRoot,
    outputArtifactIndexPath: null,
    outputPath: null,
    platformBundleDir: null,
    providerAccounts: {},
    requireComplete: false,
    requireChaosContractRegistryParity: false,
    requireFailureTaxonomyRegistryParity: false,
    requireGeneratedMatrixRegistryParity: false,
    requireRuntimeAuthorityRegistryParity: false,
    requireRuntimeSignalRegistryParity: false,
    requiredArtifactMaxAgeMs: null,
    requiredFailureMaxAgeMs: null,
    requiredMatrixMaxAgeMs: null,
    runMatrixReports: false,
    runValidationSuites: false,
    validationSuiteOutputRoot: null,
    ...validationGateRequirementOptionDefaults(),
  }
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index]
    if (arg === "--") continue
    else if (arg === "--help" || arg === "-h") options.help = true
    else if (arg === "--json") options.json = true
    else if (arg === "--no-default-roots") options.defaultRoots = false
    else if (arg === "--include-default-artifacts") options.includeDefaultArtifacts = true
    else if (arg === "--include-default-failures") options.includeDefaultFailures = true
    else if (arg === "--matrix-continue-on-failure") options.matrixContinueOnFailure = true
    else if (arg === "--matrix-dry-run") options.matrixDryRun = true
    else if (arg === "--require-failure-taxonomy-registry-parity") options.requireFailureTaxonomyRegistryParity = true
    else if (arg === "--require-chaos-contract-registry-parity") options.requireChaosContractRegistryParity = true
    else if (arg === "--require-generated-matrix-registry-parity") options.requireGeneratedMatrixRegistryParity = true
    else if (arg === "--require-runtime-authority-registry-parity") options.requireRuntimeAuthorityRegistryParity = true
    else if (arg === "--require-runtime-signal-registry-parity") options.requireRuntimeSignalRegistryParity = true
    else if (arg === "--require-complete") options.requireComplete = true
    else if (arg === "--run-matrix-reports") options.runMatrixReports = true
    else if (arg === "--run-validation-suites") options.runValidationSuites = true
    else if (arg === "--oss-root") {
      options.ossRoot = path.resolve(readValue(argv, index, arg))
      index += 1
    } else if (arg.startsWith("--oss-root=")) {
      options.ossRoot = path.resolve(arg.slice("--oss-root=".length))
    } else if (arg === "--cloud-root") {
      options.cloudRoot = path.resolve(readValue(argv, index, arg))
      index += 1
    } else if (arg.startsWith("--cloud-root=")) {
      options.cloudRoot = path.resolve(arg.slice("--cloud-root=".length))
    } else if (arg === "--matrix-root") {
      options.matrixRoots.push(readValue(argv, index, arg))
      index += 1
    } else if (arg.startsWith("--matrix-root=")) {
      options.matrixRoots.push(arg.slice("--matrix-root=".length))
    } else if (arg === "--artifact-index") {
      options.artifactIndexes.push(readValue(argv, index, arg))
      index += 1
    } else if (arg.startsWith("--artifact-index=")) {
      options.artifactIndexes.push(arg.slice("--artifact-index=".length))
    } else if (arg === "--artifact-root") {
      options.artifactRoots.push(readValue(argv, index, arg))
      index += 1
    } else if (arg.startsWith("--artifact-root=")) {
      options.artifactRoots.push(arg.slice("--artifact-root=".length))
    } else if (arg === "--failure-manifest") {
      options.failureInputs.push(readValue(argv, index, arg))
      index += 1
    } else if (arg.startsWith("--failure-manifest=")) {
      options.failureInputs.push(arg.slice("--failure-manifest=".length))
    } else if (arg === "--failure-root") {
      options.failureRoots.push(readValue(argv, index, arg))
      index += 1
    } else if (arg.startsWith("--failure-root=")) {
      options.failureRoots.push(arg.slice("--failure-root=".length))
    } else if (arg === "--validation-suite-output-root") {
      options.validationSuiteOutputRoot = parseGeneratedOutputRoot(readValue(argv, index, arg), arg)
      index += 1
    } else if (arg.startsWith("--validation-suite-output-root=")) {
      options.validationSuiteOutputRoot = parseGeneratedOutputRoot(
        arg.slice("--validation-suite-output-root=".length),
        "--validation-suite-output-root",
      )
    } else if (arg === "--matrix-output-root") {
      options.matrixOutputRoot = parseGeneratedOutputRoot(readValue(argv, index, arg), arg)
      index += 1
    } else if (arg.startsWith("--matrix-output-root=")) {
      options.matrixOutputRoot = parseGeneratedOutputRoot(
        arg.slice("--matrix-output-root=".length),
        "--matrix-output-root",
      )
    } else if (arg === "--provider-account") {
      applyProviderAccountAliasRequirement(options.providerAccounts, readValue(argv, index, arg), arg)
      index += 1
    } else if (arg.startsWith("--provider-account=")) {
      applyProviderAccountAliasRequirement(options.providerAccounts, arg.slice("--provider-account=".length), "--provider-account")
    } else if (arg === "--platform-bundle") {
      options.platformBundleDir = readValue(argv, index, arg)
      index += 1
    } else if (arg.startsWith("--platform-bundle=")) {
      options.platformBundleDir = arg.slice("--platform-bundle=".length)
    } else if (arg === "--max-depth") {
      options.maxDepth = parseDrillMaxDepth(readValue(argv, index, arg))
      index += 1
    } else if (arg.startsWith("--max-depth=")) {
      options.maxDepth = parseDrillMaxDepth(arg.slice("--max-depth=".length))
    } else if (arg === "--require-artifact-max-age-ms") {
      options.requiredArtifactMaxAgeMs = parseDrillNonNegativeInteger(readValue(argv, index, arg), "--require-artifact-max-age-ms")
      index += 1
    } else if (arg.startsWith("--require-artifact-max-age-ms=")) {
      options.requiredArtifactMaxAgeMs = parseDrillNonNegativeInteger(
        arg.slice("--require-artifact-max-age-ms=".length),
        "--require-artifact-max-age-ms",
      )
    } else if (arg === "--require-failure-max-age-ms") {
      options.requiredFailureMaxAgeMs = parseDrillNonNegativeInteger(readValue(argv, index, arg), "--require-failure-max-age-ms")
      index += 1
    } else if (arg.startsWith("--require-failure-max-age-ms=")) {
      options.requiredFailureMaxAgeMs = parseDrillNonNegativeInteger(
        arg.slice("--require-failure-max-age-ms=".length),
        "--require-failure-max-age-ms",
      )
    } else if (arg === "--require-matrix-max-age-ms") {
      options.requiredMatrixMaxAgeMs = parseDrillNonNegativeInteger(readValue(argv, index, arg), "--require-matrix-max-age-ms")
      index += 1
    } else if (arg.startsWith("--require-matrix-max-age-ms=")) {
      options.requiredMatrixMaxAgeMs = parseDrillNonNegativeInteger(
        arg.slice("--require-matrix-max-age-ms=".length),
        "--require-matrix-max-age-ms",
      )
    } else if (arg === "--output") {
      options.outputPath = readValue(argv, index, arg)
      index += 1
    } else if (arg.startsWith("--output=")) {
      options.outputPath = arg.slice("--output=".length)
    } else if (arg === "--output-artifact-index") {
      options.outputArtifactIndexPath = readValue(argv, index, arg)
      index += 1
    } else if (arg.startsWith("--output-artifact-index=")) {
      options.outputArtifactIndexPath = arg.slice("--output-artifact-index=".length)
    } else if (arg.startsWith("--")) {
      const requirementIndex = parseValidationGateRequirementArg(argv, index, options, {
        presetFlag: null,
      })
      if (requirementIndex !== null) {
        index = requirementIndex
        continue
      }
      throw new Error(`unknown argument: ${arg}`)
    } else {
      throw new Error(`unexpected argument: ${arg}`)
    }
  }
  if (options.outputArtifactIndexPath && !options.outputPath) {
    throw new Error("--output-artifact-index requires --output")
  }
  if (options.requiredGeneratedEvidenceKinds.length > 0) {
    throw new Error("--require-generated-evidence-kind is supported by drill-validation-gate-summary.mjs after a distributed gate report is written")
  }
  if (options.requiredGeneratedMatrixLimitations.length > 0) {
    throw new Error("--require-generated-matrix-limitation is supported by drill-validation-gate-summary.mjs after a distributed gate report is written")
  }
  if (options.requiredGeneratedValidationSuiteFailureRoots.length > 0) {
    throw new Error("--require-generated-validation-suite-failure-root is supported by drill-validation-gate-summary.mjs after a distributed gate report is written")
  }
  return options
}

function readValue(argv, index, flag) {
  const value = argv[index + 1]
  if (!value || value.startsWith("--")) throw new Error(`${flag} requires a value`)
  return value
}

function parseGeneratedOutputRoot(value, flag) {
  if (typeof value !== "string" || value.trim().length === 0) {
    throw new Error(`${flag} requires a value`)
  }
  if (redactDrillSecretText(value) !== value) {
    throw new Error(`${flag} includes secret-looking generated evidence path`)
  }
  return path.resolve(value)
}

function applyProviderAccountAliasRequirement(providerAccounts, value, flag) {
  try {
    const before = { ...providerAccounts }
    applyProviderAccountAlias(providerAccounts, value)
    const provider = Object.keys(providerAccounts).find((key) => before[key] !== providerAccounts[key])
    if (provider) {
      try {
        validateDrillProvider(provider, "provider account alias provider", {
          message: () => `unknown provider account alias provider: ${provider}`,
        })
      } catch (error) {
        delete providerAccounts[provider]
        throw error
      }
    }
    if (provider && !DISTRIBUTED_RUNTIME_PROVIDER_ACCOUNT_PROVIDERS.includes(provider)) {
      delete providerAccounts[provider]
      throw new Error(`unsupported distributed-runtime provider account alias provider: ${provider}`)
    }
  } catch (error) {
    throw new Error(`${flag} has invalid value: ${error.message}`)
  }
}

function matrixRootsFor(options, generatedMatrixRoots = []) {
  const roots = [...options.matrixRoots, ...generatedMatrixRoots]
  if (options.defaultRoots) {
    roots.push(
      path.join(options.ossRoot, ".artifacts", "drill-matrices"),
      path.join(options.cloudRoot, ".artifacts", "drill-matrices"),
    )
  }
  return [...new Set(roots.map((item) => path.resolve(item)))].sort()
}

function artifactRootsFor(options, generatedArtifactRoots = []) {
  const roots = [...options.artifactRoots, ...generatedArtifactRoots]
  if (options.includeDefaultArtifacts) {
    roots.push(
      path.join(options.ossRoot, ".artifacts"),
      path.join(options.cloudRoot, ".artifacts"),
    )
  }
  return [...new Set(roots.map((item) => path.resolve(item)))].sort()
}

function failureRootsFor(options) {
  const roots = [...options.failureRoots]
  if (options.includeDefaultFailures) {
    roots.push(
      path.join(options.ossRoot, ".artifacts"),
      path.join(options.cloudRoot, ".artifacts"),
    )
  }
  return [...new Set(roots.map((item) => path.resolve(item)))].sort()
}

function generatedEvidenceKindsFor(generatedEvidence) {
  const kinds = []
  if (generatedEvidence.validationSuites.enabled) kinds.push("validation-suite-run")
  if (generatedEvidence.matrixReports.enabled) kinds.push("matrix-report")
  return kinds
}

function generatedEvidenceMetadataFor(generatedEvidence) {
  const kinds = generatedEvidenceKindsFor(generatedEvidence).sort()
  const matrixLimitations = (generatedEvidence.matrixReports.limitations ?? [])
    .map((limitation) => limitation.kind)
    .filter((kind) => typeof kind === "string" && kind.length > 0)
    .sort()
  const matrixArtifactIndexes = (generatedEvidence.matrixReports.artifactIndexes ?? [])
    .filter((artifactIndex) => typeof artifactIndex === "string" && artifactIndex.length > 0)
    .sort()
  const validationSuiteArtifactIndexes = (generatedEvidence.validationSuites.artifactIndexes ?? [])
    .filter((artifactIndex) => typeof artifactIndex === "string" && artifactIndex.length > 0)
    .sort()
  const matrixNames = generatedMatrixCommandMetadataValues(generatedEvidence, "matrix")
  const matrixRepos = generatedMatrixCommandMetadataValues(generatedEvidence, "repo")
  const generatedEvidenceRepos = matrixRepos
  return {
    ...(kinds.length > 0 ? { generatedEvidenceKinds: kinds.join(",") } : {}),
    ...(generatedEvidenceRepos.length > 0 ? { generatedEvidenceRepos: generatedEvidenceRepos.join(",") } : {}),
    ...(matrixArtifactIndexes.length > 0 ? { generatedMatrixArtifactIndexes: matrixArtifactIndexes.join(",") } : {}),
    ...(validationSuiteArtifactIndexes.length > 0 ? { generatedValidationSuiteArtifactIndexes: validationSuiteArtifactIndexes.join(",") } : {}),
    ...(matrixLimitations.length > 0 ? { generatedMatrixLimitations: matrixLimitations.join(",") } : {}),
    ...(matrixNames.length > 0 ? { generatedMatrixNames: matrixNames.join(",") } : {}),
    ...(matrixRepos.length > 0 ? { generatedMatrixRepos: matrixRepos.join(",") } : {}),
    ...(generatedEvidence.matrixReports.roots.length > 0
      ? { generatedMatrixRoots: generatedEvidence.matrixReports.roots.join(",") }
      : {}),
    ...(generatedEvidence.validationSuites.outputRoots.length > 0
      ? { generatedValidationSuiteRoots: generatedEvidence.validationSuites.outputRoots.join(",") }
      : {}),
    ...(generatedEvidence.validationSuites.failureRoots.length > 0
      ? { generatedValidationSuiteFailureRoots: generatedEvidence.validationSuites.failureRoots.join(",") }
      : {}),
  }
}

function generatedMatrixCommandMetadataValues(generatedEvidence, key) {
  return [...new Set((generatedEvidence.matrixReports.commands ?? [])
    .map((command) => command?.[key])
    .filter((value) => typeof value === "string" && value.length > 0))]
    .sort()
}

function suppressedPresetRequirementsForGeneratedEvidence(generatedEvidence) {
  const matrixLimitations = new Set((generatedEvidence.matrixReports.limitations ?? [])
    .map((limitation) => limitation.kind)
    .filter((kind) => typeof kind === "string" && kind.length > 0))
  return matrixLimitations.has("dry-run-classification-coverage")
    ? ["requiredMatrixClassifications"]
    : []
}

main().catch((error) => {
  console.error(`[drill-distributed-runtime-gate] ${error.stack ?? error.message}`)
  process.exitCode = 1
})
