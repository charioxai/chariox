import assert from "node:assert/strict"
import { execFile, spawnSync } from "node:child_process"
import { chmod, mkdir, mkdtemp, readFile, readdir, rm, stat, symlink, writeFile } from "node:fs/promises"
import { existsSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { describe, test } from "node:test"
import { fileURLToPath } from "node:url"

const directory = fileURLToPath(new URL(".", import.meta.url))
const provisioner = join(directory, "provision-linux-docker-slice.sh")

// Volumes and containers are folders and files, so a restore really unpacks, moves and removes a home. What follows the
// new container's start inside it (support files, services) is not part of this test.
const FAKE_DOCKER = String.raw`#!/bin/bash
echo "$1 $2 \${@: -4}" | tr '\n' ' ' >> "$FAKE/calls"; echo >> "$FAKE/calls"
hit() { [[ -n "$FAIL_AT" && "$1" == "$FAIL_AT" ]]; }
last=\${@: -1}
case "$1 $2" in
  "container inspect"|"inspect -f") [[ -e "$FAKE/container/$last" ]] || exit 1; [[ "$*" != *Running* ]] || cat "$FAKE/container/$last"; exit 0 ;;
  "volume inspect") [[ -d "$FAKE/volume/$last" ]] || { echo "Error: No such volume: $last" >&2; exit 1; }
    label=$(sed -n 's/.*index .Labels "\([^"]*\)".*/\1/p' <<< "$*"); [[ -z "$label" ]] || sed -n "s/^$label=//p" "$FAKE/labels"; exit 0 ;;
  "volume create") mkdir -p "$FAKE/volume/$last"; printf '%s\n' "$@" > "$FAKE/labels"; exit 0 ;;
  "volume rm") for c in "$FAKE"/container/*; do [[ ! -e "$c" ]] || { echo "volume is in use" >&2; exit 1; }; done; rm -rf "$FAKE/volume/$last"; exit 0 ;;
esac
case "$1" in
  create) name=; previous=; for a in "$@"; do [[ "$previous" == --name ]] && name=$a; previous=$a; done
    if [[ "$name" == slice-a ]]; then hit create && exit 125; echo "false new" > "$FAKE/container/$name"; else echo "false helper" > "$FAKE/container/$name"; fi ;;
  start) [[ "$last" == slice-a ]] && hit start && exit 125; sed -i 's/^false/true/' "$FAKE/container/$last" ;;
  stop) sed -i 's/^true/false/' "$FAKE/container/$last" ;;
  rename) hit rename && exit 1; [[ -e "$FAKE/container/$2" && ! -e "$FAKE/container/$3" ]] || exit 1; mv "$FAKE/container/$2" "$FAKE/container/$3" ;;
  rm) rm -f "$FAKE/container/$last" ;;
  ps) helpers=; [[ "$*" != *label=io.chariox.home-restore-helper* ]] || helpers=1
    for c in "$FAKE"/container/*; do [[ -e "$c" ]] || continue; [[ "$2" == -a ]] || grep -q ^true "$c" || continue; [[ -z "$helpers" ]] || grep -q "helper" "$c" || continue; basename "$c"; done ;;
  exec) while [[ "$1" != /bin/sh ]]; do shift; [[ $# -gt 0 ]] || exit 0; done
    program=$3; shift 3
    if hit fill && [[ "$program" == *tar* && "$*" == *" -" ]]; then head -c 40 >/dev/null; mkdir -p "$FAKE/volume/slice-a-home/.chariox-restore-next"; exit 2; fi
    if [[ "$FAIL_AT" == exchange && "$*" == *" exchange "* ]]; then program=\${program//'mv -T "$saving" "$previous"'/exit 9}; fi
    if [[ "$FAIL_AT" == late-exchange && "$*" == *" exchange "* ]]; then program=\${program//'rmdir "$next"'/exit 9}; fi
    if [[ "$FAIL_AT" == never-back && "$*" == *" undo "* && -d "$FAKE/volume/slice-a-home/.chariox-restore-previous" ]]; then exit 1; fi
    args=(); for a in "$@"; do args+=("\${a//\/home-dst/$FAKE/volume/slice-a-home}"); done
    exec /bin/sh -c "\${program//\/home-dst/$FAKE/volume/slice-a-home}" "\${args[@]}" ;;
esac
exit 0
`.replaceAll("\\$", "$")

async function machine(t, { quota = false } = {}) {
  const root = await mkdtemp(join(tmpdir(), "chariox-restore-exchange-"))
  t.after(() => rm(root, { recursive: true, force: true }))
  const home = join(root, "volume/slice-a-home"), bin = join(root, "bin"), saved = join(root, "saved")
  for (const path of [home, bin, saved, join(root, "container")]) await mkdir(path, { recursive: true })
  await writeFile(join(home, "letter"), "as it was before")
  await mkdir(join(home, ".config"))
  await writeFile(join(home, ".config/only-before"), "x")
  await symlink("letter", join(home, "link"))
  await chmod(home, 0o750)
  await writeFile(join(root, "container/slice-a"), "true old\n")
  await writeFile(join(saved, "letter"), "from the backup")
  await writeFile(join(saved, ".only in the backup"), "y")
  await chmod(saved, 0o710)
  const archive = join(root, "home.tar.zst")
  const packed = spawnSync("tar", ["--zstd", "-cf", archive, "-C", saved, "."], { encoding: "utf8" })
  assert.equal(packed.status, 0, packed.stderr)
  await writeFile(join(bin, "docker"), FAKE_DOCKER, { mode: 0o755 })
  await writeFile(join(bin, "chown"), "#!/bin/sh\nexit 0\n", { mode: 0o755 }) // this machine has no user "slice"

  const source = await readFile(provisioner, "utf8")
  const script = join(root, "invoke.sh")
  const later = ["build_image", "reconcile_stopped_browser_lifetimes", "configure_stable_machine_identity", "configure_chromium_browser_policy",
    "configure_slice_state_directory", "refresh_slice_support_files", "refresh_saved_state_runtime", "verify_container_nofile_limit",
    "ensure_protected_runtime_barrier", "start_slice_services", ...(quota ? ["apply_home_disk_quota", "apply_layer_disk_quota"] : [])]
  await writeFile(script, source.replace(/^SCRIPT_DIR=.*$/m, `SCRIPT_DIR='${directory}'`)
    .replace('main "$@"', `${later.map(name => `${name}() { :; }`).join("\n")}\nrequire_saved_state_compatibility() { [[ "$FAIL_AT" != compatibility ]] || production_compatibility; }\nmain "\${ACTION:-restore-state}"`)
    .replace("require_saved_state_compatibility() {", "production_compatibility() {"))
  const act = (action, failAt = "") => new Promise((resolve, reject) => {
    execFile("bash", [script], { encoding: "utf8", timeout: 120_000, env: {
      PATH: `${bin}:${process.env.PATH}`, HOME: root, TMPDIR: root, FAKE: root, FAIL_AT: failAt, ACTION: action,
      CHARIOX_SLICE_BUILD_CONTEXT_DIGEST: `sha256:${"b".repeat(64)}`, CHARIOX_SLICE_ID: "a", CHARIOX_SLICE_NAME: "slice-a",
      CHARIOX_SLICE_HOME_VOLUME: "slice-a-home", CHARIOX_SLICE_SAVED_HOME_ARCHIVE: archive, CHARIOX_SLICE_WORKSPACE: "/workspace",
      ...(quota ? { CHARIOX_SLICE_DISK_LAYER_MB: "10", CHARIOX_SLICE_DISK_HOME_MB: "10" } : {}),
    } }, (error, stdout, stderr) => error?.killed ? reject(error) : resolve({ status: error ? error.code : 0, stdout, stderr }))
  })
  return { root, home, archive, act, restore: failAt => act("restore-state", failAt),
    containers: async () => Object.fromEntries(await Promise.all((await readdir(join(root, "container"))).map(async name =>
      [name, (await readFile(join(root, "container", name), "utf8")).trim()]))),
    asBefore: async () => {
      assert.deepEqual((await readdir(home)).sort(), [".config", "letter", "link"])
      assert.equal(await readFile(join(home, "letter"), "utf8"), "as it was before")
      assert.equal((await stat(home)).mode & 0o777, 0o750)
    },
    restored: async () => {
      assert.deepEqual((await readdir(home)).sort(), [".only in the backup", "letter"])
      assert.equal(await readFile(join(home, "letter"), "utf8"), "from the backup")
      assert.equal((await stat(home)).mode & 0o777, 0o710)
    } }
}

// Each restore is a few dozen short programs that mostly wait; four at a time keep the file quick.
describe("restore over an existing home", { concurrency: 4 }, () => {
  test("a restore replaces the home and the container and leaves nothing of the old ones", async t => {
    const m = await machine(t)
    const run = await m.restore()
    assert.equal(run.status, 0, run.stderr)
    await m.restored()
    assert.deepEqual(await m.containers(), { "slice-a": "false new" })
  })

  test("a home that cannot be unpacked changes nothing, not even the running container", async t => {
    const m = await machine(t)
    const run = await m.restore("fill")
    assert.notEqual(run.status, 0)
    await m.asBefore()
    assert.deepEqual(await m.containers(), { "slice-a": "true old" })
    assert.match(run.stderr, /nothing was changed/)
  })

  for (const step of ["rename", "exchange", "late-exchange", "create", "start-check", "compatibility"]) {
    test(`a restore that fails at "${step}" puts the old container and home back`, async t => {
      const m = await machine(t)
      if (step === "start-check") {
        // The new container is there, but the first command inside it fails.
        const docker = join(m.root, "bin/docker")
        await writeFile(docker, (await readFile(docker, "utf8")).replace("case \"$1 $2\" in", "[[ \"$*\" != *daemon/config.json* ]] || exit 1\ncase \"$1 $2\" in"))
      }
      const run = await m.restore(step)
      assert.notEqual(run.status, 0, run.stderr)
      await m.asBefore()
      assert.deepEqual(await m.containers(), { "slice-a": "false old" })
      assert.match(run.stderr, /previous container and home .* are back/)
      assert.doesNotMatch(run.stderr, /no container or home-volume mutation was attempted/)
    })
  }

  test("when even that fails, the old home is kept, the message says where, and the next restore begins from it", async t => {
    const m = await machine(t)
    const run = await m.restore("never-back")
    assert.equal(run.status, 0, "without another fault the restore itself works")
    await rm(m.root + "/volume/slice-a-home", { recursive: true })
    const second = await machine(t)
    const docker = join(second.root, "bin/docker")
    const good = await readFile(docker, "utf8")
    await writeFile(docker, good.replace("case \"$1 $2\" in", "[[ \"$*\" != *daemon/config.json* ]] || exit 1\ncase \"$1 $2\" in"))
    const failed = await second.restore("never-back")
    assert.notEqual(failed.status, 0)
    assert.match(failed.stderr, /could not be put back/)
    assert.match(failed.stderr, /chariox-before-restore-of-slice-a/)
    assert.equal(await readFile(join(second.home, ".chariox-restore-previous/letter"), "utf8"), "as it was before")
    assert.equal((await second.containers())["chariox-before-restore-of-slice-a"], "false old")

    await writeFile(docker, good)
    assert.notEqual((await second.restore("fill")).status, 0)
    await second.asBefore()
    assert.deepEqual(await second.containers(), { "slice-a": "false old" })
    assert.equal((await second.restore()).status, 0)
    await second.restored()
    assert.deepEqual(await second.containers(), { "slice-a": "false new" })
  })

  // A killed restore leaves its helper, and between two renames also the container under its other name.
  async function cutShort(t) {
    const m = await machine(t)
    const docker = join(m.root, "bin/docker"), good = await readFile(docker, "utf8")
    await writeFile(docker, good.replace("case \"$1 $2\" in", "[[ \"$*\" != *daemon/config.json* ]] || exit 1\ncase \"$1 $2\" in"))
    assert.notEqual((await m.restore("never-back")).status, 0)
    await writeFile(docker, good)
    await writeFile(join(m.root, "container/slice-a-home-restore-7"), "true helper\n")
    assert.equal((await m.containers())["chariox-before-restore-of-slice-a"], "false old")
    return m
  }

  test("machines with names like the ones a restore uses are left alone", async t => {
    const others = { "slice-a-before-restore": "true another machine", "slice-a-home-restore-7": "true a third machine" }
    const m = await machine(t)
    for (const [name, state] of Object.entries(others)) await writeFile(join(m.root, "container", name), `${state}\n`)
    for (const [action, failAt] of [["provision"], ["restore-state", "create"], ["restore-state"]]) {
      const run = await m.act(action, failAt)
      assert.equal(run.status === 0, !failAt, run.stderr)
      const { "slice-a": own, ...rest } = await m.containers()
      assert.ok(own)
      assert.deepEqual(rest, others)
    }
    await m.act("destroy") // the made-up volume counts as in use while there is any container
    assert.deepEqual(await m.containers(), others)
  })

  test("a machine whose restore was cut short can still be deleted", async t => {
    const m = await cutShort(t)
    await writeFile(join(m.root, "container/slice-a-b-home-restore-8"), "true helper of another machine\n")
    await m.act("destroy")
    assert.deepEqual(await m.containers(), { "slice-a-b-home-restore-8": "true helper of another machine" })
    await rm(join(m.root, "container/slice-a-b-home-restore-8"))
    const run = await m.act("destroy")
    assert.equal(run.status, 0, run.stderr)
    assert.equal(existsSync(m.home), false)
  })

  test("a start after a restore was cut short begins with the old container and home", async t => {
    const m = await cutShort(t)
    const run = await m.act("provision")
    assert.equal(run.status, 0, run.stderr)
    await m.asBefore()
    assert.deepEqual(await m.containers(), { "slice-a": "true old" })
  })

  test("a home with a hard size limit has no room for two; the message then says what was removed", async t => {
    const m = await machine(t, { quota: true })
    const run = await m.restore("compatibility")
    assert.notEqual(run.status, 0)
    assert.match(run.stderr, /previous container and home had already been removed/)
    assert.doesNotMatch(run.stderr, /no container or home-volume mutation was attempted/)
    assert.equal(existsSync(m.home), false)
    const good = await machine(t, { quota: true })
    const second = await good.restore()
    assert.equal(second.status, 0, second.stderr)
    await good.restored()
  })
})
