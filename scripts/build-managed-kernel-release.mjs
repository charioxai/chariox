#!/usr/bin/env node
import { spawnOwned, signalOwnedProcessGroup } from "../apps/kernel/slice-linux-docker/owned-process-signals.mjs"

import { createHash, createPrivateKey, createPublicKey, randomUUID, sign } from "node:crypto"
import { spawnSync } from "node:child_process"
import { chmod, copyFile, lstat, mkdir, readFile, readdir, rename, rm, stat, writeFile } from "node:fs/promises"
import { constants } from "node:fs"
import { basename, dirname, join, relative, resolve, sep } from "node:path"
import { fileURLToPath } from "node:url"
import {
  acquireManagedReleaseBuilderLease,
  hashManagedReleaseSource,
  isStateDirectoryExternal,
  isTerminalBuildHistoryRecord,
  parseBuildHistoryList,
  reconcileManagedReleaseBuild,
  validateBuildMetadata,
} from "./managed-release-settlement.mjs"
import { assertLinuxElfPortability } from "./lib/linux-elf-portability.mjs"

const ED25519_SPKI_PREFIX = Buffer.from("302a300506032b6570032100", "hex")
const DEFAULT_BUILD_TARGET = "x86_64-unknown-linux-gnu"
const TARGET_PLATFORMS = new Map([
  ["x86_64-unknown-linux-gnu", "linux/amd64"],
  ["aarch64-unknown-linux-gnu", "linux/arm64"],
])
const ARTIFACT_STAGE = "managed-release-artifacts"
const BUILDER_DOCKERFILE = "apps/kernel/slice-linux-docker/docker/Dockerfile"
// Sorted: compared index by index with the sorted export listing.
const ARTIFACTS = [
  "COPYING.LGPLv2.1",
  "COPYING.VAAPI-MIT",
  "FFMPEG-NOTICE.txt",
  "chariox",
  "chariox-app-node-worker",
  "chariox-app-package",
  "chariox-app-wasm-worker",
  "chariox-kernel",
  "chariox-managed-bootstrap",
  "chariox-relay",
  "libavcodec.so.61",
  "libavutil.so.59",
  "libdrm.so.2",
  "libva-drm.so.2",
  "libva.so.2",
]
const LIBRARY_ARTIFACTS = new Set([
  "COPYING.LGPLv2.1",
  "COPYING.VAAPI-MIT",
  "FFMPEG-NOTICE.txt",
  "libavcodec.so.61",
  "libavutil.so.59",
  "libdrm.so.2",
  "libva-drm.so.2",
  "libva.so.2",
])
const REQUIRED_OPTIONS = ["source-repository", "source-commit", "builder-signing-key", "builtin-apps-dir", "agent-trigger-gateway", "output", "builder"]
const GATEWAY_REL_PATH = /^[A-Za-z0-9._-]+(?:\/[A-Za-z0-9._-]+)*$/
const BUILDER_NAME_PATTERN = /^[A-Za-z0-9][A-Za-z0-9_.-]{0,62}$/
const NODE_NAME_PATTERN = /^[A-Za-z0-9][A-Za-z0-9_.-]{0,255}$/
const DEFAULT_PREFLIGHT_TIMEOUT_SECONDS = 15
const MAX_PREFLIGHT_TIMEOUT_SECONDS = 60
const DEFAULT_BUILD_TIMEOUT_SECONDS = 2 * 60 * 60
const MAX_BUILD_TIMEOUT_SECONDS = 4 * 60 * 60
const MAX_DOCKER_OUTPUT_BYTES = 4 * 1024 * 1024
const POST_EXIT_OUTPUT_DRAIN_MS = 1_000
const FORCED_OUTPUT_CLOSE_MS = 250
const MAX_BUILDKIT_CPUS = 8
const MAX_BUILDKIT_PIDS = 1024
const MAX_BUILDKIT_MEMORY_BYTES = 16 * 1024 ** 3
const MAX_BUILDKIT_MEMORY_WITH_SWAP_BYTES = 32 * 1024 ** 3
const MIN_BUILDKIT_MEMORY_BYTES = 4 * 1024 ** 3
const BUILD_CANCELLATION_GRACE_MS = 15_000
const BUILD_HISTORY_READ_TIMEOUT_MS = 15_000
// The Linux build records `chariox-kernel --source-commit` beside the kernel; the caller
// (possibly macOS or ARM) compares that record and never executes the Linux binary.
const KERNEL_SOURCE_COMMIT_RECORD = "chariox-kernel.source-commit"
const EXPORTED_FILES = [...ARTIFACTS, KERNEL_SOURCE_COMMIT_RECORD].sort()

async function verifyExportedKernelSourceCommit(recordPath, expectedCommit) {
  const metadata = await lstat(recordPath)
  if (metadata.isSymbolicLink() || !metadata.isFile() || metadata.size > 64) {
    throw new Error(`build did not export a regular ${KERNEL_SOURCE_COMMIT_RECORD}`)
  }
  const recordedCommit = (await readFile(recordPath, "utf8")).trim()
  if (recordedCommit !== expectedCommit) {
    throw new Error(
      `exported chariox-kernel --source-commit (${recordedCommit || "empty"}) does not match expected source commit (${expectedCommit})`,
    )
  }
}

function usage() {
  return "usage: build-managed-kernel-release --source-repository <git-worktree> --source-commit <40-hex-commit> --builder-signing-key <ed25519-key> --builtin-apps-dir <directory> --agent-trigger-gateway <directory> --builder <name> --output <new-directory> [--target <x86_64-unknown-linux-gnu|aarch64-unknown-linux-gnu>] [--preflight-timeout-seconds <1-60>] [--build-timeout-seconds <1-14400>] [--cargo-jobs <1|2>]"
}

function parseBoundedSeconds(value, name, maximum) {
  if (!/^[1-9][0-9]*$/.test(value)) throw new Error(`${name} must be an integer from 1 to ${maximum}`)
  const seconds = Number(value)
  if (!Number.isSafeInteger(seconds) || seconds > maximum) {
    throw new Error(`${name} must be an integer from 1 to ${maximum}`)
  }
  return seconds
}

function parseOptions(argv) {
  const options = new Map()
  for (let index = 0; index < argv.length; index += 2) {
    const option = argv[index]
    const value = argv[index + 1]
    if (!option?.startsWith("--") || !value || value.startsWith("--")) throw new Error(usage())
    const name = option.slice(2)
    if (![...REQUIRED_OPTIONS, "target", "preflight-timeout-seconds", "build-timeout-seconds", "cargo-jobs"].includes(name) || options.has(name)) {
      throw new Error(usage())
    }
    if (name === "builder" && !BUILDER_NAME_PATTERN.test(value)) {
      throw new Error("builder name must be 1 to 63 ASCII letters, digits, dots, underscores, or hyphens")
    }
    if (name === "target") {
      if (!TARGET_PLATFORMS.has(value)) {
        throw new Error("target must be x86_64-unknown-linux-gnu or aarch64-unknown-linux-gnu")
      }
      options.set(name, value)
    } else if (name === "cargo-jobs") {
      if (!/^[12]$/.test(value)) throw new Error("cargo-jobs must be 1 or 2")
      options.set(name, Number(value))
    } else if (name === "preflight-timeout-seconds") {
      options.set(name, parseBoundedSeconds(value, name, MAX_PREFLIGHT_TIMEOUT_SECONDS))
    } else if (name === "build-timeout-seconds") {
      options.set(name, parseBoundedSeconds(value, name, MAX_BUILD_TIMEOUT_SECONDS))
    } else {
      options.set(name, name === "source-commit" || name === "builder" ? value : resolve(value))
    }
  }
  if (!REQUIRED_OPTIONS.every((name) => options.has(name))) throw new Error(usage())
  const parsed = Object.fromEntries(options)
  parsed.target ??= DEFAULT_BUILD_TARGET
  parsed["preflight-timeout-seconds"] ??= DEFAULT_PREFLIGHT_TIMEOUT_SECONDS
  parsed["build-timeout-seconds"] ??= DEFAULT_BUILD_TIMEOUT_SECONDS
  return parsed
}

function signalProcessTree(child, signal) {
  if (process.platform === "win32") {
    child.kill(signal)
    return
  }
  if (child.pid) signalOwnedProcessGroup(child, signal)
}

function runCommand(command, args, {
  env,
  cwd,
  timeoutMs,
  captureOutput = false,
  streamOutput = false,
  gracefulCancellation = false,
}) {
  return new Promise((resolvePromise) => {
    let child
    const stdout = []
    const stderr = []
    let stdoutBytes = 0
    let stderrBytes = 0
    let timedOut = false
    let outputLimitExceeded = false
    let spawnError
    let forceKillTimer
    let forcedCloseTimer
    let postExitDrainTimer
    let terminationStarted = false
    let interruptedSignal
    let parentSignalCount = 0
    let exitedStatus = null
    let exitedSignal = null
    let settled = false

    const finish = (status = exitedStatus, signal = exitedSignal, forceClose = false) => {
      if (settled) return
      settled = true
      clearTimeout(timeout)
      if (forceKillTimer) clearTimeout(forceKillTimer)
      if (forcedCloseTimer) clearTimeout(forcedCloseTimer)
      if (postExitDrainTimer) clearTimeout(postExitDrainTimer)
      for (const [parentSignal, handler] of parentSignalHandlers) {
        process.removeListener(parentSignal, handler)
      }
      if (forceClose) {
        child.stdout?.unpipe?.()
        child.stderr?.unpipe?.()
        child.stdout?.destroy?.()
        child.stderr?.destroy?.()
      }
      resolvePromise({
        status,
        signal,
        stdout: Buffer.concat(stdout).toString("utf8"),
        stderr: Buffer.concat(stderr).toString("utf8"),
        timedOut,
        outputLimitExceeded,
        spawnError,
        interruptedSignal,
        stdioStalled: forceClose,
      })
    }

    const terminate = () => {
      if (terminationStarted) return
      terminationStarted = true
      try {
        // The CLI plugin shutdown path has no remote cancellation acknowledgment.
        // Signal the owned process group to stop the local Docker/Buildx clients.
        signalProcessTree(child, "SIGTERM")
      } catch {}
      forceKillTimer = setTimeout(() => {
        try { signalProcessTree(child, "SIGKILL") } catch {}
        forcedCloseTimer = setTimeout(() => finish(exitedStatus, exitedSignal, true), FORCED_OUTPUT_CLOSE_MS)
        forcedCloseTimer.unref?.()
      }, gracefulCancellation ? BUILD_CANCELLATION_GRACE_MS : 250)
      forceKillTimer.unref?.()
    }
    const timeout = setTimeout(() => {
      timedOut = true
      terminate()
    }, timeoutMs)

    const parentSignalHandlers = new Map()
    if (gracefulCancellation) {
      for (const signal of ["SIGINT", "SIGTERM"]) {
        const handler = () => {
          parentSignalCount += 1
          if (parentSignalCount > 1) {
            try { signalProcessTree(child, "SIGKILL") } catch {}
            forcedCloseTimer = setTimeout(() => finish(exitedStatus, exitedSignal, true), FORCED_OUTPUT_CLOSE_MS)
            forcedCloseTimer.unref?.()
            return
          }
          interruptedSignal = signal
          terminate()
        }
        parentSignalHandlers.set(signal, handler)
        process.on(signal, handler)
      }
    }

    // A child can run before spawnOwned finishes recording its identity.
    // Install the parent's signal handlers before that scheduling boundary.
    child = spawnOwned(command, args, {
      env,
      cwd,
      detached: process.platform !== "win32",
      stdio: captureOutput || streamOutput ? ["ignore", "pipe", "pipe"] : "inherit",
    })

    if (captureOutput || streamOutput) {
      const collect = (chunks, label) => (chunk) => {
        if (label === "stdout") stdoutBytes += chunk.length
        else stderrBytes += chunk.length
        if (stdoutBytes + stderrBytes > MAX_DOCKER_OUTPUT_BYTES) {
          if (!outputLimitExceeded) {
            outputLimitExceeded = true
            terminate()
          }
          return
        }
        chunks.push(chunk)
      }
      if (streamOutput) {
        child.stdout.pipe(process.stdout)
        child.stderr.pipe(process.stderr)
      } else {
        child.stdout.on("data", collect(stdout, "stdout"))
        child.stderr.on("data", collect(stderr, "stderr"))
      }
    }
    child.on("error", (error) => { spawnError = error })
    child.on("exit", (status, signal) => {
      exitedStatus = status
      exitedSignal = signal
      if (!terminationStarted) {
        // A detached descendant can inherit a pipe and hold `close` open after
        // the command itself exits. Drain briefly, then close those descriptors.
        postExitDrainTimer = setTimeout(() => finish(status, signal, true), POST_EXIT_OUTPUT_DRAIN_MS)
      }
    })
    child.on("close", (status, signal) => finish(status, signal))
  })
}

function requiredSingleField(fields, name, description) {
  const values = fields.get(name) ?? []
  if (values.length !== 1 || !values[0]) throw new Error(`managed builder ${description} is missing or ambiguous`)
  return values[0]
}

function parseBuildxInspect(output, expectedBuilderName) {
  const topFields = new Map()
  const nodes = []
  let inNodes = false
  let currentNode

  for (const line of output.split(/\r?\n/)) {
    if (!inNodes) {
      const match = /^([A-Za-z][A-Za-z ]*):\s*(.*?)\s*$/.exec(line)
      if (!match) continue
      if (match[1] === "Nodes") {
        inNodes = true
        continue
      }
      const values = topFields.get(match[1]) ?? []
      values.push(match[2])
      topFields.set(match[1], values)
      continue
    }

    const match = /^(\s*)([A-Za-z][A-Za-z ]*):\s*(.*?)\s*$/.exec(line)
    if (!match) continue
    const indentation = match[1].length
    if (indentation !== 0 && indentation !== 2) continue
    if (match[2] === "Name") {
      currentNode = new Map()
      nodes.push(currentNode)
    }
    if (currentNode) {
      const values = currentNode.get(match[2]) ?? []
      values.push(match[3])
      currentNode.set(match[2], values)
    }
  }

  const name = requiredSingleField(topFields, "Name", "name")
  const driver = requiredSingleField(topFields, "Driver", "driver")
  if (name !== expectedBuilderName) throw new Error("managed builder identity does not match the requested builder")
  if (driver !== "docker-container") throw new Error("managed builder must use the docker-container driver")
  if (nodes.length === 0) throw new Error("managed builder has no inspectable nodes")

  return {
    name,
    nodes: nodes.map((node) => {
      const nodeName = requiredSingleField(node, "Name", "node name")
      const endpoint = requiredSingleField(node, "Endpoint", "node endpoint")
      const status = requiredSingleField(node, "Status", "node status")
      if (!NODE_NAME_PATTERN.test(nodeName)) throw new Error("managed builder node name is malformed")
      if (status !== "running") throw new Error("managed builder nodes must already be running")
      return { name: nodeName, endpoint }
    }),
  }
}

function dockerEndpointArguments(endpoint) {
  if (/^(unix|tcp|ssh):\/\/[^\s]+$/.test(endpoint)) return ["--host", endpoint]
  if (/^[A-Za-z0-9][A-Za-z0-9_.-]{0,255}$/.test(endpoint)) return ["--context", endpoint]
  throw new Error("managed builder node endpoint is unsupported")
}

function dockerInspectObject(output) {
  let parsed
  try {
    parsed = JSON.parse(output.trim())
  } catch {
    throw new Error("managed builder container inspect output is malformed")
  }
  if (Array.isArray(parsed)) {
    if (parsed.length !== 1) throw new Error("managed builder container inspect output is ambiguous")
    parsed = parsed[0]
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    throw new Error("managed builder container inspect output is malformed")
  }
  return parsed
}

function nonnegativeInteger(value, name) {
  if (!Number.isSafeInteger(value) || value < 0) throw new Error(`managed builder container ${name} is malformed`)
  return value
}

function cpusetCpuCount(value) {
  if (typeof value !== "string") throw new Error("managed builder container CPU set is malformed")
  if (value === "") return 0
  const seen = new Set()
  for (const range of value.split(",")) {
    const match = /^(0|[1-9][0-9]*)(?:-(0|[1-9][0-9]*))?$/.exec(range)
    if (!match) throw new Error("managed builder container CPU set is malformed")
    const start = Number(match[1])
    const end = Number(match[2] ?? match[1])
    if (!Number.isSafeInteger(start) || !Number.isSafeInteger(end) || end < start || end - start > MAX_BUILDKIT_CPUS) {
      throw new Error("managed builder container CPU set is malformed")
    }
    for (let cpu = start; cpu <= end; cpu++) {
      if (seen.has(cpu)) throw new Error("managed builder container CPU set is malformed")
      seen.add(cpu)
      if (seen.size > MAX_BUILDKIT_CPUS) throw new Error("managed builder CPU cap exceeds the release-build limit")
    }
  }
  return seen.size
}

function validateBuilderContainer(container, node) {
  if (typeof container.Id !== "string" || !/^[a-f0-9]{64}$/.test(container.Id)) {
    throw new Error("managed builder container identity is malformed")
  }
  if (container.Name !== `/buildx_buildkit_${node.name}`) {
    throw new Error("managed builder container does not match its inspected node")
  }
  if (!container.State || container.State.Running !== true) {
    throw new Error("managed builder containers must already be running")
  }
  if (typeof container.State.StartedAt !== "string" || !Number.isFinite(Date.parse(container.State.StartedAt))) {
    throw new Error("managed builder container start identity is malformed")
  }
  const host = container.HostConfig
  if (!host || typeof host !== "object" || Array.isArray(host)) {
    throw new Error("managed builder container resource configuration is missing")
  }
  const pidsLimit = host.PidsLimit
  if (!Number.isSafeInteger(pidsLimit) || pidsLimit <= 0) {
    throw new Error("managed builder requires an explicit finite positive PID limit")
  }
  if (pidsLimit > MAX_BUILDKIT_PIDS) {
    throw new Error("managed builder PID cap exceeds the release-build limit")
  }

  const nanoCpus = nonnegativeInteger(host.NanoCpus, "NanoCpus")
  const cpuQuota = nonnegativeInteger(host.CpuQuota, "CpuQuota")
  const cpuPeriod = nonnegativeInteger(host.CpuPeriod, "CpuPeriod")
  const memory = nonnegativeInteger(host.Memory, "Memory")
  const memorySwap = nonnegativeInteger(host.MemorySwap, "MemorySwap")
  const cpuSet = cpusetCpuCount(host.CpusetCpus)
  const cpuCaps = []

  if (nanoCpus > 0) cpuCaps.push(nanoCpus / 1_000_000_000)
  if (cpuQuota > 0 || cpuPeriod > 0) {
    if (cpuQuota === 0 || cpuPeriod === 0) throw new Error("managed builder CPU quota configuration is malformed")
    cpuCaps.push(cpuQuota / cpuPeriod)
  }
  if (cpuSet > 0) cpuCaps.push(cpuSet)
  if (cpuCaps.length === 0) throw new Error("managed builder has no hard CPU limit")
  const effectiveCpus = Math.min(...cpuCaps)
  if (effectiveCpus < 1 || effectiveCpus > MAX_BUILDKIT_CPUS) {
    throw new Error("managed builder CPU cap is outside the release-build limit")
  }

  if (memory < MIN_BUILDKIT_MEMORY_BYTES || memory > MAX_BUILDKIT_MEMORY_BYTES) {
    throw new Error("managed builder memory cap is outside the release-build limit")
  }
  if (memorySwap === 0 || memorySwap < memory) {
    throw new Error("managed builder requires an explicit finite memory-swap cap")
  }
  const memoryWithSwap = memorySwap
  if (memoryWithSwap > MAX_BUILDKIT_MEMORY_WITH_SWAP_BYTES) {
    throw new Error("managed builder memory-plus-swap cap exceeds the release-build limit")
  }
  return {
    name: node.name,
    endpoint: node.endpoint,
    containerId: container.Id,
    startedAt: container.State.StartedAt,
    pidsLimit,
    effectiveCpus,
    memoryBytes: memory,
    memoryWithSwapBytes: memoryWithSwap,
  }
}

async function dockerOutput(args, options, label, deadlineMs, cwd) {
  const timeoutMs = deadlineMs - Date.now()
  if (timeoutMs <= 0) throw new Error(`${label} timed out`)
  const result = await runCommand("docker", args, {
    env: options.dockerEnvironment,
    cwd,
    timeoutMs,
    captureOutput: true,
  })
  if (result.timedOut) throw new Error(`${label} timed out`)
  if (result.outputLimitExceeded) throw new Error(`${label} output exceeded the inspection limit`)
  if (result.stdioStalled) throw new Error(`${label} output did not close after its process exited`)
  if (result.spawnError || result.status !== 0) throw new Error(`${label} failed`)
  return result.stdout
}

async function verifyManagedBuilder(options) {
  const deadlineMs = options.preflightDeadlineMs
  const builderOutput = await dockerOutput(
    ["buildx", "inspect", options.builder],
    options,
    "docker buildx inspect",
    deadlineMs,
  )
  const builder = parseBuildxInspect(builderOutput, options.builder)
  let inspectedBytes = Buffer.byteLength(builderOutput)
  const nodes = []
  for (const node of builder.nodes) {
    const inspectArgs = [
      ...dockerEndpointArguments(node.endpoint),
      "inspect", "--type", "container", "--format", "{{json .}}", `buildx_buildkit_${node.name}`,
    ]
    const containerOutput = await dockerOutput(inspectArgs, options, "docker inspect", deadlineMs)
    inspectedBytes += Buffer.byteLength(containerOutput)
    if (inspectedBytes > MAX_DOCKER_OUTPUT_BYTES) {
      throw new Error("managed builder inspection output exceeded the aggregate limit")
    }
    nodes.push(validateBuilderContainer(dockerInspectObject(containerOutput), node))
  }
  return { name: builder.name, nodes }
}

async function listManagedBuildHistory(options, deadlineMs) {
  const output = await dockerOutput(
    ["buildx", "history", "ls", "--builder", options.builder, "--format", "json", "--no-trunc"],
    options,
    "docker buildx history ls",
    deadlineMs,
  )
  return parseBuildHistoryList(output)
}

async function inspectManagedBuildHistory(options, reference, deadlineMs, inspectionCwd) {
  const output = await dockerOutput(
    ["buildx", "history", "inspect", "--builder", options.builder, "--format", "json", reference],
    options,
    "docker buildx history inspect",
    deadlineMs,
    inspectionCwd,
  )
  try {
    const record = JSON.parse(output)
    if (!record || typeof record !== "object" || Array.isArray(record)) throw new Error()
    return record
  } catch {
    throw new Error("docker buildx history inspect output is malformed")
  }
}

async function readBuildReference(metadataPath, builder) {
  try {
    const metadata = JSON.parse(await readFile(metadataPath, "utf8"))
    return validateBuildMetadata(metadata, builder.name, builder.nodes)
  } catch {
    return null
  }
}

async function reconcileInvocation(barrier, builder, options) {
  if (await hashManagedReleaseSource(barrier.sourceDirectory) !== barrier.sourceDigest) {
    return { settled: false, reason: "retained source does not match its invocation digest" }
  }
  const deadlineMs = Date.now() + BUILD_HISTORY_READ_TIMEOUT_MS
  return reconcileManagedReleaseBuild({
    barrier,
    currentBuilderFingerprint: builder,
    historyList: () => listManagedBuildHistory(options, deadlineMs),
    historyInspect: (reference, inspectionCwd) => inspectManagedBuildHistory(options, reference, deadlineMs, inspectionCwd),
  })
}

function assertBuilderUnchanged(before, after) {
  if (JSON.stringify(before) !== JSON.stringify(after)) {
    throw new Error("managed builder identity or resource limits changed during the release build")
  }
}

function git(repository, args, encoding = "utf8", environment = process.env) {
  const result = spawnSync("git", args, {
    cwd: repository,
    encoding,
    maxBuffer: 512 * 1024 * 1024,
    env: gitEnvironment(environment),
  })
  if (result.status !== 0) throw new Error(`git ${args[0]} failed: ${result.stderr.toString().trim()}`)
  return result.stdout
}

function gitEnvironment(environment) {
  return {
    PATH: environment.PATH ?? "/usr/bin:/bin",
    HOME: "/nonexistent",
    GIT_CONFIG_NOSYSTEM: "1",
    GIT_CONFIG_GLOBAL: "/dev/null",
    GIT_NO_REPLACE_OBJECTS: "1",
    LC_ALL: "C",
  }
}

async function materializeGitTree(repository, commit, destination, environment) {
  const listing = git(repository, ["ls-tree", "-r", "-z", "--full-tree", commit], null, environment)
  for (const record of listing.toString("utf8").split("\0").filter(Boolean)) {
    const match = /^(100644|100755) blob ([a-f0-9]{40})\t([^\0]+)$/.exec(record)
    if (!match || match[3].startsWith("/") || match[3].split("/").includes("..")) {
      throw new Error("source commit contains an unsupported Git object")
    }
    const path = join(destination, match[3])
    await mkdir(dirname(path), { recursive: true, mode: 0o700 })
    await writeFile(path, git(repository, ["cat-file", "blob", match[2]], null, environment), {
      flag: "wx",
      mode: match[1] === "100755" ? 0o755 : 0o644,
    })
  }
}

async function requirePrivateKey(path) {
  const metadata = await lstat(path)
  if (metadata.isSymbolicLink() || !metadata.isFile() || metadata.size > 64 * 1024) {
    throw new Error("builder signing key must be a bounded regular file")
  }
  if (process.platform !== "win32" && (metadata.mode & 0o077) !== 0) {
    throw new Error("builder signing key must not be readable by group or other users")
  }
  const key = createPrivateKey({ key: await readFile(path), format: "pem", type: "pkcs8" })
  if (key.asymmetricKeyType !== "ed25519") throw new Error("builder signing key must be Ed25519")
  return key
}

function rawPublicKey(privateKey) {
  const der = createPublicKey(privateKey).export({ format: "der", type: "spki" })
  if (!der.subarray(0, ED25519_SPKI_PREFIX.length).equals(ED25519_SPKI_PREFIX)) {
    throw new Error("builder signing key produced an unsupported public key")
  }
  return der.subarray(ED25519_SPKI_PREFIX.length)
}

async function sha256File(path) {
  return `sha256:${createHash("sha256").update(await readFile(path)).digest("hex")}`
}

async function validateBuiltinAppsDirectory(directory) {
  const metadata = await lstat(directory).catch((error) => {
    throw new Error(`built-in Apps directory cannot be read: ${error.message}`)
  })
  if (metadata.isSymbolicLink() || !metadata.isDirectory()) {
    throw new Error("built-in Apps directory must be a directory, not a symlink")
  }
  const entries = (await readdir(directory)).sort((left, right) => left < right ? -1 : left > right ? 1 : 0)
  const archives = new Set()
  const pins = new Set()
  const appIdPattern = /^[a-z0-9](?:[a-z0-9._-]*[a-z0-9])?$/
  for (const name of entries) {
    const entryMeta = await lstat(join(directory, name))
    if (entryMeta.isSymbolicLink() || !entryMeta.isFile()) {
      throw new Error(`built-in Apps directory must be flat and contain only regular files: ${name}`)
    }
    if (name.endsWith(".chariox-app")) {
      const appId = name.slice(0, -".chariox-app".length)
      if (!appIdPattern.test(appId) || appId.includes("..")) {
        throw new Error(`built-in Apps directory contains unsupported file: ${name}`)
      }
      archives.add(appId)
    } else if (name.endsWith(".publisher.json")) {
      const appId = name.slice(0, -".publisher.json".length)
      if (!appIdPattern.test(appId) || appId.includes("..")) {
        throw new Error(`built-in Apps directory contains unsupported file: ${name}`)
      }
      pins.add(appId)
    } else {
      throw new Error(`built-in Apps directory contains unsupported file: ${name}`)
    }
  }
  for (const appId of archives) {
    if (!pins.has(appId)) {
      throw new Error(`built-in Apps directory is missing ${appId}.publisher.json`)
    }
  }
  for (const appId of pins) {
    if (!archives.has(appId)) {
      throw new Error(`built-in Apps directory has stray ${appId}.publisher.json without ${appId}.chariox-app`)
    }
  }
  if (!archives.has("com.chariox.mail") || !pins.has("com.chariox.mail")) {
    throw new Error("built-in Apps directory must include com.chariox.mail.chariox-app and com.chariox.mail.publisher.json")
  }
  return entries
}

async function sha256FlatTree(directory) {
  const metadata = await lstat(directory)
  if (metadata.isSymbolicLink() || !metadata.isDirectory()) {
    throw new Error("built-in Apps directory must be a directory, not a symlink")
  }
  const hash = createHash("sha256")
  hash.update(`directory:1:.:${metadata.mode & 0o7777}:`)
  const entries = (await readdir(directory)).sort((left, right) => left < right ? -1 : left > right ? 1 : 0)
  for (const name of entries) {
    const path = join(directory, name)
    const entryMeta = await lstat(path)
    if (entryMeta.isSymbolicLink() || !entryMeta.isFile()) {
      throw new Error(`built-in Apps directory must be flat and contain only regular files: ${name}`)
    }
    const bytes = await readFile(path)
    hash.update(`file:${Buffer.byteLength(name)}:${name}:${entryMeta.mode & 0o7777}:${bytes.length}:`)
    hash.update(bytes)
  }
  return `sha256:${hash.digest("hex")}`
}

async function validateAgentTriggerGatewayDirectory(directory) {
  const metadata = await lstat(directory).catch((error) => {
    throw new Error(`agent trigger gateway directory cannot be read: ${error.message}`)
  })
  if (metadata.isSymbolicLink() || !metadata.isDirectory()) {
    throw new Error("agent trigger gateway directory must be a directory, not a symlink")
  }
  const files = []
  async function walk(current) {
    const entries = (await readdir(current)).sort((a, b) => a < b ? -1 : a > b ? 1 : 0)
    for (const name of entries) {
      const full = join(current, name)
      const rel = relative(directory, full).split(sep).join("/")
      if (!GATEWAY_REL_PATH.test(rel) || rel.split("/").some((part) => part === "." || part === "..")) {
        throw new Error(`agent trigger gateway directory contains unsupported path: ${rel}`)
      }
      const stat = await lstat(full)
      if (stat.isSymbolicLink()) throw new Error(`agent trigger gateway directory contains a symbolic link: ${rel}`)
      if (stat.isDirectory()) {
        await walk(full)
      } else if (stat.isFile()) {
        files.push(rel)
      } else {
        throw new Error(`agent trigger gateway directory contains an unsupported file type: ${rel}`)
      }
    }
  }
  await walk(directory)
  if (!files.includes("agent-trigger-main.mjs") || !files.includes("agent-trigger-assets/viewer.js")) {
    throw new Error("agent trigger gateway directory must include agent-trigger-main.mjs and agent-trigger-assets/viewer.js")
  }
  return files
}

async function sha256Tree(directory) {
  const metadata = await lstat(directory)
  if (metadata.isSymbolicLink() || !metadata.isDirectory()) {
    throw new Error("agent trigger gateway directory must be a directory, not a symlink")
  }
  const hash = createHash("sha256")
  hash.update(`directory:1:.:${metadata.mode & 0o7777}:`)
  async function walk(current, prefix = "") {
    const entries = (await readdir(current)).sort((a, b) => a < b ? -1 : a > b ? 1 : 0)
    for (const name of entries) {
      const full = join(current, name)
      const rel = prefix ? `${prefix}/${name}` : name
      const entryMeta = await lstat(full)
      if (entryMeta.isSymbolicLink()) {
        throw new Error(`agent trigger gateway directory contains a symbolic link: ${rel}`)
      }
      if (entryMeta.isDirectory()) {
        hash.update(`directory:${Buffer.byteLength(rel)}:${rel}:${entryMeta.mode & 0o7777}:`)
        await walk(full, rel)
      } else if (entryMeta.isFile()) {
        const bytes = await readFile(full)
        hash.update(`file:${Buffer.byteLength(rel)}:${rel}:${entryMeta.mode & 0o7777}:${bytes.length}:`)
        hash.update(bytes)
      } else {
        throw new Error(`agent trigger gateway directory contains an unsupported file type: ${rel}`)
      }
    }
  }
  await walk(directory)
  return `sha256:${hash.digest("hex")}`
}

async function captureOwnedScratchDirectory(path) {
  const metadata = await lstat(path)
  if (metadata.isSymbolicLink() || !metadata.isDirectory()) {
    throw new Error("managed release scratch path is not an invocation-owned directory")
  }
  return { dev: String(metadata.dev), ino: String(metadata.ino) }
}

async function removeOwnedScratchDirectory(path, identity) {
  if (!path) return
  let metadata
  try {
    metadata = await lstat(path)
  } catch (error) {
    if (error?.code === "ENOENT") return
    throw error
  }
  if (!identity || metadata.isSymbolicLink() || !metadata.isDirectory() ||
      String(metadata.dev) !== identity.dev || String(metadata.ino) !== identity.ino) {
    throw new Error("managed release scratch path changed; refusing cleanup")
  }
  await rm(path, { recursive: true, force: false })
}

export async function runManagedKernelReleaseBuild(options, {
  acquireBuilderLease = acquireManagedReleaseBuilderLease,
  environment = process.env,
} = {}) {
  if (!/^[a-f0-9]{40}$/.test(options["source-commit"])) {
    throw new Error("source commit must be a full lowercase Git commit ID")
  }
  const repository = options["source-repository"]
  const repositoryMetadata = await lstat(repository)
  if (repositoryMetadata.isSymbolicLink() || !repositoryMetadata.isDirectory()) {
    throw new Error("source repository must be a directory, not a symlink")
  }
  const commit = git(repository, ["rev-parse", "--verify", `${options["source-commit"]}^{commit}`], "utf8", environment).trim()
  if (commit !== options["source-commit"]) throw new Error("source commit did not resolve exactly")
  const tree = git(repository, ["rev-parse", `${commit}^{tree}`], "utf8", environment).trim()
  const signingKey = await requirePrivateKey(options["builder-signing-key"])
  if (!options["builtin-apps-dir"]) throw new Error(usage())
  await validateBuiltinAppsDirectory(options["builtin-apps-dir"])
  if (!options["agent-trigger-gateway"]) throw new Error(usage())
  await validateAgentTriggerGatewayDirectory(options["agent-trigger-gateway"])

  const dockerEnvironment = Object.fromEntries(
    ["PATH", "HOME", "DOCKER_HOST"].flatMap((name) => environment[name] ? [[name, environment[name]]] : []),
  )
  dockerEnvironment.LC_ALL = "C"
  dockerEnvironment.NO_COLOR = "1"
  const verifiedBuilder = await verifyManagedBuilder({
    ...options,
    dockerEnvironment,
    preflightDeadlineMs: Date.now() + options["preflight-timeout-seconds"] * 1000,
  })
  const cargoJobs = options["cargo-jobs"] ?? 1
  if (cargoJobs !== 1 && cargoJobs !== 2) throw new Error("cargo-jobs must be 1 or 2")
  if (cargoJobs === 2 && verifiedBuilder.nodes.some(node => node.effectiveCpus < 4 || node.memoryBytes < 12 * 1024 ** 3)) {
    throw new Error("cargo-jobs=2 requires at least 4 bounded CPUs and 12 GiB bounded memory on every builder node")
  }
  const lease = await acquireBuilderLease({
    home: environment.HOME,
    builderName: verifiedBuilder.name,
  })
  let priorBarrier = null
  let invocationBarrier = null
  let invocationBarrierWritten = false
  let invocationSettled = false
  let preserveInvocationArtifacts = false
  let runDirectory
  let runDirectoryIdentity
  let pending
  let pendingDirectoryIdentity
  try {
    if (!isStateDirectoryExternal(lease.stateDirectory, repository)) {
      throw new Error("managed release state must be outside the source repository")
    }
    priorBarrier = await lease.readBarrier()
    if (priorBarrier) {
      const priorSettlement = await reconcileInvocation(priorBarrier, verifiedBuilder, {
        ...options,
        dockerEnvironment,
      })
      if (!priorSettlement.settled) {
        throw new Error(`managed release builder has an unresolved prior build: ${priorSettlement.reason}`)
      }
      await lease.removeRunArtifacts(priorBarrier)
      await lease.removeBarrier()
      priorBarrier = null
    }

    if (await stat(options.output).then(() => true, () => false)) throw new Error("output must not exist")
    await mkdir(dirname(options.output), { recursive: true })
    const invocationId = randomUUID()
    runDirectory = await lease.createRunDirectory(invocationId)
    runDirectoryIdentity = await captureOwnedScratchDirectory(runDirectory)
    const source = join(runDirectory, "source")
    const metadataPath = join(runDirectory, "build-metadata.json")
    const exported = join(runDirectory, "artifacts")
    pending = join(dirname(options.output), `.new-${basename(options.output)}-${invocationId}`)
    await mkdir(source, { mode: 0o700 })
    await mkdir(pending, { mode: 0o755 })
    pendingDirectoryIdentity = await captureOwnedScratchDirectory(pending)
    await materializeGitTree(repository, commit, source, environment)
    const sourceDigest = await hashManagedReleaseSource(source)
    const historyBaseline = await listManagedBuildHistory({ ...options, dockerEnvironment }, Date.now() + options["preflight-timeout-seconds"] * 1000)
    invocationBarrier = {
      schemaVersion: 1,
      invocationId,
      builderName: verifiedBuilder.name,
      builderFingerprint: verifiedBuilder,
      sourceCommit: commit,
      sourceTree: tree,
      sourceDigest,
      sourceDirectory: source,
      runDirectory,
      runDirectoryIdentity,
      outputPath: options.output,
      pendingDirectory: pending,
      pendingDirectoryIdentity,
      startedAt: new Date().toISOString(),
      historyBaseline,
      buildRef: null,
      buildStarted: false,
    }
    try {
      await lease.writeBarrier(invocationBarrier)
      invocationBarrierWritten = true
    } catch (error) {
      if (error?.barrierDisposition === "absent") {
        invocationBarrierWritten = false
      } else {
        invocationBarrierWritten = true
        preserveInvocationArtifacts = true
      }
      throw error
    }

    invocationBarrier = { ...invocationBarrier, buildStarted: true }
    await lease.writeBarrier(invocationBarrier, { replace: true })

    const dockerBuild = await runCommand(
      "docker",
      [
        "buildx", "build", "--builder", verifiedBuilder.name,
        "--pull", "--platform", TARGET_PLATFORMS.get(options.target), "--target", ARTIFACT_STAGE,
        "--metadata-file", metadataPath,
        "--build-context", `cli-source=${source}`,
        "--build-arg", `CHARIOX_CARGO_BUILD_JOBS=${cargoJobs}`,
        "--build-arg", `CHARIOX_SOURCE_COMMIT=${commit}`,
        "--file", join(source, BUILDER_DOCKERFILE),
        "--output", `type=local,dest=${exported}`,
        source,
      ],
      {
        env: dockerEnvironment,
        timeoutMs: options["build-timeout-seconds"] * 1000,
        streamOutput: true,
        gracefulCancellation: true,
      },
    )

    const metadataReference = await readBuildReference(metadataPath, verifiedBuilder)
    if (metadataReference) {
      invocationBarrier = { ...invocationBarrier, buildRef: metadataReference }
      await lease.writeBarrier(invocationBarrier, { replace: true })
    }
    let settlement
    try {
      settlement = await reconcileInvocation(invocationBarrier, verifiedBuilder, {
        ...options,
        dockerEnvironment,
      })
    } catch (error) {
      settlement = { settled: false, reason: error instanceof Error ? error.message : String(error) }
    }
    if (!settlement.settled) {
      preserveInvocationArtifacts = true
      throw new Error(`managed release build settlement is unresolved: ${settlement.reason}`)
    }
    invocationSettled = true
    if (invocationBarrier.buildRef === null) {
      invocationBarrier = { ...invocationBarrier, buildRef: settlement.buildRef }
      await lease.writeBarrier(invocationBarrier, { replace: true })
    }

    if (dockerBuild.timedOut) throw new Error("locked managed release build timed out after remote settlement")
    if (dockerBuild.interruptedSignal) {
      throw new Error(`locked managed release build interrupted by ${dockerBuild.interruptedSignal}`)
    }
    if (dockerBuild.spawnError) throw new Error("locked managed release artifact export could not start")
    if (dockerBuild.stdioStalled) throw new Error("locked managed release build output did not close")
    if (dockerBuild.status !== 0) {
      throw new Error(`locked managed release artifact export failed with status ${dockerBuild.status ?? "unknown"}`)
    }
    if (!new Set(["completed", "success"]).has(String(settlement.status).toLowerCase())) {
      throw new Error("managed release Buildx history did not report a successful build")
    }

    const builderAfterBuild = await verifyManagedBuilder({
      ...options,
      dockerEnvironment,
      preflightDeadlineMs: Date.now() + options["preflight-timeout-seconds"] * 1000,
    })
    assertBuilderUnchanged(verifiedBuilder, builderAfterBuild)
    const exportMetadata = await lstat(exported)
    if (exportMetadata.isSymbolicLink() || !exportMetadata.isDirectory()) {
      throw new Error("managed release artifact export is not a directory")
    }
    const exportedNames = (await readdir(exported)).sort()
    if (exportedNames.length !== EXPORTED_FILES.length || exportedNames.some((name, index) => name !== EXPORTED_FILES[index])) {
      throw new Error("managed release artifact export contains an unexpected file set")
    }
    await verifyExportedKernelSourceCommit(join(exported, KERNEL_SOURCE_COMMIT_RECORD), commit)
    for (const name of ARTIFACTS) {
      const exportedBinary = join(exported, name)
      const metadata = await lstat(exportedBinary)
      if (metadata.isSymbolicLink() || !metadata.isFile()) throw new Error(`build did not export regular ${name}`)
      const sourceBinary = join(pending, name)
      await copyFile(exportedBinary, sourceBinary, constants.COPYFILE_EXCL)
      await chmod(sourceBinary, LIBRARY_ARTIFACTS.has(name) ? 0o644 : 0o755)
      if (!LIBRARY_ARTIFACTS.has(name) || /\.so(?:\.\d+)*$/.test(name)) {
        await assertLinuxElfPortability(sourceBinary, {
          platform: "linux-x64",
          kind: LIBRARY_ARTIFACTS.has(name) ? "codec" : "executable",
          label: name,
        })
      }
    }
    const builtinAppEntries = await validateBuiltinAppsDirectory(options["builtin-apps-dir"])
    const stagedBuiltinApps = join(pending, "builtin-apps")
    await mkdir(stagedBuiltinApps, { mode: 0o755 })
    await chmod(stagedBuiltinApps, 0o755)
    for (const name of builtinAppEntries) {
      const destination = join(stagedBuiltinApps, name)
      await copyFile(join(options["builtin-apps-dir"], name), destination, constants.COPYFILE_EXCL)
      await chmod(destination, 0o644)
    }
    const builtinAppsDigest = await sha256FlatTree(stagedBuiltinApps)
    const gatewayFiles = await validateAgentTriggerGatewayDirectory(options["agent-trigger-gateway"])
    const stagedGateway = join(pending, "agent-trigger-gateway")
    await mkdir(stagedGateway, { mode: 0o755 })
    await chmod(stagedGateway, 0o755)
    for (const rel of gatewayFiles) {
      const destination = join(stagedGateway, rel)
      await mkdir(dirname(destination), { recursive: true, mode: 0o755 })
      await chmod(dirname(destination), 0o755)
      await copyFile(join(options["agent-trigger-gateway"], rel), destination, constants.COPYFILE_EXCL)
      await chmod(destination, 0o644)
    }
    const gatewayDigest = await sha256Tree(stagedGateway)
    const attestation = Buffer.from(JSON.stringify({
      schemaVersion: 1,
      sourceCommit: commit,
      sourceTree: tree,
      target: options.target,
      artifacts: [
        { name: "chariox-kernel", sha256: await sha256File(join(pending, "chariox-kernel")) },
        { name: "chariox-managed-bootstrap", sha256: await sha256File(join(pending, "chariox-managed-bootstrap")) },
        { name: "chariox-relay", sha256: await sha256File(join(pending, "chariox-relay")) },
        { name: "chariox-app-package", sha256: await sha256File(join(pending, "chariox-app-package")) },
        { name: "chariox-app-wasm-worker", sha256: await sha256File(join(pending, "chariox-app-wasm-worker")) },
        { name: "chariox-app-node-worker", sha256: await sha256File(join(pending, "chariox-app-node-worker")) },
        { name: "chariox", sha256: await sha256File(join(pending, "chariox")) },
        { name: "libavcodec.so.61", sha256: await sha256File(join(pending, "libavcodec.so.61")) },
        { name: "libavutil.so.59", sha256: await sha256File(join(pending, "libavutil.so.59")) },
        { name: "libva.so.2", sha256: await sha256File(join(pending, "libva.so.2")) },
        { name: "libva-drm.so.2", sha256: await sha256File(join(pending, "libva-drm.so.2")) },
        { name: "libdrm.so.2", sha256: await sha256File(join(pending, "libdrm.so.2")) },
        { name: "COPYING.LGPLv2.1", sha256: await sha256File(join(pending, "COPYING.LGPLv2.1")) },
        { name: "COPYING.VAAPI-MIT", sha256: await sha256File(join(pending, "COPYING.VAAPI-MIT")) },
        { name: "FFMPEG-NOTICE.txt", sha256: await sha256File(join(pending, "FFMPEG-NOTICE.txt")) },
        { name: "chariox-builtin-apps", sha256: builtinAppsDigest },
        { name: "chariox-agent-trigger-gateway", sha256: gatewayDigest },
      ],
    }))
    await writeFile(join(pending, "build-attestation.json"), attestation, { flag: "wx", mode: 0o644 })
    await writeFile(
      join(pending, "build-attestation.sig"),
      sign(null, attestation, signingKey).toString("base64"),
      { flag: "wx", mode: 0o644 },
    )
    await writeFile(join(pending, "builder-public-key"), rawPublicKey(signingKey).toString("base64"), {
      flag: "wx",
      mode: 0o644,
    })
    await rename(pending, options.output)
  } finally {
    try {
      if (!preserveInvocationArtifacts) {
        if (invocationBarrierWritten && invocationSettled) {
          await lease.removeRunArtifacts(invocationBarrier)
          await lease.removeBarrier()
        } else if (!invocationBarrierWritten) {
          await removeOwnedScratchDirectory(pending, pendingDirectoryIdentity)
          await removeOwnedScratchDirectory(runDirectory, runDirectoryIdentity)
        }
      }
    } finally {
      await lease.release()
    }
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    await runManagedKernelReleaseBuild(parseOptions(process.argv.slice(2)))
  } catch (error) {
    process.stderr.write(`${basename(process.argv[1])}: ${error instanceof Error ? error.message : String(error)}\n`)
    process.exitCode = 1
  }
}
