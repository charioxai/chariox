// MP-07 / MP-08 / MP-11: mocked release server + actual shared target install filesystem.
import assert from "node:assert/strict"
import { createServer } from "node:http"
import { execFileSync } from "node:child_process"
import { createHash, generateKeyPairSync } from "node:crypto"
import { copyFile, cp, lstat, mkdir, mkdtemp, readFile, readlink, realpath, readdir, rm, symlink, writeFile } from "node:fs/promises"
import { dirname, join } from "node:path"
import { tmpdir } from "node:os"
import test from "node:test"
import { cliCompletionText, installLocal, targetPlatform, publicUrl } from "./installer.mjs"
import { runSetup } from "./main.mjs"
import { setupFixture } from "./fixture.mjs"
import { launchdDefinition, launchdManager } from "./launchd.mjs"
import { command, runMachine, requireUserManager } from "./machine/remote.mjs"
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
  const options = { home, platform: f.platform, version: f.version, publicKeyHex: f.publicKeyHex, releaseBase: `http://127.0.0.1:${server.address().port}`, apiUrl: "http://127.0.0.1:1", extractorSource, installOnly: true, servicePersistence: async () => {}, agentConfinement: async () => {}, serviceManager: async args => { calls.push(args); return "LoadState=not-found\nFragmentPath=\nDropInPaths=\nActiveState=inactive\nUnitFileState=disabled\n" } }
  return { dir, home, f, responses, requests, calls, root, options, serve }
}
test("MP-07 platform and URL admission reject credential URLs and unsupported targets", () => {
  assert.equal(targetPlatform("linux", "x64"), "linux-x64"); assert.equal(targetPlatform("darwin", "arm64"), "darwin-arm64")
  for (const pair of [["win32", "x64"], ["linux", "arm64"]]) assert.throws(() => targetPlatform(...pair))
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
  const cleanCutover = args => {
    const op = args[1] ?? "op-1"
    if (args[0] === "--owner-managed-cutover-begin") return { ready: true, blockers: [], state: { admissionClosed: true, operationId: op } }
    if (args[0] === "--owner-managed-cutover-verify") return { ready: true, blockers: [], state: { admissionClosed: true, operationId: op, handoffToken: `tok-${op}` } }
    if (args[0] === "--owner-managed-cutover-commit-stop") return { ready: true, blockers: [], state: { committed: true, admissionClosed: true, operationId: op } }
    if (args[0] === "--owner-managed-cutover-abort") return { ready: true, blockers: [], state: { admissionClosed: false, operationId: op } }
    return null
  }
  const upgrade = { ...h.options, version: next.version, action: "upgrade", kernelCommand: async args => { const cut = cleanCutover(args); if (cut) return cut; if (++readyCalls === 1) return { connected: true, appTabCutoverBarrier: true }; throw new Error("relay unavailable") } }
  await assert.rejects(installLocal(upgrade), /relay unavailable/)
  assert.deepEqual(await readFile(join(h.root, "install.json")), before)
  assert.equal(await readlink(join(h.root, "current")), `releases/${h.f.digest.slice(7)}`)
  assert.equal((await installLocal({ ...upgrade, kernelCommand: async args => cleanCutover(args) ?? ({ connected: true, appTabCutoverBarrier: true }) })).status, "upgraded")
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
        await assert.rejects(runMachine({ action: "remove", installId: "local", port: 55139, releaseDigest: h.f.digest }, { home: h.home, serviceManager: h.options.serviceManager }), /another install operation owns/)
      }
      const upgrade = installLocal({ ...h.options, version: next.version, action: "upgrade",
        kernelCommand: async args => {
          if (args[0] === "--owner-managed-cutover-begin") return { ready: true, blockers: [], state: { admissionClosed: true, operationId: args[1] ?? "op-delay" } }
          if (args[0] === "--owner-managed-cutover-verify") return { ready: true, blockers: [], state: { admissionClosed: true, operationId: args[1] ?? "op-delay", handoffToken: "tok-delay" } }
          if (args[0] === "--owner-managed-cutover-commit-stop") return { ready: true, blockers: [], state: { committed: true, admissionClosed: true, operationId: args[1] ?? "op-delay" } }
          if (args[0] === "--owner-managed-cutover-abort") return { ready: true, blockers: [], state: { admissionClosed: false, operationId: args[1] ?? "op-delay" } }
          await held(++readiness === 1)
          if (rollback && readiness === 2) throw new Error("synthetic readiness failure")
          return { connected: true, appTabCutoverBarrier: true, kernelId: "kernel", machineId: "machine", userId: "owner", publicKeyThumbprint: "pin" }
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
  assert.ok(plist.includes("CHARIOX_KERNEL_PORT</key><string>55139")); assert.ok(plist.includes("-u</string><string>CHARIOX_LOG_DIR"))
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
  const second = { ...h.options, installId: "second", port: 55149 }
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
  await assert.rejects(installLocal({ ...h.options, version: next.version, action: "upgrade", kernelCommand: async args => {
    if (args[0] === "--owner-managed-cutover-begin") return { ready: true, blockers: [], state: { admissionClosed: true, operationId: args[1] ?? "op-int" } }
    if (args[0] === "--owner-managed-cutover-verify") return { ready: true, blockers: [], state: { admissionClosed: true, operationId: args[1] ?? "op-int", handoffToken: "tok-int" } }
    if (args[0] === "--owner-managed-cutover-commit-stop") return { ready: true, blockers: [], state: { committed: true, admissionClosed: true, operationId: args[1] ?? "op-int" } }
    if (args[0] === "--owner-managed-cutover-abort") return { ready: true, blockers: [], state: { admissionClosed: false, operationId: args[1] ?? "op-int" } }
    if (++attempts === 1) return { connected: true, appTabCutoverBarrier: true }
    throw new Error("interrupted readiness")
  } }))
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

for (const platform of ["linux-x64", "darwin-arm64"]) {
  test(`MP-07/MP-08/MP-11 ${platform} repairs the original service after PATH changes`, async t => {
    const h = await harness(t, { platform })
    await installLocal(h.options)
    const unit = platform === "linux-x64"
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

test("Setup's completion text names the full CLI path, the PATH step and the first agent commands", () => {
  const text = cliCompletionText("/home/ada", "local")
  assert.match(text, /^Chariox CLI: \/home\/ada\/\.local\/bin\/chariox$/m)
  assert.match(text, /add \/home\/ada\/\.local\/bin to PATH/)
  assert.match(text, /`chariox guide`, then `chariox access request --no-wait`/)
  assert.match(cliCompletionText("/home/ada", "md"), /^Chariox CLI: \/home\/ada\/\.local\/bin\/chariox-md$/m)
})

test("L17 upgrade unconditionally refuses running unattested pre-L17 hosts and allows explicit offline upgrade only once stopped", async t => {
  const h = await harness(t); await installLocal(h.options)
  const nextDir = join(h.dir, "next"); await mkdir(nextDir)
  const next = await setupFixture(nextDir, { version: "0.4.0", keys: h.f.keys }); await h.serve(next)
  const before = await readFile(join(h.root, "install.json"))

  // Pre-L17 host without appTabCutoverBarrier is refused unconditionally (even if Tab inventory were empty)
  // BEFORE stopping the service or creating upgrade.json.
  for (const preL17Identity of [{ connected: true }, { connected: true, appTabCutoverBarrier: false }]) {
    h.calls.length = 0
    let barrierCalled = false
    await assert.rejects(
      installLocal({
        ...h.options,
        version: next.version,
        action: "upgrade",
        kernelCommand: async () => preL17Identity,
        cutoverBarrier: {
          begin: async () => { barrierCalled = true },
          verify: async () => ({ ready: true, blockers: [] }),
          abort: async () => {},
        },
      }),
      /unattested pre-L17 host.*App Tab cutover barrier/i,
    )
    assert.equal(barrierCalled, false, "unattested pre-L17 host must be refused before invoking any barrier")
    assert.equal(h.calls.some(args => args[0] === "disable"), false, "running pre-L17 host must never be stopped")
    assert.deepEqual(await readFile(join(h.root, "install.json")), before)
    await assert.rejects(lstat(join(h.root, "upgrade.json")), { code: "ENOENT" })
  }

  // Explicit offline upgrade refuses if the service is still active.
  const unitPath = join(h.home, ".config/systemd/user/chariox-machine-local.service")
  await assert.rejects(
    installLocal({
      ...h.options,
      version: next.version,
      action: "upgrade",
      offlineUpgrade: true,
      serviceManager: async args => {
        h.calls.push(args)
        return `LoadState=loaded\nFragmentPath=${unitPath}\nDropInPaths=\nActiveState=active\nUnitFileState=enabled\n`
      },
      kernelCommand: async () => ({ connected: true, appTabCutoverBarrier: true }),
    }),
    /offline upgrade requires the existing kernel service to be stopped/i,
  )

  // Explicit offline upgrade succeeds once the service is stopped (ActiveState=inactive).
  h.calls.length = 0
  const upgraded = await installLocal({
    ...h.options,
    version: next.version,
    action: "upgrade",
    offlineUpgrade: true,
    serviceManager: async args => {
      h.calls.push(args)
      return `LoadState=loaded\nFragmentPath=${unitPath}\nDropInPaths=\nActiveState=inactive\nUnitFileState=disabled\n`
    },
    kernelCommand: async () => ({ connected: true, appTabCutoverBarrier: true }),
  })
  assert.equal(upgraded.status, "upgraded")
  assert.equal(await readlink(join(h.root, "current")), `releases/${next.digest.slice(7)}`)
})

test("L17 attested upgrade runs cutover barrier before stopping host, aborts cleanly on hold, and holds fence through activation", async t => {
  const h = await harness(t); await installLocal(h.options)
  const nextDir = join(h.dir, "next"); await mkdir(nextDir)
  const next = await setupFixture(nextDir, { version: "0.4.0", keys: h.f.keys }); await h.serve(next)

  // Case 1: barrier holds (dirty draft) -> aborts barrier cleanly and NEVER stops the host.
  const events = []
  h.calls.length = 0
  await assert.rejects(
    installLocal({
      ...h.options,
      version: next.version,
      action: "upgrade",
      kernelCommand: async () => ({ connected: true, appTabCutoverBarrier: true }),
      cutoverBarrier: {
        begin: async () => { events.push("begin") },
        verify: async () => { events.push("verify"); return { ready: false, blockers: [{ kind: "dirty_tab", message: "dirty sheet" }] } },
        abort: async () => { events.push("abort") },
      },
    }),
    /cutover barrier held upgrade.*dirty sheet/i,
  )
  assert.deepEqual(events, ["begin", "verify", "abort"])
  assert.equal(h.calls.some(args => args[0] === "disable"), false, "held cutover must never stop the host")

  // Case 2: barrier verifies clean -> host is stopped while admission fence stays continuously held (no abort).
  events.length = 0
  const result = await installLocal({
    ...h.options,
    version: next.version,
    action: "upgrade",
    kernelCommand: async () => ({ connected: true, appTabCutoverBarrier: true }),
    serviceManager: async args => {
      if (args[0] === "disable") events.push("disable")
      return h.options.serviceManager(args)
    },
    cutoverBarrier: {
      begin: async ({ operationId } = {}) => { events.push("begin"); return { ready: true, blockers: [], state: { admissionClosed: true, operationId: operationId ?? "op-2" } } },
      verify: async ({ operationId } = {}) => { events.push("verify"); return { ready: true, blockers: [], state: { admissionClosed: true, operationId: operationId ?? "op-2", handoffToken: "tok-2" } } },
      abort: async () => { events.push("abort") },
    },
  })
  assert.equal(result.status, "upgraded")
  assert.deepEqual(events, ["begin", "verify", "disable"])
})

test("L17 default Setup upgrade entry point requires host-wide kernel cutover barrier and fails closed on dirty background Tab without injected barrier", async t => {
  const h = await harness(t); await installLocal(h.options)
  const nextDir = join(h.dir, "next"); await mkdir(nextDir)
  const next = await setupFixture(nextDir, { version: "0.4.0", keys: h.f.keys }); await h.serve(next)
  const kernelCalls = []
  h.calls.length = 0

  // Real runSetup CLI path (no options.cutoverBarrier injected): MUST invoke
  // --owner-managed-cutover-begin and --owner-managed-cutover-verify, and abort on dirty background Tab.
  await assert.rejects(
    runSetup(
      {
        ...h.options,
        controlPlaneUrl: h.options.apiUrl,
        kernelCommand: async args => {
          kernelCalls.push(args[0])
          if (args[0] === "--owner-managed-ready") return { connected: true, appTabCutoverBarrier: true }
          if (args[0] === "--owner-managed-cutover-begin") return { status: "holding", blockers: [{ kind: "dirty_tab", background: true, message: "dirty background sheet" }] }
          if (args[0] === "--owner-managed-cutover-verify") return { ready: false, blockers: [{ kind: "dirty_tab", background: true, message: "dirty background sheet" }] }
          if (args[0] === "--owner-managed-cutover-abort") return { aborted: true }
          throw new Error(`unexpected kernel call: ${args[0]}`)
        },
      },
      ["--upgrade", "--release-version", next.version],
    ),
    /dirty background sheet/i,
  )
  assert.deepEqual(kernelCalls, [
    "--owner-managed-ready",
    "--owner-managed-cutover-begin",
    "--owner-managed-cutover-verify",
    "--owner-managed-cutover-abort",
  ])
  assert.equal(h.calls.some(args => args[0] === "disable"), false, "dirty background Tab must hold before stopping host")
  await assert.rejects(lstat(join(h.root, "upgrade.json")), { code: "ENOENT" })
})

test("L17 runSetup --upgrade --offline-upgrade works on macOS launchdManager and keeps predecessor stopped across interrupted recovery", async t => {
  // Reject --offline-upgrade without --upgrade.
  await assert.rejects(
    runSetup({ version: "0.3.0", controlPlaneUrl: "http://127.0.0.1:1" }, ["--offline-upgrade"]),
    /--offline-upgrade can only be used with --upgrade/i,
  )

  // macOS launchdManager offline upgrade path: verify launchdManager accepts the show query!
  const hMac = await harness(t, { platform: "darwin-arm64" })
  const plistPath = join(hMac.home, "Library/LaunchAgents/com.chariox.kernel.local.plist")
  let loaded = false
  const launchctlCalls = []
  const macServiceManager = launchdManager(hMac.home, "local", async (_program, args) => {
    launchctlCalls.push(args)
    if (args[0] === "print" && args[1].includes("com.chariox.kernel.local")) {
      if (!loaded) throw new Error("not loaded")
      return `path = ${plistPath}\n`
    }
    if (args[0] === "print") return "domain ok\n"
    if (args[0] === "print-disabled") return '"com.chariox.kernel.local" => false\n'
    if (args[0] === "bootout") { loaded = false; return "" }
    if (args[0] === "bootstrap") { loaded = true; return "" }
    return ""
  })
  await installLocal({ ...hMac.options, serviceManager: macServiceManager })
  const nextDir = join(hMac.dir, "next"); await mkdir(nextDir)
  const next = await setupFixture(nextDir, { version: "0.4.0", keys: hMac.f.keys, platform: "darwin-arm64" }); await hMac.serve(next)

  // While loaded=true, --upgrade --offline-upgrade refuses through real launchdManager.
  loaded = true
  await assert.rejects(
    runSetup(
      { ...hMac.options, controlPlaneUrl: hMac.options.apiUrl, serviceManager: macServiceManager },
      ["--upgrade", "--offline-upgrade", "--release-version", next.version],
    ),
    /offline upgrade requires the existing kernel service to be stopped/i,
  )

  // Once stopped (loaded=false), --upgrade --offline-upgrade succeeds through real launchdManager!
  loaded = false
  await runSetup(
    {
      ...hMac.options,
      controlPlaneUrl: hMac.options.apiUrl,
      serviceManager: macServiceManager,
      kernelCommand: async () => ({ connected: true, appTabCutoverBarrier: true }),
    },
    ["--upgrade", "--offline-upgrade", "--release-version", next.version],
  )
  assert.equal(await readlink(join(hMac.root, "current")), `releases/${next.digest.slice(7)}`)

  // Interrupted offline upgrade journal (predecessorStopped: true) MUST keep predecessor stopped on recovery
  // so retrying --upgrade --offline-upgrade succeeds instead of restarting predecessor and refusing!
  const hLin = await harness(t); await installLocal(hLin.options)
  const previous = JSON.parse(await readFile(join(hLin.root, "install.json")))
  const nextLinDir = join(hLin.dir, "next-lin"); await mkdir(nextLinDir)
  const nextLin = await setupFixture(nextLinDir, { version: "0.4.0", keys: hLin.f.keys }); await hLin.serve(nextLin)
  let activeState = "inactive"
  const unitPath = join(hLin.home, ".config/systemd/user/chariox-machine-local.service")
  const linServiceManager = async args => {
    hLin.calls.push(args)
    if (args[0] === "enable" && args.includes("--now")) activeState = "active"
    if (args[0] === "disable" && args.includes("--now")) activeState = "inactive"
    return `LoadState=loaded\nFragmentPath=${unitPath}\nDropInPaths=\nActiveState=${activeState}\nUnitFileState=disabled\n`
  }
  // First offline upgrade fails readiness -> rolls back (fencing the running clean candidate first)
  // keeping predecessor stopped (activeState stays inactive).
  await assert.rejects(
    installLocal({
      ...hLin.options,
      version: nextLin.version,
      action: "upgrade",
      offlineUpgrade: true,
      serviceManager: linServiceManager,
      kernelCommand: async args => {
        const op = args[1] ?? "op-off"
        if (args[0] === "--owner-managed-cutover-begin") return { ready: true, blockers: [], state: { admissionClosed: true, operationId: op } }
        if (args[0] === "--owner-managed-cutover-verify") return { ready: true, blockers: [], state: { admissionClosed: true, operationId: op, handoffToken: `tok-${op}` } }
        if (args[0] === "--owner-managed-cutover-commit-stop") return { ready: true, blockers: [], state: { committed: true, admissionClosed: true, operationId: op } }
        if (args[0] === "--owner-managed-cutover-abort") return { ready: true, blockers: [], state: { admissionClosed: false, operationId: op } }
        throw new Error("post-activation fail")
      },
    }),
    /post-activation fail/,
  )
  assert.equal(activeState, "inactive", "synchronous offline rollback must keep predecessor stopped")
  // Simulate crash mid-offline-upgrade leaving upgrade.json with predecessorStopped: true and current pointing to nextLin.
  await rm(join(hLin.root, "current"))
  await symlink(`releases/${nextLin.digest.slice(7)}`, join(hLin.root, "current"))
  await writeFile(
    join(hLin.root, "upgrade.json"),
    JSON.stringify({ previous, target: nextLin.digest, predecessorStopped: true }),
    { mode: 0o600 },
  )
  // Retrying --upgrade --offline-upgrade recovers the journal WITHOUT restarting predecessor, then upgrades cleanly!
  const recoveredUpgrade = await installLocal({
    ...hLin.options,
    version: nextLin.version,
    action: "upgrade",
    offlineUpgrade: true,
    serviceManager: linServiceManager,
    kernelCommand: async () => ({ connected: true, appTabCutoverBarrier: true }),
  })
  assert.equal(recoveredUpgrade.status, "upgraded")
  assert.equal(await readlink(join(hLin.root, "current")), `releases/${nextLin.digest.slice(7)}`)
})

test("L17 upgrade aborts cutover barrier on lost Begin reply and on pre-stop journal write failure", async t => {
  // 1. Lost / timed-out Begin reply must still call Abort because the kernel fences before replying.
  const h1 = await harness(t); await installLocal(h1.options)
  const nextDir1 = join(h1.dir, "next-1"); await mkdir(nextDir1)
  const next1 = await setupFixture(nextDir1, { version: "0.5.0", keys: h1.f.keys }); await h1.serve(next1)
  const commands1 = []
  await assert.rejects(
    installLocal({
      ...h1.options,
      version: next1.version,
      action: "upgrade",
      kernelCommand: async args => {
        commands1.push(args[0])
        if (args[0] === "--owner-managed-ready") {
          return { connected: true, appTabCutoverBarrier: true, kernelId: "k1", machineId: "m1", userId: "u1", publicKeyThumbprint: "t1" }
        }
        if (args[0] === "--owner-managed-cutover-begin") {
          throw new Error("lost Begin reply after kernel closed admission")
        }
        if (args[0] === "--owner-managed-cutover-abort") {
          return { ready: true, blockers: [], state: { admissionClosed: false } }
        }
        throw new Error(`unexpected command: ${args.join(" ")}`)
      },
    }),
    /lost Begin reply/,
  )
  assert.deepEqual(commands1, ["--owner-managed-ready", "--owner-managed-cutover-begin", "--owner-managed-cutover-abort"])

  // 2. Failure writing upgrade.json after Verify succeeded must abort barrier and never stop service.
  const h2 = await harness(t); await installLocal(h2.options)
  const nextDir2 = join(h2.dir, "next-2"); await mkdir(nextDir2)
  const next2 = await setupFixture(nextDir2, { version: "0.5.1", keys: h2.f.keys }); await h2.serve(next2)
  // Pre-create a conflicting directory at upgrade.json AFTER recoverUpgrade runs? Even simpler:
  // make upgrade.json fail wx by creating an existing file during verify()!
  const commands2 = []
  const stops2 = []
  await assert.rejects(
    installLocal({
      ...h2.options,
      version: next2.version,
      action: "upgrade",
      serviceManager: async args => {
        if (args[0] === "disable") stops2.push(args)
        return h2.options.serviceManager(args)
      },
      kernelCommand: async args => {
        commands2.push(args[0])
        if (args[0] === "--owner-managed-ready") {
          return { connected: true, appTabCutoverBarrier: true, kernelId: "k2", machineId: "m2", userId: "u2", publicKeyThumbprint: "t2" }
        }
        if (args[0] === "--owner-managed-cutover-begin") {
          return { ready: true, blockers: [], state: { admissionClosed: true } }
        }
        if (args[0] === "--owner-managed-cutover-verify") {
          // Simulate concurrent journal creation / write conflict after Verify passed.
          await writeFile(join(h2.root, "upgrade.json"), "{}\n", { mode: 0o600 })
          return { ready: true, blockers: [], state: { admissionClosed: true } }
        }
        if (args[0] === "--owner-managed-cutover-abort") {
          return { ready: true, blockers: [], state: { admissionClosed: false } }
        }
        throw new Error(`unexpected command: ${args.join(" ")}`)
      },
    }),
    /EEXIST/,
  )
  assert.deepEqual(commands2, [
    "--owner-managed-ready",
    "--owner-managed-cutover-begin",
    "--owner-managed-cutover-verify",
    "--owner-managed-cutover-abort",
  ])
  assert.equal(stops2.length, 0, "service must never be stopped when pre-stop journal write fails")

  // 3. Recovery after pre-stop upgrade.json + lease expiry + new dirty edit MUST NOT stop the live
  //    predecessor; it must run a fresh cutover barrier, hold on the new dirty edit, and abort.
  const h3 = await harness(t); await installLocal(h3.options)
  const previous3 = JSON.parse(await readFile(join(h3.root, "install.json")))
  const nextDir3 = join(h3.dir, "next-3"); await mkdir(nextDir3)
  const next3 = await setupFixture(nextDir3, { version: "0.5.2", keys: h3.f.keys }); await h3.serve(next3)
  // Simulate Setup exiting right after writing upgrade.json (before stopping predecessor),
  // followed by lease expiry and the owner making a new dirty edit on the live predecessor.
  await writeFile(join(h3.root, "upgrade.json"), JSON.stringify({ previous: previous3, target: next3.digest }), { mode: 0o600 })
  const stops3 = []
  const commands3 = []
  await assert.rejects(
    installLocal({
      ...h3.options,
      version: next3.version,
      action: "upgrade",
      serviceManager: async args => {
        if (args[0] === "show" && args.includes("--property=ActiveState")) {
          return "LoadState=loaded\nActiveState=active\n"
        }
        if (args[0] === "disable") stops3.push(args)
        return h3.options.serviceManager(args)
      },
      kernelCommand: async args => {
        commands3.push(args[0])
        if (args[0] === "--owner-managed-ready") {
          return { connected: true, appTabCutoverBarrier: true, kernelId: "k3", machineId: "m3", userId: "u3", publicKeyThumbprint: "t3" }
        }
        if (args[0] === "--owner-managed-cutover-begin") {
          return { ready: false, blockers: [{ kind: "dirty_tab", message: "new dirty edit after lease expiry" }], state: { admissionClosed: true, operationId: args[1] ?? "op-rec-1" } }
        }
        if (args[0] === "--owner-managed-cutover-verify") {
          return { ready: false, blockers: [{ kind: "dirty_tab", message: "new dirty edit after lease expiry" }], state: { admissionClosed: true, operationId: args[1] ?? "op-rec-1" } }
        }
        if (args[0] === "--owner-managed-cutover-abort") {
          return { ready: true, blockers: [], state: { admissionClosed: false, operationId: args[1] ?? "op-rec-1" } }
        }
        throw new Error(`unexpected command: ${args.join(" ")}`)
      },
    }),
    /new dirty edit after lease expiry/,
  )
  assert.equal(stops3.length, 0, "recovery of pre-stop journal MUST NOT stop live predecessor without a fresh verified fence")
  assert.deepEqual(commands3, [
    "--owner-managed-ready",
    "--owner-managed-cutover-begin",
    "--owner-managed-cutover-verify",
    "--owner-managed-cutover-abort",
  ])

  // 4. Verify returning ready=true with admissionClosed=false MUST be refused and aborted without stopping host.
  const stops4 = []
  const commands4 = []
  await assert.rejects(
    installLocal({
      ...h3.options,
      version: next3.version,
      action: "upgrade",
      serviceManager: async args => {
        if (args[0] === "disable") stops4.push(args)
        return h3.options.serviceManager(args)
      },
      kernelCommand: async args => {
        commands4.push(args[0])
        if (args[0] === "--owner-managed-ready") {
          return { connected: true, appTabCutoverBarrier: true, kernelId: "k3", machineId: "m3", userId: "u3", publicKeyThumbprint: "t3" }
        }
        if (args[0] === "--owner-managed-cutover-begin") {
          return { ready: true, blockers: [], state: { admissionClosed: true, operationId: args[1] ?? "op-rec-2" } }
        }
        if (args[0] === "--owner-managed-cutover-verify") {
          return { ready: true, blockers: [], state: { admissionClosed: false, operationId: args[1] ?? "op-rec-2" } }
        }
        if (args[0] === "--owner-managed-cutover-abort") {
          return { ready: true, blockers: [], state: { admissionClosed: false, operationId: args[1] ?? "op-rec-2" } }
        }
        throw new Error(`unexpected command: ${args.join(" ")}`)
      },
    }),
    /cutover barrier held upgrade/i,
  )
  assert.equal(stops4.length, 0, "Setup must refuse to stop host when Verify reports admissionClosed=false")
  assert.deepEqual(commands4, [
    "--owner-managed-ready",
    "--owner-managed-cutover-begin",
    "--owner-managed-cutover-verify",
    "--owner-managed-cutover-abort",
  ])
})

test("MP-07/MP-11 Setup protects dirty candidate Tabs on interrupted and synchronous rollback and carries operationId + handoffToken", async t => {
  // 1. Interruption after candidate start (current -> candidate, upgrade.json still present, service active)
  //    with a dirty candidate Tab: next Setup repair/upgrade MUST acquire a fresh fence on the running
  //    candidate, HOLD without stopping it, keep current -> candidate and upgrade.json intact, and only
  //    roll back once the candidate Tab is clean.
  const h = await harness(t); await installLocal(h.options)
  const previous = JSON.parse(await readFile(join(h.root, "install.json")))
  const nextDir = join(h.dir, "cand"); await mkdir(nextDir)
  const next = await setupFixture(nextDir, { version: "0.6.0", keys: h.f.keys }); await h.serve(next)
  await cp(next.bundle, join(h.root, "releases", next.digest.slice(7)), { recursive: true })
  await rm(join(h.root, "current"))
  await symlink(`releases/${next.digest.slice(7)}`, join(h.root, "current"))
  await writeFile(join(h.root, "upgrade.json"), JSON.stringify({ previous, target: next.digest }), { mode: 0o600 })

  let serviceActive = true
  const candidateStops = []
  const seenCalls = []
  let candidateDirty = true
  const candidateServiceManager = async args => {
    if (args[0] === "show" && args.includes("--property=ActiveState")) {
      return `LoadState=loaded\nActiveState=${serviceActive ? "active" : "inactive"}\n`
    }
    if (args[0] === "disable") {
      candidateStops.push(args)
      serviceActive = false
    }
    if (args[0] === "enable") {
      serviceActive = true
    }
    return h.options.serviceManager(args)
  }
  const candidateKernelCommand = async args => {
    seenCalls.push([...args])
    const op = args[1]
    if (args[0] === "--owner-managed-cutover-begin") {
      assert.match(op, /^cutover-op-[a-f0-9]{16}$/, "Setup must pass a generated operationId to Begin")
      return { ready: !candidateDirty, blockers: candidateDirty ? [{ kind: "dirty_tab", message: "dirty candidate sheet" }] : [], state: { admissionClosed: true, operationId: op } }
    }
    if (args[0] === "--owner-managed-cutover-verify") {
      return {
        ready: !candidateDirty,
        blockers: candidateDirty ? [{ kind: "dirty_tab", message: "dirty candidate sheet" }] : [],
        state: { admissionClosed: true, operationId: op, ...(candidateDirty ? {} : { handoffToken: `handoff-${op}` }) },
      }
    }
    if (args[0] === "--owner-managed-cutover-commit-stop") {
      return { ready: !candidateDirty, blockers: [], state: { committed: !candidateDirty, admissionClosed: true, operationId: op } }
    }
    if (args[0] === "--owner-managed-cutover-abort") {
      return { ready: true, blockers: [], state: { admissionClosed: false, operationId: op } }
    }
    return { connected: true, appTabCutoverBarrier: true }
  }

  await assert.rejects(
    installLocal({ ...h.options, action: "repair", serviceManager: candidateServiceManager, kernelCommand: candidateKernelCommand }),
    /dirty candidate sheet/,
  )
  assert.equal(candidateStops.length, 0, "interrupted candidate recovery MUST NOT stop a running candidate with a dirty Tab")
  assert.equal(serviceActive, true)
  assert.equal(await readlink(join(h.root, "current")), `releases/${next.digest.slice(7)}`)
  assert.ok(await readFile(join(h.root, "upgrade.json"), "utf8"), "upgrade.json must remain when rollback holds")
  // Verify same operationId was carried across Begin, Verify, and Abort.
  const [beginCall, verifyCall, abortCall] = seenCalls
  assert.equal(beginCall[0], "--owner-managed-cutover-begin")
  assert.equal(verifyCall[0], "--owner-managed-cutover-verify")
  assert.equal(abortCall[0], "--owner-managed-cutover-abort")
  assert.equal(verifyCall[1], beginCall[1])
  assert.equal(abortCall[1], beginCall[1])

  // Once the dirty candidate Tab is saved/resolved, repair fences the candidate cleanly and rolls back.
  candidateDirty = false
  seenCalls.length = 0
  const repaired = await installLocal({ ...h.options, action: "repair", serviceManager: candidateServiceManager, kernelCommand: candidateKernelCommand })
  assert.equal(repaired.releaseDigest, previous.releaseDigest)
  assert.equal(candidateStops.length, 1)
  assert.equal(await readlink(join(h.root, "current")), `releases/${previous.releaseDigest.slice(7)}`)

  // 2. Synchronous rollback after candidate starts (enable --now -> active) when candidate fails identity
  //    check AND holds a dirty candidate Tab: rollback MUST fence the candidate and HOLD without stopping it.
  const h2 = await harness(t); await installLocal(h2.options)
  const nextDir2 = join(h2.dir, "cand-2"); await mkdir(nextDir2)
  const next2 = await setupFixture(nextDir2, { version: "0.6.1", keys: h2.f.keys }); await h2.serve(next2)
  let active2 = true
  let candidateUp = false
  const stops2 = []
  let readyStep = 0
  await assert.rejects(
    installLocal({
      ...h2.options,
      version: next2.version,
      action: "upgrade",
      serviceManager: async args => {
        if (args[0] === "show" && args.includes("--property=ActiveState")) {
          return `LoadState=loaded\nActiveState=${active2 ? "active" : "inactive"}\n`
        }
        if (args[0] === "disable") {
          stops2.push({ candidateUp, args })
          active2 = false
        }
        if (args[0] === "enable") {
          active2 = true
          candidateUp = true
        }
        return h2.options.serviceManager(args)
      },
      kernelCommand: async args => {
        const op = args[1]
        if (args[0] === "--owner-managed-ready") {
          if (++readyStep === 1) return { connected: true, appTabCutoverBarrier: true, kernelId: "k", machineId: "m", userId: "u", publicKeyThumbprint: "p" }
          // Candidate booted and started serving Apps, but fails pin check to trigger synchronous rollback.
          return { connected: true, appTabCutoverBarrier: true, kernelId: "different-k", machineId: "m", userId: "u", publicKeyThumbprint: "p" }
        }
        if (args[0] === "--owner-managed-cutover-begin") {
          return { ready: !candidateUp, blockers: candidateUp ? [{ kind: "dirty_tab", message: "dirty tab on started candidate" }] : [], state: { admissionClosed: true, operationId: op } }
        }
        if (args[0] === "--owner-managed-cutover-verify") {
          return { ready: !candidateUp, blockers: candidateUp ? [{ kind: "dirty_tab", message: "dirty tab on started candidate" }] : [], state: { admissionClosed: true, operationId: op, ...(candidateUp ? {} : { handoffToken: `handoff-${op}` }) } }
        }
        if (args[0] === "--owner-managed-cutover-commit-stop") {
          return { ready: !candidateUp, blockers: [], state: { committed: !candidateUp, admissionClosed: true, operationId: op } }
        }
        if (args[0] === "--owner-managed-cutover-abort") {
          return { ready: true, blockers: [], state: { admissionClosed: false, operationId: op } }
        }
        throw new Error(`unexpected command: ${args.join(" ")}`)
      },
    }),
    /dirty tab on started candidate/,
  )
  assert.equal(stops2.filter(s => s.candidateUp).length, 0, "synchronous rollback must NOT stop a running candidate with a dirty Tab")
  assert.equal(active2, true)
  assert.equal(await readlink(join(h2.root, "current")), `releases/${next2.digest.slice(7)}`)

  // 3. CommitStop refused after Verify carries BOTH operationId and handoffToken to Abort and removes upgrade.json.
  const h3 = await harness(t); await installLocal(h3.options)
  const nextDir3 = join(h3.dir, "cand-3"); await mkdir(nextDir3)
  const next3 = await setupFixture(nextDir3, { version: "0.6.2", keys: h3.f.keys }); await h3.serve(next3)
  const calls3 = []
  const stops3 = []
  await assert.rejects(
    installLocal({
      ...h3.options,
      version: next3.version,
      action: "upgrade",
      serviceManager: async args => {
        if (args[0] === "disable") stops3.push(args)
        return h3.options.serviceManager(args)
      },
      kernelCommand: async args => {
        calls3.push([...args])
        const op = args[1]
        if (args[0] === "--owner-managed-ready") return { connected: true, appTabCutoverBarrier: true, kernelId: "k", machineId: "m", userId: "u", publicKeyThumbprint: "p" }
        if (args[0] === "--owner-managed-cutover-begin") return { ready: true, blockers: [], state: { admissionClosed: true, operationId: op } }
        if (args[0] === "--owner-managed-cutover-verify") return { ready: true, blockers: [], state: { admissionClosed: true, operationId: op, handoffToken: `handoff-${op}` } }
        if (args[0] === "--owner-managed-cutover-commit-stop") return { ready: false, blockers: [{ kind: "cutover_lease_lost", message: "commit_stop refused: fence expired" }], state: { committed: false, admissionClosed: false, operationId: op } }
        if (args[0] === "--owner-managed-cutover-abort") return { ready: true, blockers: [], state: { admissionClosed: false, operationId: op } }
        throw new Error(`unexpected command: ${args.join(" ")}`)
      },
    }),
    /commit_stop refused: fence expired/,
  )
  assert.equal(stops3.length, 0, "serviceManager disable --now must NOT run if commitStop refuses shutdown")
  const abortCall3 = calls3.find(c => c[0] === "--owner-managed-cutover-abort")
  const beginCall3 = calls3.find(c => c[0] === "--owner-managed-cutover-begin")
  assert.ok(abortCall3, "Abort must run when commitStop fails after Verify")
  assert.equal(abortCall3[1], beginCall3[1], "Abort must carry Begin's operationId")
  assert.equal(abortCall3[2], `handoff-${beginCall3[1]}`, "Post-Verify Abort must carry Verify's handoffToken")

  // 4. Pause past lease expiry after Verify (with a fresh edit arriving before stop):
  //    Setup must re-verify at the shutdown boundary, see the expired fence / fresh edit,
  //    refuse to invoke commitStop or service stop, and clean up upgrade.json + abort cleanly.
  const h4 = await harness(t); await installLocal(h4.options)
  const nextDir4 = join(h4.dir, "cand-4"); await mkdir(nextDir4)
  const next4 = await setupFixture(nextDir4, { version: "0.6.3", keys: h4.f.keys }); await h4.serve(next4)
  const stops4 = []
  let verifyCount4 = 0
  await assert.rejects(
    installLocal({
      ...h4.options,
      version: next4.version,
      action: "upgrade",
      serviceManager: async args => {
        if (args[0] === "disable") stops4.push(args)
        return h4.options.serviceManager(args)
      },
      kernelCommand: async args => {
        const op = args[1]
        if (args[0] === "--owner-managed-ready") {
          return { connected: true, appTabCutoverBarrier: true, kernelId: "k", machineId: "m", userId: "u", publicKeyThumbprint: "p" }
        }
        if (args[0] === "--owner-managed-cutover-begin") {
          return { ready: true, blockers: [], state: { admissionClosed: true, operationId: op } }
        }
        if (args[0] === "--owner-managed-cutover-verify") {
          verifyCount4 += 1
          if (verifyCount4 === 1) {
            await new Promise(r => setTimeout(r, 30))
            return { ready: true, blockers: [], state: { admissionClosed: true, operationId: op, handoffToken: `handoff-${op}`, leaseRemainingMs: 15 } }
          }
          return {
            ready: false,
            blockers: [{ kind: "dirty_tab", message: "fresh edit after lease expiry before stop" }],
            state: { admissionClosed: false, operationId: op },
          }
        }
        if (args[0] === "--owner-managed-cutover-abort") {
          return { ready: true, blockers: [], state: { admissionClosed: false, operationId: op } }
        }
        throw new Error(`unexpected command: ${args.join(" ")}`)
      },
    }),
    /fresh edit after lease expiry before stop/,
  )
  assert.equal(verifyCount4, 2, "Setup must re-verify at the shutdown boundary when lease window elapsed")
  assert.equal(stops4.length, 0, "Setup must NEVER call service stop after lease expiry + fresh edit")
  await assert.rejects(lstat(join(h4.root, "upgrade.json")), { code: "ENOENT" })

  // 5. macOS launchdManager: (a) commitStop consumes the verified fence BEFORE launchctl print delays
  //    so edits cannot reopen during service-manager latency; (b) if bootout stops the predecessor and
  //    launchctl disable then rejects, upgrade.json MUST remain on disk so retry recovers cleanly!
  const h5 = await harness(t, { platform: "darwin-arm64" })
  const plist5 = join(h5.home, "Library/LaunchAgents/com.chariox.kernel.local.plist")
  let loaded5 = true
  let failLaunchctlDisable = true
  const timeline5 = []
  const macMgr5 = launchdManager(h5.home, "local", async (_program, args) => {
    if (args[0] === "print" && args[1].includes("com.chariox.kernel.local")) {
      timeline5.push("launchctl-print")
      await new Promise(r => setTimeout(r, 25))
      if (!loaded5) throw new Error("not loaded")
      return `path = ${plist5}\n`
    }
    if (args[0] === "print") return "domain ok\n"
    if (args[0] === "print-disabled") return '"com.chariox.kernel.local" => false\n'
    if (args[0] === "bootout") {
      timeline5.push("launchctl-bootout")
      loaded5 = false
      return ""
    }
    if (args[0] === "disable") {
      timeline5.push("launchctl-disable")
      if (failLaunchctlDisable) throw new Error("launchctl disable failed after bootout")
      return ""
    }
    if (args[0] === "bootstrap") {
      timeline5.push("launchctl-bootstrap")
      loaded5 = true
      return ""
    }
    return ""
  })
  loaded5 = false
  await installLocal({ ...h5.options, serviceManager: macMgr5 })
  loaded5 = true
  const nextDir5 = join(h5.dir, "cand-5"); await mkdir(nextDir5)
  const next5 = await setupFixture(nextDir5, { version: "0.6.4", keys: h5.f.keys, platform: "darwin-arm64" }); await h5.serve(next5)
  timeline5.length = 0
  await assert.rejects(
    installLocal({
      ...h5.options,
      version: next5.version,
      action: "upgrade",
      serviceManager: macMgr5,
      kernelCommand: async args => {
        const op = args[1]
        if (args[0] === "--owner-managed-ready") return { connected: true, appTabCutoverBarrier: true, kernelId: "k5", machineId: "m5", userId: "u5", publicKeyThumbprint: "p5" }
        if (args[0] === "--owner-managed-cutover-begin") { timeline5.push("begin"); return { ready: true, blockers: [], state: { admissionClosed: true, operationId: op } } }
        if (args[0] === "--owner-managed-cutover-verify") { timeline5.push("verify"); return { ready: true, blockers: [], state: { admissionClosed: true, operationId: op, handoffToken: `handoff-${op}`, leaseRemainingMs: 15 } } }
        if (args[0] === "--owner-managed-cutover-commit-stop") { timeline5.push("commit-stop"); return { ready: true, blockers: [], state: { committed: true, admissionClosed: true, operationId: op } } }
        if (args[0] === "--owner-managed-cutover-abort") { timeline5.push("abort"); return { ready: true, blockers: [], state: { admissionClosed: false, operationId: op } } }
        throw new Error(`unexpected command: ${args.join(" ")}`)
      },
    }),
    /launchctl disable failed after bootout/,
  )
  assert.ok(timeline5.indexOf("commit-stop") < timeline5.indexOf("launchctl-bootout"), "commitStop must consume the verified fence BEFORE launchd print/bootout runs")
  assert.equal(loaded5, false, "bootout actually stopped the predecessor before launchctl disable failed")
  assert.ok(await readFile(join(h5.root, "upgrade.json"), "utf8"), "upgrade.json MUST remain on disk once stop was dispatched so retry can recover")

  // Retrying Setup repair recovers the retained journal and restores the predecessor service cleanly!
  failLaunchctlDisable = false
  const recovered5 = await installLocal({ ...h5.options, action: "repair", serviceManager: macMgr5 })
  assert.equal(recovered5.releaseDigest, h5.f.digest)
  assert.equal(loaded5, true, "journal recovery must restore the predecessor after a partial stop failure")
  await assert.rejects(lstat(join(h5.root, "upgrade.json")), { code: "ENOENT" })

  // 6. Real process-boundary stdout capture budget (apps/setup/machine/remote.mjs 8,192-byte cap):
  //    Bounded Setup cutover summary for 200 clean Tabs + 128 saveReceipts succeeds through command(..., true),
  //    whereas an unbounded raw inventory would overflow the 8,192-byte capture limit.
  const boundedOutput = await command(
    process.execPath,
    ["-e", `
      const rawTabs = Array.from({ length: 200 }, (_, i) => ({ id: "tab:t-" + i, origin: "https://app.clean-" + i + ".invalid", dirty: false }));
      const rawReceipts = Array.from({ length: 128 }, (_, i) => ({ saveReceiptId: "ctrl-save:t-" + i, sha256: "a".repeat(64) }));
      const summary = {
        ready: true,
        blockerCount: 0,
        blockers: [],
        state: {
          action: "verify",
          operationId: "cutover-op-large",
          handoffToken: "cutover-handoff-large",
          leaseRemainingMs: 299000,
          admissionClosed: true,
          hostCount: 1,
          saveReceiptCount: rawReceipts.length,
        },
      };
      if (JSON.stringify({ liveTabs: rawTabs, saveReceipts: rawReceipts }).length <= 8192) process.exit(2);
      process.stdout.write(JSON.stringify(summary));
    `],
    true,
  )
  const parsedBounded = JSON.parse(boundedOutput)
  assert.equal(parsedBounded.ready, true)
  assert.equal(parsedBounded.state.saveReceiptCount, 128)
  assert.ok(boundedOutput.length < 4096, `Setup summary must stay well below 8,192 bytes (got ${boundedOutput.length})`)

  // 6b. Blocked response whose raw profile blocker carries a 12 KiB LocalStorage key in itemId:
  //     once bounded by summarize_cutover_response_for_setup (<= 6 KiB), Setup's 8,192-byte
  //     subprocess capture parses it cleanly into an actionable hold error (never overflow/JSON error).
  const boundedBlockedRaw = await command(
    process.execPath,
    ["-e", `
      const longItemId = "profile-draft:localstorage:inst-a:chariox.draft." + "k".repeat(12000);
      if (JSON.stringify({ ready: false, blockers: [{ kind: "dirty_profile_draft", itemId: longItemId }] }).length <= 8192) process.exit(2);
      const bounded = {
        ready: false,
        blockerCount: 1,
        blockers: [{
          kind: "dirty_profile_draft",
          scope: "profile:abc123",
          itemId: longItemId.slice(0, 157) + "...",
          message: "Dirty predecessor profile draft",
        }],
        state: { action: "verify", operationId: "cutover-op-long-key", admissionClosed: true, hostCount: 1, saveReceiptCount: 0 },
      };
      process.stdout.write(JSON.stringify(bounded));
    `],
    true,
  )
  const parsedBlocked = JSON.parse(boundedBlockedRaw)
  assert.equal(parsedBlocked.ready, false)
  assert.equal(parsedBlocked.blockers[0].kind, "dirty_profile_draft")
  assert.ok(boundedBlockedRaw.length < 6144, `Bounded blocked summary must fit comfortably under 8,192 bytes (got ${boundedBlockedRaw.length})`)
  const h6b = await harness(t); await installLocal(h6b.options)
  const nextDir6b = join(h6b.dir, "cand-6b"); await mkdir(nextDir6b)
  const next6b = await setupFixture(nextDir6b, { version: "0.6.4", keys: h6b.f.keys }); await h6b.serve(next6b)
  await assert.rejects(
    installLocal({
      ...h6b.options,
      version: next6b.version,
      action: "upgrade",
      kernelCommand: async args => {
        if (args[0] === "--owner-managed-ready") {
          return { connected: true, appTabCutoverBarrier: true, kernelId: "k6b", machineId: "m6b", userId: "u6b", publicKeyThumbprint: "p6b" }
        }
        if (args[0] === "--owner-managed-cutover-begin") {
          return { ready: false, blockers: parsedBlocked.blockers, state: { action: "begin", operationId: args[1], admissionClosed: true } }
        }
        if (args[0] === "--owner-managed-cutover-verify") {
          return parsedBlocked
        }
        if (args[0] === "--owner-managed-cutover-abort") {
          return { ready: true, blockers: [], state: { action: "abort", operationId: args[1], admissionClosed: false } }
        }
        throw new Error(`unexpected command: ${args.join(" ")}`)
      },
    }),
    /App Tab cutover barrier held .*Dirty predecessor profile draft/,
  )

  // 6c. Multi-batch resumable Begin capture + Verify phase transition + CommitStop (Review 6162853918 Finding 2):
  //     64 Rooms with 30s batches: Begin capture advances 57 -> 60, then Verify phase restarts at 8
  //     and advances 8 -> 16 -> 24 -> 32 -> 40 -> 48 -> 56 over +210s (> 150s stall threshold) while
  //     still below capture's 60 high-water mark! Setup MUST reset stall tracking on phase change and
  //     complete cleanly; a genuine stall within the same phase (> 150s without progress) MUST abort!
  const h6c = await harness(t); await installLocal(h6c.options)
  const nextDir6c = join(h6c.dir, "cand-6c"); await mkdir(nextDir6c)
  const next6c = await setupFixture(nextDir6c, { version: "0.6.5", keys: h6c.f.keys }); await h6c.serve(next6c)
  let verifyPolls6c = 0
  let commitPolls6c = 0
  let fakeNow6c = 1_000_000
  const origPerfNow6c = performance.now.bind(performance)
  performance.now = () => fakeNow6c
  let upgraded6c
  try {
    upgraded6c = await installLocal({
      ...h6c.options,
      version: next6c.version,
      action: "upgrade",
      kernelCommand: async args => {
        const op = args[1]
        if (args[0] === "--owner-managed-ready") {
          return { connected: true, appTabCutoverBarrier: true, kernelId: "k6c", machineId: "m6c", userId: "u6c", publicKeyThumbprint: "p6c" }
        }
        if (args[0] === "--owner-managed-cutover-begin") {
          return {
            ready: false,
            blockers: [{ kind: "cutover_capture_in_progress", message: "Cutover capture in progress (57/64 hosts completed)" }],
            state: { action: "begin", phase: "capture", operationId: op, admissionClosed: true, inProgress: true, completedHosts: 57, totalHosts: 64 },
          }
        }
        if (args[0] === "--owner-managed-cutover-verify") {
          verifyPolls6c += 1
          fakeNow6c += 30_000
          if (verifyPolls6c === 1) {
            return {
              ready: false,
              blockers: [{ kind: "cutover_capture_in_progress", message: "Cutover capture in progress (60/64 hosts completed)" }],
              state: { action: "verify", phase: "capture", operationId: op, admissionClosed: true, inProgress: true, completedHosts: 60, totalHosts: 64 },
            }
          }
          // Verify phase starts over at 8/64 and advances by 8 every 30s (taking 210s > 150s stall cap while still < 60!).
          if (verifyPolls6c <= 8) {
            const done = (verifyPolls6c - 1) * 8
            return {
              ready: false,
              blockers: [{ kind: "cutover_verify_in_progress", message: `Cutover verification in progress (${done}/64 hosts completed)` }],
              state: { action: "verify", phase: "verify", operationId: op, admissionClosed: true, inProgress: true, completedHosts: done, totalHosts: 64 },
            }
          }
          return {
            ready: true,
            blockers: [],
            state: { action: "verify", operationId: op, admissionClosed: true, handoffToken: `handoff-${op}`, leaseRemainingMs: 290_000 },
          }
        }
        if (args[0] === "--owner-managed-cutover-commit-stop") {
          commitPolls6c += 1
          if (commitPolls6c === 1) {
            return {
              ready: false,
              blockers: [{ kind: "cutover_commit_stop_in_progress", message: "Cutover shutdown verification in progress (32/64 hosts completed)" }],
              state: { action: "commit_stop", phase: "commit_stop", operationId: op, committed: false, admissionClosed: true, inProgress: true, completedHosts: 32, totalHosts: 64 },
            }
          }
          return { ready: true, blockers: [], state: { action: "commit_stop", operationId: op, committed: true, admissionClosed: true } }
        }
        throw new Error(`unexpected command: ${args.join(" ")}`)
      },
    })
  } finally {
    performance.now = origPerfNow6c
  }
  assert.equal(upgraded6c.releaseDigest, next6c.digest)
  assert.equal(verifyPolls6c, 9, "Setup must reset stall counter on capture->verify transition and finish all 64-room batches")
  assert.equal(commitPolls6c, 2, "Setup must poll CommitStop across multi-batch inProgress responses until shutdown commits")

  // 6d. Same-phase stall (> 150s with no completedHosts advance) MUST still abort cleanly!
  const h6d = await harness(t); await installLocal(h6d.options)
  const nextDir6d = join(h6d.dir, "cand-6d"); await mkdir(nextDir6d)
  const next6d = await setupFixture(nextDir6d, { version: "0.6.5", keys: h6d.f.keys }); await h6d.serve(next6d)
  let aborted6d = false
  let fakeNow6d = 2_000_000
  performance.now = () => fakeNow6d
  try {
    await assert.rejects(
      installLocal({
        ...h6d.options,
        version: next6d.version,
        action: "upgrade",
        kernelCommand: async args => {
          const op = args[1]
          if (args[0] === "--owner-managed-ready") {
            return { connected: true, appTabCutoverBarrier: true, kernelId: "k6d", machineId: "m6d", userId: "u6d", publicKeyThumbprint: "p6d" }
          }
          if (args[0] === "--owner-managed-cutover-begin") {
            return {
              ready: false,
              blockers: [{ kind: "cutover_capture_in_progress", message: "capture 10/64" }],
              state: { action: "begin", phase: "capture", operationId: op, admissionClosed: true, inProgress: true, completedHosts: 10, totalHosts: 64 },
            }
          }
          if (args[0] === "--owner-managed-cutover-verify") {
            fakeNow6d += 40_000
            return {
              ready: false,
              blockers: [{ kind: "cutover_verify_in_progress", message: "verify stuck at 16/64" }],
              state: { action: "verify", phase: "verify", operationId: op, admissionClosed: true, inProgress: true, completedHosts: 16, totalHosts: 64 },
            }
          }
          if (args[0] === "--owner-managed-cutover-abort") {
            aborted6d = true
            return { ready: true, blockers: [], state: { admissionClosed: false, operationId: op } }
          }
          throw new Error(`unexpected command: ${args.join(" ")}`)
        },
      }),
      /timed out waiting for multi-host capture progress/i,
    )
  } finally {
    performance.now = origPerfNow6c
  }
  assert.equal(aborted6d, true, "same-phase stall past 150s must abort cutover barrier cleanly")

  // 7. Lost CommitStop reply / CLI timeout after kernel accepted CommitStop and exited 0:
  //    Under macOS launchd (KeepAlive SuccessfulExit=false), the job stays LOADED with NO running
  //    process (`state = not running`, `last exit code = 0`). Setup MUST:
  //    - retain upgrade.json on disk,
  //    - recognize loaded-but-not-running as ActiveState=inactive (NOT active!),
  //    - recover cleanly on BOTH `repair` and `upgrade` by re-bootstrapping the stopped predecessor
  //      BEFORE clearing upgrade.json, without attempting to attest/fence the exited process.
  for (const recoveryAction of ["repair", "upgrade"]) {
    const h7 = await harness(t, { platform: "darwin-arm64" })
    const plist7 = join(h7.home, "Library/LaunchAgents/com.chariox.kernel.local.plist")
    let loaded7 = false
    let running7 = false
    const macMgr7 = launchdManager(h7.home, "local", async (_program, args) => {
      if (args[0] === "print" && args[1].includes("com.chariox.kernel.local")) {
        if (!loaded7) throw new Error("not loaded")
        return running7
          ? `\tpath = ${plist7}\n\tstate = running\n\tpid = 4242\n`
          : `\tpath = ${plist7}\n\tstate = not running\n\tlast exit code = 0\n`
      }
      if (args[0] === "print") return "domain ok\n"
      if (args[0] === "print-disabled") return '"com.chariox.kernel.local" => false\n'
      if (args[0] === "bootout") { loaded7 = false; running7 = false; return "" }
      if (args[0] === "bootstrap") { loaded7 = true; running7 = true; return "" }
      if (args[0] === "kickstart") { running7 = true; return "" }
      return ""
    })
    await installLocal({ ...h7.options, serviceManager: macMgr7 })
    loaded7 = true
    running7 = true
    const nextDir7 = join(h7.dir, `cand-7-${recoveryAction}`); await mkdir(nextDir7)
    const next7 = await setupFixture(nextDir7, { version: "0.6.5", keys: h7.f.keys, platform: "darwin-arm64" }); await h7.serve(next7)
    await assert.rejects(
      installLocal({
        ...h7.options,
        version: next7.version,
        action: "upgrade",
        serviceManager: macMgr7,
        kernelCommand: async args => {
          const op = args[1]
          if (args[0] === "--owner-managed-ready") return { connected: true, appTabCutoverBarrier: true, kernelId: "k7", machineId: "m7", userId: "u7", publicKeyThumbprint: "p7" }
          if (args[0] === "--owner-managed-cutover-begin") return { ready: true, blockers: [], state: { admissionClosed: true, operationId: op } }
          if (args[0] === "--owner-managed-cutover-verify") return { ready: true, blockers: [], state: { admissionClosed: true, operationId: op, handoffToken: `handoff-${op}` } }
          if (args[0] === "--owner-managed-cutover-commit-stop") {
            // Real launchd SuccessfulExit=false behavior: process exits 0, job stays loaded7=true, running7=false!
            running7 = false
            throw new Error("lost CommitStop reply: socket closed on kernel exit")
          }
          if (args[0] === "--owner-managed-cutover-abort") {
            throw new Error("kernel already exited")
          }
          throw new Error(`unexpected command: ${args.join(" ")}`)
        },
      }),
      /lost CommitStop reply/,
    )
    assert.equal(loaded7, true, "launchd SuccessfulExit=false leaves job loaded after clean exit 0")
    assert.equal(running7, false, "predecessor process exited cleanly after accepting CommitStop")
    assert.match(await macMgr7(["show", "com.chariox.kernel.local.plist", "--property=LoadState", "--property=ActiveState"]), /LoadState=loaded[\s\S]*ActiveState=inactive/)
    assert.ok(await readFile(join(h7.root, "upgrade.json"), "utf8"), "upgrade.json MUST be retained when CommitStop reply is lost")

    let calledWhileStopped = false
    const recovered7 = await installLocal({
      ...h7.options,
      ...(recoveryAction === "upgrade" ? { version: next7.version } : {}),
      action: recoveryAction,
      serviceManager: macMgr7,
      kernelCommand: async args => {
        if (!running7) {
          calledWhileStopped = true
          throw new Error(`attempted ${args[0]} while predecessor process was stopped`)
        }
        const op = args[1]
        if (args[0] === "--owner-managed-ready") return { connected: true, appTabCutoverBarrier: true, kernelId: "k7", machineId: "m7", userId: "u7", publicKeyThumbprint: "p7" }
        if (args[0] === "--owner-managed-cutover-begin") return { ready: true, blockers: [], state: { admissionClosed: true, operationId: op } }
        if (args[0] === "--owner-managed-cutover-verify") return { ready: true, blockers: [], state: { admissionClosed: true, operationId: op, handoffToken: `handoff-${op}` } }
        if (args[0] === "--owner-managed-cutover-commit-stop") {
          running7 = false
          return { ready: true, blockers: [], state: { committed: true, admissionClosed: true, operationId: op } }
        }
        throw new Error(`unexpected command: ${args.join(" ")}`)
      },
    })
    assert.equal(calledWhileStopped, false, `${recoveryAction} must restart loaded-but-stopped launchd predecessor before invoking kernel CLI`)
    assert.equal(running7, true, `${recoveryAction} must leave the recovered/upgraded kernel running`)
    assert.equal(recovered7.releaseDigest, recoveryAction === "upgrade" ? next7.digest : h7.f.digest)
    await assert.rejects(lstat(join(h7.root, "upgrade.json")), { code: "ENOENT" })
  }

  // 8. Finding 4: Uncaptured Tab capture failure -> owner holds & confirms discard on that exact
  //    operation -> Setup continues that held operation via `--upgrade --cutover-operation <op>`
  //    (through real runSetup CLI entry point!) without re-running Begin or wiping the bound confirmation.
  await assert.rejects(
    runSetup({ version: "0.3.0", controlPlaneUrl: "http://127.0.0.1:1" }, ["--cutover-operation", "op-1"]),
    /--cutover-operation can only be used with --upgrade/i,
  )
  await assert.rejects(
    runSetup({ version: "0.3.0", controlPlaneUrl: "http://127.0.0.1:1" }, ["--upgrade", "--offline-upgrade", "--cutover-operation", "op-1"]),
    /--cutover-operation cannot be combined with --offline-upgrade/i,
  )
  const h8 = await harness(t); await installLocal(h8.options)
  const nextDir8 = join(h8.dir, "cand-8"); await mkdir(nextDir8)
  const next8 = await setupFixture(nextDir8, { version: "0.6.6", keys: h8.f.keys }); await h8.serve(next8)
  const { AppTabs } = await import("../kernel/slice-linux-docker/docker/browser-controller-apps.mjs")
  const captureDir8 = join(h8.dir, "cutover-recovery-8")
  const events8 = []
  const fakeBrowser8 = (() => {
    const listeners = new Set()
    const connection = {
      subscribe(fn) { listeners.add(fn); return () => listeners.delete(fn) },
      async send(method, params = {}, sessionId) {
        if (method === "Target.createTarget") return { targetId: "t-uncap" }
        if (method === "Target.attachToTarget") return { sessionId: "s-uncap" }
        if (method === "Browser.getWindowForTarget") return { windowId: 1 }
        if (method === "Browser.getWindowBounds") return { bounds: { windowState: "fullscreen" } }
        if (method === "Runtime.evaluate" && String(params.expression).includes("__charioxCutoverProtectOutgoing")) {
          return { result: { value: { ok: false, hookInstalled: true, code: "before_update_failed", message: "producer threw during capture" } } }
        }
        if (method === "Page.navigate") {
          queueMicrotask(() => { for (const fn of listeners) fn({ method: "Page.frameNavigated", sessionId, params: { frame: { id: "f-uncap", loaderId: "doc-uncap-1" } } }) })
          return { frameId: "f-uncap", loaderId: "doc-uncap-1" }
        }
        return { result: { value: true } }
      },
      close() {},
    }
    return {
      async ensureConnection() { return connection },
      async ensureTargetSession() { return "s-uncap" },
      async currentConnection() { return connection },
    }
  })()
  const tabs8 = new AppTabs(fakeBrowser8, { cutover: { recoveryDir: captureDir8 } })
  await tabs8.open({
    origin_label: "broken-editor",
    installation_id: "broken-editor",
    assets: [{ path: "index.html", content_type: "text/html", body_base64: Buffer.from("<p>broken</p>").toString("base64") }],
  })
  let activeHandoff8 = null
  const kernelCommand8 = async args => {
    events8.push([...args])
    const op = args[1]
    if (args[0] === "--owner-managed-ready") {
      return { connected: true, appTabCutoverBarrier: true, kernelId: "k8", machineId: "m8", userId: "u8", publicKeyThumbprint: "p8" }
    }
    if (args[0] === "--owner-managed-cutover-begin") {
      const begun = await tabs8.beginCutover({ operationId: op })
      return { ready: begun.status === "ready", blockers: begun.blockers, state: { admissionClosed: begun.admissionClosed, operationId: op } }
    }
    if (args[0] === "--owner-managed-cutover-verify") {
      const verified = tabs8.verifyCutover({ operationId: op })
      if (verified.ready) activeHandoff8 = activeHandoff8 ?? `handoff-${op}`
      return {
        ready: verified.ready,
        blockers: verified.blockers,
        state: { admissionClosed: verified.admissionClosed, operationId: op, leaseRemainingMs: verified.leaseRemainingMs, ...(verified.ready ? { handoffToken: activeHandoff8 } : {}) },
      }
    }
    if (args[0] === "--owner-managed-cutover-commit-stop") {
      assert.equal(args[2], activeHandoff8)
      return { ready: true, blockers: [], state: { committed: true, admissionClosed: true, operationId: op } }
    }
    if (args[0] === "--owner-managed-cutover-abort") {
      activeHandoff8 = null
      await tabs8.abortCutover({ operationId: op })
      return { ready: true, blockers: [], state: { admissionClosed: false, operationId: op } }
    }
    throw new Error(`unexpected command: ${args.join(" ")}`)
  }
  // Step 8a: Default upgrade without continuation holds on uncaptured_tab and aborts cleanly.
  await assert.rejects(
    runSetup({ ...h8.options, controlPlaneUrl: h8.options.apiUrl, version: next8.version, kernelCommand: kernelCommand8 }, ["--upgrade"]),
    /producer threw during capture/,
  )
  // Step 8b: Owner starts a held operation, inspects the uncaptured Tab, and confirms discard bound to it.
  const heldOp = "owner-held-uncap-1"
  const begun8 = await tabs8.beginCutover({ operationId: heldOp })
  assert.equal(begun8.status, "holding")
  assert.equal(begun8.blockers[0].kind, "uncaptured_tab")
  await tabs8.resolveCutoverItem({
    itemId: begun8.blockers[0].itemId,
    kind: "discarded",
    operationId: heldOp,
    _authenticatedOwner: "owner-8",
    confirmedBy: "owner-8",
    confirmedItemId: begun8.blockers[0].itemId,
    acknowledgeCaptureFailure: true,
    confirmedReason: "owner verified uncaptured tab can be discarded",
  })
  // Step 8c: Setup continues the EXACT held operation via `--upgrade --cutover-operation <op>`
  //          and succeeds without calling Begin (preserving the bound uncaptured discard!).
  events8.length = 0
  await runSetup({ ...h8.options, controlPlaneUrl: h8.options.apiUrl, version: next8.version, kernelCommand: kernelCommand8 }, ["--upgrade", "--cutover-operation", heldOp])
  assert.equal(events8.some(c => c[0] === "--owner-managed-cutover-begin"), false, "continuation must skip Begin so bound uncaptured discard is preserved")
  assert.ok(events8.some(c => c[0] === "--owner-managed-cutover-verify" && c[1] === heldOp))
  assert.ok(events8.some(c => c[0] === "--owner-managed-cutover-commit-stop" && c[1] === heldOp && c[2] === `handoff-${heldOp}`))
  assert.equal(await readlink(join(h8.root, "current")), `releases/${next8.digest.slice(7)}`)

  // Step 8d (Finding 4): Resumed `--cutover-operation` MUST release the fence on BOTH:
  //   (i) pre-stop journal write failure after Verify succeeds (holding handoffToken), AND
  //   (ii) lost Verify reply during continuation (recovering handoffToken via Verify -> Abort).
  const h8d = await harness(t); await installLocal(h8d.options)
  const nextDir8d = join(h8d.dir, "cand-8d"); await mkdir(nextDir8d)
  const next8d = await setupFixture(nextDir8d, { version: "0.6.8", keys: h8d.f.keys }); await h8d.serve(next8d)
  // (i) Pre-stop journal write failure after Verify succeeds on resumed operation:
  //     Place a directory at upgrade.json (wait: recoverUpgrade runs first, so cause writeFile EEXIST
  //     by creating upgrade.json inside a custom serviceManager/verify hook? Even simpler: make
  //     verify return ready=true while a pre-stop commitStop refusal triggers beforeStop failure, OR
  //     make upgrade.json read-only via chmod 0o500 on h8d.root after staging!).
  let fenced8d = true
  let token8d = null
  const calls8d = []
  const resumeOpJournalFail = "owner-resume-journal-fail"
  await assert.rejects(
    runSetup({
      ...h8d.options,
      controlPlaneUrl: h8d.options.apiUrl,
      version: next8d.version,
      kernelCommand: async args => {
        calls8d.push([...args])
        const op = args[1]
        if (args[0] === "--owner-managed-ready") return { connected: true, appTabCutoverBarrier: true, kernelId: "k8d", machineId: "m8d", userId: "u8d", publicKeyThumbprint: "p8d" }
        if (args[0] === "--owner-managed-cutover-verify") {
          token8d = `handoff-${op}`
          // Cause the immediately-following upgrade.json writeFile(..., { flag: "wx" }) to fail with EEXIST!
          await writeFile(join(h8d.root, "upgrade.json"), "{}")
          return { ready: true, blockers: [], state: { admissionClosed: true, operationId: op, handoffToken: token8d, leaseRemainingMs: 250_000 } }
        }
        if (args[0] === "--owner-managed-cutover-abort") {
          assert.equal(args[2], token8d, "resumed failure after Verify must pass its handoffToken to Abort")
          fenced8d = false
          return { ready: true, blockers: [], state: { admissionClosed: false, operationId: op } }
        }
        throw new Error(`unexpected command: ${args.join(" ")}`)
      },
    }, ["--upgrade", "--cutover-operation", resumeOpJournalFail]),
    /EEXIST/,
  )
  await rm(join(h8d.root, "upgrade.json"), { force: true })
  assert.equal(fenced8d, false, "resumed upgrade MUST release the fence when pre-stop journal write fails after Verify")
  assert.ok(calls8d.some(c => c[0] === "--owner-managed-cutover-abort" && c[1] === resumeOpJournalFail && c[2] === `handoff-${resumeOpJournalFail}`))

  // (ii) Lost Verify reply during resumed `--cutover-operation`: Setup recovers handoffToken & releases fence!
  let fenced8e = true
  let token8e = null
  let verify8e = 0
  const calls8e = []
  const resumeOpLostVerify = "owner-resume-lost-verify"
  await assert.rejects(
    runSetup({
      ...h8d.options,
      controlPlaneUrl: h8d.options.apiUrl,
      version: next8d.version,
      kernelCommand: async args => {
        calls8e.push([...args])
        const op = args[1]
        if (args[0] === "--owner-managed-ready") return { connected: true, appTabCutoverBarrier: true, kernelId: "k8d", machineId: "m8d", userId: "u8d", publicKeyThumbprint: "p8d" }
        if (args[0] === "--owner-managed-cutover-verify") {
          verify8e += 1
          token8e = token8e ?? `handoff-${op}`
          if (verify8e === 1) throw new Error("lost Verify reply during continuation")
          return { ready: true, blockers: [], state: { admissionClosed: true, operationId: op, handoffToken: token8e, leaseRemainingMs: 250_000 } }
        }
        if (args[0] === "--owner-managed-cutover-abort") {
          if (token8e && args[2] !== token8e) {
            return { ready: false, blockers: [{ kind: "cutover_stop_handoff_protected", message: "handoffToken required" }], state: { admissionClosed: true, operationId: op } }
          }
          fenced8e = false
          token8e = null
          return { ready: true, blockers: [], state: { admissionClosed: false, operationId: op } }
        }
        throw new Error(`unexpected command: ${args.join(" ")}`)
      },
    }, ["--upgrade", "--cutover-operation", resumeOpLostVerify]),
    /lost Verify reply during continuation/,
  )
  assert.equal(fenced8e, false, "lost Verify reply during continuation MUST recover handoffToken and release the fence")
  assert.deepEqual(
    calls8e.map(c => c[0]),
    [
      "--owner-managed-ready",
      "--owner-managed-cutover-verify",
      "--owner-managed-cutover-abort",
      "--owner-managed-cutover-verify",
      "--owner-managed-cutover-abort",
    ],
  )

  // 9. Finding 5: Lost successful Verify reply through real Setup entry point:
  //    Verify #1 installs handoffToken server-side before the reply is dropped. Setup's Abort
  //    sees cutover_stop_handoff_protected, recovers handoffToken via Verify(op), and cleanly
  //    aborts to reopen admission and page editing without stopping the host.
  const h9 = await harness(t); await installLocal(h9.options)
  const nextDir9 = join(h9.dir, "cand-9"); await mkdir(nextDir9)
  const next9 = await setupFixture(nextDir9, { version: "0.6.7", keys: h9.f.keys }); await h9.serve(next9)
  let fenced9 = false
  let serverToken9 = null
  let verifyAttempts9 = 0
  const calls9 = []
  const stops9 = []
  await assert.rejects(
    runSetup({
      ...h9.options,
      controlPlaneUrl: h9.options.apiUrl,
      version: next9.version,
      serviceManager: async args => {
        if (args[0] === "disable") stops9.push(args)
        return h9.options.serviceManager(args)
      },
      kernelCommand: async args => {
        calls9.push([...args])
        const op = args[1]
        if (args[0] === "--owner-managed-ready") return { connected: true, appTabCutoverBarrier: true, kernelId: "k9", machineId: "m9", userId: "u9", publicKeyThumbprint: "p9" }
        if (args[0] === "--owner-managed-cutover-begin") {
          fenced9 = true
          serverToken9 = null
          return { ready: true, blockers: [], state: { admissionClosed: true, operationId: op } }
        }
        if (args[0] === "--owner-managed-cutover-verify") {
          verifyAttempts9 += 1
          serverToken9 = serverToken9 ?? `handoff-${op}`
          if (verifyAttempts9 === 1) {
            throw new Error("lost Verify reply after server installed handoffToken")
          }
          return { ready: true, blockers: [], state: { admissionClosed: true, operationId: op, handoffToken: serverToken9, leaseRemainingMs: 250_000 } }
        }
        if (args[0] === "--owner-managed-cutover-abort") {
          if (serverToken9 && args[2] !== serverToken9) {
            return { ready: false, blockers: [{ kind: "cutover_stop_handoff_protected", message: "handoffToken required" }], state: { admissionClosed: true, operationId: op } }
          }
          fenced9 = false
          serverToken9 = null
          return { ready: true, blockers: [], state: { admissionClosed: false, operationId: op } }
        }
        throw new Error(`unexpected command: ${args.join(" ")}`)
      },
    }, ["--upgrade"]),
    /lost Verify reply/,
  )
  assert.equal(fenced9, false, "Setup must recover handoffToken after lost Verify reply and release the fence cleanly")
  assert.equal(stops9.length, 0, "lost Verify reply must not stop the host")
  assert.deepEqual(
    calls9.map(c => c[0]),
    [
      "--owner-managed-ready",
      "--owner-managed-cutover-begin",
      "--owner-managed-cutover-verify",
      "--owner-managed-cutover-abort",
      "--owner-managed-cutover-verify",
      "--owner-managed-cutover-abort",
    ],
  )
  await assert.rejects(lstat(join(h9.root, "upgrade.json")), { code: "ENOENT" })

  // 10. Review 6154925563 Finding 4: Interrupted candidate rollback with an uncaptured Tab
  //     carries `--cutover-operation <op>` through `recoverUpgrade` for the running candidate
  //     (preserving its operation-scoped confirmation without starting a replacement Begin),
  //     then consumes that operationId so `upgradeRelease` starts a fresh Begin on the restored
  //     predecessor release.
  const h10 = await harness(t); await installLocal(h10.options)
  const nextDir10 = join(h10.dir, "cand-10"); await mkdir(nextDir10)
  const next10 = await setupFixture(nextDir10, { version: "0.6.8", keys: h10.f.keys }); await h10.serve(next10)
  const prevMarker10 = JSON.parse(await readFile(join(h10.root, "install.json"), "utf8"))
  // Stage and verify candidate release on disk via an interrupted upgrade attempt, then switch
  // `current` to the candidate with `upgrade.json` present to simulate a running candidate rollback.
  let stageAttempts10 = 0
  await assert.rejects(installLocal({
    ...h10.options,
    version: next10.version,
    action: "upgrade",
    kernelCommand: async args => {
      if (args[0] === "--owner-managed-cutover-begin") return { ready: true, blockers: [], state: { admissionClosed: true, operationId: args[1] } }
      if (args[0] === "--owner-managed-cutover-verify") return { ready: true, blockers: [], state: { admissionClosed: true, operationId: args[1], handoffToken: "stage-tok", leaseRemainingMs: 250_000 } }
      if (args[0] === "--owner-managed-cutover-commit-stop") return { ready: true, blockers: [], state: { committed: true, admissionClosed: true, operationId: args[1] } }
      if (args[0] === "--owner-managed-cutover-abort") return { ready: true, blockers: [], state: { admissionClosed: false, operationId: args[1] } }
      if (++stageAttempts10 === 1) return { connected: true, appTabCutoverBarrier: true }
      throw new Error("interrupted candidate readiness")
    },
  }))
  await rm(join(h10.root, "current"))
  await symlink(`releases/${next10.digest.slice(7)}`, join(h10.root, "current"))
  await writeFile(
    join(h10.root, "upgrade.json"),
    JSON.stringify({ previous: prevMarker10, target: next10.digest }),
    { mode: 0o600 },
  )
  // Running candidate holds an uncaptured Tab under `cand-op-held` that the owner resolved.
  const candHeldOp = "cand-op-held"
  let runningRelease10 = "candidate"
  const calls10 = []
  let predOp10 = null
  await runSetup({
    ...h10.options,
    controlPlaneUrl: h10.options.apiUrl,
    version: next10.version,
    serviceManager: async args => {
      if (args[0] === "show") {
        const active = runningRelease10 === "candidate" || runningRelease10 === "predecessor" || runningRelease10 === "candidate-final"
        return `LoadState=loaded\nFragmentPath=\nDropInPaths=\nActiveState=${active ? "active" : "inactive"}\nUnitFileState=enabled\n`
      }
      if (args[0] === "enable" && runningRelease10 === "candidate-stopped") {
        runningRelease10 = "predecessor"
      } else if (args[0] === "disable" && runningRelease10 === "candidate") {
        runningRelease10 = "candidate-stopped"
      } else if (args[0] === "enable" && runningRelease10 === "predecessor-stopped") {
        runningRelease10 = "candidate-final"
      } else if (args[0] === "disable" && runningRelease10 === "predecessor") {
        runningRelease10 = "predecessor-stopped"
      }
      return h10.options.serviceManager(args)
    },
    kernelCommand: async args => {
      calls10.push({ release: runningRelease10, args: [...args] })
      if (args[0] === "--owner-managed-ready") {
        return { connected: true, appTabCutoverBarrier: true, kernelId: "k10", machineId: "m10", userId: "u10", publicKeyThumbprint: "p10" }
      }
      if (runningRelease10 === "candidate") {
        if (args[0] === "--owner-managed-cutover-begin") {
          throw new Error("recoverUpgrade MUST NOT start a replacement Begin when resuming cand-op-held")
        }
        if (args[0] === "--owner-managed-cutover-verify") {
          assert.equal(args[1], candHeldOp, "recoverUpgrade must verify the resumed candidate operationId")
          return { ready: true, blockers: [], state: { admissionClosed: true, operationId: candHeldOp, handoffToken: "cand-handoff-1", leaseRemainingMs: 250_000 } }
        }
        if (args[0] === "--owner-managed-cutover-commit-stop") {
          assert.equal(args[1], candHeldOp)
          assert.equal(args[2], "cand-handoff-1")
          return { ready: true, blockers: [], state: { committed: true, admissionClosed: true, operationId: candHeldOp } }
        }
      }
      if (runningRelease10 === "predecessor") {
        if (args[0] === "--owner-managed-cutover-begin") {
          predOp10 = args[1]
          assert.notEqual(predOp10, candHeldOp, "upgradeRelease must start a fresh operationId after recovery consumed cand-op-held")
          return { ready: true, blockers: [], state: { admissionClosed: true, operationId: predOp10 } }
        }
        if (args[0] === "--owner-managed-cutover-verify") {
          assert.equal(args[1], predOp10)
          return { ready: true, blockers: [], state: { admissionClosed: true, operationId: predOp10, handoffToken: "pred-handoff-1", leaseRemainingMs: 250_000 } }
        }
        if (args[0] === "--owner-managed-cutover-commit-stop") {
          assert.equal(args[1], predOp10)
          assert.equal(args[2], "pred-handoff-1")
          return { ready: true, blockers: [], state: { committed: true, admissionClosed: true, operationId: predOp10 } }
        }
      }
      throw new Error(`unexpected command (${runningRelease10}): ${args.join(" ")}`)
    },
  }, ["--upgrade", "--cutover-operation", candHeldOp])
  const finalMarker10 = JSON.parse(await readFile(join(h10.root, "install.json"), "utf8"))
  assert.equal(finalMarker10.releaseDigest, next10.digest)
  const candCalls10 = calls10.filter(c => c.release === "candidate").map(c => c.args[0])
  assert.deepEqual(candCalls10, ["--owner-managed-cutover-verify", "--owner-managed-cutover-commit-stop"])
  const predCalls10 = calls10.filter(c => c.release === "predecessor").map(c => c.args[0])
  assert.deepEqual(predCalls10, ["--owner-managed-ready", "--owner-managed-cutover-begin", "--owner-managed-cutover-verify", "--owner-managed-cutover-commit-stop"])
  await assert.rejects(lstat(join(h10.root, "upgrade.json")), { code: "ENOENT" })

  // 10b. Review 6155862687 Finding 4: If Setup exits right after CommitStop shut down the
  //      candidate (candidate is now stopped, current still points to candidate, upgrade.json
  //      still on disk), retrying the exact same `--upgrade --cutover-operation <candOp>` command
  //      restores the predecessor via the stopped-service branch AND clears the dead candidate's
  //      continuation so `upgradeRelease` starts a fresh Begin on the restored predecessor.
  const h10b = await harness(t); await installLocal(h10b.options)
  const nextDir10b = join(h10b.dir, "cand-10b"); await mkdir(nextDir10b)
  const next10b = await setupFixture(nextDir10b, { version: "0.6.9", keys: h10b.f.keys }); await h10b.serve(next10b)
  const prevMarker10b = JSON.parse(await readFile(join(h10b.root, "install.json"), "utf8"))
  let stageAttempts10b = 0
  await assert.rejects(installLocal({
    ...h10b.options,
    version: next10b.version,
    action: "upgrade",
    kernelCommand: async args => {
      if (args[0] === "--owner-managed-cutover-begin") return { ready: true, blockers: [], state: { admissionClosed: true, operationId: args[1] } }
      if (args[0] === "--owner-managed-cutover-verify") return { ready: true, blockers: [], state: { admissionClosed: true, operationId: args[1], handoffToken: "stage-tok-b", leaseRemainingMs: 250_000 } }
      if (args[0] === "--owner-managed-cutover-commit-stop") return { ready: true, blockers: [], state: { committed: true, admissionClosed: true, operationId: args[1] } }
      if (args[0] === "--owner-managed-cutover-abort") return { ready: true, blockers: [], state: { admissionClosed: false, operationId: args[1] } }
      if (++stageAttempts10b === 1) return { connected: true, appTabCutoverBarrier: true }
      throw new Error("interrupted candidate readiness")
    },
  }))
  await rm(join(h10b.root, "current"))
  await symlink(`releases/${next10b.digest.slice(7)}`, join(h10b.root, "current"))
  await writeFile(
    join(h10b.root, "upgrade.json"),
    JSON.stringify({ previous: prevMarker10b, target: next10b.digest }),
    { mode: 0o600 },
  )
  const deadCandOp = "cand-op-already-stopped"
  let serviceActive10b = false // Candidate was already stopped by CommitStop before Setup exited!
  const calls10b = []
  let predOp10b = null
  await runSetup({
    ...h10b.options,
    controlPlaneUrl: h10b.options.apiUrl,
    version: next10b.version,
    serviceManager: async args => {
      if (args[0] === "show") {
        return `LoadState=loaded\nFragmentPath=\nDropInPaths=\nActiveState=${serviceActive10b ? "active" : "inactive"}\nUnitFileState=enabled\n`
      }
      if (args[0] === "enable") serviceActive10b = true
      if (args[0] === "disable") serviceActive10b = false
      return h10b.options.serviceManager(args)
    },
    kernelCommand: async args => {
      calls10b.push([...args])
      if (args[0] === "--owner-managed-ready") {
        return { connected: true, appTabCutoverBarrier: true, kernelId: "k10b", machineId: "m10b", userId: "u10b", publicKeyThumbprint: "p10b" }
      }
      if (args[0] === "--owner-managed-cutover-begin") {
        predOp10b = args[1]
        assert.notEqual(predOp10b, deadCandOp, "upgradeRelease must start a fresh Begin after stopped-candidate recovery")
        return { ready: true, blockers: [], state: { admissionClosed: true, operationId: predOp10b } }
      }
      if (args[0] === "--owner-managed-cutover-verify") {
        assert.notEqual(args[1], deadCandOp, "dead candidate operationId must never be forwarded to predecessor Verify")
        assert.equal(args[1], predOp10b)
        return { ready: true, blockers: [], state: { admissionClosed: true, operationId: predOp10b, handoffToken: "pred-handoff-10b", leaseRemainingMs: 250_000 } }
      }
      if (args[0] === "--owner-managed-cutover-commit-stop") {
        assert.equal(args[1], predOp10b)
        assert.equal(args[2], "pred-handoff-10b")
        return { ready: true, blockers: [], state: { committed: true, admissionClosed: true, operationId: predOp10b } }
      }
      throw new Error(`unexpected command: ${args.join(" ")}`)
    },
  }, ["--upgrade", "--cutover-operation", deadCandOp])
  const finalMarker10b = JSON.parse(await readFile(join(h10b.root, "install.json"), "utf8"))
  assert.equal(finalMarker10b.releaseDigest, next10b.digest)
  assert.deepEqual(
    calls10b.map(c => c[0]),
    ["--owner-managed-ready", "--owner-managed-cutover-begin", "--owner-managed-cutover-verify", "--owner-managed-cutover-commit-stop", "--owner-managed-ready"],
  )
  await assert.rejects(lstat(join(h10b.root, "upgrade.json")), { code: "ENOENT" })

  // 10c. Review 6156137868 Finding 4: Predecessor-side counterpart — if Setup exits AFTER
  //      CommitStop shut down the predecessor and BEFORE activation switched `current` to the
  //      candidate (`stillOnPredecessor=true`, `ActiveState=inactive`, `upgrade.json` present),
  //      retrying `--upgrade --cutover-operation <deadPredOp>` restarts the predecessor, clears
  //      `<deadPredOp>`, and runs a fresh Begin on the restarted predecessor.
  const h10c = await harness(t); await installLocal(h10c.options)
  const nextDir10c = join(h10c.dir, "cand-10c"); await mkdir(nextDir10c)
  const next10c = await setupFixture(nextDir10c, { version: "0.6.10", keys: h10c.f.keys }); await h10c.serve(next10c)
  const prevMarker10c = JSON.parse(await readFile(join(h10c.root, "install.json"), "utf8"))
  await writeFile(
    join(h10c.root, "upgrade.json"),
    JSON.stringify({ previous: prevMarker10c, target: next10c.digest }),
    { mode: 0o600 },
  )
  const deadPredOp = "pred-op-already-stopped"
  let serviceActive10c = false // Predecessor was already stopped by CommitStop before Setup exited!
  const calls10c = []
  let freshPredOp10c = null
  await runSetup({
    ...h10c.options,
    controlPlaneUrl: h10c.options.apiUrl,
    version: next10c.version,
    serviceManager: async args => {
      if (args[0] === "show") {
        return `LoadState=loaded\nFragmentPath=\nDropInPaths=\nActiveState=${serviceActive10c ? "active" : "inactive"}\nUnitFileState=enabled\n`
      }
      if (args[0] === "enable") serviceActive10c = true
      if (args[0] === "disable") serviceActive10c = false
      return h10c.options.serviceManager(args)
    },
    kernelCommand: async args => {
      calls10c.push([...args])
      if (args[0] === "--owner-managed-ready") {
        return { connected: true, appTabCutoverBarrier: true, kernelId: "k10c", machineId: "m10c", userId: "u10c", publicKeyThumbprint: "p10c" }
      }
      if (args[0] === "--owner-managed-cutover-begin") {
        freshPredOp10c = args[1]
        assert.notEqual(freshPredOp10c, deadPredOp, "upgradeRelease must start a fresh Begin after stopped-predecessor recovery")
        return { ready: true, blockers: [], state: { admissionClosed: true, operationId: freshPredOp10c } }
      }
      if (args[0] === "--owner-managed-cutover-verify") {
        assert.notEqual(args[1], deadPredOp, "dead predecessor operationId must never be forwarded to restarted predecessor Verify")
        assert.equal(args[1], freshPredOp10c)
        return { ready: true, blockers: [], state: { admissionClosed: true, operationId: freshPredOp10c, handoffToken: "pred-handoff-10c", leaseRemainingMs: 250_000 } }
      }
      if (args[0] === "--owner-managed-cutover-commit-stop") {
        assert.equal(args[1], freshPredOp10c)
        assert.equal(args[2], "pred-handoff-10c")
        return { ready: true, blockers: [], state: { committed: true, admissionClosed: true, operationId: freshPredOp10c } }
      }
      throw new Error(`unexpected command: ${args.join(" ")}`)
    },
  }, ["--upgrade", "--cutover-operation", deadPredOp])
  const finalMarker10c = JSON.parse(await readFile(join(h10c.root, "install.json"), "utf8"))
  assert.equal(finalMarker10c.releaseDigest, next10c.digest)
  assert.deepEqual(
    calls10c.map(c => c[0]),
    ["--owner-managed-ready", "--owner-managed-cutover-begin", "--owner-managed-cutover-verify", "--owner-managed-cutover-commit-stop", "--owner-managed-ready"],
  )
  await assert.rejects(lstat(join(h10c.root, "upgrade.json")), { code: "ENOENT" })
})
