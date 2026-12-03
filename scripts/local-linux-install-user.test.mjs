import assert from "node:assert/strict"
import { chmod, lstat, mkdir, mkdtemp, readdir, readFile, readlink, rm, stat, symlink, writeFile } from "node:fs/promises"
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
  const stubUid = process.getuid() || 1000
  await stub("id", `case "$1" in -u) echo ${stubUid} ;; -un) echo alice ;; esac`)
  await stub("python3", "exit 0")
  await stub("node", 'case "$1" in --version|-v) echo v24.11.0 ;; esac')
  await chmod(stubs, 0o700)
  await stub("systemctl", `echo "$*" >> "${base}/systemctl.log"; case "$*" in *is-active*|*is-enabled*) [ -e "${base}/active" ] ;; esac; case "$*" in *start*) touch "${base}/active" ;; esac`)
  for (const name of ["chariox", "chariox-kernel", "chariox-app-wasm-worker", "chariox-app-node-worker"]) {
    await writeFile(join(bundle, name), `#!/bin/sh\necho ${name}\n`)
    await chmod(join(bundle, name), 0o755)
  }
  const run = (...args) => spawnSync("bash", [installer, ...args], {
    encoding: "utf8", env: { PATH: `${stubs}:${process.env.PATH}`, HOME: home, XDG_RUNTIME_DIR: join(base, "run") },
  })
  return { base, stubs, home, bundle, run }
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

  // 2. Complete a normal v1 install, then fail both final publish and restoring chariox-kernel:
  //    rollback must emit an explicit warning to stderr instead of swallowing the restore error.
  await rm(mvStub)
  const v1 = run("install", "--kernel", kernel)
  assert.equal(v1.status, 0, v1.stderr)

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
    if [ "$last" = "${kernelInstalled}" ]; then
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
  assert.match(failedRestore.stderr, /rollback warning: failed to restore .*chariox-kernel/)
})
