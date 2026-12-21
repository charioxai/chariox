// MP-07 / MP-11: bootstrap must verify Setup before executing it, without ticket argv.
import assert from "node:assert/strict"
import { execFile } from "node:child_process"
import { createHash, generateKeyPairSync, sign } from "node:crypto"
import { mkdir, mkdtemp, readFile, realpath, readdir, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { promisify } from "node:util"
import test from "node:test"
import { renderInstallScript } from "./build-chariox-setup.mjs"
const execute = promisify(execFile), source = await readFile(new URL("../deploy/setup/install.sh", import.meta.url), "utf8")
async function harness(t, { platform = "Linux", arch = null, stockLibreSSL = false, openssl4 = false, linuxOnly = false } = {}) {
  const root = await mkdtemp(join(await realpath(tmpdir()), "chariox-setup-script-")); t.after(() => rm(root, { recursive: true, force: true }))
  const bin = join(root, "bin"), payload = join(root, "payload"), sig = join(root, "sig"), script = join(root, "install.sh"), log = join(root, "executed"), downloads = join(root, "downloads"), verifier = join(root, "verifier")
  await mkdir(bin)
  const keys = generateKeyPairSync("ed25519"), publicKeyHex = keys.publicKey.export({ format: "der", type: "spki" }).subarray(-32).toString("hex")
  const bytes = Buffer.from('#!/bin/sh\nprintf "%s\\n" "$*" > "$SETUP_FIXTURE_LOG"\nif [ "${1:-}" = "--enroll" ]; then IFS= read -r code; unset code; fi\n')
  const signedBytes = linuxOnly ? Buffer.from("chariox-linux-setup-sha256:" + createHash("sha256").update(bytes).digest("hex")) : bytes
  await writeFile(payload, bytes); await writeFile(sig, sign(null, signedBytes, keys.privateKey).toString("hex"))
  await writeFile(script, renderInstallScript(source, { version: "0.3.0", publicKeyHex, releaseBase: "https://releases.example.test", linuxOnly }))
  await writeFile(join(bin, "curl"), `#!/bin/sh\nprintf '%s\\n' "$@" >> "$SETUP_FIXTURE_DOWNLOAD_LOG"\noutput=\nsource="$SETUP_FIXTURE_PAYLOAD"\nfor arg do\n  if [ "$previous" = -o ]; then output=$arg; fi\n  case "$arg" in *.sig) source="$SETUP_FIXTURE_SIG" ;; esac\n  previous=$arg\ndone\nif [ -z "$output" ]; then cat "$SETUP_FIXTURE_SCRIPT"; else cp "$source" "$output"; fi\n`, { mode: 0o755 })
  const machine = arch ?? (platform === "Darwin" ? "arm64" : "x86_64")
  await writeFile(join(bin, "uname"), `#!/bin/sh\ncase "$1" in -s) echo ${platform};; -m) echo ${machine};; *) exit 1;; esac\n`, { mode: 0o755 })
  if (stockLibreSSL) {
    // MP-11: model the stock macOS version and upstream pkeyutl parser's -rawin refusal.
    await writeFile(join(bin, "openssl"), `#!/bin/sh
printf '%s\\n' "$*" >> "$SETUP_FIXTURE_VERIFIER_LOG"
case "$1" in
  version) echo 'LibreSSL 3.3.6'; exit 0 ;;
  pkeyutl)
    for arg do
      if [ "$arg" = -rawin ]; then echo 'unknown option: -rawin' >&2; exit 1; fi
    done ;;
esac
exit 1
`, { mode: 0o755 })
  }
  if (openssl4) {
    const executable = (await execute("sh", ["-c", "command -v openssl"])).stdout.trim()
    assert.match(executable, /^\/[A-Za-z0-9/_.-]+$/)
    await writeFile(join(bin, "openssl"), `#!/bin/sh\nif [ "$1" = version ]; then echo 'OpenSSL 4.0.3'; exit 0; fi\nexec '${executable}' "$@"\n`, { mode: 0o755 })
  }
  const env = { PATH: `${bin}:${process.env.PATH}`, HOME: root, TMPDIR: root, SETUP_FIXTURE_SCRIPT: script, SETUP_FIXTURE_LOG: log, SETUP_FIXTURE_PAYLOAD: payload, SETUP_FIXTURE_SIG: sig, SETUP_FIXTURE_DOWNLOAD_LOG: downloads, SETUP_FIXTURE_VERIFIER_LOG: verifier }
  const run = async (args = [], input) => {
    const child = execFile("sh", [script, ...args], { env, timeout: 15_000 })
    if (input) { child.stdin.on("error", () => {}); child.stdin.end(input) }
    return new Promise((yes, no) => { child.once("error", no); child.once("close", code => yes(code)) })
  }
  return { root, payload, sig, log, downloads, verifier, env, script, run }
}
for (const valid of [true, false]) {
  test(`MP-07/MP-11 compatible OpenSSL 4 label ${valid ? "verifies" : "refuses tampered"} signed Setup`, async t => {
    const h = await harness(t, { openssl4: true })
    if (!valid) await writeFile(h.sig, "b".repeat(128))
    const result = await execute("sh", [h.script], { env: h.env, timeout: 15_000 }).catch(error => error)
    assert.equal(result.code ?? 0, valid ? 0 : 1)
    if (valid) assert.equal(await readFile(h.log, "utf8"), "\n")
    else assert.match(result.stderr, /Setup signature refused/)
  })
}
for (const valid of [true, false]) {
  test(`MP-07/MP-11 Darwin stock LibreSSL reports its prerequisite before downloads (${valid ? "valid" : "invalid"} signature)`, async t => {
    const h = await harness(t, { platform: "Darwin", stockLibreSSL: true })
    if (!valid) await writeFile(h.sig, "b".repeat(128))
    const result = await execute("sh", [h.script], { env: h.env, timeout: 15_000 }).catch(error => error)
    assert.equal(result.code, 1)
    assert.match(result.stderr, /requires OpenSSL with Ed25519/)
    assert.match(result.stderr, /LibreSSL/)
    assert.match(result.stderr, /brew install openssl@3/)
    assert.match(result.stderr, /PATH/)
    assert.doesNotMatch(result.stderr, /Setup signature refused/)
    const verifier = await readFile(h.verifier, "utf8")
    assert.match(verifier, /^pkeyutl -verify /)
    assert.match(verifier, /-rawin/)
    assert.equal(verifier.trim().split("\n").length, 1)
    await assert.rejects(readFile(h.downloads))
    await assert.rejects(readFile(h.log))
    assert.equal((await readdir(h.root)).some(name => name.startsWith("chariox-setup.")), false)
  })
  test(`MP-07/MP-11 Darwin compatible OpenSSL ${valid ? "executes valid" : "refuses invalid"} signed Setup and cleans scratch`, async t => {
    const h = await harness(t, { platform: "Darwin" })
    if (!valid) await writeFile(h.sig, "b".repeat(128))
    const result = await execute("sh", [h.script], { env: h.env, timeout: 15_000 }).catch(error => error)
    assert.equal(result.code ?? 0, valid ? 0 : 1)
    assert.match(await readFile(h.downloads, "utf8"), /chariox-setup-0\.3\.0-darwin-arm64/)
    if (valid) assert.equal(await readFile(h.log, "utf8"), "\n")
    else {
      assert.match(result.stderr, /Setup signature refused/)
      await assert.rejects(readFile(h.log))
    }
    assert.equal((await readdir(h.root)).some(name => name.startsWith("chariox-setup.")), false)
  })
}
test("MP-07 script verifies public pin then starts device enrollment by default, and removes its scratch", async t => {
  const h = await harness(t)
  assert.equal(await h.run(), 0)
  assert.equal(await readFile(h.log, "utf8"), "\n")
  assert.equal((await readdir(h.root)).some(name => name.startsWith("chariox-setup.")), false)
})
test("MP-11 code stays on stdin; argv codes are refused before downloads/execution", async t => {
  const h = await harness(t)
  assert.equal(await h.run(["--enroll"], "synthetic-one-use-code\n"), 0)
  assert.equal(await readFile(h.log, "utf8"), "--enroll\n")
  await rm(h.log)
  assert.equal(await h.run(["--enroll", "must-not-be-an-argument"]), 1)
  await assert.rejects(readFile(h.log))
})
test("MP-07 corrupted Setup or signature never executes the payload", async t => {
  for (const field of ["payload", "sig"]) {
    const h = await harness(t)
    await writeFile(h[field], field === "payload" ? "#!/bin/sh\nexit 0\n" : "b".repeat(128))
    assert.equal(await h.run(), 1)
    await assert.rejects(readFile(h.log))
  }
})
test("MP-07 public build inputs reject shell syntax and missing release authority", () => {
  for (const patch of [{ version: "1;id" }, { publicKeyHex: "" }, { releaseBase: "https://x/'$(id)" }]) assert.throws(() => renderInstallScript(source, { version: "0.3.0", publicKeyHex: "a".repeat(64), releaseBase: "https://releases.example", ...patch }))
})

test("unaltered Cloud command enrolls in one paste with code on stdin and public API selection only", { skip: !process.env.CHARIOX_WEB_SETUP_CONFIG }, async t => {
  const { enrollmentCommand } = await import(process.env.CHARIOX_WEB_SETUP_CONFIG)
  const h = await harness(t)
  const copied = enrollmentCommand("https://downloads.example.test/install.sh", "synthetic-one-use-code", "https://cloud.example.test")
  const child = execFile("sh", ["-s"], { env: h.env, timeout: 15_000 })
  child.stdin.on("error", () => {}); child.stdin.end(copied + "\n")
  const code = await new Promise((yes, no) => { child.once("error", no); child.once("close", yes) })
  assert.equal(code, 0)
  assert.equal(await readFile(h.log, "utf8"), "--enroll --api-url https://cloud.example.test\n")
})


test("Linux sign-only bootstrap verifies the executable digest and rejects changed bytes", async t => {
  const h = await harness(t, { linuxOnly: true })
  assert.equal(await h.run(), 0)
  await rm(h.log)
  await writeFile(h.payload, "#!/bin/sh\nexit 0\n")
  assert.equal(await h.run(), 1)
  await assert.rejects(readFile(h.log))
})

test("Linux aarch64 selects linux-arm64 Setup, verifies Ed25519 signature, and rejects tampered bytes", async t => {
  const h = await harness(t, { platform: "Linux", arch: "aarch64" })
  assert.equal(await h.run(), 0)
  assert.match(await readFile(h.downloads, "utf8"), /chariox-setup-0\.3\.0-linux-arm64/)
  assert.equal(await readFile(h.log, "utf8"), "\n")
  await rm(h.log)
  await writeFile(h.payload, "#!/bin/sh\nexit 0\n")
  assert.equal(await h.run(), 1)
  await assert.rejects(readFile(h.log))
})

test("Row 1476: Darwin arm64 document-signed bootstrap verifies chariox-setup-sha256 digest and rejects tampered bytes", async t => {
  const root = await mkdtemp(join(await realpath(tmpdir()), "chariox-setup-darwin-digest-"))
  t.after(() => rm(root, { recursive: true, force: true }))
  const bin = join(root, "bin"), payload = join(root, "payload"), sig = join(root, "sig"), script = join(root, "install.sh"), log = join(root, "executed"), downloads = join(root, "downloads")
  await mkdir(bin)
  const keys = generateKeyPairSync("ed25519"), publicKeyHex = keys.publicKey.export({ format: "der", type: "spki" }).subarray(-32).toString("hex")
  const bytes = Buffer.from('#!/bin/sh\nprintf "%s\\n" "$*" > "$SETUP_FIXTURE_LOG"\n')
  const digest = createHash("sha256").update(bytes).digest("hex")
  await writeFile(payload, bytes)
  await writeFile(sig, sign(null, Buffer.from("chariox-setup-sha256:" + digest), keys.privateKey).toString("hex"))
  await writeFile(script, renderInstallScript(source, {
    version: "0.3.0",
    publicKeyHex,
    releaseBase: "https://releases.example.test",
    platforms: ["linux-x64", "linux-arm64", "darwin-arm64"],
    digestSigning: true,
  }))
  await writeFile(join(bin, "curl"), `#!/bin/sh\nprintf '%s\\n' "$@" >> "$SETUP_FIXTURE_DOWNLOAD_LOG"\noutput=\nsource="$SETUP_FIXTURE_PAYLOAD"\nfor arg do\n  if [ "$previous" = -o ]; then output=$arg; fi\n  case "$arg" in *.sig) source="$SETUP_FIXTURE_SIG" ;; esac\n  previous=$arg\ndone\nif [ -z "$output" ]; then cat "$SETUP_FIXTURE_SCRIPT"; else cp "$source" "$output"; fi\n`, { mode: 0o755 })
  await writeFile(join(bin, "uname"), "#!/bin/sh\ncase \"$1\" in -s) echo Darwin;; -m) echo arm64;; *) exit 1;; esac\n", { mode: 0o755 })
  const env = { PATH: `${bin}:${process.env.PATH}`, HOME: root, TMPDIR: root, SETUP_FIXTURE_SCRIPT: script, SETUP_FIXTURE_LOG: log, SETUP_FIXTURE_PAYLOAD: payload, SETUP_FIXTURE_SIG: sig, SETUP_FIXTURE_DOWNLOAD_LOG: downloads }
  const ok = await execute("sh", [script], { env, timeout: 15_000 }).catch(error => error)
  assert.equal(ok.code ?? 0, 0, ok.stderr)
  assert.match(await readFile(downloads, "utf8"), /chariox-setup-0\.3\.0-darwin-arm64/)
  assert.equal(await readFile(log, "utf8"), "\n")
  await rm(log)
  await writeFile(payload, "#!/bin/sh\nexit 0\n")
  const tampered = await execute("sh", [script], { env, timeout: 15_000 }).catch(error => error)
  assert.equal(tampered.code, 1)
  assert.match(tampered.stderr, /Setup signature refused/)
  await assert.rejects(readFile(log))
})

test("Row 1476: Darwin arm64 falls back to Homebrew openssl@3 candidate when PATH openssl is stock LibreSSL", async t => {
  const h = await harness(t, { platform: "Darwin", stockLibreSSL: true })
  const realOpenssl = (await execute("sh", ["-c", "command -v openssl"])).stdout.trim()
  const brewDir = join(h.root, "homebrew-openssl")
  await mkdir(brewDir)
  const brewOpenssl = join(brewDir, "openssl")
  await writeFile(brewOpenssl, `#!/bin/sh\nexec '${realOpenssl}' "$@"\n`, { mode: 0o755 })
  const result = await execute("sh", [h.script], {
    env: { ...h.env, CHARIOX_SETUP_OPENSSL_CANDIDATES: brewOpenssl },
    timeout: 15_000,
  }).catch(error => error)
  assert.equal(result.code ?? 0, 0, result.stderr)
  assert.equal(await readFile(h.log, "utf8"), "\n")
})
