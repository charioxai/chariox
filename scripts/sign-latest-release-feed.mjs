#!/usr/bin/env node
// Row 1042: owner-side Mac signing script for Chariox's latest-release feed (sibling of
// scripts/sign-linux-setup-documents.mjs). Private keys stay on the Mac.
import { createHash, createPrivateKey, createPublicKey, sign } from "node:crypto"
import { mkdir, readFile, stat, writeFile } from "node:fs/promises"
import { join } from "node:path"
import { SIGN_REQUEST_SCHEMA, validateFeedObject } from "./release-feed.mjs"

const [directory, expected, signingKey, output] = process.argv.slice(2)
if (!directory || !/^[a-f0-9]{64}$/.test(expected ?? "") || !signingKey || !output || process.argv.length !== 6) {
  throw new Error("Usage: sign-latest-release-feed.mjs REQUEST_DIR REQUEST_SHA256 RELEASE_PEM OUTPUT_DIR")
}

const sha256 = bytes => createHash("sha256").update(bytes).digest("hex")
const keyMeta = await stat(signingKey)
if (keyMeta.uid !== process.getuid() || (keyMeta.mode & 0o077) !== 0) {
  throw new Error("release signing key must be owned by the invoking user with no group or other permissions")
}

const requestBytes = await readFile(join(directory, "request.json"))
if (sha256(requestBytes) !== expected) throw new Error("signing request checksum mismatch")
const request = JSON.parse(requestBytes.toString("utf8"))
if (request.schema !== SIGN_REQUEST_SCHEMA) throw new Error("unexpected signing request schema")

const feedBytes = await readFile(join(directory, "latest.json"))
if (sha256(feedBytes) !== request.feedSha256) throw new Error("latest.json checksum mismatch")
const feed = validateFeedObject(JSON.parse(feedBytes.toString("utf8")))
if (feed.version !== request.version) throw new Error("latest.json version does not match request.json")

const key = createPrivateKey(await readFile(signingKey))
const publicKey = createPublicKey(key).export({ format: "jwk" })
if (publicKey.crv !== "Ed25519" || Buffer.from(publicKey.x, "base64url").toString("hex") !== request.publicKey) {
  throw new Error("release public pin mismatch")
}

await mkdir(output, { recursive: true })
await writeFile(join(output, "latest.sig"), sign(null, feedBytes, key).toString("hex"), { flag: "wx", mode: 0o644 })
