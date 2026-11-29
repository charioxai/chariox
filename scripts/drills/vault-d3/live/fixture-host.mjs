// The fixture host: restart the fixture server (exact pid), read its server-side logs, and pipe a fixture needle into the scanner without it
// ever touching argv, env or this process's output. Requires explicit D3_FIXTURE_SSH_HOST and D3_FIXTURE_SSH_KEY (a key file path; never read here).
import { execFileSync, spawn } from "node:child_process"
import { createReadStream } from "node:fs"

const required = name => {
  const value = process.env[name]?.trim()
  if (!value) throw new Error(`Set ${name} explicitly before running the live D3 fixture transport; no host, key or public-host default is provided.`)
  return value
}

export function fixtureSshArgs() {
  return ["-o", "BatchMode=yes", "-o", "ConnectTimeout=15", "-i", required("D3_FIXTURE_SSH_KEY"), required("D3_FIXTURE_SSH_HOST")]
}

export const fixtureCommand = command => execFileSync("ssh", [...fixtureSshArgs(), command], { encoding: "utf8", maxBuffer: 16 * 1024 * 1024 })

export function restartFixtures({ name = required("D3_FIXTURE_PUBLIC_HOST"), qrFrom = "/home/user/qr/node_modules" } = {}) {
  fixtureCommand(`set -e; if [ -f ~/fixtures.pid ]; then kill $(cat ~/fixtures.pid) 2>/dev/null || true; sleep 1; fi; rm -rf ~/fixture-state; mkdir -m 700 ~/fixture-state; cd ~/d3
    QR_FROM=${qrFrom} nohup node scripts/drills/vault-d3/fixtures/serve.mjs --state-dir /home/user/fixture-state --host :: --public-host ${name} --alt-host alt.${name} --base-port 8441 --tls-key /home/user/certs/privkey.pem --tls-cert /home/user/certs/fullchain.pem >/home/user/fixtures.log 2>&1 &
    echo $! > ~/fixtures.pid; sleep 2; cat ~/fixtures.log | head -c 600 >/dev/null`)
  return JSON.parse(fixtureCommand("cat ~/fixture-state/origins.json"))
}
export const stopFixtures = () => fixtureCommand("if [ -f ~/fixtures.pid ]; then kill $(cat ~/fixtures.pid) 2>/dev/null || true; rm -f ~/fixtures.pid; fi; rm -rf ~/fixture-state; true")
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
