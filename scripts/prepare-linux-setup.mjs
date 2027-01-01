#!/usr/bin/env node
// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { execFileSync } from "node:child_process"
import { createHash, verify } from "node:crypto"
import { copyFile, link, lstat, mkdir, readFile, readdir, writeFile } from "node:fs/promises"
import { dirname, join, resolve } from "node:path"
import { fileURLToPath } from "node:url"
import { renderInstallScript, routedSetupPlatforms } from "./build-chariox-setup.mjs"
import { appBuilderFiles } from "./lib/app-builder-files.mjs"
import { assemble, exportSliceBuildContext, PLATFORMS, publicKeyFromHex, SLICE_CONTEXT, verifyBundle } from "./release-bundle.mjs"
import { ARCHIVE, DESCRIPTOR, fileSha256, releaseArchive } from "./slice-image-archive.mjs"

const root = fileURLToPath(new URL("../", import.meta.url))
const SUPPORTED_PLATFORMS = ["linux-x64", "linux-arm64", "darwin-arm64"]
function resolveSetupPlatform(value = "linux-x64") {
  if (!SUPPORTED_PLATFORMS.includes(value)) throw new Error(`unsupported Setup platform: ${value}`)
  return value
}
// The platforms the whole release provides. Its installer routes only these, so every run of `prepare`
// for the release renders the same install.sh, and `finish` refuses a release that misses one of them.
function resolveReleasePlatforms(value) {
  const platforms = String(value ?? "").split(",").filter(Boolean)
  if (!platforms.length || new Set(platforms).size !== platforms.length) throw new Error("--platforms names the release's Setup platforms, e.g. linux-x64,linux-arm64,darwin-arm64")
  return platforms.map(resolveSetupPlatform)
}
const setupDigestBytes = (platform, bytes) =>
  Buffer.from((platform === "darwin-arm64" ? "chariox-setup-sha256:" : "chariox-linux-setup-sha256:") + sha256(bytes))

export async function prepareLinuxSetup({
  version,
  pin,
  binaries,
  sourceCommit,
  releaseBase,
  controlPlaneUrl,
  agentTriggerGateway,
  builtinAppsDir,
  sliceImage,
  macosSigningReceipt,
  output,
  platform: requestedPlatform,
  platforms,
}) {
  const platform = resolveSetupPlatform(requestedPlatform)
  if (!platforms.includes(platform)) throw new Error(`${platform} is not one of the release platforms ${platforms.join(", ")}`)
  if (platform === "darwin-arm64" && !macosSigningReceipt) {
    throw new Error("darwin-arm64 Setup requires --macos-signing-receipt from scripts/sign-macos-release.mjs")
  }
  if (platform !== "darwin-arm64" && macosSigningReceipt) {
    throw new Error("--macos-signing-receipt applies only to darwin-arm64 Setup")
  }
  publicKeyFromHex(pin)
  const setup = join(output, "setup"), executables = join(output, "executables")
  const name = `chariox-${version}-${platform}`, bundle = join(output, name)
  const context = join(output, "slice-build-context")
  await mkdir(join(executables, "bin"), { recursive: true })
  await mkdir(setup, { recursive: true })
  for (const binName of PLATFORMS[platform].bin) {
    const source = join(binaries, "bin", binName), info = await lstat(source)
    if (!info.isFile() || !(info.mode & 0o100)) throw new Error(`${source} must be a regular executable`)
    await copyFile(source, join(executables, "bin", binName))
  }
  for (const rel of PLATFORMS[platform].lib) {
    const source = join(binaries, "lib", rel), info = await lstat(source)
    if (!info.isFile()) throw new Error(`${source} must be a regular file`)
    const dest = join(executables, "lib", rel)
    await mkdir(join(dest, ".."), { recursive: true })
    await copyFile(source, dest)
  }
  // Preserve the staged compiler bytes covered by the Mac signing receipt.
  const builder = appBuilderFiles(platform)
  for (const file of [builder.executable, ...builder.data]) {
    const rel = join("share/chariox/app-builder", file)
    const source = join(binaries, rel), dest = join(executables, rel)
    const info = await lstat(source)
    if (!info.isFile()) throw new Error(`${source} must be a regular file`)
    if (file === builder.executable && !(info.mode & 0o100)) throw new Error(`${source} must be executable`)
    await mkdir(dirname(dest), { recursive: true })
    await copyFile(source, dest)
  }
  if (platform === "darwin-arm64") {
    // Row 1476: on macOS, bin/chariox-setup is codesigned and notarized by sign-macos-release.mjs
    // BEFORE prepare runs; preserve its exact codesigned bytes instead of rebuilding unsigned.
    const signedSetup = join(binaries, "bin/chariox-setup")
    const info = await lstat(signedSetup).catch(() => null)
    if (!info?.isFile() || !(info.mode & 0o100)) {
      throw new Error(`darwin-arm64 Setup requires codesigned ${signedSetup} produced before scripts/sign-macos-release.mjs`)
    }
    await copyFile(signedSetup, join(executables, "bin/chariox-setup"))
  } else {
    const buildArgs = ["scripts/build-chariox-setup.mjs", "--target", platform, "--version", version,
      "--public-key", pin, "--release-base", releaseBase, "--output", setup]
    if (controlPlaneUrl) buildArgs.push("--control-plane-url", controlPlaneUrl)
    execFileSync(process.execPath, buildArgs, { cwd: root, stdio: "inherit", timeout: 120_000 })
    await copyFile(join(setup, "chariox-setup"), join(executables, "bin/chariox-setup"))
  }
  const bootstrap = join(setup, "install.sh")
  const template = await readFile(join(root, "deploy/setup/install.sh"), "utf8")
  await writeFile(bootstrap, renderInstallScript(template, { version, publicKeyHex: pin, releaseBase, platforms, digestSigning: true }))
  await exportSliceBuildContext(root, sourceCommit, context)
  await assemble({
    platform,
    version,
    sourceCommit,
    executables,
    sliceBuildContext: context,
    sliceImage,
    releaseBase,
    agentTriggerGateway,
    builtinAppsDir,
    ...(macosSigningReceipt ? { macosSigningReceipt } : {}),
    output: bundle,
  })
  await mkdir(join(output, "signing"))
  await copyFile(bootstrap, join(output, "signing/install.sh"))
  await copyFile(join(bundle, "manifest.json"), join(output, "signing/manifest.json"))
  await writeFile(join(output, "signing/request.json"), JSON.stringify({
    publicKey: pin,
    manifestSha256: sha256(await readFile(join(bundle, "manifest.json"))),
    installSha256: sha256(await readFile(bootstrap)),
  }, null, 2) + "\n")
}

const sha256 = bytes => createHash("sha256").update(bytes).digest("hex")

export async function assembleLinuxSetup({ version, pin, output, signed, sliceImage, platform: requestedPlatform, assets = join(output, "assets") }) {
  const platform = resolveSetupPlatform(requestedPlatform)
  const name = `chariox-${version}-${platform}`
  const bundle = join(output, name)
  const setup = `chariox-setup-${version}-${platform}`
  const request = JSON.parse(await readFile(join(output, "signing/request.json")))
  const install = await readFile(join(output, "signing/install.sh"))
  const manifest = await readFile(join(bundle, "manifest.json"))
  if (request.publicKey !== pin || sha256(install) !== request.installSha256 ||
      sha256(manifest) !== request.manifestSha256) throw new Error("Setup signing inputs changed")
  const setupBytes = await readFile(join(bundle, "bin/chariox-setup"))
  const signatures = {}
  for (const [file, bytes] of [["install.sh", install], ["manifest.json", manifest], ["setup", setupDigestBytes(platform, setupBytes)]]) {
    const signature = (await readFile(join(signed, file + ".sig"), "utf8")).trim()
    if (!/^[a-f0-9]{128}$/.test(signature) || !verify(null, bytes, publicKeyFromHex(pin), Buffer.from(signature, "hex"))) {
      throw new Error(file + " signature does not match approved public pin")
    }
    signatures[file] = signature
  }
  const { archive } = JSON.parse(await readFile(join(bundle, SLICE_CONTEXT, DESCRIPTOR), "utf8"))
  const picture = join(sliceImage, ARCHIVE)
  if ((await lstat(picture)).size !== archive.size || await fileSha256(picture) !== archive.sha256) throw new Error(`${picture} is not the slice image this bundle names`)
  await writeFile(join(bundle, "manifest.sig"), signatures["manifest.json"])
  const receipt = await verifyBundle(bundle, pin)
  if (receipt.version !== version || receipt.platform !== platform) throw new Error("unexpected Setup bundle")
  // One release directory holds every platform's files; its install.sh is the same for all of them.
  await mkdir(assets, { recursive: true })
  const existing = await readFile(join(assets, "install.sh")).catch(() => null)
  if (existing && !existing.equals(install)) throw new Error("this platform's install.sh differs from the release's; prepare every platform with the same --platforms")
  if (!existing) await writeFile(join(assets, "install.sh"), install)
  // linux-arm64 and darwin-arm64 machines load the same archive.
  const released = join(assets, releaseArchive(version, PLATFORMS[platform].sliceArchitecture))
  const present = await lstat(released).catch(() => null)
  if (!present) await link(picture, released).catch(() => copyFile(picture, released))
  else if (await fileSha256(released) !== archive.sha256) throw new Error(`${released} is another slice image; prepare every platform with the image of its architecture`)
  await copyFile(join(bundle, "bin/chariox-setup"), join(assets, setup))
  await writeFile(join(assets, setup + ".sig"), signatures.setup)
  await writeFile(join(assets, name + ".manifest.json"), manifest)
  await writeFile(join(assets, name + ".manifest.sig"), signatures["manifest.json"])
  execFileSync("tar", ["-czf", join(assets, name + ".tar.gz"), "-C", output, name], { timeout: 300_000 })
}

/** Completes a release directory: every platform its install.sh routes to must be there, signed; then the licence texts and SHA256SUMS. */
export async function finishLinuxSetup({ version, pin, assets }) {
  const routed = routedSetupPlatforms(await readFile(join(assets, "install.sh"), "utf8"))
  if (!routed.length) throw new Error("the release's install.sh routes no Setup platform")
  const key = publicKeyFromHex(pin)
  for (const platform of routed) {
    const name = `chariox-${version}-${platform}`, setup = `chariox-setup-${version}-${platform}`
    const files = [setup, setup + ".sig", name + ".manifest.json", name + ".manifest.sig", name + ".tar.gz", releaseArchive(version, PLATFORMS[platform].sliceArchitecture)]
    const missing = []
    for (const file of files) if (!(await lstat(join(assets, file)).catch(() => null))?.isFile()) missing.push(file)
    if (missing.length) {
      throw new Error(`the release's install.sh sends ${platform} machines to a Setup this release does not have (missing ${missing.join(", ")}); prepare and assemble ${platform} too`)
    }
    const signed = async (bytes, file) => {
      const signature = (await readFile(join(assets, file), "utf8")).trim()
      if (!/^[a-f0-9]{128}$/.test(signature) || !verify(null, bytes, key, Buffer.from(signature, "hex"))) throw new Error(`${file} does not match the release key`)
    }
    await signed(setupDigestBytes(platform, await readFile(join(assets, setup))), setup + ".sig")
    await signed(await readFile(join(assets, name + ".manifest.json")), name + ".manifest.sig")
  }
  // A Setup file downloaded on its own carries no licence texts, so the release has them beside it.
  for (const name of ["LICENSE", "THIRD_PARTY_LICENSES.md"]) await copyFile(join(root, name), join(assets, name))
  const names = (await readdir(assets)).filter(file => file !== "SHA256SUMS").sort()
  const sums = []
  for (const file of names) sums.push(`${await fileSha256(join(assets, file))}  ${file}`)
  await writeFile(join(assets, "SHA256SUMS"), sums.join("\n") + "\n")
  return { platforms: routed }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const [action, ...args] = process.argv.slice(2)
  const required = {
    prepare: ["version", "public-key", "platforms", "executables", "release-base", "control-plane-url", "agent-trigger-gateway", "builtin-apps-dir", "slice-image", "output"],
    assemble: ["version", "public-key", "output", "signed", "slice-image"],
    finish: ["version", "public-key", "assets"],
  }[action] ?? []
  const allowed = [
    ...required,
    ...(action === "finish" ? [] : ["platform"]),
    ...(action === "prepare" ? ["macos-signing-receipt"] : []),
    ...(action === "assemble" ? ["assets"] : []),
  ]
  const options = {}
  for (let i = 0; i < args.length; i += 2) {
    const field = args[i].slice(2)
    if (!args[i].startsWith("--") || !allowed.includes(field) || !args[i + 1] || Object.hasOwn(options, field)) throw new Error("invalid Setup arguments")
    options[field] = args[i + 1]
  }
  if (!required.length || !required.every(field => options[field])) {
    throw new Error("Usage: prepare-linux-setup.mjs prepare --platforms linux-x64,linux-arm64[,darwin-arm64] [--platform P] [--macos-signing-receipt FILE] --version V --public-key K --executables DIR --release-base URL --control-plane-url URL --agent-trigger-gateway DIR --builtin-apps-dir DIR --slice-image DIR --output DIR\n"
      + "       prepare-linux-setup.mjs assemble [--platform P] [--assets DIR] --version V --public-key K --output DIR --signed DIR --slice-image DIR\n"
      + "       prepare-linux-setup.mjs finish --version V --public-key K --assets DIR")
  }
  if (!/^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/.test(options.version)) throw new Error("invalid Setup version")
  if (action === "finish") {
    const { platforms } = await finishLinuxSetup({ version: options.version, pin: options["public-key"], assets: resolve(options.assets) })
    console.log(`Setup ${options.version} is complete for ${platforms.join(", ")}; SHA256SUMS written.`)
  } else {
    const common = { version: options.version, pin: options["public-key"], output: resolve(options.output), sliceImage: resolve(options["slice-image"]), platform: resolveSetupPlatform(options.platform) }
    if (action === "prepare") {
      const sourceCommit = execFileSync("git", ["rev-parse", "HEAD"], { cwd: root, encoding: "utf8" }).trim()
      await prepareLinuxSetup({
        ...common,
        platforms: resolveReleasePlatforms(options.platforms),
        sourceCommit,
        binaries: resolve(options.executables),
        releaseBase: options["release-base"],
        controlPlaneUrl: options["control-plane-url"],
        agentTriggerGateway: resolve(options["agent-trigger-gateway"]),
        builtinAppsDir: resolve(options["builtin-apps-dir"]),
        ...(options["macos-signing-receipt"] ? { macosSigningReceipt: resolve(options["macos-signing-receipt"]) } : {}),
      })
    } else await assembleLinuxSetup({ ...common, signed: resolve(options.signed), ...(options.assets ? { assets: resolve(options.assets) } : {}) })
  }
}
