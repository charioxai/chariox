#!/usr/bin/env node
// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1042: builder-side generator and verifier for Chariox's signed latest-release feed.
// Never reads or touches private signing keys; produces `latest.json` plus a `request.json`
// handoff for `scripts/sign-latest-release-feed.mjs` on the owner's Mac.
import { createHash, verify } from "node:crypto"
import { lstat, mkdir, readFile, writeFile } from "node:fs/promises"
import { join, resolve } from "node:path"
import { pathToFileURL } from "node:url"
import { publicKeyFromHex, SCHEMA as BUNDLE_SCHEMA } from "./release-bundle.mjs"
import { assertRoomInKernelUpdate } from "./release-limits.mjs"

export const FEED_SCHEMA = "chariox.latest-release.v1"
export const SIGN_REQUEST_SCHEMA = "chariox.latest-release-sign-request.v1"
export const SUPPORTED_PLATFORMS = ["linux-x64", "linux-arm64", "darwin-arm64"]
export const DEFAULT_RELEASE_BASE = "https://github.com/charioxai/chariox/releases/download"

const fail = message => { throw new Error(message) }
const sha256 = bytes => createHash("sha256").update(bytes).digest("hex")

function validateVersion(version) {
  if (typeof version !== "string" || !/^\d+(?:\.\d+)+(?:-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$/.test(version)) {
    fail("release feed version must be dotted numeric with an optional ending (e.g. 0.2.0 or 0.2.0-staging.1)")
  }
}

function validateReleaseBase(releaseBase) {
  let url
  try {
    url = new URL(releaseBase)
  } catch {
    fail("releaseBase must be a valid URL")
  }
  const loopback = url.protocol === "http:" && (url.hostname === "127.0.0.1" || url.hostname === "[::1]")
  if (url.protocol !== "https:" && !loopback) fail("releaseBase must use https:// (or loopback http:// in tests)")
  if (url.username || url.password || url.search || url.hash) fail("releaseBase must not carry credentials, query or fragment")
  return releaseBase.replace(/\/+$/, "")
}

function validateRelativeArtifactPath(value, label) {
  if (typeof value !== "string" || !value || value.startsWith("/") || value.includes("\\") || value.includes("?") || value.includes("#")) {
    fail(`${label} must be a safe relative path`)
  }
  const parts = value.split("/")
  if (parts.some(part => !part || part === "." || part === "..")) fail(`${label} must not traverse directories`)
}

function verifyHexSignature(bytes, sigHex, publicKeyHex, label) {
  const normalized = sigHex.trim()
  if (!/^[a-f0-9]{128}$/.test(normalized)) fail(`${label} signature must be 128 lowercase hex characters`)
  if (!verify(null, bytes, publicKeyFromHex(publicKeyHex), Buffer.from(normalized, "hex"))) {
    fail(`${label} signature does not match the release public key`)
  }
  return normalized
}

export async function buildFeed({ version, publishedAt, releaseBase = DEFAULT_RELEASE_BASE, publicKeyHex, bundles }) {
  validateVersion(version)
  if (typeof publishedAt !== "string" || Number.isNaN(Date.parse(publishedAt))) {
    fail("publishedAt must be a valid ISO-8601 timestamp")
  }
  const normalizedBase = validateReleaseBase(releaseBase)
  publicKeyFromHex(publicKeyHex)
  if (!Array.isArray(bundles) || bundles.length === 0) fail("at least one platform bundle is required")

  const platforms = {}
  for (const bundle of bundles) {
    if (!SUPPORTED_PLATFORMS.includes(bundle.platform)) fail(`unsupported platform ${bundle.platform}`)
    if (bundle.platform in platforms) fail(`duplicate platform ${bundle.platform}`)
    const archiveStat = await lstat(bundle.archivePath)
    if (!archiveStat.isFile() || archiveStat.isSymbolicLink() || archiveStat.size <= 0) {
      fail(`archive for ${bundle.platform} must be a non-empty regular file`)
    }
    const manifestBytes = await readFile(bundle.manifestPath)
    const signatureText = await readFile(bundle.signaturePath, "utf8")
    verifyHexSignature(manifestBytes, signatureText, publicKeyHex, `${bundle.platform} bundle manifest`)

    const manifest = JSON.parse(manifestBytes.toString("utf8"))
    if (manifest.schema !== BUNDLE_SCHEMA || manifest.version !== version || manifest.platform !== bundle.platform) {
      fail(`manifest for ${bundle.platform} does not match schema/version/platform`)
    }
    for (const required of ["bin/chariox", "bin/chariox-kernel", "bin/chariox-setup"]) {
      if (!Array.isArray(manifest.files) || !manifest.files.some(entry => entry.path === required)) {
        fail(`manifest for ${bundle.platform} is missing ${required}`)
      }
    }

    await assertRoomInKernelUpdate({ archiveBytes: archiveStat.size, manifestBytes: manifestBytes.length, files: manifest.files.length,
      unpackedBytes: manifest.files.reduce((sum, file) => sum + file.size, manifestBytes.length) })
    const archiveBytes = await readFile(bundle.archivePath)
    const prefix = `v${version}/chariox-${version}-${bundle.platform}`
    platforms[bundle.platform] = {
      archive: `${prefix}.tar.gz`,
      archiveSha256: sha256(archiveBytes),
      archiveSize: archiveBytes.length,
      manifest: `${prefix}.manifest.json`,
      manifestSha256: sha256(manifestBytes),
      signature: `${prefix}.manifest.sig`,
    }
  }

  const orderedPlatforms = Object.fromEntries(
    SUPPORTED_PLATFORMS.filter(platform => platform in platforms).map(platform => [platform, platforms[platform]]),
  )
  const feed = {
    schema: FEED_SCHEMA,
    version,
    publishedAt,
    releaseBase: normalizedBase,
    platforms: orderedPlatforms,
  }
  const feedBytes = Buffer.from(JSON.stringify(feed, null, 2) + "\n", "utf8")
  const feedSha256 = sha256(feedBytes)
  const request = {
    schema: SIGN_REQUEST_SCHEMA,
    version,
    feedSha256,
    publicKey: publicKeyHex,
  }
  const requestBytes = Buffer.from(JSON.stringify(request, null, 2) + "\n", "utf8")
  const requestSha256 = sha256(requestBytes)
  return { feed, feedBytes, feedSha256, request, requestBytes, requestSha256 }
}

export function validateFeedObject(feed) {
  if (!feed || typeof feed !== "object" || Array.isArray(feed)) fail("release feed must be a JSON object")
  if (feed.schema !== FEED_SCHEMA) fail(`release feed schema must be ${FEED_SCHEMA}`)
  validateVersion(feed.version)
  if (typeof feed.publishedAt !== "string" || Number.isNaN(Date.parse(feed.publishedAt))) {
    fail("release feed publishedAt must be a valid timestamp")
  }
  validateReleaseBase(feed.releaseBase)
  if (!feed.platforms || typeof feed.platforms !== "object" || Array.isArray(feed.platforms)) {
    fail("release feed platforms must be an object")
  }
  const keys = Object.keys(feed.platforms)
  if (keys.length === 0) fail("release feed must include at least one platform")
  for (const platform of keys) {
    if (!SUPPORTED_PLATFORMS.includes(platform)) fail(`release feed contains unsupported platform ${platform}`)
    const entry = feed.platforms[platform]
    if (!entry || typeof entry !== "object" || Array.isArray(entry)) fail(`invalid platform entry ${platform}`)
    validateRelativeArtifactPath(entry.archive, `${platform}.archive`)
    validateRelativeArtifactPath(entry.manifest, `${platform}.manifest`)
    validateRelativeArtifactPath(entry.signature, `${platform}.signature`)
    if (!/^[a-f0-9]{64}$/.test(entry.archiveSha256 ?? "")) fail(`${platform}.archiveSha256 must be 64 lowercase hex`)
    if (!/^[a-f0-9]{64}$/.test(entry.manifestSha256 ?? "")) fail(`${platform}.manifestSha256 must be 64 lowercase hex`)
    if (!Number.isSafeInteger(entry.archiveSize) || entry.archiveSize <= 0) fail(`${platform}.archiveSize must be a positive integer`)
  }
  return feed
}

export function verifyFeedBytes(feedBytes, signatureHex, publicKeyHex) {
  verifyHexSignature(feedBytes, signatureHex, publicKeyHex, "latest release feed")
  const feed = JSON.parse(feedBytes.toString("utf8"))
  return validateFeedObject(feed)
}

export async function verifyFeed({ feedPath, signaturePath, publicKeyHex }) {
  const feedBytes = await readFile(feedPath)
  const signatureHex = await readFile(signaturePath, "utf8")
  return verifyFeedBytes(feedBytes, signatureHex, publicKeyHex)
}

function parseCliArgs(argv) {
  const [command, ...rest] = argv
  if (!["build", "verify"].includes(command)) {
    fail("usage: release-feed.mjs build|verify [options]")
  }
  const options = { bundles: [] }
  for (let i = 0; i < rest.length; i += 2) {
    const flag = rest[i], value = rest[i + 1]
    if (!flag?.startsWith("--") || value === undefined || value.startsWith("--")) {
      fail(`invalid argument near ${flag ?? "<end>"}`)
    }
    const key = flag.slice(2)
    if (key === "bundle") {
      const [platform, archivePath, manifestPath, signaturePath] = value.split(":")
      if (!platform || !archivePath || !manifestPath || !signaturePath) {
        fail("--bundle must be <platform>:<archive>:<manifest>:<signature>")
      }
      options.bundles.push({ platform, archivePath, manifestPath, signaturePath })
    } else {
      options[key] = value
    }
  }
  return { command, options }
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  try {
    const { command, options } = parseCliArgs(process.argv.slice(2))
    if (command === "build") {
      const outputDir = resolve(options.output ?? fail("--output is required"))
      const built = await buildFeed({
        version: options.version,
        publishedAt: options["published-at"] ?? new Date().toISOString(),
        releaseBase: options["release-base"] ?? DEFAULT_RELEASE_BASE,
        publicKeyHex: options["public-key"],
        bundles: options.bundles,
      })
      await mkdir(outputDir, { recursive: true })
      await writeFile(join(outputDir, "latest.json"), built.feedBytes, { mode: 0o644 })
      await writeFile(join(outputDir, "request.json"), built.requestBytes, { mode: 0o644 })
      process.stdout.write(JSON.stringify({
        schema: FEED_SCHEMA,
        version: built.feed.version,
        platforms: Object.keys(built.feed.platforms),
        feedSha256: built.feedSha256,
        requestSha256: built.requestSha256,
      }, null, 2) + "\n")
    } else {
      const verified = await verifyFeed({
        feedPath: resolve(options.feed ?? fail("--feed is required")),
        signaturePath: resolve(options.signature ?? fail("--signature is required")),
        publicKeyHex: options["public-key"],
      })
      process.stdout.write(JSON.stringify({ verified: true, version: verified.version, platforms: Object.keys(verified.platforms) }, null, 2) + "\n")
    }
  } catch (error) {
    process.stderr.write(`release-feed: ${error instanceof Error ? error.message : String(error)}\n`)
    process.exit(1)
  }
}
