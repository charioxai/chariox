// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-07 / MP-08 / MP-11: the administrator's part of Setup: once, exact, and undone only where it is ours.
import assert from "node:assert/strict"
import { spawnSync } from "node:child_process"
import { chmod, mkdir, mkdtemp, readFile, readdir, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import test from "node:test"
import { BROWSER_FILES, MACOS_SLICE_FILES, PREPARE, PREPARE_MACOS_SLICES, SLICE_FILES, WITHDRAW, attachment, browserReady, bubblewrapProfile, macosSlicesReady, prepareBrowser, prepareHost, prepareMacosSlices, prepareSlices, slicesReady, withdrawHost } from "./host.mjs"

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
  assert.equal(m.notices[0], "Setup needs administrator rights once, for this: install Bubblewrap (it keeps agents away from Chariox's secrets); let Bubblewrap make its sandbox on this system; keep Chariox running after you log out. If sudo asks for your password, only sudo reads it.")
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
// Row 2295: a new customer's Browser needs Chrome and system packages that only an administrator can bring.
const files = Object.fromEntries(BROWSER_FILES.map(name => [name, `the text of ${name}`]))
test("a bare Ubuntu gets the Browser behind the same one sudo, and is told how much it loads", async t => {
  let ready = false
  const m = await machine(t, { browser: { files, platform: "linux-x64" }, browserReady: async given => { assert.equal(given, files); return ready } })
  await prepareHost(m.host)
  assert.equal(m.elevated.length, 1)
  assert.deepEqual(m.args().slice(0, 3), ["apt-get", "/usr/bin/bwrap", "kim"])
  assert.deepEqual(m.args().slice(7), Object.values(files))
  assert.match(m.notices[0], /; bring Chrome and the system packages the Browser needs \(about 310 MB, a few minutes\)\. If sudo asks/)
  ready = true
  await prepareHost({ ...m.host, browser: { files, platform: "linux-x64" } })
  assert.equal(m.elevated.length, 1, "nothing is missing any more")
})
test("whatever happens to the Browser, Chariox itself still gets installed, with one try and one message", async t => {
  const works = { sandbox: true, linger: true }, browserReady = async () => false
  for (const [code, state, says] of [
    [1, works, /did not get administrator rights, so the Browser will not start on this system yet\. Everything else works\. .*chariox-setup --browser/],
    [46, works, /could not be prepared; the lines above say why\. Everything else works\. .*chariox-setup --browser/],
  ]) {
    const m = await machine(t, { code, state, browser: { files, platform: "linux-x64" }, browserReady })
    await prepareHost(m.host)
    await prepareHost(m.host) // Setup looks a second time before it starts the kernel
    assert.equal(m.elevated.length, 1)
    assert.equal(m.notices.length, 2)
    assert.match(m.notices[1], says)
  }
  let done = false
  const partly = await machine(t, {
    browser: { files, platform: "linux-x64" }, browserReady,
    invoke: async (program, args) => { if (!done && (program === "bwrap" || !args.includes("show-user"))) throw Error("refused"); return done ? "yes\n" : "no\n" },
    elevate: async () => { done = true; return 46 },
  })
  await prepareHost(partly.host)
  assert.match(partly.notices[1], /The Browser could not be prepared/, "Bubblewrap and lingering were done before the Browser failed")
  for (const [platform, manager, says] of [["linux-arm64", "apt-get", /no Browser for ARM computers/], ["linux-x64", "dnf", /only on Ubuntu and Debian/]]) {
    const m = await machine(t, { manager, state: works, browser: { files, platform }, browserReady })
    await prepareHost(m.host); await prepareHost(m.host)
    assert.deepEqual(m.elevated, [])
    assert.equal(m.notices.length, 1)
    assert.match(m.notices[0], says)
  }
})
test("Row 2315: Ubuntu 22.04 and Debian 11 are not refused for the Browser now that the kernel bundles python-xlib", async t => {
  for (const [id, version] of [["ubuntu", "22.04"], ["debian", "11"], ["ubuntu", "24.04"], ["debian", "12"]]) {
    const m = await machine(t, { state: { sandbox: true, linger: true }, browser: { files, platform: "linux-x64" }, browserReady: async () => false })
    await prepareHost(m.host)
    assert.equal(m.elevated.length, 1, `${id} ${version}`)
    const only = await machine(t, { browser: { files, platform: "linux-x64" }, browserReady: async () => false })
    assert.equal(await prepareBrowser(only.host), true, `${id} ${version}`)
    assert.equal(only.elevated.length, 1, `${id} ${version}`)
  }
})
test("the sentence before the password reads well with one, two and all reasons", async t => {
  const works = { sandbox: true, linger: true }, browser = () => ({ browser: { files, platform: "linux-x64" }, browserReady: async () => false })
  const says = async change => { const m = await machine(t, change); await prepareHost(m.host); return m.notices[0].replace(/ If sudo asks.*/, "") }
  assert.equal(await says({ state: { ...works, linger: false } }), "Setup needs administrator rights once, to keep Chariox running after you log out.")
  assert.equal(await says({ state: { ...works, linger: false }, ...browser() }), "Setup needs administrator rights once, for this: keep Chariox running after you log out; bring Chrome and the system packages the Browser needs (about 310 MB, a few minutes).")
  assert.equal(await says(browser()), "Setup needs administrator rights once, for this: install Bubblewrap (it keeps agents away from Chariox's secrets); let Bubblewrap make its sandbox on this system; keep Chariox running after you log out; bring Chrome and the system packages the Browser needs (about 310 MB, a few minutes).")
})
test("chariox-setup --browser brings only the Browser and says when it could not", async t => {
  let ready = false
  const m = await machine(t, { browser: { files, platform: "linux-x64" }, browserReady: async () => ready })
  assert.equal(await prepareBrowser(m.host), true)
  assert.deepEqual(m.args(), ["-", "-", "-", m.profiles, "", "", "600", ...Object.values(files)])
  const refused = await machine(t, { code: 1, browser: { files, platform: "linux-x64" }, browserReady: async () => false })
  assert.equal(await prepareBrowser(refused.host), false)
  assert.match(refused.notices.at(-1), /did not get administrator rights/)
  ready = true
  assert.equal(await prepareBrowser(m.host), true)
  assert.equal(m.elevated.length, 1)
})
test("the administrator's step runs the root installer's own files, last, and shows what it loads", async t => {
  const s = await steps(t, "exit 0"), log = join(s.dir, "calls")
  const text = { ...files, "install-browser-dependencies.sh": `echo packages >>${log}; echo noise`, "install-root.sh": `echo "root $* $(ls "$(dirname "$0")" | wc -l)" >>${log}; echo noise; echo "Chrome for the Browser: 99 of 198 MB" >&3` }
  const args = ["apt-get", "-", "kim", s.profiles, "", "", "600"], given = change => BROWSER_FILES.map(name => ({ ...text, ...change })[name])
  const good = s.run(PREPARE, [...args, ...given()])
  assert.equal(good.status, 0, good.stderr)
  assert.deepEqual((await s.calls()).slice(-3), ["loginctl enable-linger kim", "packages", "root install-browser 4"])
  assert.equal(good.stderr, "System packages for the Browser (about 110 MB on a new system)\nChrome for the Browser: 99 of 198 MB\nThe Browser has what it needs.\n")
  for (const change of [{ "install-browser-dependencies.sh": "echo no package >&2; echo '[chariox-install] error: inner' >&2; exit 1" }, { "install-root.sh": "echo '[chariox-install] error: no download' >&2; exit 1" }]) {
    const bad = s.run(PREPARE, [...args, ...given(change)])
    assert.equal(bad.status, 46)
    assert.match(bad.stderr, /no (package|download)/)
    assert.doesNotMatch(bad.stderr, /chariox-install/, "the installer's own log stays out")
    assert.doesNotMatch(bad.stderr, /has what it needs/)
  }
})
test("an uninstall takes the Browser out only where Setup brought it", async t => {
  const s = await steps(t, "exit 0"), home = join(s.dir, "home"), mark = join(s.dir, "setup-browser"), elevated = [], notices = []
  const own = { ...files, "install-root.sh": `echo "root $*" >>${join(s.dir, "calls")}` }
  const host = { uid: 1001, profiles: s.profiles, browser: { files: own }, browserMark: mark, terminal: () => true, notice: message => notices.push(message), elevate: async argv => { elevated.push(argv); return s.run(argv[4], argv.slice(6)).status } }
  await withdrawHost(home, host)
  assert.deepEqual(elevated, [])
  await writeFile(mark, "")
  await withdrawHost(home, host)
  assert.equal(elevated.length, 1)
  assert.deepEqual(notices, ["Setup needs administrator rights once, to remove the Browser's Chrome."])
  assert.deepEqual(await s.calls(), ["root uninstall-browser"])
  own["install-root.sh"] = "echo no such thing; exit 1"
  await withdrawHost(home, { ...host, path: s.bin })
  assert.match(notices.at(-1), /Chrome is still there\. An administrator can remove it as root:\nrm -r \/usr\/lib\/chariox\/browser \S*\/setup-browser$/)
  const loaded = join(s.profiles, "chariox-app-bwrap")
  await writeFile(loaded, "")
  await withdrawHost(home, { ...host, path: s.bin })
  assert.ok(notices.at(-1).endsWith(`\napparmor_parser -R ${loaded}\nrm ${loaded}`), "its permission is named too")
})

// Row 2977: Setup prepares Docker admission locks for Slices behind the same one elevation.
const sliceFiles = Object.fromEntries(SLICE_FILES.map(name => [name, `the slice text of ${name}`]))
test("Setup prepares Docker for Slices behind the same single elevation and stays silent without Docker", async t => {
  const works = { sandbox: true, linger: true }
  // Without Docker on PATH and nothing else missing, Setup needs no elevation.
  const noDocker = await machine(t, { state: works, slices: { files: sliceFiles }, slicesReady: async () => false })
  await prepareHost(noDocker.host)
  assert.deepEqual(noDocker.elevated, [])

  // With Docker on PATH and missing locks, Setup elevates once with SLICE_FILES and skips Browser.
  let ready = false
  const withDocker = await machine(t, { state: works, slices: { files: sliceFiles }, slicesReady: async given => { assert.equal(given, sliceFiles); return ready } })
  await tool(withDocker.host.path, "docker", "exit 0")
  await prepareHost(withDocker.host)
  assert.equal(withDocker.elevated.length, 1)
  assert.deepEqual(withDocker.args().slice(7, 11), ["-", "-", "-", "-"])
  assert.deepEqual(withDocker.args().slice(11), Object.values(sliceFiles))
  assert.match(withDocker.notices[0], /prepare Docker for Slices/)
  ready = true
  await prepareHost({ ...withDocker.host, slices: { files: sliceFiles } })
  assert.equal(withDocker.elevated.length, 1, "already provisioned locks need no second elevation")

  // On a bare machine that already elevates for Bubblewrap/Browser, Slices piggyback on that same elevation.
  const bare = await machine(t, { browser: { files, platform: "linux-x64" }, browserReady: async () => false, slices: { files: sliceFiles }, slicesReady: async () => false })
  await prepareHost(bare.host)
  assert.equal(bare.elevated.length, 1)
  assert.deepEqual(bare.args().slice(7, 11), Object.values(files))
  assert.deepEqual(bare.args().slice(11), Object.values(sliceFiles))
  assert.match(bare.notices[0], /prepare Docker for Slices; bring Chrome/)
})

test("a Slice preparation failure never blocks Setup and never sends the person to an administrator", async t => {
  const works = { sandbox: true, linger: true }
  for (const [code, says] of [
    [47, /Slices could not be prepared for Docker.*chariox-setup --repair/],
    [1, /Setup could not finish preparing Docker for Slices yet.*chariox-setup --repair/],
  ]) {
    const m = await machine(t, { code, state: works, slices: { files: sliceFiles }, slicesReady: async () => false })
    await tool(m.host.path, "docker", "exit 0")
    await prepareHost(m.host)
    await prepareHost(m.host)
    assert.equal(m.elevated.length, 1)
    assert.equal(m.notices.length, 2)
    assert.match(m.notices[1], says)
    assert.doesNotMatch(m.notices[1], /administrator/i)
  }

  // PREPARE runs install-root.sh install-slices, exits 47 on failure, and still runs Browser cleanly.
  const s = await steps(t, "exit 0"), log = join(s.dir, "calls")
  const okSlices = { ...sliceFiles, "install-root.sh": `echo "slices $* $(ls "$(dirname "$0")" | wc -l)" >>${log}` }
  const args = ["-", "-", "-", s.profiles, "", "", "600", "-", "-", "-", "-"]
  const good = s.run(PREPARE, [...args, ...SLICE_FILES.map(name => okSlices[name])])
  assert.equal(good.status, 0, good.stderr)
  assert.deepEqual(await s.calls(), ["slices install-slices 3"])

  const badSlices = { ...sliceFiles, "install-root.sh": `echo '[chariox-install] error: unsafe lock' >&2; exit 1` }
  const bad = s.run(PREPARE, [...args, ...SLICE_FILES.map(name => badSlices[name])])
  assert.equal(bad.status, 47)
  assert.match(bad.stderr, /unsafe lock/)
  assert.doesNotMatch(bad.stderr, /chariox-install/)
})

test("CHARIOX_LOCAL_INSTALL_ROOT and BROWSER_LOCK in env cannot redirect PREPARE or spoof readiness checks", async t => {
  const s = await steps(t, "exit 0"), log = join(s.dir, "calls")
  const envCheckSlices = {
    ...sliceFiles,
    "install-root.sh": `printf 'root=%s lock=%s\\n' "\${CHARIOX_LOCAL_INSTALL_ROOT:-}" "\${CHARIOX_LOCAL_INSTALL_BROWSER_LOCK:-}" >>${log}; [ -z "\${CHARIOX_LOCAL_INSTALL_ROOT:-}" ] && [ -z "\${CHARIOX_LOCAL_INSTALL_BROWSER_LOCK:-}" ]`,
  }
  const args = ["-", "-", "-", s.profiles, "", "", "600", "-", "-", "-", "-"]
  const prepared = spawnSync("/bin/sh", ["-c", `umask 077\n${PREPARE}`, "chariox-setup", ...args, ...SLICE_FILES.map(name => envCheckSlices[name])], {
    encoding: "utf8",
    timeout: 20_000,
    env: { PATH: `${s.bin}:/usr/bin:/bin`, CHARIOX_LOCAL_INSTALL_ROOT: s.dir, CHARIOX_LOCAL_INSTALL_BROWSER_LOCK: join(s.dir, "fake.lock") },
  })
  assert.equal(prepared.status, 0, prepared.stderr)
  assert.deepEqual(await s.calls(), ["root= lock="])

  // Readiness checks must strip both test-only override variables from process.env before spawning bash/python3.
  const prevRoot = process.env.CHARIOX_LOCAL_INSTALL_ROOT
  const prevLock = process.env.CHARIOX_LOCAL_INSTALL_BROWSER_LOCK
  process.env.CHARIOX_LOCAL_INSTALL_ROOT = s.dir
  process.env.CHARIOX_LOCAL_INSTALL_BROWSER_LOCK = join(s.dir, "fake.lock")
  t.after(() => {
    if (prevRoot === undefined) delete process.env.CHARIOX_LOCAL_INSTALL_ROOT
    else process.env.CHARIOX_LOCAL_INSTALL_ROOT = prevRoot
    if (prevLock === undefined) delete process.env.CHARIOX_LOCAL_INSTALL_BROWSER_LOCK
    else process.env.CHARIOX_LOCAL_INSTALL_BROWSER_LOCK = prevLock
  })
  const spoofCheckSh = `[ -n "\${CHARIOX_LOCAL_INSTALL_ROOT:-}\${CHARIOX_LOCAL_INSTALL_BROWSER_LOCK:-}" ]`
  assert.equal(await slicesReady({ ...sliceFiles, "install-root.sh": spoofCheckSh }), false)
  assert.equal(await browserReady({ ...files, "install-root.sh": spoofCheckSh }), false)
  const macSpoofFiles = Object.fromEntries(MACOS_SLICE_FILES.map(name => [name, name.endsWith(".py") ? "import os, sys\nsys.exit(0 if os.environ.get('CHARIOX_LOCAL_INSTALL_ROOT') or os.environ.get('CHARIOX_LOCAL_INSTALL_BROWSER_LOCK') else 1)\n" : ""]))
  assert.equal(await macosSlicesReady(macSpoofFiles), false)
})

const macosSliceFiles = Object.fromEntries(MACOS_SLICE_FILES.map(name => [name, `macos slice ${name}`]))
test("macOS Setup prepares Docker admission locks behind one sudo when Docker is present and stays silent without Docker", async t => {
  const dir = await folder(t), emptyBin = join(dir, "empty-bin"), dockerBin = join(dir, "docker-bin")
  await mkdir(emptyBin); await mkdir(dockerBin)
  await tool(dockerBin, "docker", "exit 0")

  // Without Docker, macOS host preparation stays silent and does not elevate.
  const noDockerElevated = []
  await prepareMacosSlices({
    uid: 501, path: emptyBin, dockerSearchPath: emptyBin, terminal: () => true,
    slices: { files: macosSliceFiles }, macosSlicesReady: async () => false,
    notice: () => { throw new Error("unexpected notice without Docker") },
    elevate: async argv => { noDockerElevated.push(argv); return 0 },
  })
  assert.deepEqual(noDockerElevated, [])

  // With Docker present and locks missing, macOS Setup elevates once with MACOS_SLICE_FILES.
  let ready = false
  const elevated = [], notices = []
  const slices = { files: macosSliceFiles }
  await prepareMacosSlices({
    uid: 501, path: dockerBin, dockerSearchPath: dockerBin, terminal: () => true,
    slices, macosSlicesReady: async given => { assert.equal(given, macosSliceFiles); return ready },
    notice: msg => notices.push(msg),
    elevate: async argv => { elevated.push(argv); ready = true; return 0 },
  })
  assert.equal(elevated.length, 1)
  assert.equal(elevated[0][0], "sudo")
  assert.deepEqual(elevated[0].slice(elevated[0].indexOf("chariox-setup") + 1), Object.values(macosSliceFiles))
  assert.match(notices[0], /prepare Docker for Slices/)
  assert.equal(slices.done, true)

  // Already ready: no second elevation.
  await prepareMacosSlices({
    uid: 501, path: dockerBin, dockerSearchPath: dockerBin, terminal: () => true,
    slices: { files: macosSliceFiles }, macosSlicesReady: async () => true,
    notice: () => { throw new Error("unexpected notice when ready") },
    elevate: async () => { throw new Error("unexpected elevation when ready") },
  })

  // Failure does not block Setup and never sends the person to an administrator.
  for (const code of [47, 1]) {
    const failNotices = []
    await prepareMacosSlices({
      uid: 501, path: dockerBin, dockerSearchPath: dockerBin, terminal: () => true,
      slices: { files: macosSliceFiles }, macosSlicesReady: async () => false,
      notice: msg => failNotices.push(msg),
      elevate: async () => code,
    })
    assert.equal(failNotices.length, 2)
    assert.match(failNotices[1], /chariox-setup --repair/)
    assert.doesNotMatch(failNotices[1], /administrator/i)
  }

  // PREPARE_MACOS_SLICES writes all 3 files to the expected layout and unsets CHARIOX_LOCAL_INSTALL_ROOT.
  const log = join(dir, "macos-calls")
  const runnable = {
    ...macosSliceFiles,
    [MACOS_SLICE_FILES[0]]: `import os, pathlib, sys
here = pathlib.Path(__file__).resolve().parents[1]
assert not os.environ.get("CHARIOX_LOCAL_INSTALL_ROOT")
assert not os.environ.get("CHARIOX_LOCAL_INSTALL_BROWSER_LOCK")
assert (here / "local-linux/provision-docker-admission-locks.py").is_file()
assert (here / "local-macos/dev.chariox.docker-admission-locks.plist").is_file()
pathlib.Path(${JSON.stringify(log)}).write_text("macos-slices-ok")
`,
  }
  const runMac = spawnSync("/bin/sh", ["-c", PREPARE_MACOS_SLICES, "chariox-setup", ...MACOS_SLICE_FILES.map(name => runnable[name])], {
    encoding: "utf8",
    timeout: 20_000,
    env: { PATH: process.env.PATH, CHARIOX_LOCAL_INSTALL_ROOT: dir, CHARIOX_LOCAL_INSTALL_BROWSER_LOCK: join(dir, "fake.lock") },
  })
  assert.equal(runMac.status, 0, runMac.stderr)
  assert.equal(await readFile(log, "utf8"), "macos-slices-ok")
})

test("row 3136: prepareSlices (--slices) repairs Linux and macOS Slices directly as root without sudo and fails cleanly without Docker", async t => {
  const dir = await folder(t), emptyBin = join(dir, "empty-bin"), dockerBin = join(dir, "docker-bin")
  await mkdir(emptyBin); await mkdir(dockerBin)
  await tool(dockerBin, "docker", "exit 0")

  // Linux: already ready skips elevation.
  const readyElevated = []
  assert.equal(await prepareSlices({
    uid: 0, path: dockerBin, slices: { files: sliceFiles, platform: "linux-x64" },
    slicesReady: async () => true, elevate: async argv => { readyElevated.push(argv); return 0 },
    notice: () => { throw new Error("unexpected notice when already ready") },
  }), true)
  assert.equal(readyElevated.length, 0)

  // Linux: missing Docker reports plain sentence without "administrator" or commands.
  const noDockerNotices = []
  assert.equal(await prepareSlices({
    uid: 0, path: emptyBin, slices: { files: sliceFiles, platform: "linux-x64" },
    slicesReady: async () => false, elevate: async () => { throw new Error("must not elevate without Docker") },
    notice: line => noDockerNotices.push(line),
  }), false)
  assert.deepEqual(noDockerNotices, ["Docker isn’t installed on this machine."])

  // Linux: running as root (uid 0) invokes /bin/sh directly (no nested sudo) with only SLICE_FILES.
  const linuxCalls = []
  assert.equal(await prepareSlices({
    uid: 0, path: dockerBin, profiles: dir, slices: { files: sliceFiles, platform: "linux-x64" },
    slicesReady: async () => false, elevate: async argv => { linuxCalls.push(argv); return 0 },
    notice: () => {},
  }), true)
  assert.equal(linuxCalls.length, 1)
  assert.equal(linuxCalls[0][0], "/bin/sh")
  assert.deepEqual(linuxCalls[0].slice(-3), SLICE_FILES.map(name => sliceFiles[name]))

  // macOS: running as root (uid 0) invokes PREPARE_MACOS_SLICES directly, and failure avoids "administrator" (not tried on a Mac).
  const macCalls = []
  assert.equal(await prepareSlices({
    uid: 0, path: dockerBin, dockerSearchPath: dockerBin, slices: { files: macosSliceFiles, platform: "darwin-arm64" },
    macosSlicesReady: async () => false, elevate: async argv => { macCalls.push(argv); return 0 },
    notice: () => {},
  }), true)
  assert.equal(macCalls.length, 1)
  assert.equal(macCalls[0][0], "/bin/sh")
  assert.deepEqual(macCalls[0].slice(-3), MACOS_SLICE_FILES.map(name => macosSliceFiles[name]))

  const macFailNotices = []
  assert.equal(await prepareSlices({
    uid: 0, path: dockerBin, dockerSearchPath: dockerBin, slices: { files: macosSliceFiles, platform: "darwin-arm64" },
    macosSlicesReady: async () => false, elevate: async () => 47,
    notice: line => macFailNotices.push(line),
  }), false)
  assert.equal(macFailNotices.length, 1)
  assert.doesNotMatch(macFailNotices[0], /administrator|--repair|sudo/i)
})
