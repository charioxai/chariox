// MP-07 / MP-08 / MP-10 / MP-11: every generated landing consumer must agree.
import { execFileSync, spawnSync } from "node:child_process"
import { cpSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { dirname, join } from "node:path"
import { fileURLToPath } from "node:url"
import test from "node:test"
import assert from "node:assert/strict"
import { repositoryRoot } from "./lib/protocol-versions.mjs"
test("generated protocol consumers match the two runtime constants", () => {
  execFileSync(process.execPath, [new URL("generate-protocol-versions.mjs", import.meta.url).pathname, "--check"])
})

test("MP-08/MP-10/MP-11 protocol tests use the generated pair instead of landing-number literals", () => {
  const pins = []
  for (const directory of ["apps/kernel/src", "apps/kernel/base/src", "apps/kernel/device/src", "apps/kernel/state/src", "apps/cli/src", "packages/kernel-client/src"]) {
    const root = new URL(directory + "/", repositoryRoot)
    for (const file of readdirSync(root, { recursive: true })) {
      if (!file.endsWith(".rs") && !file.endsWith(".test.ts")) continue
      const source = readFileSync(new URL(file, root), "utf8")
      if (/assert(?:_eq!|\.equal)\(\s*(?:[\w:]+::)?(?:LOCAL_DAEMON_PROTOCOL_VERSION|RELAY_PEER_PROTOCOL_VERSION)\s*,\s*\d+/.test(source)) pins.push(directory + "/" + file)
    }
  }
  assert.deepEqual(pins, [], "derive current versions from the generated pair; retain historical floors with >= checks")
})

// MP-08/MP-10/MP-11 #992: acc/agent-model 4d478c71 advertised 513/121
// while only ordering input. That deployed protocol must retain reply-first reads.
test("MP-08/MP-10/MP-11 mirror read ordering has a floor above the unordered target", () => {
  const pair = JSON.parse(readFileSync(new URL("fixtures/protocol-versions.json", repositoryRoot), "utf8"))
  assert.ok(pair.local >= 516, "coordinator-allocated mirror ordering floor is 516, above target 513")
  assert.ok(pair.relayPeer >= 124, "paired peer allocation is 124, above target 121")
})

test("dictation603 keeps its allocated protocol floors", () => {
  const pair = JSON.parse(readFileSync(new URL("fixtures/protocol-versions.json", repositoryRoot), "utf8"))
  assert.ok(pair.local >= 603)
  assert.ok(pair.relayPeer >= 209)
})

// MP-08 / MP-09 / MP-10 / MP-11: the process-control drill names the combined pair.
test("process-control snapshot covers the generated protocol pair", () => {
  const pair = JSON.parse(readFileSync(new URL("fixtures/protocol-versions.json", repositoryRoot), "utf8"))
  const snapshot = JSON.parse(readFileSync(new URL("apps/kernel/src/local/api/tests/protocol_shapes/session-processes-954.json", repositoryRoot), "utf8"))
  assert.equal(snapshot.protocol_version, pair.local)
  assert.equal(snapshot.relay_peer_protocol_version, pair.relayPeer)
  assert.ok(snapshot.shapes[0].processes.every(process => process.disk_io_bytes === 4096))
  assert.ok(snapshot.shapes.some(shape => shape.StopSessionProcesses))
  assert.ok(snapshot.shapes.some(shape => shape.SessionProcessesStopped))
})

// Row 1485: voice-conversation-1041.json asserts fixture["local"] == LOCAL_DAEMON_PROTOCOL_VERSION,
// so generate-protocol-versions.mjs must rewrite it on every local protocol bump.
test("generate-protocol-versions updates voice-conversation-1041.json on a local protocol bump", t => {
  const rootPath = fileURLToPath(repositoryRoot)
  const tmp = mkdtempSync(join(tmpdir(), "chariox-protocol-gen-"))
  t.after(() => rmSync(tmp, { recursive: true, force: true }))
  const copy = rel => {
    const dest = join(tmp, rel)
    mkdirSync(dirname(dest), { recursive: true })
    cpSync(join(rootPath, rel), dest, { recursive: true })
  }
  for (const rel of [
    "scripts/generate-protocol-versions.mjs",
    "scripts/lib/protocol-versions.mjs",
    "scripts/lib/protocol-hash-pins.mjs",
    "apps/kernel/base/src/local/api/types.rs",
    "apps/kernel/base/src/transport/relay_peer.rs",
    "apps/kernel/base/src/agent_move/protocol-639-241.json",
    "apps/kernel/src/local/api/tests/protocol_shapes",
    "apps/kernel/tests/client-wire/manifest.json",
    "fixtures",
    "packages/kernel-client/src/kernel-types.ts",
    "docker/publication/Dockerfile",
  ]) copy(rel)

  const voiceRel = "apps/kernel/src/local/api/tests/protocol_shapes/voice-conversation-1041.json"
  const voicePath = join(tmp, voiceRel)
  const pair = JSON.parse(readFileSync(join(tmp, "fixtures/protocol-versions.json"), "utf8"))
  const bumped = pair.local + 1

  // 1. --check must fail when voice-conversation-1041.json has a stale local version.
  const originalVoice = readFileSync(voicePath, "utf8")
  writeFileSync(voicePath, originalVoice.replace(`"local": ${pair.local}`, `"local": ${pair.local - 1}`))
  const staleCheck = spawnSync(process.execPath, [join(tmp, "scripts/generate-protocol-versions.mjs"), "--check"], { encoding: "utf8" })
  assert.notEqual(staleCheck.status, 0, "stale voice-conversation-1041.json must fail --check")
  assert.match(staleCheck.stderr, /voice-conversation-1041\.json is stale/)

  // 2. Bumping LOCAL_DAEMON_PROTOCOL_VERSION and running generate-protocol-versions.mjs rewrites it.
  const typesPath = join(tmp, "apps/kernel/base/src/local/api/types.rs")
  writeFileSync(
    typesPath,
    readFileSync(typesPath, "utf8").replace(
      `pub const LOCAL_DAEMON_PROTOCOL_VERSION: u32 = ${pair.local};`,
      `pub const LOCAL_DAEMON_PROTOCOL_VERSION: u32 = ${bumped};`,
    ),
  )
  const gen = spawnSync(process.execPath, [join(tmp, "scripts/generate-protocol-versions.mjs")], { encoding: "utf8" })
  assert.equal(gen.status, 0, gen.stderr)
  const updatedVoice = JSON.parse(readFileSync(voicePath, "utf8"))
  assert.equal(updatedVoice.local, bumped)
})

// Row 2622: protocol:check must fail loudly without a Rust build when
// apps/kernel/tests/client-wire/manifest.json records an older local_protocol,
// and protocol:generate must never overwrite manifest.json behind client_wire's back.
test("row 2622: protocol:check flags stale, missing or malformed client-wire manifest without weakening client_wire", t => {
  const rootPath = fileURLToPath(repositoryRoot)
  const tmp = mkdtempSync(join(tmpdir(), "chariox-client-wire-check-"))
  t.after(() => rmSync(tmp, { recursive: true, force: true }))
  const copy = rel => {
    const dest = join(tmp, rel)
    mkdirSync(dirname(dest), { recursive: true })
    cpSync(join(rootPath, rel), dest, { recursive: true })
  }
  for (const rel of [
    "scripts/generate-protocol-versions.mjs",
    "scripts/lib/protocol-versions.mjs",
    "scripts/lib/protocol-hash-pins.mjs",
    "apps/kernel/base/src/local/api/types.rs",
    "apps/kernel/base/src/transport/relay_peer.rs",
    "apps/kernel/base/src/agent_move/protocol-639-241.json",
    "apps/kernel/src/local/api/tests/protocol_shapes",
    "apps/kernel/tests/client-wire/manifest.json",
    "fixtures",
    "packages/kernel-client/src/kernel-types.ts",
    "docker/publication/Dockerfile",
  ]) copy(rel)

  const manifestPath = join(tmp, "apps/kernel/tests/client-wire/manifest.json")
  const pair = JSON.parse(readFileSync(join(tmp, "fixtures/protocol-versions.json"), "utf8"))
  const originalManifest = readFileSync(manifestPath, "utf8")

  // 1. Current manifest matches LOCAL_DAEMON_PROTOCOL_VERSION -> green.
  const okRun = spawnSync(process.execPath, [join(tmp, "scripts/generate-protocol-versions.mjs"), "--check"], { encoding: "utf8" })
  assert.equal(okRun.status, 0, okRun.stderr)

  // 2. Stale local_protocol (e.g. 1117 vs current) -> red with one plain sentence naming file, both numbers and command.
  const staleVersion = pair.local - 7
  const staleManifest = originalManifest.replace(`"local_protocol": ${pair.local}`, `"local_protocol": ${staleVersion}`)
  writeFileSync(manifestPath, staleManifest)
  const staleRun = spawnSync(process.execPath, [join(tmp, "scripts/generate-protocol-versions.mjs"), "--check"], { encoding: "utf8" })
  assert.notEqual(staleRun.status, 0, "stale client-wire/manifest.json must fail --check")
  assert.match(
    staleRun.stderr,
    new RegExp(
      `apps/kernel/tests/client-wire/manifest\\.json records local_protocol ${staleVersion}, but the code is at ${pair.local}; renew it with: CHARIOX_UPDATE_CLIENT_WIRE=1 cargo test --locked -p chariox-kernel --test client_wire`,
    ),
  )

  // 3. Running protocol:generate does NOT rewrite client-wire/manifest.json (must not weaken client_wire).
  const genRun = spawnSync(process.execPath, [join(tmp, "scripts/generate-protocol-versions.mjs")], { encoding: "utf8" })
  assert.equal(genRun.status, 0, genRun.stderr)
  assert.equal(readFileSync(manifestPath, "utf8"), staleManifest)

  // 4. Malformed and missing manifest also fail clearly with the renewal command.
  writeFileSync(manifestPath, "{broken")
  const malformedRun = spawnSync(process.execPath, [join(tmp, "scripts/generate-protocol-versions.mjs"), "--check"], { encoding: "utf8" })
  assert.notEqual(malformedRun.status, 0)
  assert.match(malformedRun.stderr, /apps\/kernel\/tests\/client-wire\/manifest\.json .*CHARIOX_UPDATE_CLIENT_WIRE=1 cargo test --locked -p chariox-kernel --test client_wire/)

  rmSync(manifestPath)
  const missingRun = spawnSync(process.execPath, [join(tmp, "scripts/generate-protocol-versions.mjs"), "--check"], { encoding: "utf8" })
  assert.notEqual(missingRun.status, 0)
  assert.match(missingRun.stderr, /apps\/kernel\/tests\/client-wire\/manifest\.json .*CHARIOX_UPDATE_CLIENT_WIRE=1 cargo test --locked -p chariox-kernel --test client_wire/)
})
