// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { spawnSync } from "node:child_process"
import { createHash, generateKeyPairSync, sign } from "node:crypto"
import { chmod, mkdtemp, readFile, rm, truncate, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import test from "node:test"
import { buildFeed, FEED_SCHEMA, verifyFeed, verifyFeedBytes } from "./release-feed.mjs"
import { kernelUpdateLimits } from "./release-limits.mjs"

const sha256 = bytes => createHash("sha256").update(bytes).digest("hex")

function generateEd25519() {
  const { publicKey, privateKey } = generateKeyPairSync("ed25519")
  const pubHex = Buffer.from(publicKey.export({ format: "jwk" }).x, "base64url").toString("hex")
  const privPem = privateKey.export({ type: "pkcs8", format: "pem" })
  return { publicKey, privateKey, pubHex, privPem }
}

async function makeSignedBundleFixture(dir, { version, platform, privateKey, setupSize = 15 }) {
  const manifest = {
    schema: "chariox.release-bundle.v1",
    version,
    platform,
    sourceCommit: "a".repeat(40),
    files: [
      { path: "bin/chariox", size: 10, sha256: "1".repeat(64), mode: "0755" },
      { path: "bin/chariox-kernel", size: 20, sha256: "2".repeat(64), mode: "0755" },
      { path: "bin/chariox-setup", size: setupSize, sha256: "3".repeat(64), mode: "0755" },
    ],
  }
  const manifestPath = join(dir, `chariox-${version}-${platform}.manifest.json`)
  const signaturePath = join(dir, `chariox-${version}-${platform}.manifest.sig`)
  const archivePath = join(dir, `chariox-${version}-${platform}.tar.gz`)
  const manifestBytes = Buffer.from(JSON.stringify(manifest, null, 2) + "\n")
  await writeFile(manifestPath, manifestBytes)
  await writeFile(signaturePath, sign(null, manifestBytes, privateKey).toString("hex"))
  await writeFile(archivePath, Buffer.from(`fake-tar-gz-${version}-${platform}`))
  return { platform, archivePath, manifestPath, signaturePath }
}

test("C1042-1: release-feed builds multi-platform feed (linux-x64, linux-arm64, darwin-arm64), Mac script signs it, and tampering is refused", async t => {
  const dir = await mkdtemp(join(tmpdir(), "chariox-release-feed-"))
  t.after(() => rm(dir, { recursive: true, force: true }))
  const key = generateEd25519()
  const wrongKey = generateEd25519()
  const keyPath = join(dir, "release.pem")
  await writeFile(keyPath, key.privPem, { mode: 0o600 })
  await chmod(keyPath, 0o600)

  const bundles = await Promise.all(
    ["linux-x64", "linux-arm64", "darwin-arm64"].map(platform =>
      makeSignedBundleFixture(dir, { version: "0.19.0", platform, privateKey: key.privateKey }),
    ),
  )

  const reqDir = join(dir, "request")
  const outDir = join(dir, "signed")
  const buildRun = spawnSync(process.execPath, [
    resolve("scripts/release-feed.mjs"),
    "build",
    "--version", "0.19.0",
    "--published-at", "2026-12-11T15:00:00Z",
    "--public-key", key.pubHex,
    "--output", reqDir,
    ...bundles.flatMap(b => ["--bundle", `${b.platform}:${b.archivePath}:${b.manifestPath}:${b.signaturePath}`]),
  ], { encoding: "utf8" })
  assert.equal(buildRun.status, 0, buildRun.stderr)
  const summary = JSON.parse(buildRun.stdout)
  assert.equal(summary.schema, FEED_SCHEMA)
  assert.deepEqual(summary.platforms, ["linux-x64", "linux-arm64", "darwin-arm64"])

  const signRun = spawnSync(process.execPath, [
    resolve("scripts/sign-latest-release-feed.mjs"),
    reqDir,
    summary.requestSha256,
    keyPath,
    outDir,
  ], { encoding: "utf8" })
  assert.equal(signRun.status, 0, signRun.stderr)

  const verified = await verifyFeed({
    feedPath: join(reqDir, "latest.json"),
    signaturePath: join(outDir, "latest.sig"),
    publicKeyHex: key.pubHex,
  })
  assert.equal(verified.version, "0.19.0")
  assert.equal(verified.platforms["linux-arm64"].archive, "v0.19.0/chariox-0.19.0-linux-arm64.tar.gz")

  // Tampered feed bytes or wrong public key are refused.
  const feedBytes = await readFile(join(reqDir, "latest.json"))
  const sigHex = await readFile(join(outDir, "latest.sig"), "utf8")
  assert.throws(() => verifyFeedBytes(feedBytes, sigHex, wrongKey.pubHex), /signature/)
  const tampered = Buffer.from(feedBytes.toString("utf8").replace("0.19.0", "0.19.1"))
  assert.throws(() => verifyFeedBytes(tampered, sigHex, key.pubHex), /signature/)

  // Signing script refuses wrong request checksum.
  const badSign = spawnSync(process.execPath, [
    resolve("scripts/sign-latest-release-feed.mjs"),
    reqDir,
    "0".repeat(64),
    keyPath,
    join(dir, "signed-bad"),
  ], { encoding: "utf8" })
  assert.notEqual(badSign.status, 0)

  // Builder refuses a bundle signed with a different key.
  const rogueBundle = await makeSignedBundleFixture(dir, { version: "0.19.0", platform: "linux-x64", privateKey: wrongKey.privateKey })
  await assert.rejects(() => buildFeed({
    version: "0.19.0",
    publishedAt: "2026-12-11T15:00:00Z",
    publicKeyHex: key.pubHex,
    bundles: [rogueBundle],
  }), /signature/)
  assert.equal(sha256(feedBytes), summary.feedSha256)
})

test("Row 2306: a release whose archive passes half of what the Update button downloads gets no feed", async t => {
  const dir = await mkdtemp(join(tmpdir(), "chariox-release-feed-"))
  t.after(() => rm(dir, { recursive: true, force: true }))
  const key = generateEd25519()
  const bundle = await makeSignedBundleFixture(dir, { version: "0.19.0", platform: "linux-x64", privateKey: key.privateKey })
  const { archiveBytes } = await kernelUpdateLimits()
  await truncate(bundle.archivePath, archiveBytes / 2 + 1)
  await assert.rejects(
    buildFeed({ version: "0.19.0", publishedAt: "2026-12-11T15:00:00Z", publicKeyHex: key.pubHex, bundles: [bundle] }),
    /archiveBytes 1073741825, more than half .*Update button/,
  )
})

test("Row 2306: a release that unpacks to more than half of what the Update button accepts gets no feed", async t => {
  const dir = await mkdtemp(join(tmpdir(), "chariox-release-feed-"))
  t.after(() => rm(dir, { recursive: true, force: true }))
  const key = generateEd25519()
  const { unpackedBytes } = await kernelUpdateLimits()
  const bundle = await makeSignedBundleFixture(dir, { version: "0.19.0", platform: "linux-x64", privateKey: key.privateKey, setupSize: unpackedBytes / 2 })
  await assert.rejects(
    buildFeed({ version: "0.19.0", publishedAt: "2026-12-11T15:00:00Z", publicKeyHex: key.pubHex, bundles: [bundle] }),
    /unpackedBytes \d+, more than half .*Update button/,
  )
})

test("Row 2317: staging's numbers with an ending get a feed, unreadable ones do not", async t => {
  const dir = await mkdtemp(join(tmpdir(), "chariox-release-feed-"))
  t.after(() => rm(dir, { recursive: true, force: true }))
  const key = generateEd25519()
  const feedOf = async version => buildFeed({ version, publishedAt: "2026-12-11T15:00:00Z", publicKeyHex: key.pubHex,
    bundles: [await makeSignedBundleFixture(dir, { version, platform: "linux-x64", privateKey: key.privateKey })] })
  assert.equal((await feedOf("0.1.1-staging.1")).feed.version, "0.1.1-staging.1")
  for (const version of ["0.1.1-", "0.1.1-staging..1", "0.1.1-staging_1", "0.1.1-staging.1\n"]) await assert.rejects(feedOf(version), /dotted numeric/)
})
