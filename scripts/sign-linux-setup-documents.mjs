#!/usr/bin/env node
import { createHash, createPrivateKey, createPublicKey, sign } from "node:crypto"
import { mkdir, readFile, writeFile } from "node:fs/promises"
import { join } from "node:path"

const [directory, expected, signingKey, output] = process.argv.slice(2)
if (!directory || !/^[a-f0-9]{64}$/.test(expected ?? "") || !signingKey || !output || process.argv.length !== 6) {
  throw new Error("Usage: sign-linux-setup-documents.mjs REQUEST_DIR REQUEST_SHA256 RELEASE_PEM OUTPUT_DIR")
}
const sha256 = bytes => createHash("sha256").update(bytes).digest("hex")
const requestBytes = await readFile(join(directory, "request.json"))
if (sha256(requestBytes) !== expected) throw new Error("signing request checksum mismatch")
const request = JSON.parse(requestBytes)
const manifest = await readFile(join(directory, "manifest.json"))
const install = await readFile(join(directory, "install.sh"))
if (sha256(manifest) !== request.manifestSha256 || sha256(install) !== request.installSha256) throw new Error("signing document checksum mismatch")
const data = JSON.parse(manifest)
const setup = data.files.find(entry => entry.path === "bin/chariox-setup")
if (!["linux-x64", "linux-arm64", "darwin-arm64"].includes(data.platform) || !/^[a-f0-9]{64}$/.test(setup?.sha256 ?? "")) {
  throw new Error("missing Setup manifest entry")
}
if (data.platform === "darwin-arm64") {
  if (!data.macosSigning?.identity?.startsWith("Developer ID Application: ") || !data.macosSigning?.notarySubmissionId) {
    throw new Error("macOS Setup manifest requires verified Developer ID signing and notarization receipt")
  }
}
const key = createPrivateKey(await readFile(signingKey))
const publicKey = createPublicKey(key).export({ format: "jwk" })
if (publicKey.crv !== "Ed25519" || Buffer.from(publicKey.x, "base64url").toString("hex") !== request.publicKey) throw new Error("release public pin mismatch")
const setupDigestPrefix = data.platform === "darwin-arm64" ? "chariox-setup-sha256:" : "chariox-linux-setup-sha256:"
await mkdir(output)
for (const [file, bytes] of [["manifest.json", manifest], ["install.sh", install], ["setup", Buffer.from(setupDigestPrefix + setup.sha256)]]) {
  await writeFile(join(output, file + ".sig"), sign(null, bytes, key).toString("hex"), { flag: "wx" })
}
