// MP-07 / MP-08 / MP-11: the administrator's part of Setup: once, exact, and undone only where it is ours.
import assert from "node:assert/strict"
import { spawnSync } from "node:child_process"
import { chmod, mkdir, mkdtemp, readFile, readdir, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import test from "node:test"
import { PREPARE, WITHDRAW, attachment, bubblewrapProfile, prepareHost, withdrawHost } from "./host.mjs"

async function folder(t) {
  const dir = await mkdtemp(join(process.env.CHARIOX_BYOM_TEST_STATE ?? tmpdir(), "setup-host-"))
  t.after(() => rm(dir, { recursive: true, force: true }))
  return dir
}
async function tool(dir, name, body) { await writeFile(join(dir, name), `#!/bin/sh\n${body}\n`, { mode: 0o755 }) }
/** A system without Bubblewrap; `state` says what works, the administrator's step makes everything work. */
async function machine(t, { manager = "apt-get", sudo = true, restricted = true, state = {}, code = 0, ...overrides } = {}) {
  const dir = await folder(t), bin = join(dir, "bin"), profiles = join(dir, "apparmor.d")
  await mkdir(bin); await mkdir(profiles)
  for (const name of [manager, sudo && "sudo"]) if (name) await tool(bin, name, "exit 0")
  const now = { sandbox: false, linger: false, selfLinger: false, ...state }
  const elevated = [], notices = []
  const invoke = async (program, args) => {
    if (program === "bwrap") { if (!now.sandbox) throw Error("refused"); return "" }
    assert.equal(program, "loginctl")
    if (args[0] === "show-user") return now.linger ? "yes\n" : "no\n"
    assert.ok(args.includes("--no-ask-password"), "logind must not open a second password prompt")
    if (!now.selfLinger) throw Error("refused")
    now.linger = true
  }
  const host = {
    invoke, uid: 1001, user: "kim", path: bin, profiles, terminal: () => true, restricted: async () => restricted,
    notice: message => notices.push(message),
    elevate: async argv => { elevated.push(argv); if (code === 0) { now.sandbox = true; now.linger = true } return code },
    ...overrides,
  }
  return { bin, profiles, elevated, notices, host, args: () => elevated[0].slice(elevated[0].indexOf("chariox-setup") + 1) }
}
test("a system that has everything gets no sudo and no message", async t => {
  const m = await machine(t, { state: { sandbox: true, linger: true } })
  await prepareHost(m.host)
  assert.deepEqual([m.elevated, m.notices], [[], []])
  const own = await machine(t, { state: { sandbox: true, selfLinger: true } })
  await prepareHost(own.host)
  assert.deepEqual(own.elevated, [], "a user who may keep their own services running needs no administrator")
})
test("a bare Ubuntu 24.04 gets the package, the permission and lingering behind one sudo, then Setup goes on", async t => {
  const m = await machine(t)
  await prepareHost(m.host)
  assert.equal(m.elevated.length, 1)
  assert.deepEqual(m.elevated[0].slice(0, 5), ["sudo", "--", "/bin/sh", "-c", PREPARE])
  assert.deepEqual(m.args().slice(0, 5), ["apt-get", "/usr/bin/bwrap", "kim", m.profiles, bubblewrapProfile("/usr/bin/bwrap")])
  assert.equal(m.notices[0], "Setup needs administrator rights once, to install Bubblewrap, which keeps agents away from Chariox's secrets, let Bubblewrap make its sandbox on this system and keep Chariox running after you log out. If sudo asks for your password, only sudo reads it.")
  await prepareHost(m.host)
  assert.equal(m.elevated.length, 1, "the second look finds nothing missing")
})
test("a system that does not block user namespaces gets no permission file", async t => {
  const m = await machine(t, { restricted: false, state: { selfLinger: true } })
  await prepareHost(m.host)
  assert.deepEqual(m.args().slice(0, 3), ["apt-get", "-", "-"])
})
test("root takes the same steps without sudo", async t => {
  const m = await machine(t, { uid: 0, user: "root" })
  await prepareHost(m.host)
  assert.equal(m.elevated[0][0], "/bin/sh")
  assert.deepEqual(m.args().slice(0, 3), ["apt-get", "-", "root"], "root needs no permission for user namespaces")
})
test("without rights, or with nobody to type, Setup names exactly what an administrator must run", async t => {
  const m = await machine(t, { terminal: () => false, code: 1 })
  await assert.rejects(prepareHost(m.host), error => {
    assert.match(error.message, /did not get administrator rights.*then start Setup again\. No enrollment code was consumed\./)
    assert.ok(error.message.includes("sudo apt-get update; sudo apt-get install -y --no-install-recommends bubblewrap\n"))
    assert.ok(error.message.includes(`sudo tee ${m.profiles}/chariox-bwrap >/dev/null <<'EOF'\n${bubblewrapProfile("/usr/bin/bwrap")}EOF\nsudo apparmor_parser -r ${m.profiles}/chariox-bwrap\n`))
    assert.ok(error.message.includes("sudo loginctl enable-linger kim\n"))
    return true
  })
  assert.deepEqual(m.elevated[0].slice(0, 3), ["sudo", "-n", "--"], "sudo must not wait for a password nobody can type")
  assert.doesNotMatch(m.notices.join(), /password/)
  const fedora = await machine(t, { manager: "dnf", restricted: false, code: 1 })
  await assert.rejects(prepareHost(fedora.host), /sudo dnf install -y bubblewrap/)
  const bare = await machine(t, { sudo: false, code: 1 })
  await assert.rejects(prepareHost(bare.host), error => /run the lines below as root/.test(error.message) && !/^sudo |; sudo /m.test(error.message))
})
test("each failed step has its own plain message", async t => {
  for (const [code, text] of [[40, /still busy with its own updates after 10 minutes/], [41, /could not be installed; the lines above say why/], [43, /did not work; the lines above say why/]]) {
    const m = await machine(t, { code })
    await assert.rejects(prepareHost(m.host), text)
  }
  const other = await machine(t, { manager: null })
  await assert.rejects(prepareHost(other.host), /only with apt-get or dnf/)
  assert.deepEqual(other.elevated, [])
})
test("Setup leaves someone else's profile and any other protection as they are", async t => {
  const m = await machine(t)
  await tool(m.bin, "bwrap", "exit 1")
  await chmod(m.bin, 0o777)
  const path = join(m.bin, "bwrap")
  await assert.rejects(prepareHost(m.host), /can be changed by users other than root, so Setup does not approve it/)
  for (const line of [`profile bwrap ${path} flags=(attach_disconnected) {`, `profile ${path} flags=(unconfined) {`, `profile ${path} {`, `profile "${path}" {`, `${path} {`, `profile "a b" "${path}" (complain) {`]) {
    await writeFile(join(m.profiles, "bwrap"), `abi <abi/4.0>,\n${line}\n}\n`)
    await assert.rejects(prepareHost(m.host), error => error.message.includes(`the AppArmor profile in ${m.profiles}/bwrap covers it and Setup leaves that as it is`), line)
  }
  // Another program's profile, also one whose path differs only where this one has a dot, is not this program's.
  const mine = new RegExp(attachment("/opt/v1.2/bwrap", "\\s"), "m")
  assert.ok(mine.test("profile /opt/v1.2/bwrap {"))
  for (const line of ["profile /opt/v1x2/bwrap {", "profile /opt/v1.2/bwrap-other {", "  /opt/v1.2/bwrap ix,"]) assert.ok(!mine.test(line), line)
  const blocked = await machine(t, { restricted: false })
  await tool(blocked.bin, "bwrap", "exit 1")
  await assert.rejects(prepareHost(blocked.host), /Setup does not switch protections off/)
  assert.deepEqual([...m.elevated, ...blocked.elevated], [])
  assert.doesNotMatch(PREPARE + WITHDRAW, /sysctl|\/proc\/sys/)
})
// The administrator's program itself, with stand-ins for the system's tools.
async function steps(t, apt) {
  const dir = await folder(t), bin = join(dir, "bin"), profiles = join(dir, "apparmor.d"), log = join(dir, "calls")
  await mkdir(bin); await mkdir(profiles); await writeFile(log, "")
  await tool(bin, "apt-get", `echo "apt-get $1" >>${log}\n[ "$(umask)" = 0022 ] || exit 9\n${apt}`)
  await tool(bin, "sleep", `echo sleep >>${log}`)
  for (const name of ["apparmor_parser", "loginctl"]) await tool(bin, name, `echo "${name} $*" >>${log}`)
  // The install script sets this umask for its own files; the system's files must stay readable.
  const run = (script, args) => spawnSync("/bin/sh", ["-c", `umask 077\n${script}`, "chariox-setup", ...args], { encoding: "utf8", timeout: 20_000, env: { PATH: `${bin}:/usr/bin:/bin` } })
  const text = bubblewrapProfile("/usr/bin/bwrap")
  const prepare = (limit = "600") => run(PREPARE, ["apt-get", "/usr/bin/bwrap", "kim", profiles, text, attachment("/usr/bin/bwrap", "[[:space:]]"), limit])
  return { dir, bin, profiles, text, run, prepare, file: join(profiles, "chariox-bwrap"), calls: async () => (await readFile(log, "utf8")).trim().split("\n") }
}
test("the administrator's step fetches the package lists, installs, permits and keeps the service", async t => {
  const s = await steps(t, "exit 0")
  const result = s.prepare()
  assert.equal(result.status, 0, result.stderr)
  assert.deepEqual(await s.calls(), ["apt-get update", "apt-get install", `apparmor_parser -r ${s.file}`, "loginctl enable-linger kim"])
  assert.equal(await readFile(s.file, "utf8"), s.text)
})
test("it waits for the system's own updates, says so once, and stops at the limit", async t => {
  const held = "echo 'E: Could not get lock /var/lib/apt/lists/lock. It is held by process 7 (apt-get)' >&2; exit 100"
  const s = await steps(t, `[ $(grep -c sleep "$(dirname "$0")/../calls") -ge 3 ] || { ${held}; }`)
  const result = s.prepare()
  assert.equal(result.status, 0, result.stderr)
  assert.equal(result.stderr, "This system is busy with its own updates. Setup waits for them, at most 10 minutes.\n")
  assert.equal((await s.calls()).filter(call => call === "sleep").length, 3)
  const stuck = await steps(t, held)
  assert.equal(stuck.prepare("10").status, 40)
  assert.deepEqual(await stuck.calls(), ["apt-get update", "sleep", "apt-get update", "sleep", "apt-get update"])
})
test("a broken package source stops Setup only when the package cannot be installed", async t => {
  const update = await steps(t, '[ "$1" != update ] || { echo "E: broken source" >&2; exit 100; }')
  assert.equal(update.prepare().status, 0)
  const install = await steps(t, '[ "$1" != install ] || { echo "E: Unable to locate package bubblewrap" >&2; exit 100; }')
  const result = install.prepare()
  assert.equal(result.status, 41)
  assert.match(result.stderr, /Unable to locate package bubblewrap/)
  assert.deepEqual(await readdir(install.profiles), [])
})
test("a profile that arrives with the package is left alone, and one the system refuses does not stay behind", async t => {
  const packaged = await steps(t, `printf 'profile bwrap /usr/bin/bwrap flags=(unconfined) {\\n}\\n' >"$(dirname "$0")/../apparmor.d/bwrap"`)
  assert.equal(packaged.prepare().status, 0)
  assert.deepEqual(await readdir(packaged.profiles), ["bwrap"])
  const unnamed = await steps(t, `printf 'profile /usr/bin/bwrap flags=(unconfined) {\\n}\\n' >"$(dirname "$0")/../apparmor.d/theirs"`)
  assert.equal(unnamed.prepare().status, 0)
  assert.deepEqual(await readdir(unnamed.profiles), ["theirs"])
  const refused = await steps(t, "exit 0")
  await tool(refused.bin, "apparmor_parser", "echo refused >&2; exit 1")
  assert.equal(refused.prepare().status, 43)
  assert.deepEqual(await readdir(refused.profiles), [])
})
test("an uninstall takes back only Setup's own permission, and only with the last install", async t => {
  const s = await steps(t, "exit 0"), home = join(s.dir, "home"), marker = join(home, ".local/share/chariox/machines/other")
  const elevated = [], notices = []
  const host = { uid: 1001, path: s.bin, profiles: s.profiles, terminal: () => true, notice: message => notices.push(message), elevate: async argv => { elevated.push(argv); return s.run(argv[4], argv.slice(6)).status } }
  await withdrawHost(home, host)
  await writeFile(s.file, `${s.text}# changed by the administrator\n`)
  await withdrawHost(home, host)
  assert.deepEqual(elevated, [], "nothing there, or changed by someone: no sudo")
  await writeFile(s.file, s.text)
  await mkdir(marker, { recursive: true }); await writeFile(join(marker, "install.json"), "{}")
  await withdrawHost(home, host)
  assert.deepEqual(elevated, [], "another install of this user still needs it")
  await rm(marker, { recursive: true })
  await tool(s.bin, "getent", `echo "ada:x:1002:1002::${home}:/bin/sh"`)
  await mkdir(marker, { recursive: true }); await writeFile(join(marker, "install.json"), "{}")
  await withdrawHost(join(s.dir, "kim"), host)
  assert.equal(await readFile(s.file, "utf8"), s.text, "another user's install still needs it")
  await rm(marker, { recursive: true })
  await writeFile(join(s.profiles, "bwrap"), "theirs")
  await withdrawHost(join(s.dir, "kim"), host)
  assert.deepEqual(await readdir(s.profiles), ["bwrap"])
  assert.ok((await s.calls()).includes(`apparmor_parser -R ${s.file}`))
  await writeFile(s.file, s.text)
  await withdrawHost(home, { ...host, elevate: async () => 1 })
  assert.match(notices.at(-1), /Chariox is removed.*can remove it as root:\napparmor_parser -R .*\nrm /)
  await tool(s.bin, "sudo", "exit 1")
  await withdrawHost(home, { ...host, elevate: async () => 1 })
  assert.match(notices.at(-1), /can remove it:\nsudo apparmor_parser -R .*\nsudo rm /)
})
