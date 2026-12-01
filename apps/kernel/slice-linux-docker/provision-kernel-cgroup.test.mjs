// The slice kernel contains its providers in cgroups of its own
// (runtime::containment), which needs the container's cgroup namespace
// writable by `slice`. A one-shot sidecar, the only process given
// CAP_SYS_ADMIN, mounts it so before the kernel starts; the slice keeps no
// added capability and gets no host cgroup.
import assert from "node:assert/strict"
import { spawnSync } from "node:child_process"
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import test from "node:test"
import { fileURLToPath } from "node:url"

const provisioner = readFileSync(fileURLToPath(new URL("./provision-linux-docker-slice.sh", import.meta.url)), "utf8")
const step = provisioner.match(/^delegate_slice_cgroup\(\) \{\n[\s\S]*?\n\}\n/m)?.[0]

function run(sliceUid = "1001") {
  const dir = mkdtempSync(join(tmpdir(), "chx-slice-cgroup-"))
  try {
    const log = join(dir, "docker.jsonl")
    writeFileSync(join(dir, "docker"), `#!/usr/bin/env node
const fs = require("node:fs");
const args = process.argv.slice(2);
fs.appendFileSync(${JSON.stringify(log)}, JSON.stringify(args) + "\\n");
if (args[0] === "exec" && args.at(-2) === "id") { console.log(${JSON.stringify(sliceUid)}); process.exit(0); }
process.exit(args[0] === "run" ? 0 : 70);
`, { mode: 0o700 })
    const script = `run_with_timeout() { shift; "$@"; }
fail() { echo "FAIL: $*" >&2; exit 1; }
SLICE_NAME=chariox-slice-fixture SLICE_IMAGE=chariox-slice-linux:fixture DRILL_LABELS=()
${step}
delegate_slice_cgroup`
    const result = spawnSync("bash", ["-c", script], { encoding: "utf8", env: { ...process.env, PATH: `${dir}:${process.env.PATH}` } })
    let calls = []
    try { calls = readFileSync(log, "utf8").trim().split("\n").filter(Boolean).map((line) => JSON.parse(line)) } catch {}
    return { result, calls }
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
}

test("the slice's cgroup is delegated before its kernel starts, every time", () => {
  assert.ok(step, "delegate_slice_cgroup is missing")
  for (const start of [
    /delegate_slice_cgroup\n\s*run_required_phase runtime exec_slice \/opt\/chariox-slice\/start-runtime\.sh/,
    /delegate_slice_cgroup\n\s*exec_slice \/opt\/chariox-slice\/start-runtime\.sh/,
  ]) assert.match(provisioner, start)
  assert.equal(provisioner.match(/start-runtime\.sh$/gm)?.length, 2, "a kernel start path skips the delegation")
})

test("only a one-shot sidecar holds CAP_SYS_ADMIN, mounts the slice's own cgroup and no host cgroup", () => {
  const { result, calls } = run()
  assert.equal(result.status, 0, result.stderr)
  const sidecar = calls.find((args) => args[0] === "run")
  assert.ok(sidecar, "no sidecar ran")
  assert.ok(sidecar.includes("--rm"))
  assert.equal(sidecar[sidecar.indexOf("--pid") + 1], "container:chariox-slice-fixture")
  assert.deepEqual(
    sidecar.flatMap((arg, index) => (arg === "--cap-add" || arg === "--cap-drop" ? [`${arg}=${sidecar[index + 1]}`] : [])),
    ["--cap-drop=ALL", "--cap-add=SYS_ADMIN", "--cap-add=SYS_CHROOT", "--cap-add=CHOWN", "--cap-add=SYS_PTRACE"],
  )
  assert.ok(sidecar.includes("no-new-privileges"))
  // Docker's own options end at the image; nsenter's --mount names a namespace.
  const options = sidecar.slice(0, sidecar.indexOf("chariox-slice-linux:fixture"))
  assert.equal(options.some((arg) => /^-v$|^--volume|^--mount|cgroup:/.test(arg)), false, "the sidecar mounts a host path")
  assert.ok(sidecar.includes("--cgroup"), "the sidecar does not enter the slice's cgroup namespace")
  // Under rootless Docker the slice's cgroup is the host's mount, bound in read-only for
  // good: a remount is refused, so the sidecar mounts the slice's own namespace on top.
  assert.doesNotMatch(sidecar.at(-2), /remount/)
  assert.match(sidecar.at(-2), /mount -t tmpfs [^&]* \/sys\/fs\/cgroup && mount -t cgroup2 [^&]* \/sys\/fs\/cgroup && cd \/sys\/fs\/cgroup && chown/)
  assert.equal(sidecar.at(-1), "1001")
})

test("a slice user id that is not a positive number stops the start", () => {
  for (const uid of ["0", "root", "1001;id", ""]) {
    const { result, calls } = run(uid)
    assert.notEqual(result.status, 0, uid)
    assert.equal(calls.some((args) => args[0] === "run"), false, uid)
  }
})
