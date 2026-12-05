import assert from "node:assert/strict"
import { chmod, mkdir, mkdtemp, readFile, rm, stat, writeFile } from "node:fs/promises"
import { existsSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { spawnSync } from "node:child_process"
import { test } from "node:test"
import { fileURLToPath } from "node:url"

// install-user.sh in a fake home, with id, python3 (the enrollment check), systemctl and systemd-run stubbed. The
// systemd-run stub records its arguments and runs the command the way a service starts: without the caller's environment.
const installer = fileURLToPath(new URL("../deploy/local-linux/install-user.sh", import.meta.url))

async function harness(t) {
  const base = await mkdtemp(join(tmpdir(), "chariox-install-user-"))
  t.after(() => rm(base, { recursive: true, force: true }))
  const stubs = join(base, "stubs")
  const home = join(base, "home")
  const bundle = join(base, "bundle/bin")
  const bundleCodecs = join(base, "bundle/lib/chariox/display-codecs")
  for (const dir of [stubs, home, bundle, bundleCodecs]) await mkdir(dir, { recursive: true })
  const stub = async (name, body) => { await writeFile(join(stubs, name), `#!/bin/sh\n${body}\n`); await chmod(join(stubs, name), 0o755) }
  await stub("id", 'case "$1" in -u) echo 1000 ;; -un) echo alice ;; esac')
  await stub("python3", "exit 0")
  await stub("systemctl", `echo "$*" >> "${base}/systemctl.log"; case "$*" in *is-active*|*is-enabled*) [ -e "${base}/active" ] ;; esac; case "$*" in *start*) touch "${base}/active" ;; esac`)
  await stub("systemd-run", `printf '%s\\n' "$@" > "${base}/systemd-run.args"; while [ "$#" -gt 0 ]; do case "$1" in -p|--property) shift 2 ;; -*) shift ;; *) break ;; esac; done; exec env -i HOME="$HOME" PATH="$PATH" "$@"`)
  for (const name of ["chariox", "chariox-kernel", "chariox-app-wasm-worker", "chariox-app-node-worker"]) {
    await writeFile(join(bundle, name), `#!/bin/sh\necho ${name}\n`)
    await chmod(join(bundle, name), 0o755)
  }
  for (const name of ["libavcodec.so.61", "libavutil.so.59", "COPYING.LGPLv2.1", "FFMPEG-NOTICE.txt"]) {
    await writeFile(join(bundleCodecs, name), `CODEC-${name}\n`)
    await chmod(join(bundleCodecs, name), 0o644)
  }
  const runWith = (shell, ...args) => spawnSync("bash", [installer, ...args], {
    encoding: "utf8", env: { PATH: `${stubs}:${process.env.PATH}`, HOME: home, XDG_RUNTIME_DIR: join(base, "run"), ...shell },
  })
  const run = (...args) => runWith({}, ...args)
  return { base, home, bundle, bundleCodecs, run, runWith }
}

const mode = async path => (await stat(path)).mode & 0o777

test("the user install puts the WASM App worker beside the installed kernel, read-only for its owner", async t => {
  const { home, bundle, run } = await harness(t)
  const result = run("install", "--kernel", join(bundle, "chariox-kernel"))
  assert.equal(result.status, 0, result.stderr)
  const worker = join(home, ".local/bin/chariox-app-wasm-worker")
  const nodeWorker = join(home, ".local/bin/chariox-app-node-worker")
  assert.equal(await readFile(worker, "utf8"), "#!/bin/sh\necho chariox-app-wasm-worker\n")
  assert.equal(await readFile(nodeWorker, "utf8"), "#!/bin/sh\necho chariox-app-node-worker\n")
  // The kernel trusts workers it owns only when the owner cannot write them.
  assert.equal(await mode(worker), 0o555)
  assert.equal(await mode(nodeWorker), 0o555)
  assert.equal(await mode(join(home, ".local/bin/chariox-kernel")), 0o755)
  const again = run("install", "--kernel", join(bundle, "chariox-kernel"))
  assert.equal(again.status, 0, again.stderr)
  assert.match(again.stdout, /unchanged .*chariox-app-wasm-worker/)
  assert.match(again.stdout, /unchanged .*chariox-app-node-worker/)
  assert.equal(run("uninstall").status, 0)
  assert.equal(existsSync(worker), false)
  assert.equal(existsSync(nodeWorker), false)
})

test("the user install refuses a kernel without its worker beside it and changes nothing", async t => {
  const { home, bundle, run } = await harness(t)
  await rm(join(bundle, "chariox-app-wasm-worker"))
  const result = run("install", "--kernel", join(bundle, "chariox-kernel"))
  assert.notEqual(result.status, 0)
  assert.match(result.stderr, /chariox-app-wasm-worker is missing/)
  assert.equal(existsSync(join(home, ".local/bin")), false)
})

test("the user install copies the bundled CLI beside the kernel and removes it on uninstall", async t => {
  const { home, bundle, run } = await harness(t)
  const installed = join(home, ".local/bin/chariox")
  const kernel = join(bundle, "chariox-kernel")
  const first = run("install", "--kernel", kernel)
  assert.equal(first.status, 0, first.stderr)
  assert.equal(await mode(installed), 0o755)
  assert.equal(await readFile(installed, "utf8"), await readFile(join(bundle, "chariox"), "utf8"))
  const again = run("install", "--kernel", kernel)
  assert.equal(again.status, 0, again.stderr)
  assert.ok(again.stdout.split("\n").includes(`[chariox-install] unchanged ${installed}`))

  await writeFile(join(bundle, "chariox"), "#!/bin/sh\necho upgraded CLI\n")
  const upgraded = run("install", "--kernel", kernel)
  assert.equal(upgraded.status, 0, upgraded.stderr)
  assert.equal(await readFile(installed, "utf8"), "#!/bin/sh\necho upgraded CLI\n")
  assert.equal(run("uninstall").status, 0)
  assert.equal(existsSync(installed), false)
})

test("the user install refuses a kernel without its bundled CLI before installing anything", async t => {
  const { home, bundle, run } = await harness(t)
  await rm(join(bundle, "chariox"))
  const result = run("install", "--kernel", join(bundle, "chariox-kernel"))
  assert.notEqual(result.status, 0)
  assert.match(result.stderr, /chariox is missing/)
  assert.equal(existsSync(join(home, ".local/bin")), false)
})

test("the user install places bundled display codecs beside the kernel and refuses when missing", async t => {
  const { home, bundle, bundleCodecs, run } = await harness(t)
  const codecFiles = ["libavcodec.so.61", "libavutil.so.59", "COPYING.LGPLv2.1", "FFMPEG-NOTICE.txt"]
  const installed = codecFiles.map(name => join(home, ".local/lib/chariox/display-codecs", name))
  const ok = run("install", "--kernel", join(bundle, "chariox-kernel"))
  assert.equal(ok.status, 0, ok.stderr)
  for (const [index, path] of installed.entries()) {
    assert.equal(await mode(path), 0o644)
    assert.equal(await readFile(path, "utf8"), `CODEC-${codecFiles[index]}\n`)
  }
  assert.equal(run("uninstall").status, 0)
  for (const path of installed) assert.equal(existsSync(path), false)

  await rm(join(bundleCodecs, "libavcodec.so.61"))
  const missingLib = run("install", "--kernel", join(bundle, "chariox-kernel"))
  assert.notEqual(missingLib.status, 0)
  assert.match(missingLib.stderr, /libavcodec\.so\.61 is missing/)
  await writeFile(join(bundleCodecs, "libavcodec.so.61"), "CODEC-libavcodec.so.61\n")

  await rm(join(bundleCodecs, "COPYING.LGPLv2.1"))
  const missingLicense = run("install", "--kernel", join(bundle, "chariox-kernel"))
  assert.notEqual(missingLicense.status, 0)
  assert.match(missingLicense.stderr, /COPYING\.LGPLv2\.1 is missing/)
})

// Row 497: an L16 kernel built for FFmpeg 59 went onto hosts with only FFmpeg 62 and showed every Room Browser video as
// once-a-second stills. The install asks the kernel's own codec probe and refuses one whose codec library does not load
// here; a kernel that only lacks OpenH264 (installed on first use) or has no native display at all installs as before.
test("the user install refuses a kernel whose native codec library does not load on this machine", async t => {
  const { home, bundle, run } = await harness(t)
  const kernel = join(bundle, "chariox-kernel")
  const probe = async body => { await writeFile(kernel, `#!/bin/sh\nif [ "$1" = --display-native-codec-probe ]; then ${body}; fi\necho chariox-kernel\n`); await chmod(kernel, 0o755) }
  await probe('echo "MD-DISPLAY: native codec unavailable: requires libavcodec.so.59 and its matching libavutil ABI; install that library or rebuild the kernel for this distribution (other FFmpeg majors are incompatible)" >&2; echo "MD-DISPLAY: native stage native_codec_unavailable" >&2; exit 1')
  const refused = run("install", "--kernel", kernel)
  assert.notEqual(refused.status, 0)
  assert.match(refused.stderr, /requires libavcodec\.so\.59/)
  assert.match(refused.stderr, /video/)
  assert.equal(existsSync(join(home, ".local/bin/chariox-kernel")), false)
  for (const body of ['echo "MD-DISPLAY: native stage native_codec_unavailable" >&2; exit 1', 'echo "error: unknown argument" >&2; exit 2', 'echo "MP-08/MP-10: native decoder libavcodec.so.62"; exit 0']) {
    await probe(body)
    const installed = run("install", "--kernel", kernel)
    assert.equal(installed.status, 0, installed.stderr)
  }
})

// Row 497 review: the service's worker sees kernel.env as systemd reads it (an unquoted value loses its trailing
// whitespace) and never the installing shell's environment. The install hands the probe to systemd with the unit's own
// EnvironmentFile instead of reading kernel.env itself; the kernel's probe keeps only what the browser worker gets.
test("the user install probes the native codec in a systemd user service with the unit's environment file", async t => {
  const { base, home, bundle, runWith } = await harness(t)
  const kernel = join(bundle, "chariox-kernel")
  await mkdir(join(home, ".config/chariox"), { recursive: true })
  await writeFile(join(home, ".config/chariox/kernel.env"), "CHARIOX_BROWSER_DISPLAY_SOFTWARE_ENCODER=libx264   \n")
  const installed = runWith({ LD_LIBRARY_PATH: "/opt/ffmpeg59/lib", CHARIOX_BROWSER_DISPLAY_SOFTWARE_ENCODER: "libx264" }, "install", "--kernel", kernel)
  assert.equal(installed.status, 0, installed.stderr)
  const args = (await readFile(join(base, "systemd-run.args"), "utf8")).trimEnd().split("\n")
  const unit = await readFile(fileURLToPath(new URL("../deploy/local-linux/chariox-kernel.service", import.meta.url)), "utf8")
  const environmentFile = unit.match(/^EnvironmentFile=(.*)$/m)[1].replace("%h", home)
  assert.deepEqual(args, ["--user", "--wait", "--pipe", "--collect", "--quiet", "--property", `EnvironmentFile=${environmentFile}`, kernel, "--display-native-codec-probe"])
})

// Row 497 review: the kernel's probe stops a codec library stuck while loading at its deadline and says so with its own
// status. The install then goes on, with a warning: a probe that did not answer is not a codec that does not load.
test("the user install goes on with a warning when the kernel's codec probe timed out", async t => {
  const { home, bundle, run } = await harness(t)
  const kernel = join(bundle, "chariox-kernel")
  await writeFile(kernel, `#!/bin/sh\nif [ "$1" = --display-native-codec-probe ]; then echo "MD-DISPLAY: native codec probe timed out: the codec library did not load within 15 s" >&2; exit 75; fi\necho chariox-kernel\n`)
  await chmod(kernel, 0o755)
  const installed = run("install", "--kernel", kernel)
  assert.equal(installed.status, 0, installed.stderr)
  assert.match(installed.stderr, /warning: .*codec probe did not answer within its deadline/)
  assert.equal(existsSync(join(home, ".local/bin/chariox-kernel")), true)
})
