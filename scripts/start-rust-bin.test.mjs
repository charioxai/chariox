// A first `pnpm start:cli` builds for minutes: say so before cargo starts, on stderr only.
import assert from "node:assert/strict"
import { spawnSync } from "node:child_process"
import { chmodSync, mkdtempSync, mkdirSync, rmSync, utimesSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import test from "node:test"
import { fileURLToPath } from "node:url"

import { delegatedCommand, rustBuildInputs } from "./start-rust-bin.mjs"

const startCli = fileURLToPath(new URL("./start-cli.mjs", import.meta.url))
const startKernel = fileURLToPath(new URL("./start-kernel.mjs", import.meta.url))

test("a hand-started Linux kernel gets a delegated cgroup of its own", () => {
  assert.deepEqual(delegatedCommand("/k", ["--x"], { platform: "linux", uid: 1000 }), ["systemd-run", ["--user", "--scope", "--quiet", "-p", "Delegate=yes", "/k", "--x"]])
  assert.deepEqual(delegatedCommand("/k", [], { platform: "linux", uid: 0 }), ["systemd-run", ["--scope", "--quiet", "-p", "Delegate=yes", "/k"]])
  assert.deepEqual(delegatedCommand("/k", ["--x"], { platform: "darwin", uid: 501 }), ["/k", ["--x"]])
})

test("the first run names the build before cargo starts", () => {
  const dir = mkdtempSync(join(tmpdir(), "chx-start-cli-"))
  try {
    mkdirSync(join(dir, "bin"))
    writeFileSync(join(dir, "bin/cargo"), "#!/bin/sh\necho CARGO-STARTED >&2\nexit 1\n")
    chmodSync(join(dir, "bin/cargo"), 0o755)
    const run = spawnSync(process.execPath, [startCli, "guide"], { encoding: "utf8", env: { ...process.env, PATH: `${join(dir, "bin")}:${process.env.PATH}`, CARGO_TARGET_DIR: join(dir, "target") } })
    assert.equal(run.stdout, "")
    const notice = run.stderr.indexOf("Building chariox-cli first: this takes about 5 minutes once; later runs start at once.")
    assert.ok(notice >= 0, run.stderr)
    assert.ok(notice < run.stderr.indexOf("CARGO-STARTED"))
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
})

test("start-kernel rebuilds both kernel and standalone Claude hook when the sibling hook is stale", () => {
  const dir = mkdtempSync(join(tmpdir(), "chx-start-kernel-"))
  try {
    mkdirSync(join(dir, "bin"))
    mkdirSync(join(dir, "target/debug"), { recursive: true })
    writeFileSync(join(dir, "bin/cargo"), "#!/bin/sh\necho \"CARGO-ARGS:$*\" >&2\nexit 1\n")
    chmodSync(join(dir, "bin/cargo"), 0o755)
    const kernelBin = join(dir, "target/debug/chariox-kernel")
    const hookBin = join(dir, "target/debug/chariox-claude-hook")
    writeFileSync(kernelBin, "#!/bin/sh\necho KERNEL-RAN >&2\nexit 0\n")
    chmodSync(kernelBin, 0o755)
    writeFileSync(hookBin, "stale-hook")
    chmodSync(hookBin, 0o755)
    const future = new Date(Date.now() + 60_000)
    const stale = new Date(1_000)
    utimesSync(kernelBin, future, future)
    utimesSync(hookBin, stale, stale)

    const run = spawnSync(process.execPath, [startKernel], {
      encoding: "utf8",
      env: { ...process.env, PATH: `${join(dir, "bin")}:${process.env.PATH}`, CARGO_TARGET_DIR: join(dir, "target") },
    })
    assert.notEqual(run.status, 0)
    assert.match(run.stderr, /CARGO-ARGS:.*--bin chariox-kernel.*--bin chariox-claude-hook/)
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
})

test("start-kernel rebuilds when the standalone Claude hook is missing and tracks packages/claude-hook", async () => {
  const inputs = await rustBuildInputs()
  assert.ok(inputs.some((p) => p.endsWith("/packages/claude-hook/Cargo.toml")))
  assert.ok(inputs.some((p) => p.endsWith("/packages/claude-hook/src/lib.rs")))
  assert.ok(inputs.some((p) => p.endsWith("/packages/claude-hook/src/main.rs")))

  const dir = mkdtempSync(join(tmpdir(), "chx-start-kernel-missing-hook-"))
  try {
    mkdirSync(join(dir, "bin"))
    mkdirSync(join(dir, "target/debug"), { recursive: true })
    writeFileSync(join(dir, "bin/cargo"), "#!/bin/sh\necho \"CARGO-ARGS:$*\" >&2\nexit 1\n")
    chmodSync(join(dir, "bin/cargo"), 0o755)
    const kernelBin = join(dir, "target/debug/chariox-kernel")
    writeFileSync(kernelBin, "#!/bin/sh\necho KERNEL-RAN >&2\nexit 0\n")
    chmodSync(kernelBin, 0o755)
    const future = new Date(Date.now() + 60_000)
    utimesSync(kernelBin, future, future)

    const run = spawnSync(process.execPath, [startKernel], {
      encoding: "utf8",
      env: { ...process.env, PATH: `${join(dir, "bin")}:${process.env.PATH}`, CARGO_TARGET_DIR: join(dir, "target") },
    })
    assert.notEqual(run.status, 0)
    assert.match(run.stderr, /CARGO-ARGS:.*--bin chariox-kernel.*--bin chariox-claude-hook/)
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
})

test("second start-kernel does not rebuild when cargo leaves the unchanged Claude hook untouched", () => {
  const dir = mkdtempSync(join(tmpdir(), "chx-start-kernel-no-loop-"))
  try {
    mkdirSync(join(dir, "bin"))
    mkdirSync(join(dir, "target/debug"), { recursive: true })
    const kernelBin = join(dir, "target/debug/chariox-kernel")
    const hookBin = join(dir, "target/debug/chariox-claude-hook")
    // Simulate cargo rebuilding only chariox-kernel (e.g. after an apps/kernel or Cargo.lock edit)
    // and leaving the unchanged chariox-claude-hook at its older mtime.
    writeFileSync(
      join(dir, "bin/cargo"),
      `#!/bin/sh
echo "CARGO-RAN" >&2
printf '#!/bin/sh\\necho KERNEL-RAN >&2\\nexit 0\\n' > "${kernelBin}"
chmod +x "${kernelBin}"
exit 0
`,
    )
    chmodSync(join(dir, "bin/cargo"), 0o755)
    // Stub systemd-run so the test does not depend on a host systemd bus in containers.
    writeFileSync(
      join(dir, "bin/systemd-run"),
      `#!/bin/sh
while [ "$#" -gt 0 ]; do
  case "$1" in
    --user|--scope|--quiet) shift ;;
    -p) shift 2 ;;
    *) exec "$@" ;;
  esac
done
`,
    )
    chmodSync(join(dir, "bin/systemd-run"), 0o755)
    writeFileSync(hookBin, "unchanged-hook")
    chmodSync(hookBin, 0o755)
    const stale = new Date(1_000)
    utimesSync(hookBin, stale, stale)

    const env = {
      ...process.env,
      PATH: `${join(dir, "bin")}:${process.env.PATH}`,
      CARGO_TARGET_DIR: join(dir, "target"),
    }
    const first = spawnSync(process.execPath, [startKernel], { encoding: "utf8", env })
    assert.equal(first.status, 0, first.stderr)
    assert.match(first.stderr, /CARGO-RAN/)
    assert.match(first.stderr, /KERNEL-RAN/)

    const second = spawnSync(process.execPath, [startKernel], { encoding: "utf8", env })
    assert.equal(second.status, 0, second.stderr)
    assert.doesNotMatch(second.stderr, /CARGO-RAN/)
    assert.doesNotMatch(second.stderr, /Building chariox-kernel first/)
    assert.match(second.stderr, /KERNEL-RAN/)
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
})

const startRustBinUrl = new URL("./start-rust-bin.mjs", import.meta.url).href

function makeFixtureRepo(dir, mtime) {
  mkdirSync(join(dir, "repo/.cargo"), { recursive: true })
  mkdirSync(join(dir, "repo/apps/kernel/src"), { recursive: true })
  mkdirSync(join(dir, "repo/apps/kernel/speech"), { recursive: true })
  mkdirSync(join(dir, "repo/apps/relay/src"), { recursive: true })
  mkdirSync(join(dir, "repo/packages/claude-hook/src"), { recursive: true })
  for (const rel of [
    "Cargo.toml",
    "Cargo.lock",
    ".cargo/config.toml",
    "apps/kernel/Cargo.toml",
    "apps/kernel/src/main.rs",
    "apps/relay/Cargo.toml",
    "apps/relay/src/lib.rs",
    "packages/claude-hook/Cargo.toml",
    "packages/claude-hook/src/lib.rs",
  ]) {
    const full = join(dir, "repo", rel)
    writeFileSync(full, "// fixture\n")
    utimesSync(full, mtime, mtime)
  }
}

test("chariox-kernel and chariox-cli rebuild when apps/relay/src changes", () => {
  const dir = mkdtempSync(join(tmpdir(), "chx-start-relay-"))
  try {
    const oldTime = new Date(Date.now() - 60_000)
    const midTime = new Date(Date.now() - 30_000)
    const newTime = new Date(Date.now() - 5_000)
    makeFixtureRepo(dir, oldTime)
    mkdirSync(join(dir, "bin"))
    mkdirSync(join(dir, "target/debug"), { recursive: true })
    writeFileSync(join(dir, "bin/cargo"), "#!/bin/sh\necho \"CARGO-RAN:$*\" >&2\nexit 1\n")
    chmodSync(join(dir, "bin/cargo"), 0o755)

    for (const bin of ["chariox-kernel", "chariox-cli", "chariox-claude-hook"]) {
      const p = join(dir, "target/debug", bin)
      writeFileSync(p, "#!/bin/sh\nexit 0\n")
      chmodSync(p, 0o755)
      utimesSync(p, midTime, midTime)
    }
    utimesSync(join(dir, "repo/apps/relay/src/lib.rs"), newTime, newTime)

    const env = {
      ...process.env,
      PATH: `${join(dir, "bin")}:${process.env.PATH}`,
      CARGO_TARGET_DIR: join(dir, "target"),
    }
    for (const bin of ["chariox-kernel", "chariox-cli"]) {
      const run = spawnSync(
        process.execPath,
        ["--input-type=module", "-e", `import { startRustBin } from ${JSON.stringify(startRustBinUrl)}; await startRustBin(${JSON.stringify(bin)}, { root: ${JSON.stringify(join(dir, "repo"))} })`],
        { encoding: "utf8", env },
      )
      assert.notEqual(run.status, 0, `${bin} should have rebuilt when apps/relay/src/lib.rs changed`)
      assert.match(run.stderr, /CARGO-RAN:/, `${bin} stderr: ${run.stderr}`)
    }
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
})

test("source edited during a cargo run triggers a rebuild on the next start", () => {
  const dir = mkdtempSync(join(tmpdir(), "chx-start-kernel-mid-edit-"))
  try {
    const oldTime = new Date(Date.now() - 60_000)
    makeFixtureRepo(dir, oldTime)
    mkdirSync(join(dir, "bin"))
    mkdirSync(join(dir, "target/debug"), { recursive: true })

    const kernelBin = join(dir, "target/debug/chariox-kernel")
    const hookBin = join(dir, "target/debug/chariox-claude-hook")
    const hookSrc = join(dir, "repo/packages/claude-hook/src/lib.rs")
    // Stand-in cargo edits a hook source file mid-build and leaves hookBin at its old mtime.
    writeFileSync(
      join(dir, "bin/cargo"),
      `#!/bin/sh
echo "CARGO-RAN" >&2
sleep 0.05
touch "${hookSrc}"
printf '#!/bin/sh\\necho KERNEL-RAN >&2\\nexit 0\\n' > "${kernelBin}"
chmod +x "${kernelBin}"
exit 0
`,
    )
    chmodSync(join(dir, "bin/cargo"), 0o755)
    writeFileSync(hookBin, "hook")
    chmodSync(hookBin, 0o755)
    const stale = new Date(1_000)
    utimesSync(hookBin, stale, stale)

    const env = {
      ...process.env,
      PATH: `${join(dir, "bin")}:${process.env.PATH}`,
      CARGO_TARGET_DIR: join(dir, "target"),
    }
    const invoke = () => spawnSync(
      process.execPath,
      ["--input-type=module", "-e", `import { startRustBin } from ${JSON.stringify(startRustBinUrl)}; await startRustBin("chariox-kernel", { root: ${JSON.stringify(join(dir, "repo"))} })`],
      { encoding: "utf8", env },
    )
    const first = invoke()
    assert.equal(first.status, 0, first.stderr)
    assert.match(first.stderr, /CARGO-RAN/)

    const second = invoke()
    assert.equal(second.status, 0, second.stderr)
    assert.match(second.stderr, /CARGO-RAN/, "source edited during first cargo run must trigger rebuild on next start")
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
})
