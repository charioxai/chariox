import assert from "node:assert/strict"
import { chmod, mkdir, mkdtemp, readFile, rm, stat, writeFile } from "node:fs/promises"
import { existsSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { spawnSync } from "node:child_process"
import { test } from "node:test"
import { fileURLToPath } from "node:url"

// install-user.sh in a fake home, with id, python3 (the enrollment check) and systemctl stubbed.
const installer = fileURLToPath(new URL("../deploy/local-linux/install-user.sh", import.meta.url))

async function harness(t) {
  const base = await mkdtemp(join(tmpdir(), "chariox-install-user-"))
  t.after(() => rm(base, { recursive: true, force: true }))
  const stubs = join(base, "stubs")
  const home = join(base, "home")
  const bundle = join(base, "bundle/bin")
  for (const dir of [stubs, home, bundle]) await mkdir(dir, { recursive: true })
  const stub = async (name, body) => { await writeFile(join(stubs, name), `#!/bin/sh\n${body}\n`); await chmod(join(stubs, name), 0o755) }
  await stub("id", 'case "$1" in -u) echo 1000 ;; -un) echo alice ;; esac')
  await stub("python3", "exit 0")
  await stub("systemctl", `echo "$*" >> "${base}/systemctl.log"; case "$*" in *is-active*|*is-enabled*) [ -e "${base}/active" ] ;; esac; case "$*" in *start*) touch "${base}/active" ;; esac`)
  for (const name of ["chariox", "chariox-kernel", "chariox-app-wasm-worker"]) {
    await writeFile(join(bundle, name), `#!/bin/sh\necho ${name}\n`)
    await chmod(join(bundle, name), 0o755)
  }
  const runWith = (shell, ...args) => spawnSync("bash", [installer, ...args], {
    encoding: "utf8", env: { PATH: `${stubs}:${process.env.PATH}`, HOME: home, XDG_RUNTIME_DIR: join(base, "run"), ...shell },
  })
  const run = (...args) => runWith({}, ...args)
  return { base, home, bundle, run, runWith }
}

const mode = async path => (await stat(path)).mode & 0o777

test("the user install puts the WASM App worker beside the installed kernel, read-only for its owner", async t => {
  const { home, bundle, run } = await harness(t)
  const result = run("install", "--kernel", join(bundle, "chariox-kernel"))
  assert.equal(result.status, 0, result.stderr)
  const worker = join(home, ".local/bin/chariox-app-wasm-worker")
  assert.equal(await readFile(worker, "utf8"), "#!/bin/sh\necho chariox-app-wasm-worker\n")
  // The kernel trusts a worker it owns only when the owner cannot write it.
  assert.equal(await mode(worker), 0o555)
  assert.equal(await mode(join(home, ".local/bin/chariox-kernel")), 0o755)
  const again = run("install", "--kernel", join(bundle, "chariox-kernel"))
  assert.equal(again.status, 0, again.stderr)
  assert.match(again.stdout, /unchanged .*chariox-app-wasm-worker/)
  assert.equal(run("uninstall").status, 0)
  assert.equal(existsSync(worker), false)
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

// Row 497 review: the service reads kernel.env, and the browser host hands its worker only an allowlisted environment.
// A library path or encoder override exported only in the installing shell must not change the decision either way.
test("the user install probes the native codec with the service's environment, not the installing shell's", async t => {
  const { home, bundle, runWith } = await harness(t)
  const kernel = join(bundle, "chariox-kernel")
  const probe = async body => { await writeFile(kernel, `#!/bin/sh\nif [ "$1" = --display-native-codec-probe ]; then ${body}; exit 0; fi\necho chariox-kernel\n`); await chmod(kernel, 0o755) }
  const kernelEnv = async text => { await mkdir(join(home, ".config/chariox"), { recursive: true }); await writeFile(join(home, ".config/chariox/kernel.env"), text) }
  // FFmpeg found only through a library path: neither the shell's nor kernel.env's reaches the worker.
  await probe('[ -n "$LD_LIBRARY_PATH" ] || { echo "MD-DISPLAY: native codec unavailable: requires libavcodec.so.59 and its matching libavutil ABI; install that library or rebuild the kernel for this distribution (other FFmpeg majors are incompatible)" >&2; exit 1; }')
  for (const [shell, env] of [[{ LD_LIBRARY_PATH: "/opt/ffmpeg59/lib" }, ""], [{}, "LD_LIBRARY_PATH=/opt/ffmpeg59/lib\n"]]) {
    await kernelEnv(env)
    const refused = runWith(shell, "install", "--kernel", kernel)
    assert.notEqual(refused.status, 0, "the worker does not see this library path")
    assert.match(refused.stderr, /requires libavcodec\.so\.59/)
    assert.equal(existsSync(join(home, ".local/bin/chariox-kernel")), false)
  }
  // The x264 encoder is chosen by kernel.env, which the worker sees; a shell-only choice is not.
  await probe('[ "$CHARIOX_BROWSER_DISPLAY_SOFTWARE_ENCODER" != libx264 ] || { echo "MD-DISPLAY: native codec unavailable: requires libx264.so.164 ABI; install that library or rebuild the kernel for this distribution" >&2; exit 1; }')
  await kernelEnv("")
  const installed = runWith({ CHARIOX_BROWSER_DISPLAY_SOFTWARE_ENCODER: "libx264" }, "install", "--kernel", kernel)
  assert.equal(installed.status, 0, installed.stderr)
  await kernelEnv("# the service's settings\nCHARIOX_BROWSER_DISPLAY_SOFTWARE_ENCODER=\"libx264\"\n")
  const x264 = runWith({}, "install", "--kernel", kernel)
  assert.notEqual(x264.status, 0)
  assert.match(x264.stderr, /requires libx264/)
})
