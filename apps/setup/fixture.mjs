// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-07 / MP-11: synthetic release fixtures; signing keys remain in memory.
import { createHash, generateKeyPairSync, sign } from "node:crypto"
import { chmod, mkdir, readFile, readdir, writeFile } from "node:fs/promises"
import { dirname, join, relative } from "node:path"
import { spawnSync } from "node:child_process"
import { AGENT_TRIGGER_GATEWAY, AGENT_TRIGGER_GATEWAY_ENTRY, SLICE_CONTEXT, SLICE_PROVISIONER, WORKFLOW_PUBLICATION_GATEWAY_ENTRY } from "../../scripts/release-bundle.mjs"
import { SLICE_DOCKERFILE } from "../../scripts/slice-build-context.mjs"
const sha = b => createHash("sha256").update(b).digest("hex")
export async function setupFixture(root, { version = "0.3.0", platform = "linux-x64", keys = generateKeyPairSync("ed25519"), kernel, without = [] } = {}) {
  const name = `chariox-${version}-${platform}`, bundle = join(root, name)
  await mkdir(bundle, { recursive: true })
  const entries = []
  async function put(path, bytes, mode = 0o644) {
    if (without.includes(path)) return
    bytes = Buffer.from(bytes); const target = join(bundle, path)
    await mkdir(dirname(target), { recursive: true }); await writeFile(target, bytes, { mode }); await chmod(target, mode)
    entries.push({ path, sha256: sha(bytes), size: bytes.length, mode: mode.toString(8).padStart(4, "0") })
  }
  await put("bin/chariox-kernel", kernel ?? '#!/bin/sh\nif [ "$1" = "--print-local-daemon-protocol-version" ]; then echo 479; exit 0; fi\nexit 64\n', 0o755)
  await put("bin/chariox", '#!/bin/sh\nexit 0\n', 0o755)
  await put("bin/chariox-setup", '#!/bin/sh\nexit 0\n', 0o755)
  await put("bin/chariox-app-wasm-worker", "synthetic WASM worker; never executed\n", 0o555)
  await put("bin/chariox-app-node-worker", "synthetic Node worker; never executed\n", 0o555)
  await put(`${AGENT_TRIGGER_GATEWAY}/${AGENT_TRIGGER_GATEWAY_ENTRY}`, "export {}\n", 0o644)
  await put(`${AGENT_TRIGGER_GATEWAY}/${WORKFLOW_PUBLICATION_GATEWAY_ENTRY}`, "export {}\n", 0o644)
  await put(`${AGENT_TRIGGER_GATEWAY}/agent-trigger-assets/viewer.js`, "export {}\n", 0o644)
  await put(`${SLICE_CONTEXT}/apps/kernel/slice-linux-docker/runtime-source-roots.txt`, "apps/kernel\n")
  await put(`${SLICE_CONTEXT}/${SLICE_PROVISIONER}`, "#!/bin/sh\n", 0o755)
  await put(`${SLICE_CONTEXT}/${SLICE_DOCKERFILE}`, "FROM scratch\nCOPY apps/kernel /kernel\n")
  const publicKeyHex = keys.publicKey.export({ format: "der", type: "spki" }).subarray(-32).toString("hex")
  const manifest = Buffer.from(JSON.stringify({ schema: "chariox.release-bundle.v1", version, platform, sourceCommit: "a".repeat(40), files: entries }))
  const signature = sign(null, manifest, keys.privateKey).toString("hex")
  await writeFile(join(bundle, "manifest.json"), manifest)
  await writeFile(join(bundle, "manifest.sig"), signature)
  const archive = join(root, `${name}.tar.gz`)
  if (spawnSync("tar", ["-czf", archive, "-C", root, name], { stdio: "ignore" }).status !== 0) throw new Error("Setup fixture archive failed")
  return { bundle, archive, manifest, signature, publicKeyHex, keys, version, platform, digest: `sha256:${sha(manifest)}` }
}
