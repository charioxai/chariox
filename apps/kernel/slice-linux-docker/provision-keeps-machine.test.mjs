import assert from "node:assert/strict"
import { spawn, spawnSync } from "node:child_process"
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { dirname, join } from "node:path"
import test from "node:test"
import { fileURLToPath } from "node:url"

// Row 2218: an update of Chariox replaced a person's virtual computer, and with it every program installed in it.
const provisioner = join(dirname(fileURLToPath(import.meta.url)), "provision-linux-docker-slice.sh")

// Docker as far as a start uses it: the slice is the folder `box`, the new image the folder `image`.
const dockerStub = `#!/usr/bin/env bash
box=$T/box image=$T/image; printf '%s\\n' "\${*//$'\\n'/ }" | cut -c1-160 >> "$T/calls"
inside() { # a script that names the slice's paths runs in its folder
  local script=$1; shift
  script=\${script//'"/$'/'"'$box'/$'}; script=\${script//\\/opt\\/.chariox-next/$box/opt/.chariox-next}
  script=\${script//\\/var\\/lib\\/dpkg/$box/var/lib/dpkg}; script=\${script//tar -C \\/ /tar -C $box }; script=\${script//ldconfig/true}
  bash -c "$script" bash "$@"
}
case "$1 $2" in
  "container inspect") [ -d "$box" ] || exit 1; case "$*" in *State*) echo true ;; *Image*) echo sha256:old ;; esac ;;
  "image inspect") case "$*" in *protocol*) echo 128 ;; *revision*) echo new ;; *) echo sha256:new ;; esac ;;
  "ps -a"|"ps --format") [ ! -d "$box" ] || echo test-slice ;;
  "rm -f") rm -rf "$box" ;;
  "create "*) mkdir -p "$box/opt/chariox-slice"; echo new > "$box/opt/chariox-slice/runtime-source-revision" ;;
  "run "*) cat > "$T/packages"
    case "$*" in *" bash size "*) echo 2300 ;;
      *) cd "$image"; tar -cf - opt usr tmp | { [ "\${BREAK_COPY:-}" ] && { head -c 2000; exit 1; } || cat; } ;; esac ;;
  "exec "*) shift
    while [ "$1" != test-slice ]; do shift; done; shift
    case "$*" in
      "cat /opt/chariox-slice/runtime-source-revision") cat "$box/opt/chariox-slice/runtime-source-revision" ;;
      dpkg-query*) echo bash ;;
      "df -Pm"*) printf 'Filesystem\\nx 1 1 %s 1 /\\n' "\${FREE_MB:-90000}" ;;
      "rm -rf /opt/.chariox-next") rm -rf "$box/opt/.chariox-next" ;;
      "sh -c mkdir"*|"bash -c # clear"*) inside "$3" ;;
      *"mv \\"\\$next"*) [ ! "\${BREAK_EXCHANGE:-}" ] || { rm -rf "$box/opt/chariox-slice"; exit 1; }; script=$3; shift 4; inside "$script" "$@" ;;
      *"screen -S"*) echo STOPPED-OWN >> "$T/calls" ;;
    esac ;;
esac
`

function machine() {
  const root = mkdtempSync(join(tmpdir(), "keeps-machine-"))
  const put = (path, text) => { mkdirSync(dirname(join(root, path)), { recursive: true }); writeFileSync(join(root, path), text) }
  for (const [at, version] of [["box", "old"], ["image", "new"]]) {
    put(`${at}/opt/chariox-slice/runtime-source-revision`, version)
    for (const folder of ["opt/chariox-selkies", "opt/chariox-toolchain", "usr/local/libexec/chariox"]) put(`${at}/${folder}/version`, version)
  }
  put("box/opt/chariox-toolchain/only-in-the-old-one", "")
  put("box/usr/bin/hello", "the person's program")
  put("box/opt/mine.txt", "the person's file")
  put("box/usr/lib/both.py", "the person's own")
  put("box/var/lib/dpkg/status", "Package: hello\n")
  mkdirSync(join(root, "box/var/lib/dpkg/info"))
  put("image/usr/lib/av.py", "new package")
  put("image/usr/lib/both.py", "the image's")
  put("image/tmp/chariox-new-packages/status", "Package: python3-av\n")
  put("image/tmp/chariox-new-packages/info/python3-av.list", "/usr/lib/av.py\n")
  put("bin/docker", dockerStub)
  chmodSync(join(root, "bin/docker"), 0o755)
  // The script itself, without its last line that runs an action; only what has nothing to do with the update is left out.
  const source = readFileSync(provisioner, "utf8").replace(/\nmain "\$@"\s*$/, "\n").replaceAll("${BASH_SOURCE[0]}", provisioner)
  put("start.sh", `${source}
SLICE_RELAY_PEER_PROTOCOL_VERSION=128 SLICE_RUNTIME_SOURCE_REVISION=new
for skipped in require_saved_state_compatibility apply_container_process_limit verify_container_nofile_limit prepare_home_volume \\
  apply_layer_disk_quota apply_both_disk_quotas reconcile_stopped_browser_lifetimes configure_stable_machine_identity \\
  configure_chromium_browser_policy configure_slice_state_directory refresh_slice_support_files \\
  prepare_development_workspace_access probe_provider_sandbox_compatibility; do eval "$skipped() { :; }"; done
ensure_container
echo STARTED
`)
  return {
    start(environment = {}) {
      rmSync(join(root, "calls"), { force: true })
      const result = spawnSync("bash", [join(root, "start.sh")], {
        encoding: "utf8", timeout: 60_000,
        env: { PATH: `${root}/bin:${process.env.PATH}`, HOME: root, TMPDIR: root, T: root, CHARIOX_SLICE_NAME: "test-slice", CHARIOX_SLICE_ID: "id", ...environment },
      })
      return { ...result, calls: existsSync(join(root, "calls")) ? readFileSync(join(root, "calls"), "utf8") : "" }
    },
    read: path => existsSync(join(root, "box", path)) ? readFileSync(join(root, "box", path), "utf8") : null,
    path: path => join(root, "box", path),
    remove: () => rmSync(root, { recursive: true, force: true }),
    drop: path => rmSync(join(root, path), { recursive: true, force: true }),
  }
}

function assertPersonKeepsAll(slice) {
  assert.equal(slice.read("usr/bin/hello"), "the person's program")
  assert.equal(slice.read("opt/mine.txt"), "the person's file")
  assert.equal(slice.read("usr/lib/both.py"), "the person's own")
}
const owned = ["opt/chariox-selkies/version", "opt/chariox-toolchain/version", "usr/local/libexec/chariox/version", "opt/chariox-slice/runtime-source-revision"]
const removesContainer = /^rm /m

test("a newer image exchanges Chariox's folders and leaves the person's machine", t => {
  const slice = machine(); t.after(slice.remove)
  const first = slice.start()
  assert.doesNotMatch(first.calls, removesContainer)
  assert.equal(first.status, 0, first.stderr)
  assertPersonKeepsAll(slice)
  for (const path of owned) assert.equal(slice.read(path), "new", path)
  assert.equal(slice.read("opt/chariox-toolchain/only-in-the-old-one"), null)
  assert.equal(slice.read("usr/lib/av.py"), "new package")
  assert.match(slice.read("var/lib/dpkg/status"), /Package: hello\n\nPackage: python3-av\n/)
  assert.equal(slice.read("opt/.chariox-next/tmp/chariox-new-packages/status"), null)
  assert.match(`${first.stdout}${first.stderr}`, /updated Chariox in test-slice; its programs and files stayed$/m)
  // Chariox's own processes end only after everything is copied.
  assert.ok(first.calls.indexOf("STOPPED-OWN") > first.calls.indexOf("mkdir -m 700"))

  const second = slice.start()
  assert.equal(second.status, 0, second.stderr)
  assert.doesNotMatch(`${second.stdout}${second.stderr}${second.calls}`, /updat|STOPPED-OWN|^run /m)
})

test("a saved state does not replace the machine that is there either", t => {
  const slice = machine(); t.after(slice.remove)
  const result = slice.start({ CHARIOX_SLICE_SAVED_HOME_ARCHIVE: "/saved/home.tar", CHARIOX_SLICE_DOCKER_IMAGE: "saved-image" })
  assert.doesNotMatch(result.calls, removesContainer)
  assertPersonKeepsAll(slice)
})

test("too little disk leaves the machine as it is and says how much is needed; with room the next start updates it", t => {
  const slice = machine(); t.after(slice.remove)
  const full = slice.start({ FREE_MB: "1500" })
  assert.doesNotMatch(full.calls, removesContainer)
  assert.notEqual(full.status, 0)
  assert.match(full.stderr.trim().split("\n").at(-1), /^\[slice-image\] error: .*needs 2556 MB of free disk space and 1500 MB are free/)
  assert.doesNotMatch(full.calls, /mkdir -m 700|STOPPED-OWN/)
  for (const path of owned) assert.equal(slice.read(path), "old", path)
  assertPersonKeepsAll(slice)

  assert.equal(slice.start().status, 0)
  for (const path of owned) assert.equal(slice.read(path), "new", path)
  assertPersonKeepsAll(slice)
})

test("a copy that breaks off changes nothing and the next start repeats it", t => {
  const slice = machine(); t.after(slice.remove)
  const broken = slice.start({ BREAK_COPY: "1" })
  assert.doesNotMatch(broken.calls, removesContainer)
  assert.notEqual(broken.status, 0)
  assert.match(broken.stderr.trim().split("\n").at(-1), /^\[slice-image\] error: .*did not finish\. Nothing in it was changed/)
  assert.doesNotMatch(broken.calls, /STOPPED-OWN/)
  for (const path of owned) assert.equal(slice.read(path), "old", path)

  assert.equal(slice.start().status, 0)
  for (const path of owned) assert.equal(slice.read(path), "new", path)
  assertPersonKeepsAll(slice)
})

test("a copy that outlived its start is ended by the next one", async t => {
  const slice = machine(); t.after(slice.remove)
  // The start was killed, its copy was not: it goes on writing into the folder it works in.
  mkdirSync(slice.path("opt/.chariox-next"))
  const copy = spawn("bash", ["-c", 'echo on; i=0; while :; do mkdir -p "$1/$((i += 1))"; done', "bash", slice.path("opt/.chariox-next")], { cwd: slice.path("opt/.chariox-next") })
  const ended = new Promise(resolve => copy.once("exit", (_, signal) => resolve(signal)))
  t.after(() => copy.kill("SIGKILL"))
  await new Promise(resolve => copy.stdout.once("data", resolve))

  const next = slice.start()
  assert.equal(next.status, 0, next.stderr)
  assert.equal(await ended, "SIGKILL")
  for (const path of owned) assert.equal(slice.read(path), "new", path)
  assert.equal(existsSync(slice.path("opt/.chariox-next")), false)
  assertPersonKeepsAll(slice)
})

test("a worker that cannot be verified leaves the machine as it is and no copy in it", t => {
  const slice = machine(); t.after(slice.remove)
  // A managed host without a proof of the new image.
  const result = slice.start({ CHARIOX_SLICE_PRIVATE_HOST_ROOT: slice.path("no-proof") })
  assert.notEqual(result.status, 0)
  assert.match(result.stderr.trim().split("\n").at(-1), /^\[slice-image\] error: .*could not be verified for it\. Nothing in it was changed/)
  assert.equal(existsSync(slice.path("opt/.chariox-next")), false)
  assert.doesNotMatch(result.calls, /STOPPED-OWN/)
  for (const path of owned) assert.equal(slice.read(path), "old", path)
  assertPersonKeepsAll(slice)
})

test("an exchange that breaks off is finished by the next start", t => {
  const slice = machine(); t.after(slice.remove)
  const broken = slice.start({ BREAK_EXCHANGE: "1" })
  assert.doesNotMatch(broken.calls, removesContainer)
  assert.notEqual(broken.status, 0)
  assert.equal(slice.read("opt/chariox-slice/runtime-source-revision"), null)
  assertPersonKeepsAll(slice)

  const next = slice.start()
  assert.equal(next.status, 0, next.stderr)
  for (const path of owned) assert.equal(slice.read(path), "new", path)
  assertPersonKeepsAll(slice)
})

test("a machine that is not there is made from the new image", t => {
  const slice = machine(); t.after(slice.remove)
  slice.drop("box")
  const result = slice.start()
  assert.equal(result.status, 0, result.stderr)
  assert.match(result.calls, /^create /m)
  assert.equal(slice.read("opt/chariox-slice/runtime-source-revision"), "new\n")
})
