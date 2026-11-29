// The fixture host: restart the fixture server (exact pid), read its server-side logs, and pipe a fixture needle into the scanner without it
// ever touching argv, env or this process's output. Requires explicit D3_FIXTURE_SSH_HOST and D3_FIXTURE_SSH_KEY (a key file path; never read here).
import { execFileSync, spawn } from "node:child_process"
import { createReadStream } from "node:fs"
import { posix } from "node:path"

const required = name => {
  const value = process.env[name]?.trim()
  if (!value) throw new Error(`Set ${name} explicitly before running the live D3 fixture transport; no host, key or public-host default is provided.`)
  return value
}

export function fixtureSshArgs() {
  return ["-o", "BatchMode=yes", "-o", "ConnectTimeout=15", "-i", required("D3_FIXTURE_SSH_KEY"), required("D3_FIXTURE_SSH_HOST")]
}

export const fixtureCommand = command => execFileSync("ssh", [...fixtureSshArgs(), command], { encoding: "utf8", maxBuffer: 16 * 1024 * 1024 })

const quote = value => "'" + value.replace(/'/g, "'\\''") + "'"
let fixtureRoot
function fixturePaths() {
  if (!fixtureRoot) {
    const home = fixtureCommand("printf '%s' \"$HOME\"").trim()
    if (!posix.isAbsolute(home) || /[\r\n\0]/.test(home)) throw new Error("The fixture SSH account must report an absolute HOME directory.")
    fixtureRoot = home
  }
  return {
    state: posix.join(fixtureRoot, "fixture-state"),
    pid: posix.join(fixtureRoot, "fixtures.pid"),
    log: posix.join(fixtureRoot, "fixtures.log"),
    source: posix.join(fixtureRoot, "d3"),
    qr: posix.join(fixtureRoot, "qr", "node_modules"),
    tlsKey: posix.join(fixtureRoot, "certs", "privkey.pem"),
    tlsCert: posix.join(fixtureRoot, "certs", "fullchain.pem"),
  }
}

export function restartFixtures({ name = required("D3_FIXTURE_PUBLIC_HOST"), qrFrom } = {}) {
  const paths = fixturePaths()
  fixtureCommand(`set -e; if [ -f ${quote(paths.pid)} ]; then kill "$(cat ${quote(paths.pid)})" 2>/dev/null || true; sleep 1; fi; rm -rf ${quote(paths.state)}; mkdir -m 700 ${quote(paths.state)}; cd ${quote(paths.source)}
    QR_FROM=${quote(qrFrom ?? paths.qr)} nohup node scripts/drills/vault-d3/fixtures/serve.mjs --state-dir ${quote(paths.state)} --host :: --public-host ${quote(name)} --alt-host ${quote(`alt.${name}`)} --base-port 8441 --tls-key ${quote(paths.tlsKey)} --tls-cert ${quote(paths.tlsCert)} >${quote(paths.log)} 2>&1 &
    echo $! > ${quote(paths.pid)}; sleep 2; cat ${quote(paths.log)} | head -c 600 >/dev/null`)
  return JSON.parse(fixtureCommand(`cat ${quote(posix.join(paths.state, "origins.json"))}`))
}
export function stopFixtures() {
  const paths = fixturePaths()
  return fixtureCommand(`if [ -f ${quote(paths.pid)} ]; then kill "$(cat ${quote(paths.pid)})" 2>/dev/null || true; rm -f ${quote(paths.pid)}; fi; rm -rf ${quote(paths.state)}; true`)
}
export const readFixtureNeedle = name => fixtureCommand(`cat ${quote(posix.join(fixturePaths().state, name))}`)
export async function fixtureState(origin) { const r = await fetch(origin + "/state"); return r.json() }

/** Run never-seen with a needle file piped to its stdin: {fixture: "/path on the fixture host"} or {file: "/local/path"}. Returns {status, stdout}: counts only. */
export function scanWithNeedle({ source, scanner, args }) {
  const sshArgs = source.fixture ? fixtureSshArgs() : null
  return new Promise(resolve => {
    const scan = spawn(process.execPath, [scanner, "--needle-stdin", ...args], { stdio: ["pipe", "pipe", "pipe"] })
    if (source.fixture) { const ssh = spawn("ssh", [...sshArgs, `cat ${source.fixture}`], { stdio: ["ignore", "pipe", "ignore"] }); ssh.stdout.pipe(scan.stdin) }
    else createReadStream(source.file).pipe(scan.stdin)
    let out = ""
    scan.stdout.on("data", c => { out += c }); scan.stderr.on("data", c => { out += c })
    scan.on("close", status => resolve({ status, stdout: out.trim() }))
  })
}
