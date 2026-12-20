import assert from "node:assert/strict"
import { generateKeyPairSync } from "node:crypto"
import { execFileSync, spawnSync } from "node:child_process"
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { fileURLToPath } from "node:url"
import { test } from "node:test"

const script = fileURLToPath(new URL("./package-runtime-release.mjs", import.meta.url))

test("package-runtime-release defaults to x86_64-unknown-linux-gnu, supports aarch64-unknown-linux-gnu, and rejects unknown targets", async (context) => {
  const root = await mkdtemp(join(tmpdir(), "chariox-package-release-test-"))
  context.after(() => rm(root, { recursive: true, force: true }))
  const repo = join(root, "repo")
  execFileSync("git", ["init", "-q", repo])
  execFileSync("git", ["-C", repo, "config", "user.email", "test@chariox.test"])
  execFileSync("git", ["-C", repo, "config", "user.name", "Test"])
  await writeFile(join(repo, "README.md"), "fixture\n")
  execFileSync("git", ["-C", repo, "add", "README.md"])
  execFileSync("git", ["-C", repo, "commit", "-q", "-m", "fixture"])

  const keyPath = join(root, "signing.pem")
  const { privateKey } = generateKeyPairSync("ed25519", {
    privateKeyEncoding: { format: "pem", type: "pkcs8" },
    publicKeyEncoding: { format: "pem", type: "spki" },
  })
  await writeFile(keyPath, privateKey, { mode: 0o600 })

  const artifactFlags = [
    "kernel", "bootstrap", "enrollment-observer", "bootstrap-unit",
    "app-package", "worker", "node-worker", "relay",
    "avcodec", "avutil", "libva", "libva-drm", "libdrm",
    "ffmpeg-license", "vaapi-license", "ffmpeg-notice",
  ]
  const builtinAppsDir = join(root, "builtin-apps")
  await mkdir(builtinAppsDir)
  await writeFile(join(builtinAppsDir, "com.chariox.mail.chariox-app"), "signed-mail-archive\n")
  await writeFile(join(builtinAppsDir, "com.chariox.mail.publisher.json"), '{"publisher_id":"com.chariox","key_id":"k1","public_key_base64":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="}\n')

  const baseArgs = ["--signing-key", keyPath, "--source", repo, "--builtin-apps-dir", builtinAppsDir]
  for (const name of artifactFlags) {
    const path = join(root, `${name}.bin`)
    await writeFile(path, `${name}-content`)
    baseArgs.push(`--${name}`, path)
  }

  const outDefault = join(root, "out-default")
  const defaultRes = spawnSync(process.execPath, [script, ...baseArgs, "--output", outDefault], { encoding: "utf8" })
  assert.equal(defaultRes.status, 0, defaultRes.stderr)
  const defaultAtt = JSON.parse(await readFile(join(outDefault, "artifacts", "chariox-build-attestation"), "utf8"))
  assert.equal(defaultAtt.target, "x86_64-unknown-linux-gnu")

  const outArm = join(root, "out-arm64")
  const armRes = spawnSync(process.execPath, [script, ...baseArgs, "--target", "aarch64-unknown-linux-gnu", "--output", outArm], { encoding: "utf8" })
  assert.equal(armRes.status, 0, armRes.stderr)
  const armAtt = JSON.parse(await readFile(join(outArm, "artifacts", "chariox-build-attestation"), "utf8"))
  assert.equal(armAtt.target, "aarch64-unknown-linux-gnu")

  const outBad = join(root, "out-bad")
  const badRes = spawnSync(process.execPath, [script, ...baseArgs, "--target", "arm-unknown-linux-gnueabi", "--output", outBad], { encoding: "utf8" })
  assert.notEqual(badRes.status, 0)
  assert.match(badRes.stderr, /unsupported --target/)
})
