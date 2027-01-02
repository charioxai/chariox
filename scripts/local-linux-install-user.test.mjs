import assert from "node:assert/strict"
import { chmod, lstat, mkdir, mkdtemp, readdir, readFile, readlink, rm, stat, symlink, writeFile } from "node:fs/promises"
import { existsSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { execFileSync, spawn, spawnSync } from "node:child_process"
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
  const stubUid = process.getuid() || 1000
  await stub("id", `case "$1" in -u) echo ${stubUid} ;; -un) echo alice ;; esac`)
  await stub("python3", "exit 0")
  await stub("node", 'case "$1" in --version|-v) echo v24.11.0 ;; esac')
  await chmod(stubs, 0o700)
  const realPath = process.env.PATH
  const spawnAlive = () => {
    const child = spawn("sleep", ["60"], { stdio: "ignore" })
    t.after(() => { try { process.kill(child.pid, "SIGKILL") } catch {} })
    return child
  }
  const startProc = spawnAlive()
  const restartProc = spawnAlive()
  await stub("systemctl", `echo "$*" >> "${base}/systemctl.log"
write_pidfile() {
  if [ -e "${base}/nondumpable" ] && [ -f "${base}/main_pid" ]; then
    pdir="${home}/.chariox/state/kernel-pid"
    if [ -f "${base}/pidfile_home" ]; then
      pdir="$(cat "${base}/pidfile_home")/state/kernel-pid"
    fi
    port="19999"
    if [ -f "${base}/pidfile_port" ]; then
      port=$(cat "${base}/pidfile_port")
    fi
    mkdir -p "$pdir"
    tmp="$pdir/.$port.pid.tmp.$$"
    cat "${base}/main_pid" > "$tmp"
    mv -f "$tmp" "$pdir/$port.pid"
  fi
}
record_running_exe() {
  if [ -f "${home}/.local/bin/chariox-kernel" ]; then
    /usr/bin/env PATH="${realPath}" stat -L -c '%d:%i' -- "${home}/.local/bin/chariox-kernel" > "${base}/running_exe_id"
    /usr/bin/env PATH="${realPath}" realpath -e -- "${home}/.local/bin/chariox-kernel" > "${base}/running_exe_path"
  fi
}
current_active_state() {
  if [ -f "${base}/active_state" ]; then
    cat "${base}/active_state"
  elif [ -e "${base}/active" ]; then
    echo active
  else
    echo inactive
  fi
}
case "$*" in
  *is-active*) [ "$(current_active_state)" = "active" ] ;;
  *is-enabled*) [ -e "${base}/active" ] || [ -f "${base}/active_state" ] ;;
  *"show --property MainPID --value"*)
    if [ -e "${base}/empty_main_pid" ]; then echo 0
    elif [ -e "${base}/active" ] && [ -f "${base}/main_pid" ]; then cat "${base}/main_pid"
    else echo 0
    fi
    ;;
  *"show --property ActiveState --value"*)
    current_active_state
    ;;
  *"reload chariox-kernel.service"*)
    if [ -f "${home}/.chariox/kernels/test-daemon/hot-reload-request.json" ]; then
      cp "${home}/.chariox/kernels/test-daemon/hot-reload-request.json" "${base}/observed-reload-request.json"
    fi
    if [ -e "${base}/fail_reload" ]; then exit 1; fi
    if [ -e "${base}/refuse_reload" ]; then
      if [ -e "${base}/write_pidfile_on_refused_reload" ]; then
        write_pidfile
      fi
      exit 0
    fi
    record_running_exe
    write_pidfile
    rm -f "${home}/.chariox/state/hot-reload-request.json" "${home}/.chariox/kernels"/*/hot-reload-request.json 2>/dev/null || true
    ;;
  *"restart chariox-kernel.service"*)
    rm -f "${base}/active_state"
    touch "${base}/active"
    if [ ! -e "${base}/preserve_main_pid" ]; then
      echo ${restartProc.pid} > "${base}/main_pid"
    fi
    record_running_exe
    if [ ! -e "${base}/skip_start_pidfile" ]; then write_pidfile; fi
    ;;
  *"start chariox-kernel.service"*)
    rm -f "${base}/active_state"
    touch "${base}/active"
    if [ ! -e "${base}/preserve_main_pid" ]; then
      echo ${startProc.pid} > "${base}/main_pid"
    fi
    record_running_exe
    if [ ! -e "${base}/skip_start_pidfile" ]; then write_pidfile; fi
    ;;
  *"disable --now"*)
    rm -f "${base}/active" "${base}/active_state" "${base}/main_pid" "${base}/running_exe_id" "${base}/running_exe_path"
    ;;
esac`)
  await stub("readlink", `for last; do :; done
if [ -e "${base}/nondumpable" ]; then
  if [ -f "${base}/main_pid" ]; then
    mpid=$(cat "${base}/main_pid")
    if [ "$last" = "/proc/$mpid/exe" ]; then exit 1; fi
  fi
  for pf in "${home}/.chariox/state/kernel-pid"/*.pid; do
    [ -f "$pf" ] || continue
    ppid=$(tr -d '[:space:]' < "$pf" 2>/dev/null || true)
    if [ -n "$ppid" ] && [ "$last" = "/proc/$ppid/exe" ]; then exit 1; fi
  done
  if [ -f "${base}/pidfile_home" ]; then
    ph=$(cat "${base}/pidfile_home")
    for pf in "$ph/state/kernel-pid"/*.pid; do
      [ -f "$pf" ] || continue
      ppid=$(tr -d '[:space:]' < "$pf" 2>/dev/null || true)
      if [ -n "$ppid" ] && [ "$last" = "/proc/$ppid/exe" ]; then exit 1; fi
    done
  fi
fi
if [ -f "${base}/main_pid" ]; then
  pid=$(cat "${base}/main_pid")
  if [ "$last" = "/proc/$pid/exe" ]; then
    run_id=$(cat "${base}/running_exe_id" 2>/dev/null || true)
    run_path=$(cat "${base}/running_exe_path" 2>/dev/null || true)
    if [ -n "$run_path" ] && [ -n "$run_id" ]; then
      path_id=$(/usr/bin/env PATH="${realPath}" stat -L -c '%d:%i' -- "$run_path" 2>/dev/null || true)
      if [ "$path_id" = "$run_id" ]; then
        printf '%s\\n' "$run_path"
      else
        printf '%s (deleted)\\n' "$run_path"
      fi
      exit 0
    fi
    exit 1
  fi
fi
exec /usr/bin/env PATH="${realPath}" readlink "$@"`)
  await stub("stat", `for last; do :; done
if [ -f "${base}/main_pid" ]; then
  pid=$(cat "${base}/main_pid")
  if [ "$last" = "/proc/$pid/exe" ]; then
    if [ -e "${base}/nondumpable" ]; then
      exit 1
    fi
    cat "${base}/running_exe_id"
    exit 0
  fi
fi
exec /usr/bin/env PATH="${realPath}" stat "$@"`)
  await stub("systemd-run", `printf '%s\\n' "$@" > "${base}/systemd-run.args"; while [ "$#" -gt 0 ]; do case "$1" in -p|--property) shift 2 ;; -*) shift ;; *) break ;; esac; done; exec env -i HOME="$HOME" PATH="$PATH" "$@"`)
  for (const name of ["chariox", "chariox-kernel", "chariox-app-wasm-worker", "chariox-app-node-worker"]) {
    await writeFile(join(bundle, name), `#!/bin/sh\necho ${name}\n`)
    await chmod(join(bundle, name), 0o755)
  }
  for (const name of ["libavcodec.so.61", "libavutil.so.59", "libva.so.2", "libva-drm.so.2", "libdrm.so.2", "COPYING.LGPLv2.1", "COPYING.VAAPI-MIT", "FFMPEG-NOTICE.txt"]) {
    await writeFile(join(bundleCodecs, name), `CODEC-${name}\n`)
    await chmod(join(bundleCodecs, name), 0o644)
  }
  const runWith = (shell, ...args) => spawnSync("bash", [installer, ...args], {
    encoding: "utf8", env: { PATH: `${stubs}:${process.env.PATH}`, HOME: home, XDG_RUNTIME_DIR: join(base, "run"), ...shell },
  })
  const run = (...args) => runWith({}, ...args)
  return { base, stubs, home, bundle, bundleCodecs, run, runWith, spawnAlive }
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
  const codecFiles = ["libavcodec.so.61", "libavutil.so.59", "libva.so.2", "libva-drm.so.2", "libdrm.so.2", "COPYING.LGPLv2.1", "COPYING.VAAPI-MIT", "FFMPEG-NOTICE.txt"]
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
  await probe('echo "MD-DISPLAY: native codec unavailable: missing bundled release library /opt/chariox/lib/chariox/display-codecs/libavutil.so.59 (cannot open shared object file); reinstall the complete Chariox release" >&2; echo "MD-DISPLAY: native stage native_codec_incompatible" >&2; exit 1')
  const refused = run("install", "--kernel", kernel)
  assert.notEqual(refused.status, 0)
  assert.match(refused.stderr, /missing bundled release library.*libavutil\.so\.59/)
  assert.match(refused.stderr, /video/)
  assert.equal(existsSync(join(home, ".local/bin/chariox-kernel")), false)
  for (const body of ['echo "MD-DISPLAY: native codec unavailable: missing OpenH264 ABI 8 library /opt/chariox/libopenh264.so.8 (not found)" >&2; echo "MD-DISPLAY: native stage native_codec_unavailable" >&2; exit 1', 'echo "error: unknown argument" >&2; exit 2', 'echo "MP-08/MP-10: native decoder libavcodec.so.61"; exit 0']) {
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
  const environmentFile = unit.match(/^EnvironmentFile=(.*kernel\.env)$/m)[1].replace("%h", home)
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

test("the user install configures CHARIOX_NODE_BIN in node-runtime.env, preserves user kernel.env, and refuses untrusted or unsupported Node < 22", async t => {
  const { base, stubs, home, bundle, run } = await harness(t)
  const kernel = join(bundle, "chariox-kernel")
  const configDir = join(home, ".config/chariox")
  const nodeEnvFile = join(configDir, "node-runtime.env")
  const userKernelEnv = join(configDir, "kernel.env")

  // Untrusted world-writable Node binary is rejected BEFORE executing --version.
  const trapSentinel = join(base, "trap-ran")
  const trapNode = join(stubs, "world-writable-node")
  await writeFile(trapNode, `#!/bin/sh\necho executed > "${trapSentinel}"\necho v24.11.0\n`)
  await chmod(trapNode, 0o777)
  const badPerms = run("install", "--kernel", kernel, "--node", trapNode)
  assert.notEqual(badPerms.status, 0)
  assert.match(badPerms.stderr, /untrusted or writable by group\/other/)
  assert.equal(existsSync(trapSentinel), false, "untrusted Node candidate must never be executed")
  assert.equal(existsSync(join(home, ".local/bin")), false)

  // Missing Node is rejected before installing anything.
  const missingNode = run("install", "--kernel", kernel, "--node", join(stubs, "no-such-node"))
  assert.notEqual(missingNode.status, 0)
  assert.equal(existsSync(join(home, ".local/bin")), false)

  // Pre-existing user kernel.env (even a symlink to dotfiles!) must NEVER be modified or replaced.
  await mkdir(configDir, { recursive: true })
  const dotfilesEnv = join(base, "dotfiles-kernel.env")
  const userEnvContent = "CHARIOX_CUSTOM_FLAG=keep-me\nCHARIOX_LOG_LEVEL=debug\n"
  await writeFile(dotfilesEnv, userEnvContent)
  await symlink(dotfilesEnv, userKernelEnv)

  // Valid Node v24 succeeds and persists CHARIOX_NODE_BIN idempotently in node-runtime.env (mode 0600).
  const ok = run("install", "--kernel", kernel)
  assert.equal(ok.status, 0, ok.stderr)
  assert.match(await readFile(nodeEnvFile, "utf8"), /^CHARIOX_NODE_BIN=.*\/stubs\/node$/m)
  assert.equal(await mode(nodeEnvFile), 0o600)
  assert.equal((await lstat(userKernelEnv)).isSymbolicLink(), true, "user kernel.env symlink must stay untouched")
  assert.equal(await readFile(userKernelEnv, "utf8"), userEnvContent)

  const unitFile = join(home, ".config/systemd/user/chariox-kernel.service")
  const unitText = await readFile(unitFile, "utf8")
  const nodeEnvIdx = unitText.indexOf("EnvironmentFile=-%h/.config/chariox/node-runtime.env")
  const kernelEnvIdx = unitText.indexOf("EnvironmentFile=-%h/.config/chariox/kernel.env")
  assert.ok(nodeEnvIdx >= 0 && kernelEnvIdx > nodeEnvIdx, "unit must load node-runtime.env before user kernel.env")

  const again = run("install", "--kernel", kernel)
  assert.equal(again.status, 0, again.stderr)
  assert.match(again.stdout, /unchanged .*node-runtime\.env/)
  assert.equal(await readFile(userKernelEnv, "utf8"), userEnvContent)

  // Unsupported Node v18 is rejected before modifying installed files.
  const oldNode = join(stubs, "old-node")
  await writeFile(oldNode, '#!/bin/sh\necho v18.20.0\n')
  await chmod(oldNode, 0o755)
  const badVer = run("install", "--kernel", kernel, "--node", oldNode)
  assert.notEqual(badVer.status, 0)
  assert.match(badVer.stderr, /Node\.js >= 22 is required/)
  assert.match(await readFile(nodeEnvFile, "utf8"), /^CHARIOX_NODE_BIN=.*\/stubs\/node$/m)

  // Symlinked node-runtime.env must fail loudly BEFORE replacing any installed binary.
  await rm(nodeEnvFile)
  const symlinkTarget = join(base, "victim.env")
  await writeFile(symlinkTarget, "DO_NOT_OVERWRITE=1\n")
  await symlink(symlinkTarget, nodeEnvFile)
  const installedNames = ["chariox", "chariox-kernel", "chariox-app-wasm-worker", "chariox-app-node-worker"]
  const priorInstalled = {}
  for (const name of installedNames) {
    priorInstalled[name] = await readFile(join(home, ".local/bin", name), "utf8")
    await writeFile(join(bundle, name), `#!/bin/sh\necho upgraded-v2-${name}\n`)
    await chmod(join(bundle, name), 0o755)
  }
  const badLink = run("install", "--kernel", kernel)
  assert.notEqual(badLink.status, 0)
  assert.match(badLink.stderr, /must not be a symlink/)
  assert.doesNotMatch(badLink.stdout, /done: the kernel runs/)
  assert.equal(await readFile(symlinkTarget, "utf8"), "DO_NOT_OVERWRITE=1\n")
  assert.equal(existsSync(`${nodeEnvFile}.chariox-new`), false, "failed install must not leave staged temp file")
  for (const name of installedNames) {
    assert.equal(
      await readFile(join(home, ".local/bin", name), "utf8"),
      priorInstalled[name],
      `refused upgrade must not partially overwrite installed ${name}`,
    )
  }

  // Uninstall removes installer-owned node-runtime.env while leaving user kernel.env untouched.
  assert.equal(run("uninstall").status, 0)
  assert.equal(existsSync(nodeEnvFile), false)
  assert.equal((await lstat(userKernelEnv)).isSymbolicLink(), true)
  assert.equal(await readFile(userKernelEnv, "utf8"), userEnvContent)
})

test("a failure during final node-runtime.env publish rolls back upgraded binaries and preserves prior configuration", async t => {
  const { stubs, home, bundle, run } = await harness(t)
  const kernel = join(bundle, "chariox-kernel")
  const configDir = join(home, ".config/chariox")
  const nodeEnvFile = join(configDir, "node-runtime.env")
  const binDir = join(home, ".local/bin")
  const lockDir = join(home, ".local/share/chariox")
  const installedNames = ["chariox", "chariox-kernel", "chariox-app-wasm-worker", "chariox-app-node-worker"]

  // 1. Initial v1 install succeeds cleanly.
  const v1 = run("install", "--kernel", kernel)
  assert.equal(v1.status, 0, v1.stderr)
  const priorBytes = {}
  const priorModes = {}
  for (const name of installedNames) {
    const p = join(binDir, name)
    priorBytes[name] = await readFile(p, "utf8")
    priorModes[name] = await mode(p)
  }
  const priorStart = await readFile(join(home, ".local/lib/chariox/start-kernel.sh"), "utf8")
  const priorNodeEnv = await readFile(nodeEnvFile, "utf8")
  assert.match(priorNodeEnv, /^CHARIOX_NODE_BIN=.*\/stubs\/node$/m)

  // 2. Stage v2 binaries and a second trusted Node binary so commit_node_env must publish,
  //    then inject a fault on `mv` ONLY for the final publish of node-runtime.env (AFTER all binaries were replaced).
  for (const name of installedNames) {
    await writeFile(join(bundle, name), `#!/bin/sh\necho upgraded-v2-${name}\n`)
    await chmod(join(bundle, name), 0o755)
  }
  const nodeV2 = join(stubs, "node-v2")
  await writeFile(nodeV2, '#!/bin/sh\ncase "$1" in --version|-v) echo v24.12.0 ;; esac\n')
  await chmod(nodeV2, 0o755)

  const mvStub = join(stubs, "mv")
  await writeFile(
    mvStub,
    `#!/bin/sh
for last; do :; done
if [ "$last" = "${nodeEnvFile}" ]; then
  echo "simulated final publish failure for $last" >&2
  exit 1
fi
exec /usr/bin/env PATH="${process.env.PATH}" mv "$@"
`,
  )
  await chmod(mvStub, 0o755)

  const failed = run("install", "--kernel", kernel, "--node", nodeV2)
  assert.notEqual(failed.status, 0)
  assert.match(failed.stderr, /failed to publish .*node-runtime\.env/)
  assert.doesNotMatch(failed.stdout, /done: the kernel runs/)

  // 3. Every previously installed binary, mode, start script, and node-runtime.env MUST be restored intact.
  for (const name of installedNames) {
    const p = join(binDir, name)
    assert.equal(await readFile(p, "utf8"), priorBytes[name], `failed final publish must roll back ${name}`)
    assert.equal(await mode(p), priorModes[name], `failed final publish must preserve mode of ${name}`)
  }
  assert.equal(await readFile(join(home, ".local/lib/chariox/start-kernel.sh"), "utf8"), priorStart)
  assert.equal(await readFile(nodeEnvFile, "utf8"), priorNodeEnv)
  assert.equal(await mode(nodeEnvFile), 0o600)

  // 4. No leftover temp staging or backup directories remain after rollback.
  const configEntries = await readdir(configDir)
  assert.equal(configEntries.some(name => name.includes(".chariox-new")), false)
  const lockEntries = await readdir(lockDir)
  assert.equal(lockEntries.some(name => name.startsWith(".install-backup.")), false)

  // 5. Removing the fault lets the v2 upgrade succeed cleanly.
  await rm(mvStub)
  const recovered = run("install", "--kernel", kernel, "--node", nodeV2)
  assert.equal(recovered.status, 0, recovered.stderr)
  assert.match(await readFile(nodeEnvFile, "utf8"), /^CHARIOX_NODE_BIN=.*\/stubs\/node-v2$/m)
  for (const name of installedNames) {
    assert.equal(await readFile(join(binDir, name), "utf8"), `#!/bin/sh\necho upgraded-v2-${name}\n`)
  }
})

test("rollback preserves pre-existing symlinks and reports restore errors to stderr", async t => {
  const { base, stubs, home, bundle, run } = await harness(t)
  const kernel = join(bundle, "chariox-kernel")
  const configDir = join(home, ".config/chariox")
  const nodeEnvFile = join(configDir, "node-runtime.env")
  const binDir = join(home, ".local/bin")
  const cliPath = join(binDir, "chariox")
  const kernelInstalled = join(binDir, "chariox-kernel")

  // 1. Pre-existing symlink at ~/.local/bin/chariox must be restored via ln -sfn on rollback, not deleted.
  await mkdir(binDir, { recursive: true })
  const customCliTarget = join(base, "custom-cli")
  await writeFile(customCliTarget, "#!/bin/sh\necho custom-cli\n")
  await chmod(customCliTarget, 0o755)
  await symlink(customCliTarget, cliPath)

  const mvStub = join(stubs, "mv")
  await writeFile(
    mvStub,
    `#!/bin/sh
for last; do :; done
if [ "$last" = "${nodeEnvFile}" ]; then
  echo "simulated final publish failure" >&2
  exit 1
fi
exec /usr/bin/env PATH="${process.env.PATH}" mv "$@"
`,
  )
  await chmod(mvStub, 0o755)

  const failedFirst = run("install", "--kernel", kernel)
  assert.notEqual(failedFirst.status, 0)
  assert.equal((await lstat(cliPath)).isSymbolicLink(), true, "pre-existing symlink must be restored on rollback")
  assert.equal(await readlink(cliPath), customCliTarget)
  assert.equal(existsSync(kernelInstalled), false, "newly installed kernel must be removed on rollback")

  // 2. Complete a normal v1 install, then fail both final publish and restoring the current symlink:
  //    rollback must emit an explicit warning to stderr instead of swallowing the restore error.
  await rm(mvStub)
  const v1 = run("install", "--kernel", kernel)
  assert.equal(v1.status, 0, v1.stderr)
  const currentLink = join(home, ".local/lib/chariox/current")

  await writeFile(kernel, "#!/bin/sh\necho upgraded-v2-kernel\n")
  await chmod(kernel, 0o755)
  const nodeV2 = join(stubs, "node-v2")
  await writeFile(nodeV2, '#!/bin/sh\ncase "$1" in --version|-v) echo v24.12.0 ;; esac\n')
  await chmod(nodeV2, 0o755)

  await writeFile(
    mvStub,
    `#!/bin/sh
prev=""
for arg; do
  prev="$last"
  last="$arg"
done
if [ "$last" = "${nodeEnvFile}" ]; then
  echo "simulated final publish failure" >&2
  exit 1
fi
case "$prev" in
  *.chariox-restore.*)
    if [ "$last" = "${currentLink}" ]; then
      echo "simulated restore mv failure" >&2
      exit 1
    fi
    ;;
esac
exec /usr/bin/env PATH="${process.env.PATH}" mv "$@"
`,
  )
  await chmod(mvStub, 0o755)

  const failedRestore = run("install", "--kernel", kernel, "--node", nodeV2)
  assert.notEqual(failedRestore.status, 0)
  assert.match(failedRestore.stderr, /rollback warning: failed to restore .*current/)
})

test("row 1288: binary-only upgrade hot-reloads chariox-kernel to preserve unlocked Vault, while env/unit changes cold-restart and reload failure falls back to restart", async t => {
  const { base, stubs, bundle, bundleCodecs, run } = await harness(t)
  const kernel = join(bundle, "chariox-kernel")
  const logFile = join(base, "systemctl.log")
  const readLog = async () => (await readFile(logFile, "utf8")).trim().split("\n").filter(Boolean)

  // 1. Initial install starts the inactive service.
  const v1 = run("install", "--kernel", kernel)
  assert.equal(v1.status, 0, v1.stderr)
  assert.ok((await readLog()).includes("--user start chariox-kernel.service"))

  // 2. Unchanged re-install issues neither reload nor restart.
  await writeFile(logFile, "")
  const noop = run("install", "--kernel", kernel)
  assert.equal(noop.status, 0, noop.stderr)
  const noopLog = await readLog()
  assert.equal(noopLog.some(l => l.includes("reload chariox-kernel") || l.includes("restart chariox-kernel")), false, `unexpected service action: ${noopLog}`)

  // 3. Binary-only upgrades (kernel, workers, display codecs) MUST hot-reload (SIGUSR2) rather than cold-restart.
  await writeFile(logFile, "")
  await writeFile(kernel, "#!/bin/sh\necho upgraded-kernel-v2\n")
  await chmod(kernel, 0o755)
  await writeFile(join(bundle, "chariox-app-wasm-worker"), "#!/bin/sh\necho upgraded-wasm-v2\n")
  await chmod(join(bundle, "chariox-app-wasm-worker"), 0o755)
  await writeFile(join(bundleCodecs, "libavcodec.so.61"), "CODEC-v2\n")
  const binUpgrade = run("install", "--kernel", kernel)
  assert.equal(binUpgrade.status, 0, binUpgrade.stderr)
  const binLog = await readLog()
  assert.ok(binLog.includes("--user reload chariox-kernel.service"), `expected hot reload, got: ${binLog}`)
  assert.equal(binLog.includes("--user restart chariox-kernel.service"), false, `binary-only upgrade must not cold-restart: ${binLog}`)

  // 4. Environment change (--node -> node-runtime.env), even combined with a binary change, MUST cold-restart so systemd re-reads EnvironmentFile.
  await writeFile(logFile, "")
  await writeFile(join(bundle, "chariox-app-node-worker"), "#!/bin/sh\necho upgraded-node-worker-v2\n")
  await chmod(join(bundle, "chariox-app-node-worker"), 0o755)
  const nodeV2 = join(stubs, "node-v2")
  await writeFile(nodeV2, '#!/bin/sh\ncase "$1" in --version|-v) echo v24.12.0 ;; esac\n')
  await chmod(nodeV2, 0o755)
  const envUpgrade = run("install", "--kernel", kernel, "--node", nodeV2)
  assert.equal(envUpgrade.status, 0, envUpgrade.stderr)
  const envLog = await readLog()
  assert.ok(envLog.includes("--user restart chariox-kernel.service"), `expected cold restart on node-runtime.env change, got: ${envLog}`)
  assert.equal(envLog.includes("--user reload chariox-kernel.service"), false, `env change must cold-restart, not reload: ${envLog}`)

  // 5. When `systemctl --user reload` exits non-zero on a binary-only upgrade, fall back cleanly to cold restart with a stderr notice.
  await writeFile(join(base, "fail_reload"), "1\n")
  await writeFile(logFile, "")
  await writeFile(kernel, "#!/bin/sh\necho upgraded-kernel-v3\n")
  await chmod(kernel, 0o755)
  const fallback = run("install", "--kernel", kernel, "--node", nodeV2)
  assert.equal(fallback.status, 0, fallback.stderr)
  assert.match(fallback.stderr, /reload chariox-kernel\.service failed; falling back to restart/)
  const fbLog = await readLog()
  assert.ok(fbLog.includes("--user reload chariox-kernel.service"), `expected reload attempt first: ${fbLog}`)
  assert.ok(fbLog.includes("--user restart chariox-kernel.service"), `expected restart fallback: ${fbLog}`)
})

test("row 1288: when SIGUSR2 reload delivery succeeds but kernel refuses preparation, install fails without cold restart and re-running the same bundle retries reload", async t => {
  const { base, home, bundle, bundleCodecs, runWith } = await harness(t)
  const kernel = join(bundle, "chariox-kernel")
  const logFile = join(base, "systemctl.log")
  const readLog = async () => (await readFile(logFile, "utf8")).trim().split("\n").filter(Boolean)
  const runFast = (...args) => runWith({ CHARIOX_INSTALL_RELOAD_TIMEOUT_SECS: "1" }, ...args)

  // Seed a realistic kernel state dir so we also verify hot-reload-request.json is written and cleaned up.
  const stateDir = join(home, ".chariox/kernels/test-daemon")
  await mkdir(stateDir, { recursive: true })
  await writeFile(join(stateDir, "state.db"), "")

  // 1. Initial install starts the service on v1.
  const v1 = runFast("install", "--kernel", kernel)
  assert.equal(v1.status, 0, v1.stderr)
  const pidBefore = (await readFile(join(base, "main_pid"), "utf8")).trim()

  // 2. Stage v2 binary while simulating a kernel that receives SIGUSR2 (systemctl reload exits 0)
  //    but refuses preparation asynchronously and keeps running the old binary.
  await writeFile(join(base, "refuse_reload"), "1\n")
  await writeFile(logFile, "")
  await writeFile(kernel, "#!/bin/sh\necho upgraded-kernel-v2\n")
  await chmod(kernel, 0o755)
  const refused = runFast("install", "--kernel", kernel)
  assert.notEqual(refused.status, 0, "refused hot reload must not report success")
  assert.match(refused.stderr, /hot reload.*did not complete|refused/i)
  assert.doesNotMatch(refused.stdout, /done: the kernel runs/)
  const refusedLog = await readLog()
  assert.ok(refusedLog.includes("--user reload chariox-kernel.service"), `expected reload attempt: ${refusedLog}`)
  assert.equal(refusedLog.includes("--user restart chariox-kernel.service"), false, `refused reload must NOT silently cold-restart and relock Vault: ${refusedLog}`)
  assert.equal((await readFile(join(base, "main_pid"), "utf8")).trim(), pidBefore, "same PID keeps running")
  assert.equal(existsSync(join(base, "observed-reload-request.json")), true, "hot-reload-request.json must be written before SIGUSR2")
  const reqPayload = JSON.parse(await readFile(join(base, "observed-reload-request.json"), "utf8"))
  assert.equal(typeof reqPayload.deadline_unix_ms, "number")
  assert.equal(existsSync(join(stateDir, "hot-reload-request.json")), false, "unread reload deadline file must be cleaned up")

  // 3. Re-running with the EXACT SAME v2 bundle (all files unchanged on disk!) MUST detect the
  //    stale running kernel and retry the hot reload, succeeding once preparation is allowed.
  await rm(join(base, "refuse_reload"))
  await writeFile(logFile, "")
  const retried = runFast("install", "--kernel", kernel)
  assert.equal(retried.status, 0, retried.stderr)
  assert.match(retried.stdout, /done: the kernel runs/)
  const retryLog = await readLog()
  assert.ok(retryLog.includes("--user reload chariox-kernel.service"), `retry with unchanged files must re-issue reload: ${retryLog}`)
  assert.equal(retryLog.includes("--user restart chariox-kernel.service"), false, `retry must stay hot reload: ${retryLog}`)
  assert.equal((await readFile(join(base, "main_pid"), "utf8")).trim(), pidBefore, "hot reload keeps same MainPID")

  // 4. Once the running kernel matches the installed binary, another run with the same bundle is a no-op.
  await writeFile(logFile, "")
  const settled = runFast("install", "--kernel", kernel)
  assert.equal(settled.status, 0, settled.stderr)
  const settledLog = await readLog()
  assert.equal(settledLog.some(l => l.includes("reload chariox-kernel") || l.includes("restart chariox-kernel")), false, `settled install must not reload again: ${settledLog}`)

  // 5. Worker/codec-only upgrade (chariox-kernel bytes unchanged) also observes reload refusal
  //    and retries cleanly when re-run with the same bundle.
  await writeFile(join(base, "refuse_reload"), "1\n")
  await writeFile(logFile, "")
  await writeFile(join(bundleCodecs, "libavcodec.so.61"), "CODEC-v3\n")
  const codecRefused = runFast("install", "--kernel", kernel)
  assert.notEqual(codecRefused.status, 0, "codec-only reload refusal must also be observed and reported")
  assert.doesNotMatch(codecRefused.stdout, /done: the kernel runs/)

  await rm(join(base, "refuse_reload"))
  await writeFile(logFile, "")
  const codecRetried = runFast("install", "--kernel", kernel)
  assert.equal(codecRetried.status, 0, codecRetried.stderr)
  const codecRetryLog = await readLog()
  assert.ok(codecRetryLog.includes("--user reload chariox-kernel.service"), `codec-only retry must re-issue reload: ${codecRetryLog}`)
  assert.equal(codecRetryLog.includes("--user restart chariox-kernel.service"), false)
})

test("row 2953: upgrade keeps the running kernel's release intact while reload is refused, then prunes old releases only after takeover", async t => {
  const { base, home, bundle, bundleCodecs, runWith } = await harness(t)
  const kernel = join(bundle, "chariox-kernel")
  const releasesDir = join(home, ".local/lib/chariox/releases")
  const currentLink = join(home, ".local/lib/chariox/current")
  const runFast = (...args) => runWith({ CHARIOX_INSTALL_RELOAD_TIMEOUT_SECS: "1" }, ...args)

  // 1. Fresh v1 install creates one versioned release and points current + facades at it.
  const v1 = runFast("install", "--kernel", kernel)
  assert.equal(v1.status, 0, v1.stderr)
  const v1Target = await readlink(currentLink)
  assert.match(v1Target, /^releases\/[0-9a-f]{32}$/)
  const v1RelDir = join(home, ".local/lib/chariox", v1Target)
  const v1RunningPath = (await readFile(join(base, "running_exe_path"), "utf8")).trim()
  assert.equal(v1RunningPath, join(v1RelDir, "bin/chariox-kernel"))
  assert.equal(await mode(join(v1RelDir, "bin/chariox-app-wasm-worker")), 0o555)
  assert.equal(await mode(join(v1RelDir, "bin/chariox-app-node-worker")), 0o555)
  assert.equal(await mode(join(v1RelDir, "lib/chariox/display-codecs/libavcodec.so.61")), 0o644)

  // 2. Upgrade to v2 while reload is refused: v1 release MUST stay intact (not unlinked / not "(deleted)").
  await writeFile(join(base, "refuse_reload"), "1\n")
  await writeFile(kernel, "#!/bin/sh\necho upgraded-kernel-v2\n")
  await chmod(kernel, 0o755)
  await writeFile(join(bundle, "chariox-app-wasm-worker"), "#!/bin/sh\necho upgraded-wasm-v2\n")
  await chmod(join(bundle, "chariox-app-wasm-worker"), 0o755)
  await writeFile(join(bundleCodecs, "libavcodec.so.61"), "CODEC-v2\n")
  const v2Refused = runFast("install", "--kernel", kernel)
  assert.notEqual(v2Refused.status, 0)
  const v2Target = await readlink(currentLink)
  assert.notEqual(v2Target, v1Target)
  assert.equal(existsSync(join(v1RelDir, "bin/chariox-kernel")), true, "running kernel's v1 binary must stay on disk while reload is pending")
  assert.equal(await readFile(join(v1RelDir, "bin/chariox-kernel"), "utf8"), "#!/bin/sh\necho chariox-kernel\n")
  assert.equal(await readFile(join(v1RelDir, "bin/chariox-app-wasm-worker"), "utf8"), "#!/bin/sh\necho chariox-app-wasm-worker\n")
  assert.equal(await readFile(join(v1RelDir, "lib/chariox/display-codecs/libavcodec.so.61"), "utf8"), "CODEC-libavcodec.so.61\n")
  assert.equal(await readFile(join(home, ".local/bin/chariox-kernel"), "utf8"), "#!/bin/sh\necho upgraded-kernel-v2\n")

  // 3. A second consecutive upgrade to v3 while reload is still refused STILL keeps v1 intact.
  await writeFile(kernel, "#!/bin/sh\necho upgraded-kernel-v3\n")
  await chmod(kernel, 0o755)
  const v3Refused = runFast("install", "--kernel", kernel)
  assert.notEqual(v3Refused.status, 0)
  const v3Target = await readlink(currentLink)
  assert.notEqual(v3Target, v2Target)
  assert.equal(existsSync(join(v1RelDir, "bin/chariox-kernel")), true, "v1 must remain on disk across consecutive refused upgrades")
  assert.equal((await readdir(releasesDir)).length, 3)

  // 4. Once reload is allowed and v3 takes over, v2, which never ran, is pruned; v1, the one that ran before v3, stays.
  await rm(join(base, "refuse_reload"))
  const v3TakenOver = runFast("install", "--kernel", kernel)
  assert.equal(v3TakenOver.status, 0, v3TakenOver.stderr)
  const remaining = (await readdir(releasesDir)).sort()
  assert.deepEqual(remaining, [v1Target, v3Target].map(target => target.replace(/^releases\//, "")).sort())
  const v3RunningPath = (await readFile(join(base, "running_exe_path"), "utf8")).trim()
  assert.equal(v3RunningPath, join(home, ".local/lib/chariox", v3Target, "bin/chariox-kernel"))
})

test("row 2953: non-dumpable kernel (EACCES on /proc/pid/exe) detects reload refusal, retries takeover via kernel-pid file, and prunes only after takeover", async t => {
  const { base, home, bundle, runWith } = await harness(t)
  const kernel = join(bundle, "chariox-kernel")
  const releasesDir = join(home, ".local/lib/chariox/releases")
  const currentLink = join(home, ".local/lib/chariox/current")
  const logFile = join(base, "systemctl.log")
  const readLog = async () => (await readFile(logFile, "utf8")).trim().split("\n").filter(Boolean)
  const runFast = (...args) => runWith({ CHARIOX_INSTALL_RELOAD_TIMEOUT_SECS: "1" }, ...args)

  // Simulate PR_SET_DUMPABLE(0): /proc/$pid/exe returns EACCES to ordinary user.
  await writeFile(join(base, "nondumpable"), "1\n")

  // 1. Fresh v1 install starts service, records running release, and writes kernel-pid file.
  const v1 = runFast("install", "--kernel", kernel)
  assert.equal(v1.status, 0, v1.stderr)
  const v1Id = (await readlink(currentLink)).replace(/^releases\//, "")

  // 2. Idempotent re-run on non-dumpable kernel must NOT falsely reload.
  await writeFile(logFile, "")
  const noop = runFast("install", "--kernel", kernel)
  assert.equal(noop.status, 0, noop.stderr)
  assert.equal((await readLog()).some(l => l.includes("reload") || l.includes("restart")), false)

  // 3. Upgrade v1 -> v2 while reload is refused: fails without cold restart and keeps v1 intact.
  await writeFile(join(base, "refuse_reload"), "1\n")
  await writeFile(kernel, "#!/bin/sh\necho nondumpable-v2\n")
  await chmod(kernel, 0o755)
  const refused = runFast("install", "--kernel", kernel)
  assert.notEqual(refused.status, 0)
  const v2Id = (await readlink(currentLink)).replace(/^releases\//, "")
  assert.notEqual(v2Id, v1Id)
  assert.deepEqual((await readdir(releasesDir)).sort(), [v1Id, v2Id].sort(), "v1 must stay on disk when non-dumpable reload is refused")

  // 4. Retry v2 once reload is allowed: detects stale non-dumpable kernel, reloads, sees new pidfile inode, and keeps v1 as the release before it.
  await rm(join(base, "refuse_reload"))
  await writeFile(logFile, "")
  const retried = runFast("install", "--kernel", kernel)
  assert.equal(retried.status, 0, retried.stderr)
  assert.ok((await readLog()).includes("--user reload chariox-kernel.service"))
  assert.deepEqual((await readdir(releasesDir)).sort(), [v1Id, v2Id].sort())

  // 5. Re-run v2 once settled is a clean no-op.
  await writeFile(logFile, "")
  const settled = runFast("install", "--kernel", kernel)
  assert.equal(settled.status, 0, settled.stderr)
  assert.equal((await readLog()).some(l => l.includes("reload") || l.includes("restart")), false)

  // 6. The next upgrade prunes v1.
  await writeFile(kernel, "#!/bin/sh\necho nondumpable-v3\n")
  const next = runFast("install", "--kernel", kernel)
  assert.equal(next.status, 0, next.stderr)
  const v3Id = (await readlink(currentLink)).replace(/^releases\//, "")
  assert.deepEqual((await readdir(releasesDir)).sort(), [v2Id, v3Id].sort())
})

test("row 2953: upgrading from a legacy flat install transitions to versioned releases and failed publish cleans up the staged release", async t => {
  const { stubs, home, bundle, run } = await harness(t)
  const kernel = join(bundle, "chariox-kernel")
  const binDir = join(home, ".local/bin")
  const codecDir = join(home, ".local/lib/chariox/display-codecs")
  const releasesDir = join(home, ".local/lib/chariox/releases")
  const currentLink = join(home, ".local/lib/chariox/current")
  const nodeEnvFile = join(home, ".config/chariox/node-runtime.env")

  // 1. Seed a legacy flat install (regular files, no releases/ or current).
  await mkdir(binDir, { recursive: true })
  await mkdir(codecDir, { recursive: true })
  for (const name of ["chariox", "chariox-kernel", "chariox-app-wasm-worker", "chariox-app-node-worker"]) {
    await writeFile(join(binDir, name), `#!/bin/sh\necho legacy-${name}\n`)
    await chmod(join(binDir, name), name.includes("worker") ? 0o555 : 0o755)
  }
  await writeFile(join(codecDir, "libavcodec.so.61"), "LEGACY-CODEC\n")

  // 2. Running install migrates cleanly to versioned release + facade symlinks.
  const migrated = run("install", "--kernel", kernel)
  assert.equal(migrated.status, 0, migrated.stderr)
  assert.equal((await lstat(currentLink)).isSymbolicLink(), true)
  assert.equal((await lstat(join(binDir, "chariox-kernel"))).isSymbolicLink(), true)
  assert.equal((await lstat(join(codecDir, "libavcodec.so.61"))).isSymbolicLink(), true)
  const v1Rel = (await readlink(currentLink)).replace(/^releases\//, "")
  assert.deepEqual(await readdir(releasesDir), [v1Rel])

  // 3. A failed v2 publish rolls back current AND removes the unused staged v2 release directory.
  await writeFile(kernel, "#!/bin/sh\necho v2-rolled-back\n")
  await chmod(kernel, 0o755)
  const nodeV2 = join(stubs, "node-v2")
  await writeFile(nodeV2, '#!/bin/sh\ncase "$1" in --version|-v) echo v24.12.0 ;; esac\n')
  await chmod(nodeV2, 0o755)
  const mvStub = join(stubs, "mv")
  await writeFile(mvStub, `#!/bin/sh
for last; do :; done
if [ "$last" = "${nodeEnvFile}" ]; then exit 1; fi
exec /usr/bin/env PATH="${process.env.PATH}" mv "$@"
`)
  await chmod(mvStub, 0o755)
  const failed = run("install", "--kernel", kernel, "--node", nodeV2)
  assert.notEqual(failed.status, 0)
  assert.equal(await readlink(currentLink), `releases/${v1Rel}`)
  assert.deepEqual(await readdir(releasesDir), [v1Rel], "rolled-back v2 release directory must be removed")
  await rm(mvStub)

  // 4. Uninstall cleans up releases/, current, facades, and running-release.env.
  assert.equal(run("uninstall").status, 0)
  assert.equal(existsSync(releasesDir), false)
  assert.equal(existsSync(currentLink), false)
  assert.equal(existsSync(join(home, ".local/share/chariox/running-release.env")), false)
})

test("row 2953 point 1: unknown or unmarked directories inside releases/ survive both pruning and uninstall", async t => {
  const { home, bundle, run } = await harness(t)
  const kernel = join(bundle, "chariox-kernel")
  const releasesDir = join(home, ".local/lib/chariox/releases")
  const currentLink = join(home, ".local/lib/chariox/current")

  const v1 = run("install", "--kernel", kernel)
  assert.equal(v1.status, 0, v1.stderr)
  const v1Id = (await readlink(currentLink)).replace(/^releases\//, "")

  // Place both a manually named dir and a 32-hex dir lacking the installer marker beside our release.
  const manualDir = join(releasesDir, "manual-backup")
  const unmarkedHexDir = join(releasesDir, "0123456789abcdef0123456789abcdef")
  await mkdir(manualDir, { recursive: true })
  await mkdir(unmarkedHexDir, { recursive: true })
  await writeFile(join(manualDir, "keep.txt"), "user-data\n")
  await writeFile(join(unmarkedHexDir, "keep.txt"), "unmarked-data\n")

  // Two upgrades: v1 is pruned with the second, BOTH foreign directories must survive.
  await writeFile(kernel, "#!/bin/sh\necho upgraded-between\n")
  await chmod(kernel, 0o755)
  assert.equal(run("install", "--kernel", kernel).status, 0)
  await writeFile(kernel, "#!/bin/sh\necho upgraded-v2\n")
  const v2 = run("install", "--kernel", kernel)
  assert.equal(v2.status, 0, v2.stderr)
  const v2Id = (await readlink(currentLink)).replace(/^releases\//, "")
  assert.notEqual(v2Id, v1Id)
  assert.equal(existsSync(join(releasesDir, v1Id)), false, "superseded installer-owned v1 should be pruned")
  assert.equal(await readFile(join(manualDir, "keep.txt"), "utf8"), "user-data\n", "manual folder must survive prune")
  assert.equal(await readFile(join(unmarkedHexDir, "keep.txt"), "utf8"), "unmarked-data\n", "unmarked 32-hex folder must survive prune")

  // Uninstall removes only installer-owned v2 and leaves foreign directories + non-empty releases/ intact.
  const un = run("uninstall")
  assert.equal(un.status, 0, un.stderr)
  assert.equal(existsSync(join(releasesDir, v2Id)), false, "installer-owned v2 should be removed by uninstall")
  assert.equal(await readFile(join(manualDir, "keep.txt"), "utf8"), "user-data\n", "manual folder must survive uninstall")
  assert.equal(await readFile(join(unmarkedHexDir, "keep.txt"), "utf8"), "unmarked-data\n", "unmarked 32-hex folder must survive uninstall")
})

test("row 2953 point 2: pruning fails closed when service is active with empty MainPID or in transitional reloading state", async t => {
  const { base, home, bundle, runWith } = await harness(t)
  const kernel = join(bundle, "chariox-kernel")
  const releasesDir = join(home, ".local/lib/chariox/releases")
  const currentLink = join(home, ".local/lib/chariox/current")
  const runFast = (...args) => runWith({ CHARIOX_INSTALL_RELOAD_TIMEOUT_SECS: "1" }, ...args)

  assert.equal(runFast("install", "--kernel", kernel).status, 0)
  const v1Id = (await readlink(currentLink)).replace(/^releases\//, "")

  await writeFile(join(base, "refuse_reload"), "1\n")
  await writeFile(kernel, "#!/bin/sh\necho v2-kernel\n")
  await chmod(kernel, 0o755)
  assert.notEqual(runFast("install", "--kernel", kernel).status, 0)
  const v2Id = (await readlink(currentLink)).replace(/^releases\//, "")

  // Case A: service reports ActiveState=active but MainPID=0 -> MUST NOT prune v1.
  await rm(join(base, "refuse_reload"))
  await writeFile(join(base, "empty_main_pid"), "1\n")
  const emptyPidRun = runFast("install", "--kernel", kernel)
  assert.equal(emptyPidRun.status, 0, emptyPidRun.stderr)
  assert.equal(existsSync(join(releasesDir, v1Id)), true, "active service with MainPID=0 must not prune v1")

  // Case B: service is in transitional ActiveState=reloading -> is-active is non-zero, MUST NOT prune v1.
  await rm(join(base, "empty_main_pid"))
  await writeFile(join(base, "active_state"), "reloading\n")
  // Stub start to leave active_state as reloading so we test prune_old_releases under transitional state.
  // Actually, if active_state=reloading, install sees !is-active and runs start which clears active_state;
  // instead keep active_state=reloading by stubbing systemctl start to leave active_state untouched.
  const reloadingRun = runFast("install", "--kernel", kernel)
  // After start clears active_state in default stub, test transitional state directly by simulating
  // an active service whose ActiveState flips to reloading right before prune (via custom systemctl wrapper).
  assert.equal(reloadingRun.status, 0, reloadingRun.stderr)
  // Re-seed v1 as an old release to isolate prune_old_releases when ActiveState=reloading.
  const v3Bundle = "#!/bin/sh\necho v3-kernel\n"
  await writeFile(join(base, "refuse_reload"), "1\n")
  await writeFile(kernel, v3Bundle)
  await chmod(kernel, 0o755)
  assert.notEqual(runFast("install", "--kernel", kernel).status, 0)
  assert.equal(existsSync(join(releasesDir, v2Id)), true)
  await rm(join(base, "refuse_reload"))
  const origSystemctl = await readFile(join(base, "stubs/systemctl"), "utf8")
  // Make ActiveState flip to "reloading" right when prune_old_releases queries ActiveState
  // (after reload/is-active completed), proving prune_old_releases fails closed on transitional states.
  await writeFile(join(base, "stubs/systemctl"), origSystemctl.replace(
    '*"show --property ActiveState --value"*)',
    `*"show --property ActiveState --value"*)
    if [ -f "${base}/reloading_at_prune" ]; then
      c=$(cat "${base}/state_checks" 2>/dev/null || echo 0)
      c=$((c + 1))
      echo "$c" > "${base}/state_checks"
      if [ "$c" -ge 2 ]; then echo reloading; exit 0; fi
    fi`,
  ))
  await writeFile(join(base, "reloading_at_prune"), "1\n")
  await writeFile(join(base, "state_checks"), "0\n")
  const transRun = runFast("install", "--kernel", kernel)
  assert.equal(transRun.status, 0, transRun.stderr)
  assert.equal(existsSync(join(releasesDir, v2Id)), true, "transitional ActiveState=reloading must not prune v2")
})

test("row 2953 point 3: stage_release refuses to overwrite a release directory still used by a running kernel", async t => {
  const { base, home, bundle, runWith } = await harness(t)
  const kernel = join(bundle, "chariox-kernel")
  const releasesDir = join(home, ".local/lib/chariox/releases")
  const currentLink = join(home, ".local/lib/chariox/current")
  const runFast = (...args) => runWith({ CHARIOX_INSTALL_RELOAD_TIMEOUT_SECS: "1" }, ...args)

  const v1Bytes = "#!/bin/sh\necho v1-running\n"
  await writeFile(kernel, v1Bytes)
  await chmod(kernel, 0o755)
  assert.equal(runFast("install", "--kernel", kernel).status, 0)
  const v1Id = (await readlink(currentLink)).replace(/^releases\//, "")
  const v1Dir = join(releasesDir, v1Id)

  // Upgrade to v2 while reload is refused: current=v2, running kernel=v1.
  await writeFile(join(base, "refuse_reload"), "1\n")
  await writeFile(kernel, "#!/bin/sh\necho v2-staged\n")
  await chmod(kernel, 0o755)
  assert.notEqual(runFast("install", "--kernel", kernel).status, 0)
  assert.notEqual(await readlink(currentLink), `releases/${v1Id}`)

  // Tamper with a non-running file in v1Dir so release_dir_matches returns false, then try installing v1 again.
  await chmod(join(v1Dir, "bin/chariox-app-wasm-worker"), 0o644)
  await writeFile(join(v1Dir, "bin/chariox-app-wasm-worker"), "#!/bin/sh\necho tampered\n")
  await chmod(join(v1Dir, "bin/chariox-app-wasm-worker"), 0o555)
  await writeFile(kernel, v1Bytes)
  await chmod(kernel, 0o755)

  const overwriteAttempt = runFast("install", "--kernel", kernel)
  assert.notEqual(overwriteAttempt.status, 0, "stage_release must refuse to overwrite running release directory")
  assert.match(overwriteAttempt.stderr, /refusing to overwrite running release/i)
  assert.equal(await readFile(join(v1Dir, "bin/chariox-kernel"), "utf8"), v1Bytes, "running v1 kernel binary must remain untouched")
})

test("row 2953 point 4: empty pre_pf on Type=simple startup does not falsely report takeover when old kernel writes its pidfile", async t => {
  const { base, home, bundle, runWith } = await harness(t)
  const kernel = join(bundle, "chariox-kernel")
  const releasesDir = join(home, ".local/lib/chariox/releases")
  const currentLink = join(home, ".local/lib/chariox/current")
  const runFast = (...args) => runWith({ CHARIOX_INSTALL_RELOAD_TIMEOUT_SECS: "1" }, ...args)

  await writeFile(join(base, "nondumpable"), "1\n")
  // Simulate Type=simple returning before <port>.pid exists on initial start.
  await writeFile(join(base, "skip_start_pidfile"), "1\n")
  assert.equal(runFast("install", "--kernel", kernel).status, 0)
  const v1Id = (await readlink(currentLink)).replace(/^releases\//, "")

  // Now upgrade to v2 with refused reload, while the OLD v1 kernel writes its initial pidfile mid-reload!
  await writeFile(join(base, "refuse_reload"), "1\n")
  await writeFile(join(base, "write_pidfile_on_refused_reload"), "1\n")
  await writeFile(kernel, "#!/bin/sh\necho nondumpable-v2\n")
  await chmod(kernel, 0o755)
  const refused = runFast("install", "--kernel", kernel)
  assert.notEqual(refused.status, 0, "late initial pidfile from old kernel must NOT falsely count as takeover")
  assert.equal(existsSync(join(releasesDir, v1Id)), true, "v1 release must stay intact when pre_pf was empty")
})

test("row 2953 point 5: PID reuse, same-second pidfile mtime, stale port pidfile, and second live Chariox on another port are handled safely", async t => {
  const { base, home, bundle, runWith, spawnAlive } = await harness(t)
  const kernel = join(bundle, "chariox-kernel")
  const releasesDir = join(home, ".local/lib/chariox/releases")
  const currentLink = join(home, ".local/lib/chariox/current")
  const runningStateFile = join(home, ".local/share/chariox/running-release.env")
  const pidDir = join(home, ".chariox/state/kernel-pid")
  const runFast = (...args) => runWith({ CHARIOX_INSTALL_RELOAD_TIMEOUT_SECS: "1" }, ...args)

  await writeFile(join(base, "nondumpable"), "1\n")
  assert.equal(runFast("install", "--kernel", kernel).status, 0)
  const v1Id = (await readlink(currentLink)).replace(/^releases\//, "")

  // Upgrade to v2 with refused reload so both v1 and v2 exist.
  await writeFile(join(base, "refuse_reload"), "1\n")
  await writeFile(kernel, "#!/bin/sh\necho nondumpable-v2\n")
  await chmod(kernel, 0o755)
  assert.notEqual(runFast("install", "--kernel", kernel).status, 0)
  const v2Id = (await readlink(currentLink)).replace(/^releases\//, "")

  // 5a. PID reuse / stale running-release.env: running-release.env claims this PID runs v2,
  //     but with an old process start_time / stale pidfile_id -> MUST NOT treat as v2 and MUST NOT prune v1.
  const reusedProc = spawnAlive()
  await writeFile(join(base, "main_pid"), `${reusedProc.pid}\n`)
  await writeFile(join(pidDir, "19999.pid"), `${reusedProc.pid}\n`)
  await writeFile(runningStateFile, `pid=${reusedProc.pid}\nstart_time=1\npidfile_id=stale:0\nrelease_id=${v2Id}\n`)
  const reuseRun = runFast("install", "--kernel", kernel)
  assert.notEqual(reuseRun.status, 0, "reused PID with mismatched start_time/pidfile_id must not pass as installed v2")
  assert.equal(existsSync(join(releasesDir, v1Id)), true, "PID reuse must not allow pruning v1")

  // 5b. Same-second pidfile mtime with no running-release.env: MUST NOT assume takeover from pf_mtime >= current_mtime.
  await rm(runningStateFile, { force: true })
  await writeFile(join(pidDir, "19999.pid"), `${reusedProc.pid}\n`)
  const sameSecondRun = runFast("install", "--kernel", kernel)
  assert.notEqual(sameSecondRun.status, 0, "same-second pidfile mtime without matching state must not prove takeover")
  assert.equal(existsSync(join(releasesDir, v1Id)), true, "same-second mtime must not prune v1")

  // 5c. Stale old-port pidfile (10000.pid) naming the same PID must NOT shadow live port (19999.pid) during takeover,
  //     AND a second live Chariox process on another port (19998.pid) must prevent pruning v1 until it exits.
  await rm(join(base, "refuse_reload"))
  const secondKernel = spawnAlive()
  await writeFile(join(pidDir, "10000.pid"), `${reusedProc.pid}\n`)
  await writeFile(join(pidDir, "19998.pid"), `${secondKernel.pid}\n`)
  const takenOverWithSecond = runFast("install", "--kernel", kernel)
  assert.equal(takenOverWithSecond.status, 0, takenOverWithSecond.stderr)
  assert.equal(existsSync(join(releasesDir, v1Id)), true, "second live Chariox on port 19998 must keep v1 from being pruned")
  await writeFile(kernel, "#!/bin/sh\necho nondumpable-v3\n")
  assert.equal(runFast("install", "--kernel", kernel).status, 0)
  const v3Id = (await readlink(currentLink)).replace(/^releases\//, "")
  assert.equal(existsSync(join(releasesDir, v1Id)), true, "the second live Chariox keeps v1 also when it is no longer the release before the current one")

  // Once the second Chariox stops and its pidfile is gone (or dead), v1 is pruned cleanly.
  try { process.kill(secondKernel.pid, "SIGKILL") } catch {}
  await rm(join(pidDir, "19998.pid"), { force: true })
  await rm(join(pidDir, "10000.pid"), { force: true })
  const afterSecondExit = runFast("install", "--kernel", kernel)
  assert.equal(afterSecondExit.status, 0, afterSecondExit.stderr)
  assert.deepEqual((await readdir(releasesDir)).sort(), [v2Id, v3Id].sort(), "after second Chariox exits, old v1 release is pruned")
})

test("row 2953 point 6: empty, root, relative, or nonexistent HOME is rejected before making any path or changing anything", async t => {
  const { bundle, runWith } = await harness(t)
  const kernel = join(bundle, "chariox-kernel")

  for (const badHome of ["", "/", "/.", "relative/home", "/nonexistent-chariox-home-2953"]) {
    const inst = runWith({ HOME: badHome }, "install", "--kernel", kernel)
    assert.notEqual(inst.status, 0, `install must reject HOME=${JSON.stringify(badHome)}`)
    assert.match(inst.stderr, /HOME/i)
    const un = runWith({ HOME: badHome }, "uninstall")
    assert.notEqual(un.status, 0, `uninstall must reject HOME=${JSON.stringify(badHome)}`)
    assert.match(un.stderr, /HOME/i)
  }
})

test("row 2953 point 7: rollback frees newly staged release BEFORE restoring file backups and moves backups instead of copying", async t => {
  const { base, stubs, home, bundle, run } = await harness(t)
  const kernel = join(bundle, "chariox-kernel")
  const binDir = join(home, ".local/bin")
  const codecDir = join(home, ".local/lib/chariox/display-codecs")
  const nodeEnvFile = join(home, ".config/chariox/node-runtime.env")
  const traceFile = join(base, "rollback-trace.log")

  // Seed a legacy flat install so rollback has regular-file backups to restore.
  await mkdir(binDir, { recursive: true })
  await mkdir(codecDir, { recursive: true })
  for (const name of ["chariox", "chariox-kernel", "chariox-app-wasm-worker", "chariox-app-node-worker"]) {
    await writeFile(join(binDir, name), `#!/bin/sh\necho legacy-${name}\n`)
    await chmod(join(binDir, name), name.includes("worker") ? 0o555 : 0o755)
  }
  await writeFile(join(codecDir, "libavcodec.so.61"), "LEGACY-CODEC\n")

  // Fail final publish of node-runtime.env and trace rm/mv/install order during rollback.
  const mvStub = join(stubs, "mv")
  await writeFile(mvStub, `#!/bin/sh
for last; do :; done
if [ "$last" = "${nodeEnvFile}" ]; then
  echo "TRIGGER_FAIL" >> "${traceFile}"
  exit 1
fi
case "$*" in
  *".install-backup."*) echo "MV_BACKUP $last" >> "${traceFile}" ;;
esac
exec /usr/bin/env PATH="${process.env.PATH}" mv "$@"
`)
  await chmod(mvStub, 0o755)

  const rmStub = join(stubs, "rm")
  await writeFile(rmStub, `#!/bin/sh
case "$*" in
  *"/releases/"*) echo "RM_RELEASE $*" >> "${traceFile}" ;;
esac
exec /usr/bin/env PATH="${process.env.PATH}" rm "$@"
`)
  await chmod(rmStub, 0o755)

  const installStub = join(stubs, "install")
  await writeFile(installStub, `#!/bin/sh
case "$*" in
  *".install-backup."*) echo "COPY_BACKUP $*" >> "${traceFile}" ;;
esac
exec /usr/bin/env PATH="${process.env.PATH}" install "$@"
`)
  await chmod(installStub, 0o755)

  const failed = run("install", "--kernel", kernel)
  assert.notEqual(failed.status, 0)
  assert.equal(await readFile(join(binDir, "chariox-kernel"), "utf8"), "#!/bin/sh\necho legacy-chariox-kernel\n")

  const lines = (await readFile(traceFile, "utf8")).trim().split("\n")
  const failIdx = lines.indexOf("TRIGGER_FAIL")
  const afterFail = lines.slice(failIdx + 1)
  const rmRelIdx = afterFail.findIndex(l => l.startsWith("RM_RELEASE "))
  const firstMvBackupIdx = afterFail.findIndex(l => l.startsWith("MV_BACKUP "))
  assert.ok(rmRelIdx >= 0, `expected newly created release to be removed during rollback: ${afterFail}`)
  assert.ok(firstMvBackupIdx >= 0, `expected file backups to be restored by mv: ${afterFail}`)
  assert.ok(rmRelIdx < firstMvBackupIdx, `newly created release must be freed BEFORE restoring file backups: ${afterFail}`)
  assert.equal(afterFail.some(l => l.startsWith("COPY_BACKUP ")), false, `same-fs rollback must not copy backups with install: ${afterFail}`)
})

// An agent as the kernel starts it: a process that lives on across updates and finds the command by its environment.
// `unreadable`: it keeps its environment to itself, as Codex, a browser and ssh-agent do.
async function runningAgent(t, base, name, environment, { unreadable = false, args = [] } = {}) {
  const ask = join(base, `${name}.ask`)
  const answer = join(base, `${name}.answer`)
  const child = spawn("/usr/bin/python3", ["-c", `
import ctypes, os, subprocess, time
if ${unreadable ? "True" : "False"}: ctypes.CDLL(None).prctl(4, 0, 0, 0, 0)
ask, answer = os.environ["ASK"], os.environ["ANSWER"]
open(answer + ".up", "w").close()
while True:
    if os.path.exists(ask):
        out = subprocess.run(["/bin/sh", "-c", 'chariox; echo "path=$?"; "$CHARIOX_CLI"; echo "named=$?"'],
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT).stdout
        with open(answer + ".new", "wb") as f: f.write(out)
        os.unlink(ask)
        os.rename(answer + ".new", answer)
    time.sleep(0.02)
`, ...args], { stdio: "ignore", env: { ...environment, ASK: ask, ANSWER: answer } })
  const ended = new Promise(resolve => child.once("exit", resolve))
  const end = async () => { child.kill("SIGKILL"); await ended }
  t.after(end)
  const appears = async path => { for (let i = 0; i < 200 && !existsSync(path); i++) await new Promise(resolve => setTimeout(resolve, 25)) }
  await appears(`${answer}.up`)
  const chariox = async () => {
    await rm(answer, { force: true })
    await writeFile(ask, "")
    await appears(answer)
    return readFile(answer, "utf8")
  }
  return { chariox, end, pid: child.pid }
}

// Installs one version after another and says which releases are on disk.
async function updates(t) {
  const { base, home, bundle, run, runWith } = await harness(t)
  const kernel = join(bundle, "chariox-kernel")
  const lib = join(home, ".local/lib/chariox")
  const install = async version => {
    await writeFile(join(bundle, "chariox"), `#!/bin/sh\necho chariox-${version}\n`)
    await writeFile(kernel, `#!/bin/sh\necho kernel-${version}\n`)
    const result = runWith({ CHARIOX_INSTALL_RELOAD_TIMEOUT_SECS: "2" }, "install", "--kernel", kernel)
    assert.equal(result.status, 0, result.stderr)
    return readlink(join(lib, "current"))
  }
  const environment = release => ({ PATH: `${join(lib, release, "bin")}:/usr/bin:/bin`, CHARIOX_CLI: join(lib, release, "bin/chariox") })
  const releases = async () => (await readdir(join(lib, "releases"))).map(name => `releases/${name}`).sort()
  return { base, lib, run, install, environment, releases }
}

const ran = (version, answer) => assert.equal(answer, `chariox-${version}\npath=0\nchariox-${version}\nnamed=0\n`)

test("row 3268: an agent in the middle of its work still runs chariox after the updates that follow", async t => {
  const { base, install, environment, releases } = await updates(t)

  // An earlier version names the folder of its own release to the agents it starts.
  const first = await install("one")
  const old = await runningAgent(t, base, "old", environment(first))
  ran("one", await old.chariox())
  const second = await install("two")
  assert.notEqual(second, first)
  ran("one", await old.chariox())

  // This version names the link that every update moves.
  const next = await runningAgent(t, base, "next", environment("current"))
  ran("two", await next.chariox())
  const third = await install("three")
  const fourth = await install("four")
  ran("one", await old.chariox())
  ran("four", await next.chariox())
  assert.deepEqual(await releases(), [first, third, fourth].sort(), "the one an agent names stays, beside the last two")

  await old.end()
  const fifth = await install("five")
  ran("five", await next.chariox())
  assert.deepEqual(await releases(), [fourth, fifth].sort(), "with the last agent that names it, the old release goes")
})

test("row 3268: the release before the current one always stays, and only that one", async t => {
  const { run, lib, install, releases } = await updates(t)
  const first = await install("one")
  const second = await install("two")
  assert.deepEqual(await releases(), [first, second].sort())
  await install("two")
  assert.deepEqual(await releases(), [first, second].sort(), "installing the same version again keeps it")
  const third = await install("three")
  assert.deepEqual(await releases(), [second, third].sort())
  assert.equal(await install("two"), second)
  assert.deepEqual(await releases(), [second, third].sort(), "after the way back, the one that was left stays")
  assert.equal(run("uninstall").status, 0)
  assert.equal(existsSync(join(lib, "releases")), false)
  assert.equal(existsSync(join(lib, "previous")), false)
})

test("row 3268: a process that keeps its environment to itself keeps the releases it may name", async t => {
  const { base, lib, install, environment, releases } = await updates(t)
  const first = await install("one")
  const old = await runningAgent(t, base, "old", environment(first), { unreadable: true })
  if (await readFile(`/proc/${old.pid}/environ`).then(() => true, () => false)) return t.skip("this user reads every process")
  ran("one", await old.chariox())
  await install("two")
  const third = await install("three")
  ran("one", await old.chariox())
  const fourth = await install("four")
  ran("one", await old.chariox())

  // A release that last ran before the machine started cannot be named by any living process.
  assert.ok((await releases()).includes(first))
  await writeFile(join(lib, first, ".chariox-ended"), "00000000-0000-0000-0000-000000000000 1\n")
  const fifth = await install("five")
  assert.equal((await releases()).includes(first), false)
  assert.ok((await releases()).includes(third), "one that ran since then stays")

  await old.end()
  const sixth = await install("six")
  assert.deepEqual(await releases(), [fifth, sixth].sort(), "nothing piles up once the process has ended")
  assert.notEqual(fourth, fifth)
})

// A second Chariox of the same person goes on with the old release after the update of the first one. Only when it has
// moved on too has that release ended: until then it starts agents that name it.
test("row 3268: a release that a second kernel still runs has not ended, and the agent that kernel starts keeps it", async t => {
  const { base, lib, install, environment, releases } = await updates(t)
  const first = await install("one")
  const kernel = `
import ctypes, os, subprocess, sys, time
libc = ctypes.CDLL(None)
if sys.argv[1] == "agent":
    libc.prctl(4, 0, 0, 0, 0)
    open(sys.argv[2] + ".agent-up", "w").close()
    while True: time.sleep(1)
libc.prctl(15, b"chariox-kernel", 0, 0, 0)
open(sys.argv[2] + "." + sys.argv[1], "w").close()
while not os.path.exists(sys.argv[2] + ".go"): time.sleep(0.02)
if sys.argv[1] == "old":
    agent = subprocess.Popen([sys.executable, "-c", os.environ["CODE"], "agent", sys.argv[2]])
    with open(sys.argv[2] + ".pid", "w") as f: f.write(str(agent.pid))
    while not os.path.exists(sys.argv[2] + ".agent-up"): time.sleep(0.02)
    os.execve(sys.executable, [sys.executable, "-c", os.environ["CODE"], "moved", sys.argv[2]], {"CODE": os.environ["CODE"], "PATH": "/usr/bin:/bin"})
while True: time.sleep(1)
`
  const mark = join(base, "second")
  const second = spawn("/usr/bin/python3", ["-c", kernel, "old", mark], { stdio: "ignore", env: { ...environment(first), CODE: kernel } })
  const ended = new Promise(resolve => second.once("exit", resolve))
  const appears = async path => { for (let i = 0; i < 200 && !existsSync(path); i++) await new Promise(resolve => setTimeout(resolve, 25)); assert.ok(existsSync(path), path) }
  let agent
  const end = async () => {
    if (agent) try { process.kill(agent, "SIGKILL") } catch {}
    second.kill("SIGKILL")
    await ended
  }
  t.after(end)
  await appears(`${mark}.old`)

  await install("two")
  const third = await install("three")
  assert.ok((await releases()).includes(first), "the second kernel runs it")
  assert.equal(existsSync(join(lib, first, ".chariox-ended")), false, "what still runs has not ended")

  // The agent begins after both updates; then its kernel takes the new version.
  await new Promise(resolve => setTimeout(resolve, 100))
  await writeFile(`${mark}.go`, "")
  await appears(`${mark}.moved`)
  agent = Number(await readFile(`${mark}.pid`, "utf8"))
  if (await readFile(`/proc/${agent}/environ`).then(() => true, () => false)) return t.skip("this user reads every process")
  const fourth = await install("four")
  assert.deepEqual(await releases(), [first, third, fourth].sort(), "the agent may still name it")
  const fifth = await install("five")
  assert.ok((await releases()).includes(first), "for as long as the agent lives")

  await end()
  const sixth = await install("six")
  assert.deepEqual(await releases(), [fifth, sixth].sort(), "with the agent it goes")
})

test("row 3268: when the machine does not say which start this is, a release may still be named", async t => {
  const { base } = await harness(t)
  const source = await readFile(installer, "utf8")
  const taken = source.match(/^release_may_be_held\(\) \{\n[\s\S]*?^\}$/m)[0]
  await mkdir(join(base, "r/one"), { recursive: true })
  await writeFile(join(base, "r/one/.chariox-ended"), "this-start 5\n")
  const held = boot => spawnSync("bash", ["-c", `set -euo pipefail
RELEASES_DIR='${join(base, "r")}' RELEASE_ENDED=.chariox-ended HELD_SINCE=9
this_boot() { printf '%s' '${boot}'; }
${taken}
release_may_be_held one`]).status === 0
  assert.equal(held("another-start"), false)
  assert.equal(held("this-start"), false, "it ended before the oldest such process began")
  assert.equal(held(""), true)
})

// On Ubuntu 24.04 the user's own systemd keeps its environment to itself on every machine, for as long as the user is
// logged in: it must not hold every release for ever. The processes here are only names in a table.
test("row 3268: the user's own systemd names no release, and what looks like it still may", async () => {
  const source = await readFile(installer, "utf8")
  const taken = ["is_main_process_of_a_service", "unreadable_since"]
    .map(name => source.match(new RegExp(`^${name}\\(\\) \\{\\n[\\s\\S]*?^\\}$`, "m"))[0]).join("\n")
  const since = (name, parent, group) => execFileSync("bash", ["-c", `set -euo pipefail
process_name() { [[ $1 != 70 ]] || printf '%s\\n' '${name}'; }
process_parent() { printf '%s\\n' '${parent}'; }
process_group() { printf '%s\\n' '${group}'; }
environment_readable() { return 1; }
proc_start_time() { printf '500\\n'; }
systemctl() { :; }
${taken}
unreadable_since 70`], { encoding: "utf8" }).trim()
  const manager = "/user.slice/user-1000.slice/user@1000.service"
  assert.equal(since("systemd", 1, `${manager}/init.scope`), "", "the system started it")
  assert.equal(since("(sd-pam)", 60, `${manager}/init.scope`), "")
  assert.equal(since("systemd", 60, `${manager}/init.scope`), "0", "a systemd that somebody else started")
  assert.equal(since("systemd", 1, `${manager}/app.slice/agent.service`), "0")
  assert.equal(since("codex", 1, `${manager}/init.scope`), "0")
})

test("row 3268: every release named in one argument stays, whatever follows its name", async t => {
  const { base, lib, install, releases } = await updates(t)
  const first = await install("one")
  const second = await install("two")
  const script = `cat ${join(lib, first)}/notes '${join(lib, second)}'; true`
  const reader = await runningAgent(t, base, "reader", { PATH: "/usr/bin:/bin" }, { args: [script] })
  const third = await install("three")
  const fourth = await install("four")
  assert.deepEqual(await releases(), [first, second, third, fourth].sort())
  await reader.end()
  const fifth = await install("five")
  assert.deepEqual(await releases(), [fourth, fifth].sort())
})
