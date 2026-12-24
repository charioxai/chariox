// MP-07 / MP-08 / MP-11: the install lock with real processes: stopped, killed, running beside, and two at once.
import assert from "node:assert/strict"
import { spawn } from "node:child_process"
import { once } from "node:events"
import { lstat, mkdir, mkdtemp, readFile, readdir, realpath, rm, utimes, writeFile } from "node:fs/promises"
import { createServer } from "node:http"
import { tmpdir } from "node:os"
import { join } from "node:path"
import test from "node:test"
import { setupFixture } from "../fixture.mjs"
import { requireUnlocked, takeLock, unmarkedOwnerPossible } from "./lock.mjs"

const linux = { skip: process.platform !== "linux" && "reads /proc" }
async function folder(t) {
  const dir = await mkdtemp(join(await realpath(process.env.CHARIOX_BYOM_TEST_STATE ?? tmpdir()), "setup-lock-"))
  t.after(() => rm(dir, { recursive: true, force: true }))
  return dir
}
const module = name => JSON.stringify(new URL(name, import.meta.url).href)
/** A process that takes the lock when a line arrives, says how that went, and keeps running. */
function contender(t, lock) {
  const child = spawn(process.execPath, ["--input-type=module", "-e", `
    import { takeLock } from ${module("./lock.mjs")}
    process.stdout.write("up\\n")
    process.stdin.once("data", () => takeLock(${JSON.stringify(lock)}).then(() => process.stdout.write("taken\\n"), error => process.stdout.write(error.message + "\\n")))
  `], { stdio: ["pipe", "pipe", "inherit"] })
  t.after(() => child.kill("SIGKILL"))
  let said = ""
  child.stdout.on("data", chunk => { said += chunk })
  const line = async n => { while (said.split("\n").length <= n) await once(child.stdout, "data"); return said.split("\n")[n - 1] }
  return { child, ready: line(1), take: () => { child.stdin.write("go\n"); return line(2) } }
}
/** A lock as a Setup leaves it that is killed hard. */
async function deadLock(t, lock) {
  const owner = contender(t, lock); await owner.ready
  assert.equal(await owner.take(), "taken")
  await assert.rejects(takeLock(lock), /another install operation owns/, "a second Setup beside a running one is refused")
  await assert.rejects(requireUnlocked(lock), /another install operation owns/)
  owner.child.kill("SIGKILL"); await once(owner.child, "close")
}
test("a running owner keeps the lock; when it is killed hard the next Setup takes it without a word", async t => {
  const lock = join(await folder(t), ".local.lock")
  await deadLock(t, lock)
  await requireUnlocked(lock)
  await takeLock(lock)
  assert.equal(JSON.parse(await readFile(join(lock, "owner.json"))).pid, process.pid)
  await assert.rejects(takeLock(lock), { exitCode: 75 })
})
test("of many Setups that find the same dead lock at once, exactly one takes it", async t => {
  const dir = await folder(t)
  for (let round = 0; round < 5; round++) {
    const lock = join(dir, `.r${round}.lock`)
    if (round < 3) await deadLock(t, lock)
    else { await mkdir(lock); const old = new Date(Date.now() - 2 * 3600_000); await utimes(lock, old, old) }
    const all = Array.from({ length: 8 }, () => contender(t, lock))
    await Promise.all(all.map(one => one.ready))
    const said = await Promise.all(all.map(one => one.take()))
    assert.equal(said.filter(line => line === "taken").length, 1, said.join("\n"))
    assert.equal(said.filter(line => /another install operation owns/.test(line)).length, 7)
    for (const one of all) one.child.kill("SIGKILL")
  }
})
test("a takeover killed right after its claim leaves a lock that the next Setup takes", async t => {
  const lock = join(await folder(t), ".local.lock")
  await deadLock(t, lock)
  const dead = await readFile(join(lock, "owner.json"), "utf8")
  // Twice: the second takeover finds the claim of the first and is killed at the same point.
  for (let claims = 1; claims <= 2; claims++) {
    const taker = spawn(process.execPath, ["--input-type=module", "-e", `
      import fs from "node:fs/promises"; import { syncBuiltinESMExports } from "node:module"
      for (const name of ["link", "writeFile"]) { const real = fs[name]; fs[name] = async (...args) => { const done = await real(...args); if (/after-[^/]*$/.test(args[name === "link" ? 1 : 0])) process.kill(process.pid, "SIGKILL"); return done } }
      syncBuiltinESMExports()
      const { takeLock } = await import(${module("./lock.mjs")}); await takeLock(${JSON.stringify(lock)})`], { stdio: "inherit" })
    assert.deepEqual(await once(taker, "close"), [null, "SIGKILL"])
    assert.equal(await readFile(join(lock, "owner.json"), "utf8"), dead, "it was not the owner yet")
    assert.equal((await readdir(lock)).filter(name => name.startsWith("after-")).length, claims)
  }
  await requireUnlocked(lock); await takeLock(lock)
  assert.equal(JSON.parse(await readFile(join(lock, "owner.json"))).pid, process.pid)
})
test("a takeover that was killed itself is taken over too, and a running one is not", linux, async t => {
  const dir = await folder(t), mark = async name => { await deadLock(t, join(dir, name)); return await readFile(join(dir, name, "owner.json"), "utf8") }
  const [first, second] = [await mark("first"), await mark("second")], id = value => JSON.parse(value).id
  for (const [name, owner, claims] of [
    ["once", first, { [`after-${id(first)}`]: second }],
    ["unmarked", null, { "after-unmarked": first, [`after-${id(first)}`]: second }],
  ]) {
    const lock = join(dir, `.${name}.lock`), runs = join(dir, `.${name}-runs.lock`), other = contender(t, join(dir, `${name}-other`))
    await other.ready; assert.equal(await other.take(), "taken")
    for (const path of [lock, runs]) {
      await mkdir(path); if (owner) await writeFile(join(path, "owner.json"), owner)
      for (const [claim, by] of Object.entries(claims)) await writeFile(join(path, claim), by)
    }
    await writeFile(join(runs, `after-${id(second)}`), await readFile(join(dir, `${name}-other`, "owner.json")))
    await assert.rejects(takeLock(runs), { exitCode: 75 }); await assert.rejects(requireUnlocked(runs), { exitCode: 75 })
    await requireUnlocked(lock)
    const all = Array.from({ length: 6 }, () => contender(t, lock)); await Promise.all(all.map(one => one.ready))
    const said = await Promise.all(all.map(one => one.take()))
    assert.equal(said.filter(line => line === "taken").length, 1, said.join("\n"))
    assert.deepEqual((await readdir(lock)).filter(file => file.endsWith(".new")), [])
  }
})
test("a number the system uses again, and a restart, do not keep a lock alive", linux, async t => {
  const dir = await folder(t)
  for (const [name, change] of [["start", { start: "1" }], ["boot", { boot: "0b6e0b3c-0000-4000-8000-000000000000" }]]) {
    const lock = join(dir, `.${name}.lock`)
    await takeLock(lock)
    const owner = JSON.parse(await readFile(join(lock, "owner.json")))
    await writeFile(join(lock, "owner.json"), JSON.stringify({ ...owner, ...change }), { mode: 0o600 })
    await takeLock(lock)
  }
  // An owner in another container cannot be seen from here: it counts as running, for an hour.
  const lock = join(dir, ".elsewhere.lock"); await takeLock(lock)
  await writeFile(join(lock, "owner.json"), JSON.stringify({ ...JSON.parse(await readFile(join(lock, "owner.json"))), namespace: "pid:[1]", pid: 2 ** 22 }), { mode: 0o600 })
  await assert.rejects(takeLock(lock), { exitCode: 75 })
  const old = new Date(Date.now() - 2 * 3600_000); await utimes(lock, old, old)
  await takeLock(lock)
})
test("an unmarked lock is free once no Setup or kernel that is older than it runs, and after an hour at the latest", linux, async t => {
  const dir = await folder(t), young = join(dir, ".young.lock"), left = join(dir, ".left.lock"), old = join(dir, ".old.lock")
  await contender(t, young).ready
  await mkdir(young)
  await assert.rejects(takeLock(young), { exitCode: 75 }, "another node process is older than the lock and could be its owner")
  assert.deepEqual(await readdir(young), [])
  // A Setup of an unusual name stands for "no such process runs": the test runner itself is a node process.
  await mkdir(left)
  const alone = spawn("/bin/sh", ["-c", 'cp "$1" "$2/only-$$" && exec "$2/only-$$" --input-type=module -e "$3"', "sh", process.execPath, dir,
    `import { takeLock } from ${module("./lock.mjs")}; await new Promise(r => setTimeout(r, 1500)); await takeLock(${JSON.stringify(left)})`], { stdio: "inherit" })
  assert.equal((await once(alone, "close"))[0], await kernelOfThisUserRuns() ? 1 : 0)
  await mkdir(old); const hours = new Date(Date.now() - 2 * 3600_000); await utimes(old, hours, hours)
  await takeLock(old)
})
test("the kernel that waits for the sign-in outlives a killed Setup and is not taken for the owner", linux, async t => {
  const dir = await folder(t), name = `kernel-${process.pid}`, program = join(dir, name)
  await writeFile(program, "#!/bin/sh\necho up\nread -r line\n", { mode: 0o755 })
  for (const [args, possible] of [[["--owner-managed-device-enroll-stdin"], false], [[], true]]) {
    const kernel = spawn(program, args, { stdio: ["pipe", "pipe", "inherit"] })
    await once(kernel.stdout, "data")
    assert.equal(await unmarkedOwnerPossible(Date.now(), [name]), possible, args[0] ?? "a running kernel may be updating itself")
    assert.equal(await unmarkedOwnerPossible(Date.now() - 60_000, [name]), false, "started after the lock")
    kernel.stdin.end("end\n"); await once(kernel, "close")
  }
})
async function kernelOfThisUserRuns() {
  for (const pid of (await readdir("/proc")).filter(name => /^\d+$/.test(name))) {
    const [name, status] = await Promise.all(["comm", "status"].map(file => readFile(`/proc/${pid}/${file}`, "utf8").catch(() => "")))
    const helper = (await readFile(`/proc/${pid}/cmdline`, "utf8").catch(() => "")).includes("\0--owner-managed-")
    if (!helper && ["chariox-kernel", "chariox-setup"].includes(name.trim()) && Number(/^Uid:\s+(\d+)/m.exec(status)?.[1]) === process.getuid()) return true
  }
  return false
}
test("Ctrl-C and a lost connection while Setup waits for the approval leave nothing behind", async t => {
  const dir = await folder(t)
  const kernel = `#!/bin/sh
case "$1" in
  --print-local-daemon-protocol-version) echo 479 ;;
  --owner-managed-device-enroll-stdin) echo '{"verificationUrl":"http://127.0.0.1:1/activate","userCode":"CODE"}'; exec sleep 60 ;;
  *) exit 64 ;;
esac
`
  const f = await setupFixture(dir, { kernel }), files = new Map([[".manifest.json", f.manifest], [".manifest.sig", f.signature], [".tar.gz", await readFile(f.archive)]])
  const server = createServer((req, res) => res.end(files.get([...files.keys()].find(end => req.url.endsWith(end)))))
  await new Promise(done => server.listen(0, "127.0.0.1", done)); t.after(() => server.close())
  // Not Setup's own port: Chariox may be installed on the computer that runs this test. Setup needs the next one too.
  const listens = (port, server = createServer()) => new Promise(done => server.once("error", () => done()).listen(port, "127.0.0.1", () => { const { port: got } = server.address(); server.close(() => done(got)) }))
  let port; while (!port) { const one = await listens(0); if (one && await listens(one + 1)) port = one }
  for (const signal of ["SIGINT", "SIGHUP", "SIGTERM"]) {
    const home = join(dir, signal); await mkdir(home)
    const options = { home, port, platform: f.platform, version: f.version, publicKeyHex: f.publicKeyHex, releaseBase: `http://127.0.0.1:${server.address().port}`, apiUrl: "http://127.0.0.1:1" }
    const setup = spawn(process.execPath, ["--input-type=module", "-e", `
      import { readFile } from "node:fs/promises"
      import { installLocal } from ${module("../installer.mjs")}
      const extractorSource = await readFile(new URL(${module("../../../deploy/runtime-release/extract-release.py")}), "utf8")
      const nothing = async () => {}
      installLocal({ ...${JSON.stringify(options)}, extractorSource, hostPreparation: nothing, servicePersistence: nothing, agentConfinement: nothing,
        serviceManager: async () => "LoadState=not-found\\nFragmentPath=\\nDropInPaths=\\nActiveState=inactive\\nUnitFileState=disabled\\n" })
        .catch(error => { process.stderr.write(error.message); process.exitCode = 1 })
    `], { stdio: ["ignore", "pipe", "pipe"] })
    let out = "", err = ""
    setup.stderr.on("data", chunk => { err += chunk })
    const waits = new Promise(done => setup.stdout.on("data", chunk => { out += chunk; if (/Code: CODE/.test(out)) done() }))
    await Promise.race([waits, once(setup, "close").then(() => assert.fail(err))])
    const machines = join(home, ".local/share/chariox/machines")
    assert.ok((await lstat(join(machines, ".local.lock"))).isDirectory())
    setup.kill(signal)
    assert.deepEqual(await once(setup, "close"), [1, null], err)
    assert.equal(err, "Setup was stopped before this machine was approved. Start it again at any time.")
    assert.deepEqual(await readdir(machines), ["local"], "no lock and no downloaded release stay behind")
  }
})
