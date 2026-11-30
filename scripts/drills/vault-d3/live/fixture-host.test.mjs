import assert from "node:assert/strict"
import { test, mock } from "node:test"
import childProcess from "node:child_process"
import { syncBuiltinESMExports } from "node:module"
import { mkdtempSync, readFileSync, existsSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import * as fixture from "./fixture-host.mjs"
import { startRevealCopyQr } from "../fixtures/reveal-copy-qr-page.mjs"
import { writeState } from "../fixtures/common.mjs"
import { createServer } from "node:net"
import { fixtureCommand, fixtureSshArgs, restartFixtures, scanWithNeedle } from "./fixture-host.mjs"

const settings = ["D3_FIXTURE_SSH_HOST", "D3_FIXTURE_SSH_KEY", "D3_FIXTURE_PUBLIC_HOST"]
function withSettings(values, action) {
  const previous = settings.map(name => process.env[name])
  try {
    for (const name of settings) {
      if (values[name] === undefined) delete process.env[name]
      else process.env[name] = values[name]
    }
    action()
  } finally {
    settings.forEach((name, i) => {
      if (previous[i] === undefined) delete process.env[name]
      else process.env[name] = previous[i]
    })
  }
}
const explicit = { D3_FIXTURE_SSH_HOST: "fixture-user@fixture.example.invalid", D3_FIXTURE_SSH_KEY: "/fixture-only/id_ed25519" }

test("SSH arguments use only the explicit fixture destination and key-file path", () => {
  withSettings(explicit, () => assert.deepEqual(fixtureSshArgs(), ["-o", "BatchMode=yes", "-o", "ConnectTimeout=15", "-i", explicit.D3_FIXTURE_SSH_KEY, explicit.D3_FIXTURE_SSH_HOST]))
})

test("missing or blank SSH settings refuse before running a command", () => {
  for (const name of settings.slice(0, 2)) {
    for (const value of [undefined, "", "  "]) {
      withSettings({ ...explicit, [name]: value }, () => {
        assert.throws(() => fixtureCommand("true"), { message: new RegExp(`Set ${name} explicitly`) })
      })
    }
  }
})

test("fixture restart needs an explicit public hostname before SSH starts", () => {
  for (const value of [undefined, "", "  "]) {
    withSettings({ ...explicit, D3_FIXTURE_PUBLIC_HOST: value }, () => assert.throws(() => restartFixtures(), /Set D3_FIXTURE_PUBLIC_HOST explicitly/))
  }
})

test("a remote needle requires transport configuration before starting the scanner", () => {
  withSettings({}, () => assert.throws(() => scanWithNeedle({ source: { fixture: "/fixture-only/needle" }, scanner: "/not-started/scanner.mjs", args: [] }), /Set D3_FIXTURE_SSH_KEY explicitly/))
})


// A real, single loopback listener is reserved by the OS; failures reject before
// ownership is returned, so there is no partially started multi-server fixture.
async function bindLoopback() {
  const server = createServer()
  await new Promise((resolve, reject) => {
    server.once("error", reject)
    server.listen(0, "127.0.0.1", resolve)
  })
  return server
}

test("a non-default SSH home controls server entry, TLS, origins, needle reads and cleanup", async () => {
  const home = mkdtempSync(join(tmpdir(), "d3-other-account "))
  const expectedState = join(home, "fixture-state")
  const saved = Object.fromEntries(settings.map(name => [name, process.env[name]]))
  const commands = []
  const homeCommand = `printf '%s' "$HOME"`
  let reveal, occupied
  const ssh = mock.method(childProcess, "execFileSync", (program, argv) => {
    assert.equal(program, "ssh", "only the mocked SSH transport is used")
    assert.deepEqual(argv.slice(0, -1), ["-o", "BatchMode=yes", "-o", "ConnectTimeout=15", "-i", explicit.D3_FIXTURE_SSH_KEY, explicit.D3_FIXTURE_SSH_HOST])
    const command = argv.at(-1)
    commands.push(command)
    if (command === homeCommand) return home
    if (command.startsWith("cat ")) {
      const quoted = /^cat '([^']+)'$/.exec(command)
      if (quoted && existsSync(quoted[1])) return readFileSync(quoted[1], "utf8")
      return "{}"
    }
    return ""
  })
  syncBuiltinESMExports()
  const flag = (command, name) => {
    const match = new RegExp("(?:^|\\s)" + name + " (?:'([^']*)'|([^\\s]+))").exec(command)
    assert.ok(match, `constructed server command includes ${name}`)
    return match[1] ?? match[2]
  }
  try {
    Object.assign(process.env, explicit, { D3_FIXTURE_PUBLIC_HOST: "fixture.example.invalid" })
    fixture.restartFixtures()
    const start = commands.find(command => command.includes("nohup node"))
    assert.ok(start, "the public restart constructs the actual server invocation")
    assert.equal(flag(start, "--state-dir"), expectedState, "server writes to the same non-default home as setup and reads")
    assert.equal(flag(start, "--tls-key"), join(home, "certs", "privkey.pem"))
    assert.equal(flag(start, "--tls-cert"), join(home, "certs", "fullchain.pem"))
    assert.equal(flag(start, "--public-host"), "fixture.example.invalid")
    assert.equal(flag(start, "--alt-host"), "alt.fixture.example.invalid")
    for (const path of [expectedState, join(home, "d3"), join(home, "fixtures.pid"), join(home, "fixtures.log"), join(home, "qr", "node_modules")]) assert.ok(start.includes("'" + path + "'"), "startup paths share the resolved root and are shell quoted")
    assert.ok(commands.includes(`cat '${join(expectedState, "origins.json")}'`))
    // Use the real reveal fixture and the same metadata writer as serve.mjs.
    // Hold another ephemeral listener to prove the OS chooses an available port.
    occupied = await bindLoopback()
    reveal = await startRevealCopyQr({ stateDir: flag(start, "--state-dir"), net: { host: "127.0.0.1", port: 0 } })
    const revealPort = Number(new URL(reveal.origin).port)
    assert.ok(revealPort > 0, "the OS assigns a concrete loopback port")
    assert.notEqual(revealPort, occupied.address().port, "the fixture does not reuse an occupied port")
    const origins = { reveal: reveal.origin }
    writeState(flag(start, "--state-dir"), "origins.json", origins)
    assert.ok(existsSync(join(expectedState, "origins.json")), "the shared entry writer records origins where restart reads them")
    assert.deepEqual(JSON.parse(readFileSync(join(expectedState, "origins.json"), "utf8")), origins, "the stored origin names the real ephemeral listener")
    const needlePath = join(expectedState, "f2-reveal.needle")
    assert.ok(existsSync(needlePath), "the real server creates the needle in that state directory")
    const received = fixture.readFixtureNeedle("f2-reveal.needle")
    assert.ok(received === readFileSync(needlePath, "utf8"), "the public needle reader uses the server-written file without printing its contents")
    const state = await (await fetch(reveal.origin + "/state")).text()
    assert.ok(!state.includes(received), "fixture state output retains hashes rather than the issued value")
    await reveal.close(); reveal = null

    fixture.stopFixtures()
    const cleanup = commands.at(-1)
    assert.ok(cleanup.includes(`rm -rf '${expectedState}'`))
    assert.ok(cleanup.includes(`cat '${join(home, "fixtures.pid")}'`))
    assert.equal(commands.filter(command => command === homeCommand).length, 1, "resolve the SSH home only once for the fixture lifecycle")
  } finally {
    if (reveal) await reveal.close()
    for (const listener of [occupied]) {
      if (listener?.listening) await new Promise(resolve => listener.close(resolve))
    }
    ssh.mock.restore(); syncBuiltinESMExports()
    for (const name of settings) {
      if (saved[name] === undefined) delete process.env[name]
      else process.env[name] = saved[name]
    }
    rmSync(home, { recursive: true, force: true })
  }
})
