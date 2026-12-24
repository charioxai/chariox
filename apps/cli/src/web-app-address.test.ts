// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { spawnSync } from "node:child_process"
import { mkdirSync, mkdtempSync, readdirSync, rmSync, utimesSync, writeFileSync } from "node:fs"
import { hostname, tmpdir } from "node:os"
import { join, resolve } from "node:path"
import test from "node:test"
import { topLevelHelpText } from "./agent-command-table.js"

const NOT_FOUND = "No Chariox address was found on this computer. Run Chariox Setup to connect it."
const secret = "synthetic-kernel-credential"

/** The real program, started the way the installed `chariox` is, in the home of a person without CHARIOX_* variables. */
function chariox(home: string, args: string[] = [], env: Record<string, string> = {}, entry = "release-main.js") {
  const result = spawnSync("bun", [resolve("dist", entry), ...args], {
    encoding: "utf8", timeout: 20_000, killSignal: "SIGKILL",
    env: { PATH: process.env.PATH!, HOME: home, TERM: "dumb", ...env },
  })
  assert.equal(result.signal, null, "chariox did not end")
  return result
}

function withHome(run: (home: string) => void) {
  const home = mkdtempSync(join(tmpdir(), "chx-web-app-"))
  try { run(home) } finally { rmSync(home, { recursive: true, force: true }) }
}

/** A kernel home as Setup leaves it: the kernel's Cloud state and, while it runs, its heartbeat. */
function kernelHome(home: string, id: string, options: { api?: string; running?: boolean; unlinked?: boolean; savedAt?: number; stateDir?: string }) {
  const kernels = join(home, "kernels")
  const stateDir = join(home, options.stateDir ?? "state")
  mkdirSync(stateDir, { recursive: true })
  mkdirSync(join(kernels, "active"), { recursive: true })
  const state = join(stateDir, "cloud-relay.json")
  writeFileSync(state, JSON.stringify({
    kernel_id: id, relay_url: "wss://relay.example/", relay_token: secret,
    profile: options.api ? { api_url: options.api, kernel_credential: secret, kernel_unlinked: options.unlinked ?? false } : null,
  }), { mode: 0o600 })
  if (options.savedAt) utimesSync(state, options.savedAt, options.savedAt)
  if (options.running) {
    writeFileSync(join(kernels, "active", `${id}.json`), JSON.stringify({
      schema_version: 1, kernel_id: id, machine_id: "machine-a", host: "127.0.0.1", port: 55139, heartbeat_at_ms: Date.now(),
    }))
  }
}

const setupHome = (home: string, id = "local") => join(home, ".chariox/dev/machines", id)

for (const entry of ["index.js", "release-main.js"]) {
  test(`${entry} without arguments names the web app of the running kernel's Cloud, prints the help and ends`, () => withHome(home => {
    kernelHome(setupHome(home), "kernel-setup", { api: "https://cloud.example", running: true })
    const files = () => readdirSync(join(home, ".chariox"), { recursive: true }).sort()
    const before = files()
    const result = chariox(home, [], {}, entry)
    assert.equal(result.status, 0, result.stderr)
    assert.equal(result.stdout, `Chariox is ready on ${hostname()}. Open https://cloud.example/terminal in your browser.\n\n${topLevelHelpText()}\n`)
    assert.equal(result.stderr, "")
    assert.deepEqual(files(), before, "the start writes nothing")
  }))
}

const sentence = (home: string, env: Record<string, string> = {}) => {
  const result = chariox(home, [], env)
  assert.equal(result.status, 0, result.stderr)
  assert.ok(result.stdout.endsWith(`\n\n${topLevelHelpText()}\n`))
  assert.ok(!result.stdout.includes(secret))
  return result.stdout.slice(0, result.stdout.indexOf("\n"))
}

test("a stopped kernel's address is still named, without calling it ready", () => withHome(home => {
  kernelHome(setupHome(home), "kernel-setup", { api: "https://cloud.example/" })
  assert.equal(sentence(home), "Open https://cloud.example/terminal in your browser.")
}))

test("the running kernel's Cloud wins over a stopped one, and of stopped ones the last saved", () => withHome(home => {
  kernelHome(join(home, ".chariox"), "kernel-old", { api: "https://old.example", savedAt: 1_000 })
  kernelHome(setupHome(home), "kernel-setup", { api: "https://new.example", savedAt: 500 })
  assert.equal(sentence(home), "Open https://old.example/terminal in your browser.")
  kernelHome(setupHome(home), "kernel-setup", { api: "https://new.example", savedAt: 500, running: true })
  assert.equal(sentence(home), `Chariox is ready on ${hostname()}. Open https://new.example/terminal in your browser.`)
}))

test("kernels running for two Clouds are both named, one Cloud only once", () => withHome(home => {
  kernelHome(setupHome(home, "a"), "kernel-a", { api: "https://one.example", running: true })
  kernelHome(setupHome(home, "b"), "kernel-b", { api: "https://one.example", running: true })
  assert.equal(sentence(home), `Chariox is ready on ${hostname()}. Open https://one.example/terminal in your browser.`)
  kernelHome(setupHome(home, "c"), "kernel-c", { api: "https://two.example", running: true })
  assert.equal(sentence(home), `Chariox is ready on ${hostname()}. Open https://one.example/terminal or https://two.example/terminal in your browser.`)
}))

test("a kernel whose [state] table names no path keeps its address beside its id", () => withHome(home => {
  kernelHome(setupHome(home), "kernel-setup", { api: "https://cloud.example", running: true, stateDir: "kernels/kernel-setup" })
  assert.equal(sentence(home), `Chariox is ready on ${hostname()}. Open https://cloud.example/terminal in your browser.`)
}))

test("another kernel's saved sign-in is not called ready", () => withHome(home => {
  kernelHome(setupHome(home), "kernel-former", { api: "https://former.example" })
  kernelHome(setupHome(home), "kernel-setup", { running: true, stateDir: "kernels/kernel-setup" })
  assert.equal(sentence(home), "Open https://former.example/terminal in your browser.")
}))

test("without a sign-in there is one clear sentence and the help", () => withHome(home => {
  assert.equal(sentence(home), NOT_FOUND)
  kernelHome(setupHome(home), "kernel-setup", { running: true })
  assert.equal(sentence(home), NOT_FOUND)
  kernelHome(setupHome(home), "kernel-setup", { api: "https://cloud.example", unlinked: true, running: true })
  assert.equal(sentence(home), NOT_FOUND)
  kernelHome(setupHome(home), "kernel-setup", { api: "javascript:alert(1)", running: true })
  assert.equal(sentence(home), NOT_FOUND)
}))

test("a home the person sets is the only one looked at", () => withHome(home => {
  kernelHome(setupHome(home), "kernel-setup", { api: "https://cloud.example", running: true })
  kernelHome(join(home, "own"), "kernel-own", { api: "https://own.example", running: true })
  assert.equal(sentence(home, { CHARIOX_HOME: join(home, "own") }), `Chariox is ready on ${hostname()}. Open https://own.example/terminal in your browser.`)
  assert.equal(sentence(home, { CHARIOX_HOME: join(home, "empty") }), NOT_FOUND)
}))

test("commands with arguments keep their own answer", () => withHome(home => {
  kernelHome(setupHome(home), "kernel-setup", { api: "https://cloud.example", running: true })
  for (const args of [["--help"], ["guide"], ["access", "request", "--no-wait"], ["--unknown"]]) {
    const { stdout, stderr } = chariox(home, args)
    assert.ok(stdout + stderr, args.join(" "))
    assert.doesNotMatch(stdout + stderr, /cloud\.example/, args.join(" "))
  }
}))
