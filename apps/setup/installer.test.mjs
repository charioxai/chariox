// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-07 / MP-08 / MP-11: mocked release server + actual shared target install filesystem.
import assert from "node:assert/strict"
import { createServer } from "node:http"
import { execFileSync, spawn } from "node:child_process"
import { createHash, generateKeyPairSync } from "node:crypto"
import { chmod, copyFile, cp, lstat, mkdir, mkdtemp, readFile, readlink, realpath, readdir, rm, symlink, writeFile } from "node:fs/promises"
import { dirname, join } from "node:path"
import { tmpdir } from "node:os"
import test from "node:test"
import { completionText, deviceEnroll, installLocal, openPage, targetPlatform, publicUrl } from "./installer.mjs"
import { setupFixture } from "./fixture.mjs"
import { privateUserGroup } from "./node.mjs"
import { linuxNodeArtifact } from "../../scripts/build-chariox-setup.mjs"
import { launchdDefinition, launchdManager } from "./launchd.mjs"
import { command, runMachine, requireUserManager } from "./machine/remote.mjs"
import { availablePortPair } from "./machine/process-fixture.mjs"
const extractorSource = await readFile(new URL("../../deploy/runtime-release/extract-release.py", import.meta.url), "utf8")
const state = await realpath(process.env.CHARIOX_BYOM_TEST_STATE ?? tmpdir())
async function harness(t, overrides = {}) {
  const dir = await mkdtemp(join(state, "setup-test-")); t.after(() => rm(dir, { recursive: true, force: true }))
  const home = join(dir, "home"); await mkdir(home)
  const f = await setupFixture(dir, overrides), responses = new Map(), requests = [], calls = []
  const serve = async fixture => {
    const path = `/v${fixture.version}/chariox-${fixture.version}-${fixture.platform}`
    responses.set(`${path}.manifest.json`, fixture.manifest); responses.set(`${path}.manifest.sig`, fixture.signature); responses.set(`${path}.tar.gz`, await readFile(fixture.archive))
  }
  await serve(f)
  const server = createServer((req, res) => { requests.push(req.url); if (!responses.has(req.url)) { res.writeHead(404); return res.end() }; res.end(responses.get(req.url)) })
  await new Promise(r => server.listen(0, "127.0.0.1", r)); t.after(() => new Promise(r => server.close(r)))
  const root = join(home, ".local/share/chariox/machines/local")
  const port = await availablePortPair()
  const options = { home, port, platform: f.platform, version: f.version, publicKeyHex: f.publicKeyHex, releaseBase: `http://127.0.0.1:${server.address().port}`, apiUrl: "http://127.0.0.1:1", extractorSource, installOnly: true, hostPreparation: async () => {}, hostWithdrawal: async () => {}, serviceManager: async args => { calls.push(args); return "LoadState=not-found\nFragmentPath=\nDropInPaths=\nActiveState=inactive\nUnitFileState=disabled\n" } }
  return { dir, home, f, responses, requests, calls, root, options, serve }
}
test("MP-07 platform and URL admission reject credential URLs and unsupported targets", () => {
  assert.equal(targetPlatform("linux", "x64"), "linux-x64")
  assert.equal(targetPlatform("linux", "arm64"), "linux-arm64")
  assert.equal(targetPlatform("darwin", "arm64"), "darwin-arm64")
  for (const pair of [["win32", "x64"], ["darwin", "x64"], ["linux", "ia32"]]) assert.throws(() => targetPlatform(...pair))
  for (const value of ["http://remote.example", "https://user:password@remote.example", "https://remote.example?code=x"]) assert.throws(() => publicUrl(value))
})
test("MP-07 signed CLI/kernel install is idempotent and retains staging plus runtime state on remove", async t => {
  const h = await harness(t)
  const staging = join(h.home, ".chariox/dev/md-staging"); await mkdir(staging, { recursive: true }); await writeFile(join(staging, "sentinel"), "keep")
  assert.equal((await installLocal(h.options)).status, "installed")
  assert.equal((await installLocal(h.options)).releaseDigest, h.f.digest)
  assert.equal(await readlink(join(h.home, ".local/bin/chariox")), `${h.root}/current/bin/chariox`)
  assert.equal((await installLocal({ ...h.options, action: "remove" })).stateRetained, true)
  assert.equal(await readFile(join(staging, "sentinel"), "utf8"), "keep")
  assert.ok((await readdir(join(h.home, ".chariox/dev/machines/local"))).includes("machine-install-owner.json"))
  assert.deepEqual(await readdir(join(h.home, ".local/bin")), [])
})
test("MP-07 signature failure refuses execution before archive download and service publication", async t => {
  const h = await harness(t); h.responses.set(`/v${h.f.version}/chariox-${h.f.version}-linux-x64.manifest.sig`, "a".repeat(128))
  await assert.rejects(installLocal(h.options), /signature/)
  assert.equal(h.requests.some(p => p.endsWith("tar.gz")), false); assert.equal(h.calls.length, 0)
})
test("MP-07 signed metadata cannot authorize a tampered payload or a different platform", async t => {
  const h = await harness(t); h.responses.set(`/v${h.f.version}/chariox-${h.f.version}-linux-x64.tar.gz`, Buffer.from("corrupt"))
  await assert.rejects(installLocal(h.options), /command failed/)
  assert.ok(!h.calls.some(args => ["enable", "daemon-reload"].includes(args[0])))
})
test("MP-11 self-enrollment reads only stdin and shares runtime ready gating, without copying human credentials", async t => {
  const h = await harness(t), seen = [], identity = { kernelId: "kernel", machineId: "machine", userId: "owner", publicKeyThumbprint: "pin", connected: true }
  const options = { ...h.options, installOnly: false, ticket: "synthetic-single-use-code", kernelCommand: async (args, input) => { seen.push([args, input ? { ...input } : null]); return identity } }
  assert.equal((await installLocal(options)).status, "ready")
  assert.deepEqual(seen[0], [["--owner-managed-self-enroll-stdin"], { ticket: "synthetic-single-use-code", apiUrl: "http://127.0.0.1:1" }])
  assert.equal(options.ticket, ""); assert.ok(!h.calls.flat().includes("synthetic-single-use-code"))
})
test("MP-07 explicit upgrade is atomic, verifies original pins and rolls back failed readiness", async t => {
  const h = await harness(t); await installLocal(h.options)
  const nextDir = join(h.dir, "next"); await mkdir(nextDir)
  const next = await setupFixture(nextDir, { version: "0.4.0", keys: h.f.keys }); await h.serve(next)
  const before = await readFile(join(h.root, "install.json")), state = join(h.home, ".chariox/dev/machines/local/sentinel"); await writeFile(state, "private state stays")
  let readyCalls = 0
  const upgrade = { ...h.options, version: next.version, action: "upgrade", kernelCommand: async () => { if (++readyCalls === 1) return { connected: true }; throw new Error("relay unavailable") } }
  await assert.rejects(installLocal(upgrade), /relay unavailable/)
  assert.deepEqual(await readFile(join(h.root, "install.json")), before)
  assert.equal(await readlink(join(h.root, "current")), `releases/${h.f.digest.slice(7)}`)
  assert.equal((await installLocal({ ...upgrade, kernelCommand: async () => ({ connected: true }) })).status, "upgraded")
  assert.equal(await readlink(join(h.root, "current")), `releases/${next.digest.slice(7)}`)
  assert.equal(await readFile(state, "utf8"), "private state stays")
})
for (const cached of [false, true]) {
  for (const rollback of [false, true]) {
    test(`MP-07/MP-08/MP-11 delayed upgrade retains staging and lock: cached=${cached} rollback=${rollback}`, async t => {
      const h = await harness(t); await installLocal(h.options)
      const nextDir = join(h.dir, "next"); await mkdir(nextDir)
      const next = await setupFixture(nextDir, { version: "0.4.0", keys: h.f.keys }); await h.serve(next)
      if (cached) await cp(next.bundle, join(h.root, "releases", next.digest.slice(7)), { recursive: true })
      const parent = join(h.home, ".local/share/chariox/machines")
      const lock = join(parent, ".local.lock"), before = await readFile(join(h.root, "install.json"))
      const sentinel = join(h.home, ".chariox/dev/machines/local/sentinel")
      await writeFile(sentinel, "private state stays")
      let readiness = 0, stops = 0, stages
      async function held(checkImage = false) {
        // Keep readiness/service I/O pending long enough for premature finally cleanup to run.
        await new Promise(resolve => setTimeout(resolve, 100))
        assert.ok((await lstat(lock)).isDirectory(), "upgrade must retain its exclusive lock")
        const names = (await readdir(parent)).filter(name => name.startsWith(".local.stage-"))
        assert.equal(names.length, 1, "upgrade must retain its staging tree until settlement")
        stages ??= names
        assert.deepEqual(names, stages)
        if (checkImage) assert.ok((await lstat(join(parent, names[0], "image"))).isDirectory(), "initial readiness must retain the staged image")
        await assert.rejects(runMachine({ action: "remove", installId: "local", port: h.options.port, releaseDigest: h.f.digest }, { home: h.home, serviceManager: h.options.serviceManager }), /another install operation owns/)
      }
      const upgrade = installLocal({ ...h.options, version: next.version, action: "upgrade",
        kernelCommand: async () => {
          await held(++readiness === 1)
          if (rollback && readiness === 2) throw new Error("synthetic readiness failure")
          return { connected: true, kernelId: "kernel", machineId: "machine", userId: "owner", publicKeyThumbprint: "pin" }
        },
        serviceManager: async args => {
          if (args[0] === "disable" && ++stops === 2) await held() // Rollback also owns the lock until service restoration completes.
          return h.options.serviceManager(args)
        },
      })
      if (rollback) await assert.rejects(upgrade, /synthetic readiness failure/)
      else assert.equal((await upgrade).status, "upgraded")
      assert.equal(readiness, 2)
      assert.equal(stops, rollback ? 2 : 1)
      await assert.rejects(lstat(lock), { code: "ENOENT" })
      assert.deepEqual((await readdir(parent)).filter(name => name.startsWith(".local.stage-") || name.startsWith(".setup-")), [])
      assert.equal(await readlink(join(h.root, "current")), `releases/${(rollback ? h.f.digest : next.digest).slice(7)}`)
      if (rollback) assert.deepEqual(await readFile(join(h.root, "install.json")), before)
      else assert.equal(JSON.parse(await readFile(join(h.root, "install.json"))).releaseDigest, next.digest)
      assert.equal(await readFile(sentinel, "utf8"), "private state stays")
    })
  }
}
test("MP-07 an upgrade signed by an unapproved replacement key cannot stop the current service", async t => {
  const h = await harness(t); await installLocal(h.options); h.calls.length = 0
  const dir = join(h.dir, "foreign"); await mkdir(dir); const f = await setupFixture(dir, { version: "0.4.0" }); await h.serve(f)
  await assert.rejects(installLocal({ ...h.options, version: f.version, publicKeyHex: f.publicKeyHex, action: "upgrade" }), /signature/)
  assert.ok(!h.calls.some(args => args[0] === "disable"))
})
test("MP-11 foreign CLI and symlink state are refused without service mutation", async t => {
  const h = await harness(t); await mkdir(join(h.home, ".local/bin"), { recursive: true }); await writeFile(join(h.home, ".local/bin/chariox"), "owned by user")
  await assert.rejects(installLocal(h.options), /another install/); assert.equal(h.requests.length, 0); assert.equal(h.calls.length, 0)
})
test("MP-07/MP-08 macOS uses a distinct per-user launchd unit through the same core", async t => {
  const h = await harness(t, { platform: "darwin-arm64" }); await installLocal(h.options)
  const plist = await readFile(join(h.home, "Library/LaunchAgents/com.chariox.kernel.local.plist"), "utf8")
  assert.ok(plist.includes(`CHARIOX_KERNEL_PORT</key><string>${h.options.port}`)); assert.ok(plist.includes("-u</string><string>CHARIOX_LOG_DIR"))
  assert.ok(plist.includes("<key>LimitLoadToSessionType</key><string>Aqua</string>"))
  assert.ok(!plist.includes("md-staging"))
  await installLocal({ ...h.options, action: "remove" })
})
test("MP-11 launchd refuses a loaded foreign service; stop touches only owned label", async () => {
  const calls = []
  const foreign = launchdManager("/home/user", "local", async (_program, args) => { calls.push(args); return "path = /foreign.plist\n" })
  await assert.rejects(foreign(["show", "com.chariox.kernel.local.plist"]), /foreign/)
  const own = launchdManager("/home/user", "local", async (_program, args) => { calls.push(args); return "path = /home/user/Library/LaunchAgents/com.chariox.kernel.local.plist\n" })
  await own(["disable", "--now", "com.chariox.kernel.local.plist"])
  assert.ok(calls.some(args => args[0] === "bootout" && args[1].endsWith("/com.chariox.kernel.local")))
})
test("MP-07/MP-08 multiple installs use distinct roots, service labels, ports and CLI aliases", async t => {
  const h = await harness(t); await installLocal(h.options)
  const secondPort = await availablePortPair(new Set([h.options.port, h.options.port + 1]))
  const second = { ...h.options, installId: "second", port: secondPort }
  await installLocal(second)
  assert.equal(await readlink(join(h.home, ".local/bin/chariox-second")), `${h.home}/.local/share/chariox/machines/second/current/bin/chariox`)
  await installLocal({ ...second, action: "remove" })
  assert.equal(await readlink(join(h.home, ".local/bin/chariox")), `${h.root}/current/bin/chariox`)
})
test("MP-07 verified release downloads support bounded public asset redirects", async t => {
  const h = await harness(t)
  const original = h.responses.get(`/v${h.f.version}/chariox-${h.f.version}-linux-x64.tar.gz`)
  h.responses.set('/redirected-archive', original)
  const server = createServer((req, res) => { res.writeHead(302, { location: `${h.options.releaseBase}/redirected-archive` }); res.end() })
  await new Promise(r => server.listen(0, "127.0.0.1", r)); t.after(() => new Promise(r => server.close(r)))
  // The signature is checked at the release authority; only public artifact bytes redirect.
  const { prepareRelease } = await import("./installer.mjs")
  const stage = join(h.dir, "redirect-stage"); await mkdir(stage)
  const realFetch = globalThis.fetch
  globalThis.fetch = (url, init) => String(url).endsWith('.tar.gz') ? realFetch(`http://127.0.0.1:${server.address().port}`, init) : realFetch(url, init)
  try { assert.equal(await prepareRelease({ ...h.options, platform: "linux-x64", stage }), h.f.digest) }
  finally { globalThis.fetch = realFetch }
})
test("MP-07 interrupted activation rolls back its signed journal before repair and retains identity state", async t => {
  const h = await harness(t); await installLocal(h.options)
  const previous = JSON.parse(await readFile(join(h.root, "install.json")))
  const root = join(h.dir, "interrupted"); await mkdir(root); const next = await setupFixture(root, { version: "0.4.0", keys: h.f.keys }); await h.serve(next)
  // Retain a verified target from a failed upgrade, then reproduce the post-activation/pre-marker seam.
  let attempts = 0
  await assert.rejects(installLocal({ ...h.options, version: next.version, action: "upgrade", kernelCommand: async () => { if (++attempts === 1) return { connected: true }; throw new Error("interrupted readiness") } }))
  await rm(join(h.root, "current")); await symlink(`releases/${next.digest.slice(7)}`, join(h.root, "current"))
  await writeFile(join(h.root, "upgrade.json"), JSON.stringify({ previous, target: next.digest }), { mode: 0o600 })
  assert.equal((await installLocal({ ...h.options, action: "repair" })).releaseDigest, previous.releaseDigest)
  assert.equal(await readlink(join(h.root, "current")), `releases/${previous.releaseDigest.slice(7)}`)
  await assert.rejects(readFile(join(h.root, "upgrade.json")))
})
test("MP-07 invalid release selection is refused before creating install or state paths", async t => {
  const h = await harness(t)
  await assert.rejects(installLocal({ ...h.options, version: "invalid" }), /pinned release/)
  assert.deepEqual(await readdir(h.home), [])
  assert.deepEqual(h.requests, [])
})

test("MP-08/MP-11 launchd preserves independent active/enabled state during rollback operations", async () => {
  const id = "second", home = "/home/user", label = "com.chariox.kernel.second"
  const domain = `gui/${process.getuid()}`, calls = []
  let loaded = true, enabled = true
  const manager = launchdManager(home, id, async (_program, args) => {
    calls.push(args)
    if (args[0] === "print" && args[1] === `${domain}/${label}`) {
      if (!loaded) throw new Error("job absent")
      return `path = ${home}/Library/LaunchAgents/${label}.plist\n`
    }
    if (args[0] === "print-disabled") return `disabled services = {\n "${label}" => ${!enabled}\n}\n`
    if (args[0] === "bootout") loaded = false
    if (args[0] === "bootstrap") loaded = true
    if (args[0] === "disable") enabled = false
    if (args[0] === "enable") enabled = true
    return ""
  })
  const unit = `${label}.plist`, show = ["show", unit, "--property=ActiveState", "--property=UnitFileState"]
  assert.match(await manager(show), /ActiveState=active\nUnitFileState=enabled/)
  await manager(["disable", unit])
  assert.equal(loaded, true, "disable without --now must preserve running job")
  assert.match(await manager(show), /ActiveState=active\nUnitFileState=disabled/)
  await manager(["stop", unit])
  assert.match(await manager(show), /ActiveState=inactive\nUnitFileState=disabled/)
  await manager(["enable", unit])
  assert.equal(loaded, false, "enable without --now must not bootstrap a job")
  await manager(["start", unit])
  assert.match(await manager(show), /ActiveState=active\nUnitFileState=enabled/)
  assert.ok(calls.filter(args => ["bootout", "bootstrap", "disable", "enable"].includes(args[0])).every(args => args.includes(`${domain}/${label}`) || args.includes(`${home}/Library/LaunchAgents/${label}.plist`)))
})

for (const platform of ["linux-x64", "linux-arm64", "darwin-arm64"]) {
  test(`MP-07/MP-08/MP-11 ${platform} repairs the original service after PATH changes`, async t => {
    const h = await harness(t, { platform })
    await installLocal(h.options)
    const unit = platform.startsWith("linux")
      ? join(h.home, ".config/systemd/user/chariox-machine-local.service")
      : join(h.home, "Library/LaunchAgents/com.chariox.kernel.local.plist")
    const previous = await readFile(unit)
    const oldPath = process.env.PATH
    try {
      process.env.PATH = `${h.home}/.local/bin:${oldPath}`
      await rm(unit)
      assert.equal((await installLocal({ ...h.options, action: "repair" })).status, "installed")
      assert.deepEqual(await readFile(unit), previous)
      await rm(unit)
      const markerPath = join(h.root, "install.json")
      const marker = JSON.parse(await readFile(markerPath))
      marker.unitContent += "tampered policy"
      await writeFile(markerPath, JSON.stringify(marker))
      await assert.rejects(installLocal({ ...h.options, action: "repair" }), /repair cannot change service policy/)
      await assert.rejects(readFile(unit), { code: "ENOENT" })
    } finally { process.env.PATH = oldPath }
  })
}

test("OSS boundary: Setup names no default connected service; the build supplies it", async () => {
  await assert.rejects(installLocal({ version: "0.1.0", publicKeyHex: "a".repeat(64), platform: "linux-x64" }), /control plane URL is required/)
})

async function providerHarness(t) {
  const h = await harness(t)
  const notices = []
  const localBin = join(h.home, ".local/bin")
  const systemBin = join(h.dir, "usr/local/bin")
  const base = h.options.releaseBase
  const paths = {
    claude: ["package/claude"],
    codex: ["package/vendor/x86_64-unknown-linux-musl/bin/codex",
      "package/vendor/x86_64-unknown-linux-musl/bin/codex-code-mode-host",
      "package/vendor/x86_64-unknown-linux-musl/codex-path/rg",
      "package/vendor/x86_64-unknown-linux-musl/codex-resources/bwrap"],
    opencode: ["package/bin/opencode"],
  }
  const providerArtifacts = {}
  const writeExecutable = async (file, version) => {
    await mkdir(dirname(file), { recursive: true })
    await writeFile(file, '#!/bin/sh\nprintf "%s\\n" "' + version + '"\n', { mode: 0o755 })
  }
  for (const [provider, files] of Object.entries(paths)) {
    const dir = join(h.dir, provider)
    for (const file of files) await writeExecutable(join(dir, file), "2.1.2")
    const archive = join(h.dir, provider + ".tgz")
    execFileSync("tar", ["-czf", archive, "-C", dir, "package"])
    const bytes = await readFile(archive)
    h.responses.set("/" + provider + ".tgz", bytes)
    providerArtifacts[provider] = { version: "2.1.2", url: base + "/" + provider + ".tgz",
      integrity: "sha512-" + createHash("sha512").update(bytes).digest("base64") }
  }
  Object.assign(h.options, { providerArtifacts, providerSystemBins: [systemBin], providerEnv: { HOME: h.home, PATH: localBin + ":" + systemBin }, notice: m => notices.push(m) })
  return { ...h, localBin, systemBin, writeExecutable, notices, paths,
    providerRoot: join(h.home, ".local/share/chariox/providers"),
    unit: join(h.home, ".config/systemd/user/chariox-machine-local.service") }
}

test("PC1 Setup installs missing providers with their native helpers before publishing the service", async t => {
  const h = await providerHarness(t)
  await installLocal(h.options)
  const unit = await readFile(h.unit, "utf8")
  for (const [provider, paths] of Object.entries(h.paths)) {
    for (const path of paths) await lstat(join(h.providerRoot, provider, path))
    assert.ok(unit.includes(join(h.providerRoot, provider, paths[0])))
  }
  assert.deepEqual(h.requests.filter(p => p.endsWith(".tgz")), ["/claude.tgz", "/codex.tgz", "/opencode.tgz"])
})

test("PC2 and PC4 Setup preserves provider installs and profile bytes, shows the PATH winner, and pins it in the service", async t => {
  const h = await providerHarness(t)
  const first = join(h.systemBin, "claude")
  const other = join(h.localBin, "claude")
  const codex = join(h.localBin, "codex")
  for (const file of [first, other, codex]) await h.writeExecutable(file, "3.0.0")
  const profile = join(h.home, ".codex/config.toml")
  await mkdir(dirname(profile)); await writeFile(profile, "provider configuration")
  const before = await Promise.all([first, other, codex, profile].map(file => readFile(file)))
  h.options.providerEnv.PATH = h.systemBin + ":" + h.localBin
  await installLocal(h.options)
  const unit = await readFile(h.unit, "utf8")
  assert.ok(unit.includes("CHARIOX_CLAUDE_BIN=" + first))
  assert.ok(unit.includes("CHARIOX_CODEX_BIN=" + codex))
  assert.ok(h.notices.some(line => line.includes(first) && line.includes("3.0.0")))
  assert.deepEqual(await Promise.all([first, other, codex, profile].map(file => readFile(file))), before)
  assert.deepEqual(h.requests.filter(p => p.endsWith(".tgz")), ["/opencode.tgz"])
})

test("PC3 Setup offers the vendor update for an old install and leaves it in place", async t => {
  const h = await providerHarness(t)
  const old = join(h.localBin, "claude")
  await h.writeExecutable(old, "2.1.1")
  const before = await readFile(old)
  await installLocal(h.options)
  assert.ok(h.notices.some(line => line.includes(old) && line.includes("2.1.1") && line.includes("2.1.2") && /update/i.test(line)))
  assert.deepEqual(await readFile(old), before)
  assert.ok(!h.requests.includes("/claude.tgz"))
})

test("PC2 Setup detects a pnpm provider install even when its bin directory is absent from PATH", async t => {
  const h = await providerHarness(t)
  const codex = join(h.home, ".local/share/pnpm/codex")
  await h.writeExecutable(codex, "2.1.2")
  await installLocal(h.options)
  assert.ok((await readFile(h.unit, "utf8")).includes("CHARIOX_CODEX_BIN=" + codex))
  assert.ok(!h.requests.includes("/codex.tgz"))
})

test("PC1 Setup refuses to select a managed Codex missing its bundled helpers", async t => {
  const h = await providerHarness(t)
  const codex = join(h.providerRoot, "codex", h.paths.codex[0])
  await h.writeExecutable(codex, "2.1.2")
  await assert.rejects(installLocal(h.options), /Codex CLI has an incomplete install/)
  await assert.rejects(lstat(h.unit), { code: "ENOENT" })
  assert.ok(!h.requests.includes("/codex.tgz"))
})

test("PC2 and PC4 Setup reports the real version for symlinked OpenCode CLIs including relative and chained symlinks", async t => {
  for (const mode of ["single", "chained-relative", "target-dir-helper"]) {
    const h = await providerHarness(t)
    const targetDir = join(h.dir, "opt/opencode/bin")
    await mkdir(targetDir, { recursive: true })
    if (mode === "target-dir-helper") {
      await h.writeExecutable(join(targetDir, "opencode-helper"), "3.1.4")
      await writeFile(join(targetDir, "opencode"), "#!/bin/sh\nexec opencode-helper \"$@\"\n", { mode: 0o755 })
    } else {
      await h.writeExecutable(join(targetDir, "opencode-real"), "3.1.4")
      await writeFile(join(targetDir, "opencode"), "#!/bin/sh\nexec \"${0%/*}/opencode-real\" \"$@\"\n", { mode: 0o755 })
    }
    await mkdir(h.localBin, { recursive: true })
    const link = join(h.localBin, "opencode")
    if (mode === "chained-relative") {
      const hopDir = join(h.dir, "links")
      await mkdir(hopDir, { recursive: true })
      await symlink("../opt/opencode/bin/opencode", join(hopDir, "opencode-hop"))
      await symlink("../../../links/opencode-hop", link)
    } else {
      await symlink(join(targetDir, "opencode"), link)
    }
    await installLocal(h.options)
    const unit = await readFile(h.unit, "utf8")
    assert.ok(unit.includes("CHARIOX_OPENCODE_BIN=" + link), `${mode}: service must keep selected symlink path`)
    const line = h.notices.find(notice => notice.startsWith("OpenCode "))
    assert.equal(line, `OpenCode 3.1.4: using ${link}`, `${mode}: expected real version instead of ${line}`)
    assert.ok(!h.requests.includes("/opencode.tgz"), `${mode}: must not download OpenCode when symlinked install exists`)
  }
})

test("PC2 Setup preserves argv[0] for multi-call shim symlinks when reading provider versions", async t => {
  const h = await providerHarness(t)
  await mkdir(h.localBin, { recursive: true })
  const shim = join(h.localBin, "tool-shim")
  await writeFile(shim, "#!/bin/sh\ncase \"${0##*/}\" in opencode) printf '3.2.0\\n' ;; *) printf '9.9.9\\n' ;; esac\n", { mode: 0o755 })
  const link = join(h.localBin, "opencode")
  await symlink("tool-shim", link)
  await installLocal(h.options)
  assert.equal(h.notices.find(notice => notice.startsWith("OpenCode ")), `OpenCode 3.2.0: using ${link}`)
  assert.ok(!h.requests.includes("/opencode.tgz"))
})

test("PC2 Setup skips broken and looping symlinks cleanly and refuses them as explicit overrides", async t => {
  for (const kind of ["broken", "loop"]) {
    const h = await providerHarness(t)
    await mkdir(h.localBin, { recursive: true })
    const bad = join(h.localBin, "opencode")
    if (kind === "broken") {
      await symlink(join(h.dir, "missing/opencode"), bad)
    } else {
      const hop = join(h.localBin, "opencode-loop")
      await symlink("opencode-loop", bad)
      await symlink("opencode", hop)
    }
    const fallback = join(h.systemBin, "opencode")
    await h.writeExecutable(fallback, "3.3.0")
    await installLocal(h.options)
    assert.equal(h.notices.find(notice => notice.startsWith("OpenCode ")), `OpenCode 3.3.0: using ${fallback}`)
    assert.ok((await readFile(h.unit, "utf8")).includes("CHARIOX_OPENCODE_BIN=" + fallback))

    const hOverride = await providerHarness(t)
    await mkdir(hOverride.localBin, { recursive: true })
    const badOverride = join(hOverride.localBin, "opencode")
    if (kind === "broken") {
      await symlink(join(hOverride.dir, "missing/opencode"), badOverride)
    } else {
      const hop = join(hOverride.localBin, "opencode-loop")
      await symlink("opencode-loop", badOverride)
      await symlink("opencode", hop)
    }
    hOverride.options.providerEnv.CHARIOX_OPENCODE_BIN = badOverride
    await assert.rejects(installLocal(hOverride.options), /CHARIOX_OPENCODE_BIN must name an absolute executable path/)
  }
})

test("MP-07 a user without a systemd user session is refused in plain words before anything is created", async t => {
  for (const action of ["install", "repair", "upgrade", "remove"]) {
    const h = await harness(t)
    const asked = []
    const { serviceManager, ...options } = h.options
    const refusal = () => requireUserManager(async (program, args) => { asked.push([program, args]); throw new Error("no bus") }, 1234, "rented", async () => false)
    await assert.rejects(installLocal({ ...options, action, userManager: refusal }), error => {
      assert.match(error.message, /rented has no systemd user session \(\/run\/user\/1234 does not exist\) and lingering is off/)
      assert.match(error.message, /Nothing was changed\. Log in through a session that has a user manager/)
      assert.match(error.message, /loginctl enable-linger rented/)
      assert.doesNotMatch(error.message, /target install command failed/)
      return true
    })
    assert.deepEqual(await readdir(h.home), [], `${action} left files behind`)
    assert.deepEqual(h.requests, [], `${action} downloaded before checking`)
    assert.equal(h.calls.length, 0)
    assert.deepEqual(asked.map(([program, args]) => `${program} ${args[0]}`), ["systemctl --user"], "only looks; never enables lingering itself")
  }
})
test("Setup asks for the administrator's part before it creates or downloads anything, and not for an uninstall", async t => {
  const h = await harness(t)
  const refused = async () => { throw new Error("no administrator") }
  await assert.rejects(installLocal({ ...h.options, installOnly: false, hostPreparation: refused }), /no administrator/)
  assert.deepEqual(await readdir(h.home), [])
  assert.deepEqual(h.requests, [])
  await installLocal(h.options)
  let withdrawn = 0
  await installLocal({ ...h.options, action: "remove", hostPreparation: refused, hostWithdrawal: async () => { withdrawn += 1 } })
  assert.equal(withdrawn, 1)
})
test("MP-07 a healthy user manager with a large environment passes the preflight", async () => {
  // `systemctl --user show-environment` prints the whole manager environment. Only its exit status
  // matters, so output beyond the capture limit must not read as an unreachable manager.
  const manager = (program, args, capture) => command("sh", ["-c", "head -c 20000 /dev/zero | tr '\\0' x"], capture)
  await requireUserManager(manager, 1000, "u", async () => true)
  const bytes = []
  await requireUserManager(async (program, args, capture) => { bytes.push(capture); return "" }, 1000, "u", async () => true)
  assert.deepEqual(bytes, [false], "the probe does not capture the manager's output")
})
test("MP-07 requireUserManager proceeds with a live manager and names a manager it cannot reach", async () => {
  const live = []
  await requireUserManager(async program => { live.push(program); return "" }, 1000, "u", async () => true)
  assert.deepEqual(live, ["systemctl"])
  await assert.rejects(requireUserManager(async () => { throw new Error("down") }, 1000, "u", async () => true), /exists, but this shell cannot reach the user manager there.*Nothing was changed/)
})

test("Setup ends with one sentence for the person and one line for an agent", () => {
  const at = { home: "/home/ada", machine: "kims-server", apiUrl: "https://staging.chariox.com" }
  assert.equal(completionText({ status: "ready", installId: "local" }, at),
    "Chariox is ready on kims-server. Open https://staging.chariox.com/terminal in your browser.\n"
    + "An agent starts with `/home/ada/.local/bin/chariox guide`, then `/home/ada/.local/bin/chariox access request --no-wait`.")
  assert.match(completionText({ status: "ready", installId: "md" }, { ...at, apiUrl: "https://cloud.example.test/" }), /Open https:\/\/cloud\.example\.test\/terminal in.*chariox-md guide/s)
  assert.match(completionText({ status: "installed", installId: "local" }, at), /^Chariox is installed on kims-server\.\nAn agent/)
  assert.equal(completionText({ status: "removed", installId: "local" }, at), "Chariox is removed from kims-server. Its data is still in /home/ada/.chariox/dev/machines/local.")
})
test("Setup opens a page only where the person has a screen, and a failed opening is no failure", () => {
  const opened = [], start = (program, args) => { opened.push([program, ...args].join(" ")); return { once() {}, unref() {} } }
  const url = "https://staging.chariox.com/terminal"
  for (const env of [{}, { DISPLAY: "localhost:10.0", SSH_CONNECTION: "a b" }, { WAYLAND_DISPLAY: "wayland-0", SSH_TTY: "/dev/pts/1" }]) openPage(url, { platform: "linux", env, start })
  openPage(url, { platform: "darwin", env: { SSH_TTY: "/dev/ttys001" }, start })
  assert.deepEqual(opened, [])
  openPage(url, { platform: "linux", env: { DISPLAY: ":0" }, start })
  openPage(url, { platform: "linux", env: { WAYLAND_DISPLAY: "wayland-0" }, start })
  openPage(url, { platform: "darwin", env: {}, start })
  assert.deepEqual(opened, [`xdg-open ${url}`, `xdg-open ${url}`, `open ${url}`])
  openPage(url, { platform: "linux", env: { DISPLAY: ":0" }, start: () => { throw new Error("no program") } })
  openPage("https://nothing.invalid", { platform: "linux", env: { DISPLAY: ":0" }, start: (_program, args, options) => spawn("/nonexistent/opener", args, options) })
})
test("nothing a person reads from Setup carries an internal code", async () => {
  const seen = []
  for (const file of ["main.mjs", "../../deploy/setup/install.sh", "../../scripts/build-chariox-setup.mjs"]) {
    for (const line of (await readFile(new URL(file, import.meta.url), "utf8")).split("\n")) if (/(write\(|printf|sys\.exit|new Error).*MP-\d/.test(line)) seen.push(line)
  }
  assert.deepEqual(seen, [])
})

test("Row 1164: Setup writes [store] url when --store-url is passed, preserves owner config, and writes nothing by default", async t => {
  const h1 = await harness(t)
  await installLocal({ ...h1.options, installOnly: true, storeUrl: "https://store.example.test/" })
  const cfgPath1 = join(h1.home, ".chariox/dev/machines/local/config.toml")
  assert.equal(await readFile(cfgPath1, "utf8"), '[store]\nurl = "https://store.example.test"\n')

  // Preserves existing sections and never overwrites an owner-configured [store] url.
  await writeFile(cfgPath1, 'version = 1\n\n[store]\nurl = "https://custom.example.test"\n')
  await installLocal({ ...h1.options, action: "repair", installOnly: true, storeUrl: "https://store.example.test" })
  assert.equal(await readFile(cfgPath1, "utf8"), 'version = 1\n\n[store]\nurl = "https://custom.example.test"\n')

  // Without --store-url, OSS Setup writes no Store URL.
  const h2 = await harness(t)
  await installLocal({ ...h2.options, installOnly: true })
  const cfgPath2 = join(h2.home, ".chariox/dev/machines/local/config.toml")
  await assert.rejects(readFile(cfgPath2, "utf8"), { code: "ENOENT" })
})

// Node.js for Apps and the browser controller: Setup's own copy, only where the kernel would find none it accepts.
async function nodeHarness(t, { platform = "linux-x64", ...overrides } = {}) {
  const h = await harness(t, { platform, ...overrides }), notices = [], name = `node-v24.20.0-${platform}`
  const base = h.options.releaseBase, bin = join(h.dir, "bin"); await mkdir(bin)
  const program = async (path, version, mode = 0o755) => {
    await mkdir(dirname(path), { recursive: true }); await writeFile(path, `#!/bin/sh\necho v${version}\n`); await chmod(path, mode)
  }
  const files = join(h.dir, "node-build")
  await program(join(files, name, "bin/node"), "24.20.0"); await program(join(files, name, "bin/npm"), "11.0.0"); await writeFile(join(files, name, "LICENSE"), "Node.js licence")
  const archive = join(h.dir, "node.tar.gz"); execFileSync("tar", ["-czf", archive, "-C", files, name])
  const bytes = await readFile(archive); h.responses.set(`/${name}.tar.gz`, bytes)
  const nodeArtifact = { version: "24.20.0", url: `${base}/${name}.tar.gz`, sha256: createHash("sha256").update(bytes).digest("hex"), size: bytes.length }
  Object.assign(h.options, { nodeArtifact, nodeSystemBins: [], providerEnv: { HOME: h.home, PATH: bin }, notice: line => notices.push(line) })
  const folder = join(h.home, ".local/share/chariox/node")
  return { ...h, bin, program, notices, folder, node: join(folder, "bin/node"), downloads: () => h.requests.filter(path => path.includes("/node-v")).length,
    path: async () => (await readFile(join(h.home, ".config/systemd/user/chariox-machine-local.service"), "utf8")).match(/(?<=^Environment="PATH=).*(?="$)/gm).at(-1) }
}

for (const platform of ["linux-x64", "linux-arm64"]) test(`Setup brings Node.js for the service alone to a ${platform} machine without one`, async t => {
  const h = await nodeHarness(t, { platform }); await installLocal(h.options)
  assert.equal(execFileSync(h.node, ["--version"], { encoding: "utf8" }), "v24.20.0\n")
  assert.equal(await h.path(), `${h.bin}:${h.folder}/bin`, "the person's folders go first")
  assert.deepEqual((await readdir(h.folder)).sort(), ["LICENSE", "bin"]); assert.deepEqual(await readdir(join(h.folder, "bin")), ["node"])
  assert.deepEqual((await readdir(join(h.home, ".local/bin"))).sort(), ["chariox", "chariox-setup"]); assert.deepEqual(await readdir(h.bin), [])
  assert.deepEqual((await readdir(h.home)).sort(), [".chariox", ".config", ".local"], "no shell file of the person is written")
  for (const path of [h.folder, join(h.folder, "bin"), h.node]) assert.equal((await lstat(path)).mode & 0o022, 0)
  assert.ok(h.notices.includes(`Node.js 24.20.0: using ${h.node}`))
})

test("Setup uses a Node.js the kernel accepts and downloads none", async t => {
  const h = await nodeHarness(t), before = process.env.PATH; await h.program(join(h.bin, "node"), "22.1.0")
  await installLocal(h.options)
  assert.equal(h.downloads(), 0); assert.equal(await h.path(), before); await assert.rejects(lstat(h.folder), { code: "ENOENT" })
  assert.ok(h.notices.includes(`Node.js 22.1.0: using ${h.bin}/node`))
})

test("Setup brings its Node.js beside one the kernel refuses and leaves that one as it is", async t => {
  for (const [version, mode] of [["18.19.1", 0o755], ["24.20.0", 0o757]]) {
    const h = await nodeHarness(t), theirs = join(h.bin, "node"); await h.program(theirs, version, mode)
    await installLocal(h.options)
    assert.equal(h.downloads(), 1); assert.equal(await h.path(), `${h.bin}:${h.folder}/bin`)
    assert.equal(execFileSync(theirs, { encoding: "utf8" }), `v${version}\n`); assert.equal((await lstat(theirs)).mode & 0o777, mode)
  }
})

test("Setup runs no Node.js that fails its pinned checksum and publishes no service", async t => {
  const h = await nodeHarness(t); h.options.nodeArtifact.sha256 = "0".repeat(64)
  await assert.rejects(installLocal(h.options), /Could not install Node\.js for Chariox: the download does not match its pinned checksum\. Retry Setup/)
  assert.deepEqual([await readdir(h.folder), await readdir(join(h.folder, "bin"))], [["bin"], []])
  await assert.rejects(h.path(), { code: "ENOENT" })
  h.options.nodeArtifact.sha256 = createHash("sha256").update(h.responses.get("/node-v24.20.0-linux-x64.tar.gz")).digest("hex")
  await installLocal(h.options); assert.equal(await h.path(), `${h.bin}:${h.folder}/bin`)
})

test("Setup restores its own Node.js on repair, a second run and upgrade, and only for an install that uses it", async t => {
  const h = await nodeHarness(t); await installLocal(h.options)
  for (const action of ["repair", "install"]) {
    await rm(h.node); await installLocal({ ...h.options, action }); await lstat(h.node)
  }
  await h.program(h.node, "22.9.0")
  const nextDir = join(h.dir, "next"); await mkdir(nextDir); const next = await setupFixture(nextDir, { version: "0.4.0", keys: h.f.keys }); await h.serve(next)
  await installLocal({ ...h.options, version: next.version, action: "upgrade", kernelCommand: async () => ({ connected: true }) })
  assert.equal(execFileSync(h.node, { encoding: "utf8" }), "v24.20.0\n"); assert.equal(h.downloads(), 4)
  await installLocal({ ...h.options, action: "repair" }); assert.equal(h.downloads(), 4, "a good file is not downloaded again")
  await h.program(h.node, "24.24.0"); await installLocal({ ...h.options, action: "repair" })
  assert.equal(execFileSync(h.node, { encoding: "utf8" }), "v24.24.0\n", "a newer file of another install stays")
  const bare = await nodeHarness(t); delete bare.options.providerEnv.PATH; await installLocal(bare.options); await rm(bare.node)
  await installLocal({ ...bare.options, action: "repair" }); await lstat(bare.node)
  const other = await nodeHarness(t); await other.program(join(other.bin, "node"), "22.1.0"); await installLocal(other.options)
  await rm(join(other.bin, "node")); await installLocal({ ...other.options, action: "repair" }); assert.equal(other.downloads(), 0)
})

test("Setup deletes its Node.js with the last install of the user and keeps files it did not put there", async t => {
  const h = await nodeHarness(t), second = { ...h.options, installId: "second", port: await availablePortPair(new Set([h.options.port, h.options.port + 1])) }
  await installLocal(h.options); await installLocal(second)
  await installLocal({ ...h.options, action: "remove" }); await lstat(h.node)
  await installLocal({ ...second, action: "remove" }); await assert.rejects(lstat(h.folder), { code: "ENOENT" })
  const kept = await nodeHarness(t); await installLocal(kept.options); await writeFile(join(kept.folder, "bin/notes"), "mine")
  await installLocal({ ...kept.options, action: "remove" }); assert.deepEqual(await readdir(kept.folder), ["bin"]); assert.deepEqual(await readdir(join(kept.folder, "bin")), ["notes"])
})

test("Setup signs the kernel in with private folders whatever the umask of the person's shell is", async t => {
  const h = await harness(t), state = join(h.home, ".chariox/dev/machines/local/state"), before = process.umask(0o002); t.after(() => process.umask(before))
  const kernelCommand = async () => { await mkdir(state, { recursive: true }); return { kernelId: "kernel", machineId: "machine", userId: "owner", publicKeyThumbprint: "pin", connected: true } }
  assert.equal((await installLocal({ ...h.options, installOnly: false, ticket: "synthetic-single-use-code", kernelCommand })).status, "ready")
  assert.equal((await lstat(state)).mode & 0o777, 0o700); assert.equal(process.umask(), 0o002, "the shell's umask is back afterwards")
})

test("Setup trusts group write access only in a group that is the user's alone, like the kernel", () => {
  const passwd = "root:x:0:0::/root:/bin/sh\nkim:x:1000:1000::/home/kim:/bin/sh\n", group = "root:x:0:\nkim:x:1000:\n"
  assert.equal(privateUserGroup(1000, 1000, passwd, group), true)
  assert.equal(privateUserGroup(1000, 1000, passwd, "kim:x:1000:kim\n"), true)
  assert.equal(privateUserGroup(1000, 1000, passwd, "kim:x:1000:kim,lee\n"), false)
  assert.equal(privateUserGroup(1000, 1000, passwd, "users:x:1000:\n"), false)
  assert.equal(privateUserGroup(1000, 1000, `${passwd}lee:x:1001:1000::/home/lee:/bin/sh\n`, group), false)
  assert.equal(privateUserGroup(1000, 100, passwd, group), false)
  assert.equal(privateUserGroup(1000, 1000, "", ""), false)
})

test("Each Linux Setup pins the official Node.js build of its own platform", async () => {
  const repository = join(import.meta.dirname, "../..")
  const [x64, arm64] = await Promise.all(["linux-x64", "linux-arm64"].map(target => linuxNodeArtifact(repository, target)))
  assert.equal(x64.url, `https://nodejs.org/dist/v${x64.version}/node-v${x64.version}-linux-x64.tar.gz`)
  assert.equal(arm64.url, `https://nodejs.org/dist/v${x64.version}/node-v${x64.version}-linux-arm64.tar.gz`)
  assert.notEqual(x64.sha256, arm64.sha256); await assert.rejects(linuxNodeArtifact(repository, "darwin-arm64"), /must pin the official Node\.js build/)
})

// Row 2300: what systemd writes when the running kernel raises its own MemoryMin.
const ownMemoryMin = '# This is a drop-in unit file extension, created via "systemctl set-property"\n# or an equivalent operation. Do not edit.\n[Service]\nMemoryMin=2147483648\n'
async function runningKernel(t) {
  const h = await harness(t); await installLocal(h.options)
  const control = join(h.dir, "user.control"), dir = join(control, "chariox-machine-local.service.d"), file = join(dir, "50-MemoryMin.conf")
  const kernelRaises = async () => { await mkdir(dir, { recursive: true, mode: 0o755 }); await writeFile(file, ownMemoryMin, { mode: 0o644 }) }
  await kernelRaises()
  const nextDir = join(h.dir, "next"); await mkdir(nextDir)
  const next = await setupFixture(nextDir, { version: "0.4.0", keys: h.f.keys }); await h.serve(next)
  const calls = []
  const serviceManager = async args => {
    calls.push(args)
    return `LoadState=not-found\nFragmentPath=\nDropInPaths=${(await readdir(dir).catch(() => [])).map(name => join(dir, name)).join(" ")}\nActiveState=inactive\nUnitFileState=disabled\n`
  }
  const options = { ...h.options, control, serviceManager, kernelCommand: async () => ({ connected: true }) }
  const machine = { action: "inspect", installId: "local", port: h.options.port, releaseDigest: h.f.digest }
  return { ...h, control, dir, file, kernelRaises, calls, serviceManager, next, options, inspect: () => runMachine(machine, { home: h.home, control, serviceManager }) }
}
test("row 2300: a kernel that raised its own MemoryMin can be repaired, upgraded, removed and installed again", async t => {
  const h = await runningKernel(t)
  assert.equal((await installLocal(h.options)).status, "installed")
  assert.equal((await installLocal({ ...h.options, action: "repair" })).status, "installed")
  const upgrade = { ...h.options, version: h.next.version, action: "upgrade" }
  let readiness = 0
  await assert.rejects(installLocal({ ...upgrade, kernelCommand: async () => { if (++readiness === 1) return { connected: true }; throw new Error("not ready") } }), /not ready/, "and the way back")
  assert.equal((await installLocal(upgrade)).status, "upgraded")
  assert.equal(await readFile(h.file, "utf8"), ownMemoryMin, "only the removal clears it")
  assert.equal((await installLocal({ ...h.options, action: "remove" })).status, "removed")
  assert.deepEqual(await readdir(h.control), [], "nothing of the service stays behind")
  await h.kernelRaises() // as an older Setup leaves it
  assert.equal((await h.inspect()).status, "absent")
  assert.equal((await installLocal(h.options)).status, "installed")
})
test("row 2300: any other addition to the service is refused by name, before anything is changed", async t => {
  const cases = {
    "a second setting": h => writeFile(h.file, `${ownMemoryMin}ExecStartPre=/bin/false\n`),
    "another setting": h => writeFile(h.file, ownMemoryMin.replace("MemoryMin=2147483648", "MemoryMax=1")),
    "another section": h => writeFile(h.file, ownMemoryMin.replace("[Service]", "[Unit]")),
    "a comment that continues": h => writeFile(h.file, ownMemoryMin.replace("Do not edit.", "\\")),
    "a second file": h => writeFile(join(h.dir, "override.conf"), ownMemoryMin),
    "another name": async h => { await rm(h.file); await writeFile(join(h.dir, "50-MemoryMax.conf"), ownMemoryMin) },
    "a link": async h => { await rm(h.file); await writeFile(join(h.control, "elsewhere"), ownMemoryMin); await symlink("../elsewhere", h.file) },
    "a file others may write": h => chmod(h.file, 0o666),
  }
  for (const [name, change] of Object.entries(cases)) await t.test(name, async t => {
    const h = await runningKernel(t); await change(h)
    const files = (await readdir(h.dir)).map(entry => join(h.dir, entry)), named = error => files.every(file => error.message.includes(file))
    for (const [action, version] of [["install", h.f.version], ["repair", h.f.version], ["upgrade", h.next.version], ["remove", h.f.version]]) await assert.rejects(installLocal({ ...h.options, action, version }), named, action)
    await assert.rejects(h.inspect(), named)
    assert.ok(h.calls.every(args => args[0] === "show"), "the service is not touched")
    assert.equal((await readdir(h.dir)).length, files.length)
  })
})
test("row 2300: a removal that was cut off still clears the kernel's MemoryMin", async t => {
  const h = await runningKernel(t)
  await assert.rejects(installLocal({ ...h.options, action: "remove", serviceManager: async args => { if (args[0] === "daemon-reload") throw new Error("cut off"); return h.serviceManager(args) } }), /cut off/)
  let remembers = true // systemd names the deleted file until it reloads
  const serviceManager = async args => {
    if (args[0] === "daemon-reload") remembers = false
    const answer = await h.serviceManager(args)
    return remembers ? answer.replace(/^DropInPaths=.*$/m, `DropInPaths=${h.file}`) : answer
  }
  assert.equal((await installLocal({ ...h.options, action: "remove", serviceManager })).status, "removed")
  assert.deepEqual(await readdir(h.control), [])
})
test("row 2494: install with custom --port can be repaired, upgraded and removed without repeating --port", async t => {
  const h = await harness(t)
  const nextDir = join(h.dir, "next"); await mkdir(nextDir)
  const next = await setupFixture(nextDir, { version: "0.4.0", keys: h.f.keys }); await h.serve(next)
  const customPort = await availablePortPair(new Set([55139, 55140]))
  const withCustomPort = { ...h.options, port: customPort, kernelCommand: async () => ({ connected: true }) }
  assert.equal((await installLocal(withCustomPort)).status, "installed")

  const { port: _omitted, ...withoutPort } = withCustomPort
  assert.equal((await installLocal({ ...withoutPort, action: "repair" })).status, "installed")
  assert.equal((await installLocal({ ...withoutPort, version: next.version, action: "upgrade" })).status, "upgraded")
  const upgradedMarker = JSON.parse(await readFile(join(h.root, "install.json"), "utf8"))
  assert.equal(upgradedMarker.port, customPort)

  await assert.rejects(
    installLocal({ ...withoutPort, port: 55139, action: "remove" }),
    /kernel state belongs to another installation/,
    "an explicit wrong --port must still be refused",
  )
  assert.equal((await installLocal({ ...withoutPort, action: "remove" })).status, "removed")
})

test("row 2344: fresh Setup skips OpenCode 1.x on all platforms, installs Chariox's OpenCode 2 beside it, and leaves 1.x untouched", async t => {
  for (const platform of ["linux-x64", "linux-arm64", "darwin-arm64"]) {
    await t.test(platform, async t => {
      const h = await harness(t, { platform })
      const notices = []
      const localBin = join(h.home, ".local/bin")
      const systemBin = join(h.dir, "usr/local/bin")
      const userOpencode = join(h.home, ".opencode/bin/opencode")
      const systemOpencode = join(systemBin, "opencode")
      const writeExecutable = async (file, version) => {
        await mkdir(dirname(file), { recursive: true })
        await writeFile(file, `#!/bin/sh\nprintf "%s\\n" "${version}"\n`, { mode: 0o755 })
      }
      await writeExecutable(userOpencode, platform === "darwin-arm64" ? "1.19.5" : "1.19.0")
      await writeExecutable(systemOpencode, "1.19.6")
      const beforeUser = await readFile(userOpencode)
      const beforeSystem = await readFile(systemOpencode)

      const pkgDir = join(h.dir, "opencode-pkg")
      await writeExecutable(join(pkgDir, "package/bin/opencode"), "opencode v2.6.7")
      const archive = join(h.dir, "opencode-2.tgz")
      execFileSync("tar", ["-czf", archive, "-C", pkgDir, "package"])
      const bytes = await readFile(archive)
      h.responses.set("/opencode-2.tgz", bytes)
      const providerArtifacts = {
        opencode: {
          version: "2.6.7",
          url: `${h.options.releaseBase}/opencode-2.tgz`,
          integrity: `sha512-${createHash("sha512").update(bytes).digest("base64")}`,
        },
      }
      await installLocal({
        ...h.options,
        providerArtifacts,
        providerSystemBins: [systemBin],
        providerEnv: { HOME: h.home, PATH: `${join(h.home, ".opencode/bin")}:${localBin}:${systemBin}` },
        notice: line => notices.push(line),
      })
      const managed = join(h.home, ".local/share/chariox/providers/opencode/package/bin/opencode")
      const unitPath = platform === "darwin-arm64"
        ? join(h.home, "Library/LaunchAgents/com.chariox.kernel.local.plist")
        : join(h.home, ".config/systemd/user/chariox-machine-local.service")
      const unit = await readFile(unitPath, "utf8")
      if (platform === "darwin-arm64") {
        assert.ok(unit.includes(`<key>CHARIOX_OPENCODE_BIN</key><string>${managed}</string>`), unit)
      } else {
        assert.ok(unit.includes(`Environment="CHARIOX_OPENCODE_BIN=${managed}"`), unit)
      }
      assert.deepEqual(await readFile(userOpencode), beforeUser, "user OpenCode 1.x must remain byte-for-byte untouched")
      assert.deepEqual(await readFile(systemOpencode), beforeSystem, "system OpenCode 1.x must remain byte-for-byte untouched")
      assert.equal(notices.find(line => line.startsWith("OpenCode ")), `OpenCode 2.6.7: using ${managed}`)
      assert.ok(!notices.some(line => /recommended|Update this installation/i.test(line)), `unexpected update warning: ${notices.join("; ")}`)
      assert.ok(h.requests.includes("/opencode-2.tgz"))
    })
  }
})

test("row 2344: Setup skips OpenCode 1.x earlier in PATH and picks an existing OpenCode 2 later without downloading", async t => {
  const h = await providerHarness(t)
  const oldBin = join(h.home, ".opencode/bin/opencode")
  const goodBin = join(h.systemBin, "opencode")
  await h.writeExecutable(oldBin, "1.19.0")
  await h.writeExecutable(goodBin, "opencode v2.6.7")
  const beforeOld = await readFile(oldBin)
  h.options.providerEnv.PATH = `${join(h.home, ".opencode/bin")}:${h.localBin}:${h.systemBin}`
  await installLocal(h.options)
  assert.ok((await readFile(h.unit, "utf8")).includes(`CHARIOX_OPENCODE_BIN=${goodBin}`))
  assert.deepEqual(await readFile(oldBin), beforeOld)
  assert.ok(!h.requests.includes("/opencode.tgz"))
})

test("row 2344: Setup --upgrade migrates a service pinned to OpenCode 1.x (and macOS without a pin) to managed OpenCode 2 with full rollback", async t => {
  for (const platform of ["linux-x64", "darwin-arm64"]) {
    await t.test(platform, async t => {
      const h = await harness(t, { platform })
      const systemBin = join(h.dir, "usr/local/bin")
      const userOpencode = join(h.home, ".opencode/bin/opencode")
      const writeExecutable = async (file, version) => {
        await mkdir(dirname(file), { recursive: true })
        await writeFile(file, `#!/bin/sh\nprintf "%s\\n" "${version}"\n`, { mode: 0o755 })
      }
      await writeExecutable(userOpencode, "1.19.5")
      const beforeUser = await readFile(userOpencode)

      // Initial install without providerArtifacts simulates an older Setup install:
      // on Linux rewrite the unit/marker to look like v0.1.1 pinned to 1.19.5; on macOS no pin was written.
      await installLocal(h.options)
      const unitPath = platform === "darwin-arm64"
        ? join(h.home, "Library/LaunchAgents/com.chariox.kernel.local.plist")
        : join(h.home, ".config/systemd/user/chariox-machine-local.service")
      if (platform === "linux-x64") {
        const oldUnit = (await readFile(unitPath, "utf8")).replace(
          /^UnsetEnvironment=/m,
          `Environment="CHARIOX_OPENCODE_BIN=${userOpencode}"\nUnsetEnvironment=`,
        )
        await writeFile(unitPath, oldUnit, { mode: 0o600 })
        const markerPath = join(h.root, "install.json")
        const marker = JSON.parse(await readFile(markerPath, "utf8"))
        marker.unitContent = oldUnit
        marker.unitDigest = `sha256:${createHash("sha256").update(oldUnit).digest("hex")}`
        await writeFile(markerPath, JSON.stringify(marker), { mode: 0o600 })
      }
      const unitBeforeUpgrade = await readFile(unitPath, "utf8")
      const markerBeforeUpgrade = await readFile(join(h.root, "install.json"), "utf8")

      const pkgDir = join(h.dir, "opencode-pkg")
      await writeExecutable(join(pkgDir, "package/bin/opencode"), "opencode v2.6.7")
      const archive = join(h.dir, "opencode-2.tgz")
      execFileSync("tar", ["-czf", archive, "-C", pkgDir, "package"])
      const bytes = await readFile(archive)
      h.responses.set("/opencode-2.tgz", bytes)
      const providerArtifacts = {
        opencode: {
          version: "2.6.7",
          url: `${h.options.releaseBase}/opencode-2.tgz`,
          integrity: `sha512-${createHash("sha512").update(bytes).digest("base64")}`,
        },
      }
      const nextDir = join(h.dir, "next"); await mkdir(nextDir)
      const next = await setupFixture(nextDir, { version: "0.4.0", platform, keys: h.f.keys }); await h.serve(next)
      const upgradeBase = {
        ...h.options,
        version: next.version,
        action: "upgrade",
        providerArtifacts,
        providerSystemBins: [systemBin],
        providerEnv: { HOME: h.home, PATH: `${join(h.home, ".opencode/bin")}:${systemBin}` },
        notice: () => {},
      }

      // 1. Failed readiness during upgrade rolls back the service unit and marker cleanly.
      let readyCalls = 0
      await assert.rejects(
        installLocal({ ...upgradeBase, kernelCommand: async () => { if (++readyCalls === 1) return { connected: true }; throw new Error("not ready") } }),
        /not ready/,
      )
      assert.equal(await readFile(unitPath, "utf8"), unitBeforeUpgrade, "rollback must restore previous service unit")
      assert.equal(await readFile(join(h.root, "install.json"), "utf8"), markerBeforeUpgrade, "rollback must restore previous install.json")

      // 2. Interrupted upgrade after writing the new service unit recovers cleanly on next repair,
      //    both before and after install.json is updated with the new unitDigest.
      const managed = join(h.home, ".local/share/chariox/providers/opencode/package/bin/opencode")
      const previous = JSON.parse(markerBeforeUpgrade)
      const simulatedUnit = platform === "darwin-arm64"
        ? unitBeforeUpgrade.replace("</dict><key>RunAtLoad</key>", `<key>CHARIOX_OPENCODE_BIN</key><string>${managed}</string></dict><key>RunAtLoad</key>`)
        : unitBeforeUpgrade.replace(`CHARIOX_OPENCODE_BIN=${userOpencode}`, `CHARIOX_OPENCODE_BIN=${managed}`)
      const simulatedUnitDigest = `sha256:${createHash("sha256").update(simulatedUnit).digest("hex")}`
      for (const updatedMarker of [false, true]) {
        await writeFile(unitPath, simulatedUnit, { mode: 0o600 })
        if (updatedMarker) {
          await writeFile(
            join(h.root, "install.json"),
            JSON.stringify({ ...previous, releaseDigest: next.digest, unitDigest: simulatedUnitDigest, unitContent: simulatedUnit }),
            { mode: 0o600 },
          )
        }
        await writeFile(
          join(h.root, "upgrade.json"),
          JSON.stringify({ previous, target: next.digest, nextUnitDigest: simulatedUnitDigest }),
          { mode: 0o600 },
        )
        assert.equal((await installLocal({ ...h.options, action: "repair" })).releaseDigest, previous.releaseDigest)
        assert.equal(await readFile(unitPath, "utf8"), unitBeforeUpgrade, `journal recovery (updatedMarker=${updatedMarker}) must restore previous unit`)
        assert.equal(await readFile(join(h.root, "install.json"), "utf8"), markerBeforeUpgrade, `journal recovery (updatedMarker=${updatedMarker}) must restore previous install.json`)
      }

      // 3. Successful upgrade updates service unit & install.json to managed OpenCode 2 and leaves 1.x untouched.
      assert.equal((await installLocal({ ...upgradeBase, kernelCommand: async () => ({ connected: true }) })).status, "upgraded")
      const unitAfter = await readFile(unitPath, "utf8")
      if (platform === "darwin-arm64") {
        assert.ok(unitAfter.includes(`<key>CHARIOX_OPENCODE_BIN</key><string>${managed}</string>`), unitAfter)
      } else {
        assert.ok(unitAfter.includes(`Environment="CHARIOX_OPENCODE_BIN=${managed}"`), unitAfter)
      }
      const markerAfter = JSON.parse(await readFile(join(h.root, "install.json"), "utf8"))
      assert.equal(markerAfter.unitContent, unitAfter)
      assert.equal(markerAfter.unitDigest, `sha256:${createHash("sha256").update(unitAfter).digest("hex")}`)
      assert.deepEqual(await readFile(userOpencode), beforeUser, "user OpenCode 1.x must remain untouched")
    })
  }
})

test("row 2344: --prepare-opencode installs or replaces managed OpenCode 1.x with pinned OpenCode 2 without touching user OpenCode 1.x", async t => {
  const { runSetup } = await import("./main.mjs")
  const h = await harness(t)
  const userOpencode = join(h.home, ".opencode/bin/opencode")
  const managedOpencode = join(h.home, ".local/share/chariox/providers/opencode/package/bin/opencode")
  const writeExecutable = async (file, version) => {
    await mkdir(dirname(file), { recursive: true })
    await writeFile(file, `#!/bin/sh\nprintf "%s\\n" "${version}"\n`, { mode: 0o755 })
  }
  await writeExecutable(userOpencode, "1.19.0")
  await writeExecutable(managedOpencode, "1.18.0")
  const beforeUser = await readFile(userOpencode)

  const pkgDir = join(h.dir, "opencode-pkg")
  await writeExecutable(join(pkgDir, "package/bin/opencode"), "opencode v2.6.7")
  const archive = join(h.dir, "opencode-2.tgz")
  execFileSync("tar", ["-czf", archive, "-C", pkgDir, "package"])
  const bytes = await readFile(archive)
  h.responses.set("/opencode-2.tgz", bytes)
  const providerArtifacts = {
    opencode: {
      version: "2.6.7",
      url: `${h.options.releaseBase}/opencode-2.tgz`,
      integrity: `sha512-${createHash("sha512").update(bytes).digest("base64")}`,
    },
  }
  await runSetup({ home: h.home, providerArtifacts }, ["--prepare-opencode"])
  assert.equal(execFileSync(managedOpencode, ["--version"], { encoding: "utf8" }).trim(), "opencode v2.6.7")
  assert.deepEqual(await readFile(userOpencode), beforeUser)
})


test("row 2316: expired sign-in code says the code expired and to run Setup again for a new one", async t => {
  const dir = await mkdtemp(join(state, "setup-expired-")); t.after(() => rm(dir, { recursive: true, force: true }))
  const fakeKernel = join(dir, "chariox-kernel")
  await writeFile(fakeKernel, [
    "#!/bin/sh",
    "cat >/dev/null",
    "printf '{\"verificationUrl\":\"http://127.0.0.1:1/approve\",\"userCode\":\"ABCD-1234\"}\\n'",
    "printf '{\"error\":\"code_expired\"}\\n'",
    "exit 1",
  ].join("\n") + "\n", { mode: 0o700 })
  const notices = []
  await assert.rejects(
    deviceEnroll(fakeKernel, { apiUrl: "http://127.0.0.1:1" }, process.env, async () => {}, msg => notices.push(msg)),
    error => {
      assert.match(error.message, /expired/i)
      assert.match(error.message, /run Setup again/i)
      assert.doesNotMatch(error.message, /kernel enrollment refused/i)
      return true
    },
  )
  assert.equal(notices.length, 1)
})

test("row 2316: --upgrade on an unsigned-in machine says it must be signed in first and changes nothing", async t => {
  const fakeUnsignedKernel = Buffer.from([
    "#!/bin/sh",
    "if [ \"$1\" = \"--print-local-daemon-protocol-version\" ]; then printf '1100\\n'; exit 0; fi",
    "if [ \"$1\" = \"--owner-managed-ready\" ]; then printf '{\"error\":\"not_signed_in\"}\\n'; exit 1; fi",
    "exit 1",
  ].join("\n") + "\n")
  const h = await harness(t, { kernel: fakeUnsignedKernel })
  assert.equal((await installLocal(h.options)).status, "installed")
  const beforeMarker = await readFile(join(h.root, "install.json"), "utf8")
  const beforeCurrent = await readlink(join(h.root, "current"))
  const nextDir = join(h.dir, "next"); await mkdir(nextDir)
  const next = await setupFixture(nextDir, { version: "0.2.0", keys: h.f.keys, kernel: fakeUnsignedKernel })
  await h.serve(next)
  await assert.rejects(
    installLocal({ ...h.options, version: next.version, action: "upgrade", installOnly: false }),
    error => {
      assert.match(error.message, /signed in/i)
      assert.doesNotMatch(error.message, /target install command failed/i)
      return true
    },
  )
  assert.equal(await readFile(join(h.root, "install.json"), "utf8"), beforeMarker, "install marker unchanged")
  assert.equal(await readlink(join(h.root, "current")), beforeCurrent, "active release unchanged")
})

const workflowServer = "share/chariox/agent-trigger-gateway/workflow-publication-main.mjs"
/** An install whose release is older than the workflow trigger server, beside the release that the feed offers now. */
async function olderInstall(t, { foreignKey = false, platform } = {}) {
  const h = await harness(t); await installLocal(h.options)
  const dir = join(h.dir, "older"); await mkdir(dir)
  const older = await setupFixture(dir, { version: "0.2.0", ...(platform ? { platform } : {}), ...(foreignKey ? {} : { keys: h.f.keys }), without: [workflowServer] })
  const note = async digest => writeFile(join(h.root, "install.json"), JSON.stringify({ ...JSON.parse(await readFile(join(h.root, "install.json"))), releaseDigest: digest }), { mode: 0o600 })
  const link = async (digest, name = "current") => { await rm(join(h.root, name), { force: true }); await symlink(`releases/${digest.slice(7)}`, join(h.root, name)) }
  await cp(older.bundle, join(h.root, "releases", older.digest.slice(7)), { recursive: true })
  await rm(join(h.root, "releases", h.f.digest.slice(7)), { recursive: true })
  await link(older.digest); await note(older.digest)
  /** The kernel's own update puts the new release beside the old one, then moves the link, then the note. */
  const place = () => cp(h.f.bundle, join(h.root, "releases", h.f.digest.slice(7)), { recursive: true })
  const state = async () => ({ link: await readlink(join(h.root, "current")), note: JSON.parse(await readFile(join(h.root, "install.json"))).releaseDigest, names: (await readdir(h.root)).sort() })
  const settled = digest => ({ link: `releases/${digest.slice(7)}`, note: digest, names: ["builder-public-pin", "current", "install.json", "release-public-pin", "releases"] })
  const upgrade = { ...h.options, action: "upgrade", kernelCommand: async () => ({ connected: true }) }
  return { ...h, older, note, link, place, state, settled, upgrade }
}
test("row 3394: an installed release without a newer part can be upgraded, goes back when the new one fails, and can be removed", async t => {
  const h = await olderInstall(t)
  assert.equal((await installLocal({ ...h.options, action: "repair" })).releaseDigest, h.older.digest)
  let calls = 0
  await assert.rejects(installLocal({ ...h.upgrade, kernelCommand: async () => { if (++calls === 1) return { connected: true }; throw new Error("not ready") } }), /not ready/)
  assert.deepEqual(await h.state(), h.settled(h.older.digest), "back on the old release")
  const previous = JSON.parse(await readFile(join(h.root, "install.json")))
  await h.link(h.f.digest)
  await writeFile(join(h.root, "upgrade.json"), JSON.stringify({ previous, target: h.f.digest }), { mode: 0o600 })
  assert.equal((await installLocal({ ...h.options, action: "repair" })).releaseDigest, h.older.digest)
  assert.deepEqual(await h.state(), h.settled(h.older.digest), "an upgrade cut in the middle goes back too")
  assert.equal((await installLocal(h.upgrade)).status, "upgraded")
  assert.deepEqual(await h.state(), h.settled(h.f.digest))
  assert.equal((await readdir(join(h.root, "releases"))).length, 2, "the old release stays on disk and is checked at the removal")
  assert.equal((await installLocal({ ...h.options, action: "remove" })).status, "removed")
  await assert.rejects(lstat(h.root), { code: "ENOENT" })
})
test("row 3394: an install that the kernel itself moved to the new release can be removed", async t => {
  const h = await olderInstall(t); await h.place(); await h.link(h.f.digest); await h.note(h.f.digest)
  assert.equal((await installLocal({ ...h.options, action: "remove" })).status, "removed")
  await assert.rejects(lstat(h.root), { code: "ENOENT" })
})
test("row 3394: the chosen release must still carry every part, and nothing changes when it does not", async t => {
  const h = await olderInstall(t), before = await h.state()
  const dir = join(h.dir, "incomplete"); await mkdir(dir)
  const incomplete = await setupFixture(dir, { version: "0.5.0", keys: h.f.keys, without: [workflowServer] }); await h.serve(incomplete)
  await assert.rejects(installLocal({ ...h.upgrade, version: incomplete.version }), /does not carry the workflow trigger server/)
  assert.deepEqual(await h.state(), before)
  await assert.rejects(installLocal({ ...h.options, version: incomplete.version, installId: "second", port: await availablePortPair() }), /does not carry the workflow trigger server/)
})
test("row 3394: an installed release still has to match its signature, its files and this platform", async t => {
  const changed = await olderInstall(t), file = join(changed.root, "releases", changed.older.digest.slice(7), "bin/chariox")
  await writeFile(file, "#!/bin/sh\nexit 1\n")
  const foreign = await olderInstall(t, { foreignKey: true }), otherPlatform = await olderInstall(t, { platform: "linux-arm64" })
  for (const [h, reason] of [[changed, /does not match the manifest/], [foreign, /signature/], [otherPlatform, /identity\/platform/]]) {
    const before = await h.state()
    for (const options of [h.upgrade, { ...h.options, action: "repair" }, { ...h.options, action: "remove" }]) await assert.rejects(installLocal(options), reason, options.action)
    assert.deepEqual(await h.state(), before)
  }
})
test("row 3394: a kernel update cut between the link and the note is finished by the next Setup", async t => {
  for (const [name, action] of [["the same Setup again", "install"], ["repair", "repair"], ["upgrade", "upgrade"], ["remove", "remove"]]) await t.test(name, async t => {
    const h = await olderInstall(t); await h.place(); await h.link(h.f.digest)
    await writeFile(join(h.root, "install.json.new"), "{", { mode: 0o600 })
    const result = await installLocal({ ...(action === "upgrade" ? h.upgrade : h.options), action })
    if (action === "remove") return assert.rejects(lstat(h.root), { code: "ENOENT" })
    assert.deepEqual([result.status, result.releaseDigest], ["installed", h.f.digest])
    assert.deepEqual(await h.state(), h.settled(h.f.digest))
    const note = JSON.parse(await readFile(join(h.root, "install.json")))
    assert.equal(note.sourceCommit, JSON.parse(h.f.manifest).sourceCommit)
    assert.equal(note.port, h.options.port)
  })
  await t.test("the way back was cut", async t => {
    const h = await olderInstall(t); await h.place(); await h.note(h.f.digest)
    assert.equal((await installLocal({ ...h.options, action: "repair" })).releaseDigest, h.older.digest)
    assert.deepEqual(await h.state(), h.settled(h.older.digest), "the release that the link names is the one that runs")
  })
  await t.test("before the link moved", async t => {
    const h = await olderInstall(t); await h.place(); await h.link(h.f.digest, ".current-new")
    assert.equal((await installLocal({ ...h.options, action: "repair" })).releaseDigest, h.older.digest)
    assert.deepEqual(await h.state(), h.settled(h.older.digest))
  })
})
test("row 3394: a link or a leftover that no update makes is refused and stays", async t => {
  const refused = async (h, reason) => {
    const before = await h.state()
    for (const options of [h.options, h.upgrade, { ...h.options, action: "repair" }, { ...h.options, action: "remove" }]) await assert.rejects(installLocal(options), reason, options.action)
    assert.deepEqual(await h.state(), before)
  }
  const elsewhere = await olderInstall(t); await rm(join(elsewhere.root, "current")); await symlink(elsewhere.older.bundle, join(elsewhere.root, "current"))
  await refused(elsewhere, /active release pointer was changed|existing install identity differs/)
  const absent = await olderInstall(t); await absent.link(absent.f.digest)
  await refused(absent, /active release pointer was changed|existing install identity differs/)
  const unsigned = await olderInstall(t); await unsigned.place(); await unsigned.link(unsigned.f.digest)
  await writeFile(join(unsigned.root, "releases", unsigned.f.digest.slice(7), "bin/chariox"), "changed")
  await refused(unsigned, /does not match the manifest/)
  const file = await olderInstall(t); await writeFile(join(file.root, ".current-new"), "a person's file")
  await refused(file, /unexpected material|existing install identity differs/)
  const earlier = await olderInstall(t), other = { ...earlier.options, version: "0.9.0" }
  const dir = join(earlier.dir, "other"); await mkdir(dir); await earlier.serve(await setupFixture(dir, { version: "0.9.0", keys: earlier.f.keys }))
  await earlier.place(); await earlier.link(earlier.f.digest)
  const before = await earlier.state()
  await assert.rejects(installLocal(other), /use explicit upgrade/, "another release still needs --upgrade")
  assert.deepEqual(await earlier.state(), before)
})
