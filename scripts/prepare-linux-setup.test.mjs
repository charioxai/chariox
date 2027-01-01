// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { writeAppBuilderFixture } from './lib/app-builder-fixture.mjs';
import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import { createHash, generateKeyPairSync, verify } from "node:crypto"
import { mkdir, mkdtemp, readFile, readdir, rename, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { dirname, join } from "node:path"
import { fileURLToPath } from "node:url"
import test from "node:test"
import { createMinimalLinuxElfFixture } from "./lib/linux-elf-fixture.mjs"
import { writeSliceImageFixture } from "./lib/slice-image-fixture.mjs"
import { exportSliceBuildContext, PLATFORMS, SLICE_CONTEXT, verifyBundle } from "./release-bundle.mjs"

const root = fileURLToPath(new URL("../", import.meta.url))
const sha256 = bytes => createHash("sha256").update(bytes).digest("hex")

async function mailFixture(scratch) {
  const builtinApps = join(scratch, "builtin-apps")
  await mkdir(builtinApps)
  await writeFile(join(builtinApps, "com.chariox.mail.chariox-app"), "stub-package\n")
  await writeFile(join(builtinApps, "com.chariox.mail.publisher.json"), "{}\n")
  return builtinApps
}

async function gatewayFixture(scratch) {
  const gateway = join(scratch, "agent-trigger-gateway")
  await mkdir(join(gateway, "agent-trigger-assets"), { recursive: true })
  await writeFile(join(gateway, "agent-trigger-main.mjs"), "export {}\n")
  await writeFile(join(gateway, "workflow-publication-main.mjs"), "export {}\n")
  await writeFile(join(gateway, "agent-trigger-assets/viewer.js"), "export {}\n")
  return gateway
}

/** An image built from the commit that `prepare` releases. */
async function sliceImageFixture(scratch, architecture) {
  const context = join(scratch, "image-context")
  await rm(context, { recursive: true, force: true })
  await exportSliceBuildContext(root, execFileSync("git", ["rev-parse", "HEAD"], { cwd: root, encoding: "utf8" }).trim(), context)
  return writeSliceImageFixture(join(scratch, `slice-image-${architecture}`), context, architecture)
}

test("Linux Setup is prepared, signed using only documents, then assembled and verified locally", async t => {
  const scratch = await mkdtemp(join(tmpdir(), "prepare-linux-setup-"))
  t.after(() => rm(scratch, { recursive: true, force: true }))
  const { privateKey, publicKey } = generateKeyPairSync("ed25519")
  const pin = publicKey.export({ format: "der", type: "spki" }).subarray(-32).toString("hex")
  const pem = join(scratch, "test-signing.pem")
  await writeFile(pem, privateKey.export({ format: "pem", type: "pkcs8" }), { mode: 0o600 })
  const executables = join(scratch, "executables"), output = join(scratch, "output")
  await mkdir(join(executables, "bin"), { recursive: true })
  await writeAppBuilderFixture(executables, "linux-x64")
  for (const name of PLATFORMS["linux-x64"].bin) {
    await writeFile(join(executables, "bin", name), createMinimalLinuxElfFixture("linux-x64", "executable", name), { mode: 0o755 })
  }
  for (const rel of PLATFORMS["linux-x64"].lib) {
    const dest = join(executables, "lib", rel)
    await mkdir(join(dest, ".."), { recursive: true })
    await writeFile(dest, /\.so(?:\.\d+)*$/.test(rel) ? createMinimalLinuxElfFixture("linux-x64", "codec", rel) : "stub-codec\n", { mode: 0o644 })
  }
  const builtinApps = await mailFixture(scratch), gateway = await gatewayFixture(scratch), sliceImage = await sliceImageFixture(scratch, "amd64")
  const version = "0.1.0-staging.1"
  const releaseBase = "https://setup-assets.example.test/download"
  const control = "https://setup-validation.example.test"
  const run = (...args) => execFileSync(process.execPath, args, { cwd: root, timeout: 120_000 })
  const common = ["--version", version, "--public-key", pin, "--output", output]
  // A staged Setup that ships no Mail leaves every kernel it installs without a Chariox-signed App.
  assert.throws(() => run("scripts/prepare-linux-setup.mjs", "prepare", ...common, "--platforms", "linux-x64", "--executables", executables,
    "--release-base", releaseBase, "--control-plane-url", control), /Usage: prepare-linux-setup/)
  run("scripts/prepare-linux-setup.mjs", "prepare", ...common, "--platforms", "linux-x64", "--executables", executables,
    "--release-base", releaseBase, "--control-plane-url", control, "--agent-trigger-gateway", gateway, "--builtin-apps-dir", builtinApps, "--slice-image", sliceImage)
  const docs = join(output, "signing"), signed = join(scratch, "signed")
  assert.deepEqual((await readdir(docs)).sort(), ["install.sh", "manifest.json", "request.json"])
  const request = sha256(await readFile(join(docs, "request.json")))
  assert.throws(() => run("scripts/sign-linux-setup-documents.mjs", docs, "0".repeat(64), pem, signed), /checksum mismatch/)
  run("scripts/sign-linux-setup-documents.mjs", docs, request, pem, signed)
  run("scripts/prepare-linux-setup.mjs", "assemble", ...common, "--signed", signed, "--slice-image", sliceImage)
  const name = `chariox-${version}-linux-x64`, setup = `chariox-setup-${version}-linux-x64`
  const assets = join(output, "assets")
  assert.deepEqual((await readdir(assets)).sort(),
    ["install.sh", setup, setup + ".sig", name + ".manifest.json", name + ".manifest.sig", name + ".tar.gz", `chariox-${version}-slice-image-amd64.tar.gz`].sort())
  const bytes = await readFile(join(assets, setup)), signature = await readFile(join(assets, setup + ".sig"), "utf8")
  assert.ok(bytes.includes(Buffer.from(control)))
  assert.ok(verify(null, Buffer.from("chariox-linux-setup-sha256:" + sha256(bytes)), publicKey, Buffer.from(signature, "hex")))
  const bootstrap = await readFile(join(assets, "install.sh"), "utf8")
  assert.ok(bootstrap.includes(pin))
  assert.ok(bootstrap.includes(releaseBase))
  assert.match(bootstrap, /Signed macOS Setup is not available/)
  assert.ok(bootstrap.includes(`version='${version}'`))
  const named = JSON.parse(await readFile(join(output, name, SLICE_CONTEXT, "slice-image.json"), "utf8"))
  assert.equal(named.archive.url, `${releaseBase}/v${version}/chariox-${version}-slice-image-amd64.tar.gz`)
  const receipt = await verifyBundle(join(output, name), pin)
  assert.equal(receipt.version, version)
  const manifest = JSON.parse(await readFile(join(output, name, "manifest.json"), "utf8"))
  for (const file of ["com.chariox.mail.chariox-app", "com.chariox.mail.publisher.json"]) {
    assert.ok(manifest.files.some(entry => entry.path === `share/chariox/apps/${file}`), `${file} is in the signed bundle`)
  }
  assert.ok(manifest.files.some(entry => entry.path === "share/chariox/agent-trigger-gateway/agent-trigger-main.mjs"), "agent-trigger-main.mjs is in the signed bundle")
  assert.ok(manifest.files.some(entry => entry.path === "share/chariox/agent-trigger-gateway/workflow-publication-main.mjs"), "workflow-publication-main.mjs is in the signed bundle")
  assert.ok(manifest.files.some(entry => entry.path === "share/chariox/agent-trigger-gateway/agent-trigger-assets/viewer.js"), "viewer.js is in the signed bundle")
})

test("Linux arm64 Setup is prepared, signed using only documents, then assembled and verified locally", async t => {
  const scratch = await mkdtemp(join(tmpdir(), "prepare-linux-arm64-setup-"))
  t.after(() => rm(scratch, { recursive: true, force: true }))
  const { privateKey, publicKey } = generateKeyPairSync("ed25519")
  const pin = publicKey.export({ format: "der", type: "spki" }).subarray(-32).toString("hex")
  const pem = join(scratch, "test-signing.pem")
  await writeFile(pem, privateKey.export({ format: "pem", type: "pkcs8" }), { mode: 0o600 })
  const executables = join(scratch, "executables"), output = join(scratch, "output")
  await mkdir(join(executables, "bin"), { recursive: true })
  await writeAppBuilderFixture(executables, "linux-arm64")
  for (const name of PLATFORMS["linux-arm64"].bin) {
    await writeFile(join(executables, "bin", name), createMinimalLinuxElfFixture("linux-arm64", "executable", name), { mode: 0o755 })
  }
  // Row 1348: the arm64 bundle ships the display codec libraries beside the kernel, like linux-x64.
  for (const path of PLATFORMS["linux-arm64"].lib) {
    await mkdir(join(executables, "lib", dirname(path)), { recursive: true })
    await writeFile(join(executables, "lib", path), /\.so(?:\.\d+)*$/.test(path) ? createMinimalLinuxElfFixture("linux-arm64", "codec", path) : `CODEC-${path}\n`, { mode: 0o644 })
  }
  const builtinApps = await mailFixture(scratch), gateway = await gatewayFixture(scratch), sliceImage = await sliceImageFixture(scratch, "arm64")
  const version = "0.1.0-arm64.1"
  const releaseBase = "https://setup-assets.example.test/download"
  const control = "https://setup-validation.example.test"
  const run = (...args) => execFileSync(process.execPath, args, { cwd: root, timeout: 120_000 })
  const common = ["--platform", "linux-arm64", "--version", version, "--public-key", pin, "--output", output]
  run("scripts/prepare-linux-setup.mjs", "prepare", ...common, "--platforms", "linux-arm64", "--executables", executables,
    "--release-base", releaseBase, "--control-plane-url", control, "--agent-trigger-gateway", gateway, "--builtin-apps-dir", builtinApps, "--slice-image", sliceImage)
  const docs = join(output, "signing"), signed = join(scratch, "signed")
  const request = sha256(await readFile(join(docs, "request.json")))
  run("scripts/sign-linux-setup-documents.mjs", docs, request, pem, signed)
  run("scripts/prepare-linux-setup.mjs", "assemble", ...common, "--signed", signed, "--slice-image", sliceImage)
  const name = `chariox-${version}-linux-arm64`, setup = `chariox-setup-${version}-linux-arm64`
  const assets = join(output, "assets")
  assert.deepEqual((await readdir(assets)).sort(),
    ["install.sh", setup, setup + ".sig", name + ".manifest.json", name + ".manifest.sig", name + ".tar.gz", `chariox-${version}-slice-image-arm64.tar.gz`].sort())
  const receipt = await verifyBundle(join(output, name), pin)
  assert.equal(receipt.version, version)
  assert.equal(receipt.platform, "linux-arm64")
})

// Row 1213: staging.13's installer sent Linux arm64 machines to a Setup the release never published.
test("a release's installer routes only the Linux platforms it provides, and finish refuses one that misses a routed platform", async t => {
  const scratch = await mkdtemp(join(tmpdir(), "linux-setup-release-"))
  t.after(() => rm(scratch, { recursive: true, force: true }))
  const { privateKey, publicKey } = generateKeyPairSync("ed25519")
  const pin = publicKey.export({ format: "der", type: "spki" }).subarray(-32).toString("hex")
  const pem = join(scratch, "test-signing.pem")
  await writeFile(pem, privateKey.export({ format: "pem", type: "pkcs8" }), { mode: 0o600 })
  const builtinApps = await mailFixture(scratch), gateway = await gatewayFixture(scratch)
  const images = { "linux-x64": await sliceImageFixture(scratch, "amd64"), "linux-arm64": await sliceImageFixture(scratch, "arm64") }
  const version = "0.1.0-staging.99", assets = join(scratch, "release")
  const run = (...args) => execFileSync(process.execPath, args, { cwd: root, timeout: 120_000, stdio: "pipe" })
  const stage = async (platform, platforms) => {
    const executables = join(scratch, `executables-${platform}`), output = join(scratch, `output-${platform}-${platforms}`)
    await mkdir(join(executables, "bin"), { recursive: true })
    await writeAppBuilderFixture(executables, platform)
    for (const name of PLATFORMS[platform].bin) await writeFile(join(executables, "bin", name), createMinimalLinuxElfFixture(platform, "executable", name), { mode: 0o755 })
    for (const rel of PLATFORMS[platform].lib) {
      await mkdir(join(executables, "lib", rel, ".."), { recursive: true })
      await writeFile(join(executables, "lib", rel), /\.so(?:\.\d+)*$/.test(rel) ? createMinimalLinuxElfFixture(platform, "codec", rel) : "stub-codec\n", { mode: 0o644 })
    }
    const common = ["--platform", platform, "--version", version, "--public-key", pin, "--output", output]
    run("scripts/prepare-linux-setup.mjs", "prepare", ...common, "--platforms", platforms, "--executables", executables,
      "--release-base", "https://setup-assets.example.test/download", "--control-plane-url", "https://setup-validation.example.test", "--agent-trigger-gateway", gateway, "--builtin-apps-dir", builtinApps, "--slice-image", images[platform])
    const docs = join(output, "signing"), signed = join(scratch, `signed-${platform}-${platforms}`)
    run("scripts/sign-linux-setup-documents.mjs", docs, sha256(await readFile(join(docs, "request.json"))), pem, signed)
    return { common, signed, install: await readFile(join(docs, "install.sh"), "utf8") }
  }
  // An x64-only release tells an arm64 machine so, instead of sending it to a Setup that is not there.
  const x64Only = await stage("linux-x64", "linux-x64")
  assert.match(x64Only.install, /Linux:aarch64\) printf '%s\\n' 'This release provides Setup for Linux x86_64\. Linux arm64 Setup is not available/)
  assert.doesNotMatch(x64Only.install, /platform=linux-arm64/)
  // A release for both: finish refuses until the arm64 Setup is assembled too.
  const x64 = await stage("linux-x64", "linux-x64,linux-arm64")
  const arm64 = await stage("linux-arm64", "linux-x64,linux-arm64")
  assert.equal(x64.install, arm64.install, "every platform of one release renders the same installer")
  assert.match(x64.install, /Linux:x86_64\) platform=linux-x64 ;;/)
  assert.match(x64.install, /Linux:aarch64\) platform=linux-arm64 ;;/)
  run("scripts/prepare-linux-setup.mjs", "assemble", ...x64.common, "--signed", x64.signed, "--slice-image", images["linux-x64"], "--assets", assets)
  const finish = () => run("scripts/prepare-linux-setup.mjs", "finish", "--version", version, "--public-key", pin, "--assets", assets)
  assert.throws(finish, /sends linux-arm64 machines to a Setup this release does not have/)
  assert.throws(() => run("scripts/prepare-linux-setup.mjs", "assemble", ...arm64.common, "--signed", arm64.signed, "--slice-image", images["linux-x64"], "--assets", assets),
    /is not the slice image this bundle names/)
  run("scripts/prepare-linux-setup.mjs", "assemble", ...arm64.common, "--signed", arm64.signed, "--slice-image", images["linux-arm64"], "--assets", assets)
  const arm64Image = join(assets, `chariox-${version}-slice-image-arm64.tar.gz`)
  await rename(arm64Image, join(scratch, "held-back"))
  assert.throws(finish, /missing chariox-0\.1\.0-staging\.99-slice-image-arm64\.tar\.gz/)
  await rename(join(scratch, "held-back"), arm64Image)
  finish()
  const sums = await readFile(join(assets, "SHA256SUMS"), "utf8")
  for (const platform of ["linux-x64", "linux-arm64"]) {
    for (const file of [`chariox-${version}-${platform}.manifest.json`, `chariox-setup-${version}-${platform}`, `chariox-setup-${version}-${platform}.sig`]) {
      assert.match(sums, new RegExp(`^[0-9a-f]{64}  ${file.replaceAll(".", "\\.")}$`, "m"), file)
    }
  }
  // A Setup file downloaded on its own has no licence texts inside: the release has them beside it.
  for (const file of ["LICENSE", "THIRD_PARTY_LICENSES.md"]) {
    assert.deepEqual(await readFile(join(assets, file)), await readFile(join(root, file)), file)
    assert.ok(sums.includes(`${sha256(await readFile(join(root, file)))}  ${file}\n`), file)
  }
  // An installer that is not the release's own is refused when it is assembled in.
  await assert.rejects(async () => run("scripts/prepare-linux-setup.mjs", "assemble", ...x64Only.common, "--signed", x64Only.signed, "--slice-image", images["linux-x64"], "--assets", assets), /install\.sh differs/)
})

test("Row 1476: multi-platform Setup release includes signed darwin-arm64, enforces macOS signing receipt, and finishes SHA256SUMS", async t => {
  const scratch = await mkdtemp(join(tmpdir(), "prepare-macos-setup-"))
  t.after(() => rm(scratch, { recursive: true, force: true }))
  const { privateKey, publicKey } = generateKeyPairSync("ed25519")
  const pin = publicKey.export({ format: "der", type: "spki" }).subarray(-32).toString("hex")
  const pem = join(scratch, "test-signing.pem")
  await writeFile(pem, privateKey.export({ format: "pem", type: "pkcs8" }), { mode: 0o600 })
  const builtinApps = await mailFixture(scratch), gateway = await gatewayFixture(scratch)
  const amd64Image = await sliceImageFixture(scratch, "amd64"), arm64Image = await sliceImageFixture(scratch, "arm64")
  const version = "0.1.0-staging.100", assets = join(scratch, "release")
  const run = (...args) => execFileSync(process.execPath, args, { cwd: root, timeout: 120_000, stdio: "pipe" })

  // Stage linux-x64 and darwin-arm64 for a shared multi-platform release.
  const platforms = "linux-x64,darwin-arm64"
  const x64Exec = join(scratch, "exec-x64"), x64Out = join(scratch, "out-x64")
  await mkdir(join(x64Exec, "bin"), { recursive: true })
  await writeAppBuilderFixture(x64Exec, "linux-x64")
  for (const name of PLATFORMS["linux-x64"].bin) await writeFile(join(x64Exec, "bin", name), createMinimalLinuxElfFixture("linux-x64", "executable", name), { mode: 0o755 })
  for (const rel of PLATFORMS["linux-x64"].lib) {
    await mkdir(join(x64Exec, "lib", dirname(rel)), { recursive: true })
    await writeFile(join(x64Exec, "lib", rel), /\.so(?:\.\d+)*$/.test(rel) ? createMinimalLinuxElfFixture("linux-x64", "codec", rel) : "stub-codec\n", { mode: 0o644 })
  }
  run("scripts/prepare-linux-setup.mjs", "prepare", "--platform", "linux-x64", "--platforms", platforms,
    "--version", version, "--public-key", pin, "--executables", x64Exec,
    "--release-base", "https://setup-assets.example.test/download", "--control-plane-url", "https://setup-validation.example.test",
    "--agent-trigger-gateway", gateway, "--builtin-apps-dir", builtinApps, "--slice-image", amd64Image, "--output", x64Out)
  const x64Signed = join(scratch, "signed-x64")
  run("scripts/sign-linux-setup-documents.mjs", join(x64Out, "signing"), sha256(await readFile(join(x64Out, "signing/request.json"))), pem, x64Signed)
  run("scripts/prepare-linux-setup.mjs", "assemble", "--platform", "linux-x64", "--version", version, "--public-key", pin, "--output", x64Out, "--signed", x64Signed, "--slice-image", amd64Image, "--assets", assets)

  const { macExec, macReceipt } = await signedMacFixture(scratch)
  const macOut = join(scratch, "out-mac")

  // darwin-arm64 without --macos-signing-receipt must be refused.
  assert.throws(() => run("scripts/prepare-linux-setup.mjs", "prepare", "--platform", "darwin-arm64", "--platforms", platforms,
    "--version", version, "--public-key", pin, "--executables", macExec,
    "--release-base", "https://setup-assets.example.test/download", "--control-plane-url", "https://setup-validation.example.test",
    "--agent-trigger-gateway", gateway, "--builtin-apps-dir", builtinApps, "--slice-image", arm64Image, "--output", join(scratch, "out-mac-bad")), /macos-signing-receipt/i)

  run("scripts/prepare-linux-setup.mjs", "prepare", "--platform", "darwin-arm64", "--platforms", platforms,
    "--version", version, "--public-key", pin, "--executables", macExec,
    "--macos-signing-receipt", macReceipt,
    "--release-base", "https://setup-assets.example.test/download", "--control-plane-url", "https://setup-validation.example.test",
    "--agent-trigger-gateway", gateway, "--builtin-apps-dir", builtinApps, "--slice-image", arm64Image, "--output", macOut)

  const macSigned = join(scratch, "signed-mac")
  run("scripts/sign-linux-setup-documents.mjs", join(macOut, "signing"), sha256(await readFile(join(macOut, "signing/request.json"))), pem, macSigned)

  // finish must refuse until darwin-arm64 is assembled into assets.
  const finish = () => run("scripts/prepare-linux-setup.mjs", "finish", "--version", version, "--public-key", pin, "--assets", assets)
  assert.throws(finish, /sends darwin-arm64 machines to a Setup this release does not have/)

  run("scripts/prepare-linux-setup.mjs", "assemble", "--platform", "darwin-arm64", "--version", version, "--public-key", pin, "--output", macOut, "--signed", macSigned, "--slice-image", arm64Image, "--assets", assets)
  finish()

  const bootstrap = await readFile(join(assets, "install.sh"), "utf8")
  assert.match(bootstrap, /Darwin:arm64\) platform=darwin-arm64 ;;/)
  const macSetupBytes = await readFile(join(assets, `chariox-setup-${version}-darwin-arm64`))
  assert.ok(macSetupBytes.includes(Buffer.from("codesigned-macos-setup-marker")), "codesigned macOS chariox-setup bytes must be preserved untouched")
  const macSetupSig = (await readFile(join(assets, `chariox-setup-${version}-darwin-arm64.sig`), "utf8")).trim()
  assert.ok(verify(null, Buffer.from("chariox-setup-sha256:" + sha256(macSetupBytes)), publicKey, Buffer.from(macSetupSig, "hex")))
  const sums = await readFile(join(assets, "SHA256SUMS"), "utf8")
  assert.match(sums, new RegExp(`^[0-9a-f]{64}  chariox-setup-${version.replaceAll(".", "\\.")}-darwin-arm64$`, "m"))
})

async function signedMacFixture(scratch) {
  // Prepare codesigned macOS executables (including already codesigned bin/chariox-setup + receipt).
  const macExec = join(scratch, "exec-mac")
  await mkdir(join(macExec, "bin"), { recursive: true })
  const receiptFiles = []
  for (const name of [...PLATFORMS["darwin-arm64"].bin, "chariox-setup"]) {
    const content = name === "chariox-setup"
      ? Buffer.from("#!/bin/sh\n# codesigned-macos-setup-marker\nexit 0\n")
      : Buffer.from(`#!/bin/sh\n# codesigned-${name}\nexit 0\n`)
    await writeFile(join(macExec, "bin", name), content, { mode: 0o755 })
    receiptFiles.push({
      path: `bin/${name}`,
      role: name === "chariox-setup" || name === "chariox-app-wasm-worker" ? "jit-executable" : name === "chariox" ? "cli-executable" : "executable",
      sha256: sha256(content),
      size: content.length,
      entitlements: name === "chariox" ? ["com.apple.security.cs.allow-jit", "com.apple.security.cs.disable-library-validation"] : name === "chariox-setup" || name === "chariox-app-wasm-worker" ? ["com.apple.security.cs.allow-jit"] : [],
      verified: true,
    })
  }
  const builder = await writeAppBuilderFixture(macExec, "darwin-arm64")
  receiptFiles.push({ path: builder, role: "executable", sha256: sha256(await readFile(join(macExec, builder))) })
  const macReceipt = join(scratch, "macos-signing-receipt.json")
  await writeFile(macReceipt, JSON.stringify({
    schema: "chariox.macos-release-signing.v1",
    identity: "Developer ID Application: Chariox Test (ABCDE12345)",
    teamId: "ABCDE12345",
    notarization: { status: "Accepted", submissionId: "sub-test-1476", staple: "not-applicable" },
    gatekeeper: { assessed: true },
    files: receiptFiles,
  }, null, 2))
  return { macExec, macReceipt, builder }
}

test("Setup carries the codesigned App builder into the distribution and requires its receipt entry", async t => {
  const scratch = await mkdtemp(join(tmpdir(), "prepare-builder-"))
  t.after(() => rm(scratch, { recursive: true, force: true }))
  const { macExec, macReceipt, builder } = await signedMacFixture(scratch)
  const receipt = JSON.parse(await readFile(macReceipt, "utf8"))
  const incomplete = join(scratch, "missing-builder.json")
  await writeFile(incomplete, JSON.stringify({ ...receipt, files: receipt.files.filter(file => file.path !== builder) }))
  const { publicKey } = generateKeyPairSync("ed25519")
  const pin = publicKey.export({ format: "der", type: "spki" }).subarray(-32).toString("hex")
  const platform = "darwin-arm64", version = "0.1.0-staging.100"
  const builtinApps = await mailFixture(scratch), gateway = await gatewayFixture(scratch)
  const image = await sliceImageFixture(scratch, "arm64")
  const prepare = (receiptPath, output) => execFileSync(process.execPath, [
    "scripts/prepare-linux-setup.mjs", "prepare", "--platform", platform, "--platforms", platform,
    "--version", version, "--public-key", pin, "--executables", macExec, "--macos-signing-receipt", receiptPath,
    "--release-base", "https://setup-assets.example.test/download", "--control-plane-url", "https://setup-validation.example.test",
    "--agent-trigger-gateway", gateway,
    "--builtin-apps-dir", builtinApps, "--slice-image", image, "--output", output,
  ], { cwd: root, timeout: 120_000, stdio: "pipe" })
  const output = join(scratch, "prepared")
  prepare(macReceipt, output)
  const bundle = join(output, `chariox-${version}-${platform}`)
  for (const file of [builder, "share/chariox/app-builder/app-sdk-js/src/node.js"]) {
    assert.deepEqual(await readFile(join(bundle, file)), await readFile(join(macExec, file)))
  }
  assert.throws(() => prepare(incomplete, join(scratch, "rejected")), /esbuild is not in the macOS signing receipt/)
})
