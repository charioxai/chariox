#!/usr/bin/env node
// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-07 / MP-08 / MP-11: generic unsigned Setup plus versioned bootstrap; no private keys.
import { spawnSync } from "node:child_process"
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { dirname, join, resolve } from "node:path"
import { fileURLToPath } from "node:url"
import { BROWSER_FILES, MACOS_SLICE_FILES, SLICE_FILES } from "../apps/setup/machine/host.mjs"
import { defaultControlPlaneUrl } from "./lib/default-control-plane-url.mjs"
const LINUX_SETUP_PLATFORMS = { "linux-x64": "Linux x86_64", "linux-arm64": "Linux arm64" }
const ALL_SETUP_PLATFORMS = { ...LINUX_SETUP_PLATFORMS, "darwin-arm64": "Signed macOS" }

// The installer sends a machine only to a Setup its release contains (row 1213: staging.13 sent Linux arm64
// machines to a Setup it never published; row 1476 adds signed darwin-arm64). Any other platform is told
// plainly that this release has none for it.
export function renderInstallScript(source, {
  version,
  publicKeyHex,
  releaseBase,
  linuxOnly = false,
  linuxPlatforms = Object.keys(LINUX_SETUP_PLATFORMS),
  platforms,
  digestSigning = linuxOnly,
}) {
  if (!/^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/.test(version) || !/^[a-f0-9]{64}$/.test(publicKeyHex) || !/^https:\/\/[A-Za-z0-9./_-]+$/.test(releaseBase)) throw new Error("invalid public Setup build inputs")
  const selected = platforms ?? (linuxOnly ? linuxPlatforms : [...linuxPlatforms, "darwin-arm64"])
  if (!selected.length || selected.some(platform => !ALL_SETUP_PLATFORMS[platform]) || new Set(selected).size !== selected.length) {
    throw new Error("a release names one or more Setup platforms: linux-x64, linux-arm64, darwin-arm64")
  }
  const provided = selected.map(platform => ALL_SETUP_PLATFORMS[platform]).join(" and ")
  const absent = what => `printf '%s\\n' 'This release provides Setup for ${provided}. ${what} Setup is not available for this version.' >&2; exit 1`
  const route = platform => selected.includes(platform) ? `platform=${platform}` : absent(ALL_SETUP_PLATFORMS[platform])
  return source.replaceAll("@VERSION@", version).replaceAll("@RELEASE_PUBLIC_KEY@", publicKeyHex)
    .replaceAll("@RELEASE_BASE@", releaseBase).replaceAll("@DARWIN_SETUP@", route("darwin-arm64"))
    .replaceAll("@LINUX_X64_SETUP@", route("linux-x64")).replaceAll("@LINUX_ARM64_SETUP@", route("linux-arm64"))
    .replaceAll("@SETUP_SIGNATURE_INPUT@", digestSigning ? "setup.digest" : "chariox-setup")
}

/** The Setup platforms an installer sends machines to: its `<OS>:<arch>) platform=<target> ;;` lines. */
export function routedSetupPlatforms(script) {
  return [...script.matchAll(/^\s*(?:Linux|Darwin):[A-Za-z0-9_]+\) platform=((?:linux|darwin)-[a-z0-9]+) ;;$/gm)].map(match => match[1])
}

/** The Linux Setup platforms an installer sends machines to: its `Linux:<arch>) platform=<target> ;;` lines. */
export function routedLinuxPlatforms(script) {
  return [...script.matchAll(/^\s*Linux:[A-Za-z0-9_]+\) platform=(linux-[a-z0-9]+) ;;$/gm)].map(match => match[1])
}
const TARGET_PROVIDER_PACKAGES = {
  "linux-x64": {
    claude: "@anthropic-ai/claude-code-linux-x64",
    codex: "@openai/codex-linux-x64",
    opencode: "@opencode/cli-linux-x64-baseline",
  },
  "linux-arm64": {
    opencode: "@opencode/cli-linux-arm64",
  },
  "darwin-arm64": {
    opencode: "@opencode/cli-darwin-arm64",
  },
}

export async function providerArtifactsForTarget(repository, target) {
  const names = TARGET_PROVIDER_PACKAGES[target]
  if (!names) return undefined
  const versions = Object.fromEntries((await readFile(join(repository, "deploy/runtime-release/provider-versions.env"), "utf8"))
    .trim().split("\n").map(line => line.split("=")))
  const { packages } = JSON.parse(await readFile(join(repository, "apps/kernel/slice-linux-docker/toolchain/package-lock.json"), "utf8"))
  return Object.fromEntries(Object.entries(names).map(([cli, pkg]) => {
    const version = versions[`CHARIOX_${cli.toUpperCase()}_VERSION`]
    const artifact = packages[`node_modules/${pkg}`]
    const expectedVersion = cli === "codex" ? `${version}-linux-x64` : version
    if (!/^\d+\.\d+\.\d+$/.test(version) || artifact?.version !== expectedVersion
      || !artifact.resolved?.startsWith("https://registry.npmjs.org/")
      || !/^sha512-[A-Za-z0-9+/]{86}==$/.test(artifact.integrity)) {
      throw new Error(`${pkg} artifact must match the pinned provider version and integrity in the toolchain lockfile`)
    }
    return [cli, { version, url: artifact.resolved, integrity: artifact.integrity }]
  }))
}

export async function linuxProviderArtifacts(repository) {
  return providerArtifactsForTarget(repository, "linux-x64")
}
/** The official Node.js build one Linux Setup brings where the machine has none the kernel accepts (apps/setup/node.mjs). */
export async function linuxNodeArtifact(repository, target) {
  const lock = JSON.parse(await readFile(join(repository, "apps/setup/node-linux.lock.json"), "utf8")), pin = lock[target]
  if (lock.schema !== "chariox.setup-node.v1" || !/^(?:2[2-9]|[3-9]\d)\.\d+\.\d+$/.test(lock.version) || !LINUX_SETUP_PLATFORMS[target]
    || pin?.url !== `https://nodejs.org/dist/v${lock.version}/node-v${lock.version}-${target}.tar.gz`
    || !/^[a-f0-9]{64}$/.test(pin.sha256) || !Number.isSafeInteger(pin.size) || pin.size < 1 || pin.size > 256 * 1024 ** 2) {
    throw new Error(`apps/setup/node-linux.lock.json must pin the official Node.js build for ${target}`)
  }
  return { version: lock.version, ...pin }
}
if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const args = process.argv.slice(2), options = {}
  for (let i = 0; i < args.length; i += 2) { if (!/^--(version|public-key|release-base|control-plane-url|target|output)$/.test(args[i]) || !args[i + 1]) throw new Error("invalid Setup build arguments"); options[args[i].slice(2)] = args[i + 1] }
  const repository = resolve(dirname(fileURLToPath(import.meta.url)), "..")
  const build = { version: options.version, publicKeyHex: options["public-key"], releaseBase: options["release-base"] ?? "https://github.com/charioxai/chariox/releases/download", controlPlaneUrl: options["control-plane-url"] ?? await defaultControlPlaneUrl(repository) }
  const script = renderInstallScript(await readFile(join(repository, "deploy/setup/install.sh"), "utf8"), build)
  if (!["linux-x64", "linux-arm64", "darwin-arm64"].includes(options.target)) throw new Error("unsupported Setup build target")
  const output = resolve(options.output)
  await mkdir(output, { recursive: true })
  const scratch = await mkdtemp(join(tmpdir(), "chariox-setup-build-"))
  try {
    const source = await readFile(join(repository, "deploy/runtime-release/extract-release.py"), "utf8")
    const providerArtifacts = await providerArtifactsForTarget(repository, options.target)
    if (LINUX_SETUP_PLATFORMS[options.target]) build.nodeArtifact = await linuxNodeArtifact(repository, options.target)
    const buildToolchainLock = options.target === "linux-x64"
      ? await readFile(join(repository, "apps/setup/build-toolchain-linux-x64.lock"), "utf8")
      : undefined
    const browserFiles = options.target.startsWith("linux-")
      ? Object.fromEntries(await Promise.all(BROWSER_FILES.map(async name => [name, await readFile(join(repository, "deploy/local-linux", name), "utf8")])))
      : undefined
    const sliceFiles = options.target.startsWith("linux-")
      ? Object.fromEntries(await Promise.all(SLICE_FILES.map(async name => [name, await readFile(join(repository, "deploy/local-linux", name), "utf8")])))
      : options.target.startsWith("darwin-")
        ? Object.fromEntries(await Promise.all(MACOS_SLICE_FILES.map(async name => [name, await readFile(join(repository, "deploy", name), "utf8")])))
        : undefined
    const entry = join(scratch, "entry.mjs")
    await writeFile(entry, `import { runSetup } from ${JSON.stringify(join(repository, "apps/setup/main.mjs"))};\nrunSetup(${JSON.stringify({ ...build, extractorSource: source, providerArtifacts, buildToolchainLock, browserFiles, sliceFiles })}).catch(error => {process.stderr.write("Setup failed: " + (error instanceof Error ? error.message : "unknown installation failure") + "\\n");process.exitCode=1});\n`)
    const bunTarget = options.target === "linux-x64" ? "bun-linux-x64-baseline" : `bun-${options.target}`
    const result = spawnSync("bun", ["build", "--compile", `--target=${bunTarget}`, entry, "--outfile", join(output, "chariox-setup")], { stdio: "inherit" })
    if (result.status !== 0) throw new Error("unsigned Setup compilation failed")
    await writeFile(join(output, "install.sh"), script, { mode: 0o755 })
    await writeFile(join(output, "build.json"), JSON.stringify({ schema: "chariox.setup-build.v1", sourceCommit: spawnSync("git", ["rev-parse", "HEAD"], { cwd: repository, encoding: "utf8" }).stdout.trim(), ...build, target: options.target, signed: false }) + "\n")
  } finally { await rm(scratch, { recursive: true, force: true }) }
}
