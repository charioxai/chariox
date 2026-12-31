// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { createHash, generateKeyPairSync, verify } from "node:crypto"
import { chmod, lstat, mkdir, mkdtemp, open, readFile, readdir, realpath, rename, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { basename, dirname, join } from "node:path"
import { fileURLToPath, pathToFileURL } from "node:url"
import { spawn, spawnSync } from "node:child_process"
import { test } from "node:test"
import { runManagedKernelReleaseBuild } from "./build-managed-kernel-release.mjs"
import { acquireManagedReleaseBuilderLease } from "./managed-release-settlement.mjs"
import { parseBuildHistoryList } from "./managed-release-settlement.mjs"

const repositoryRoot = fileURLToPath(new URL("..", import.meta.url))
const builderScript = join(repositoryRoot, "scripts/build-managed-kernel-release.mjs")
const sourceCommit = "a".repeat(40)
const sourceTree = "b".repeat(40)
const sourceBlob = "c".repeat(40)
const builderName = "chariox-path1-release-20260926-2cpu8g"
const buildkitNode = "chariox-path1-release-20260926-2cpu8g0"
const buildkitEndpoint = "unix:///Users/miguel/.chariox/dev/browser-computer-use/path1-build-20260926.sock"
const historyBuildId = "blix8xemjjxks864hv4fmtwj0"
const memoryGiB = 1024 ** 3

function stateDirectory(home) {
  return join(home, ".local", "state", "chariox", "managed-kernel-release")
}

function builderBarrierPath(home) {
  const key = createHash("sha256").update(builderName).digest("hex")
  return join(stateDirectory(home), `builder-${key}.unresolved.json`)
}

function buildxInspect(driver = "docker-container", nodeName = buildkitNode, includeStatus = true) {
  return [
    `Name:          ${builderName}`,
    `Driver:        ${driver}`,
    "",
    "Nodes:",
    `Name:          ${nodeName}`,
    `Endpoint:      ${buildkitEndpoint}`,
    ...(includeStatus ? ["Status:        running"] : []),
    "",
  ].join("\n")
}

function builderContainer({
  id = "d".repeat(64),
  name = `buildx_buildkit_${buildkitNode}`,
  nanoCpus = 0,
  cpuQuota = 200_000,
  cpuPeriod = 100_000,
  memory = 8 * memoryGiB,
  memorySwap = 8 * memoryGiB,
  pidsLimit = 1024,
  omitPidsLimit = false,
} = {}) {
  const hostConfig = {
    NanoCpus: nanoCpus,
    CpuQuota: cpuQuota,
    CpuPeriod: cpuPeriod,
    CpusetCpus: "",
    Memory: memory,
    MemorySwap: memorySwap,
  }
  if (!omitPidsLimit) hostConfig.PidsLimit = pidsLimit
  return JSON.stringify({
    Id: id,
    Name: `/${name}`,
    State: { Running: true, StartedAt: "2026-09-27T10:00:00Z" },
    HostConfig: hostConfig,
  })
}

async function makeFixture(root) {
  root = await realpath(root)
  const bin = join(root, "bin")
  const source = join(root, "source-repository")
  const temp = join(root, "tmp")
  const home = join(root, "docker-home")
  const output = join(root, "output")
  const builtinApps = join(root, "builtin-apps")
  const keyPath = join(root, "builder-key.pem")
  const trace = join(root, "docker-trace")
  await Promise.all([mkdir(bin), mkdir(source), mkdir(temp), mkdir(home), mkdir(builtinApps)])
  await writeFile(join(builtinApps, "com.chariox.mail.chariox-app"), "signed-mail-archive\n", { mode: 0o600 })
  await writeFile(join(builtinApps, "com.chariox.mail.publisher.json"), '{"publisher_id":"com.chariox","key_id":"k1","public_key_base64":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="}\n', { mode: 0o644 })

  const keys = generateKeyPairSync("ed25519", {
    privateKeyEncoding: { format: "pem", type: "pkcs8" },
    publicKeyEncoding: { format: "pem", type: "spki" },
  })
  await writeFile(keyPath, keys.privateKey, { mode: 0o600 })
  await chmod(keyPath, 0o600)

  const dockerfilePath = join(bin, "source.Dockerfile")
  await writeFile(dockerfilePath, "FROM scratch AS managed-release-artifacts\n")
  const fakeGit = `#!/bin/sh
set -eu
case "$1" in
  rev-parse)
    if [ "$2" = "--verify" ]; then printf '%s\\n' '${sourceCommit}'; else printf '%s\\n' '${sourceTree}'; fi
    ;;
  ls-tree)
    printf '100644 blob ${sourceBlob}\\tapps/kernel/slice-linux-docker/docker/Dockerfile\\0'
    ;;
  cat-file)
    [ "$2" = blob ] && [ "$3" = '${sourceBlob}' ] || exit 91
    cat '${dockerfilePath}'
    ;;
  *) exit 92 ;;
esac
`
  await writeFile(join(bin, "git"), fakeGit, { mode: 0o755 })

  const scenarioPath = join(bin, "scenario")
  const inspectPath = join(bin, "builder-inspect")
  const containerPath = join(bin, "container-inspect.json")
  const fakeDocker = `#!/bin/sh
set -eu
bin_dir=$(dirname "$0")
scenario=$(cat "$bin_dir/scenario")
printf '%s\\n' "$*" >> '${trace}'
if [ "$1" = buildx ] && [ "$2" = inspect ]; then
  if [ "$scenario" = inspect-timeout ]; then exec sleep 20; fi
  cat "$bin_dir/builder-inspect"
  exit 0
fi
if [ "$1" = --context ] || [ "$1" = --host ]; then
  [ "$1" = --host ] && [ "$2" = '${buildkitEndpoint}' ] || exit 93
  shift 2
fi
if [ "$1" = inspect ]; then
  [ "$2" = --type ] && [ "$3" = container ] || exit 94
  [ "$4" = --format ] && [ "$5" = '{{json .}}' ] || exit 95
  [ "$6" = 'buildx_buildkit_${buildkitNode}' ] || exit 99
  if [ "$scenario" = malformed-container ]; then printf '%s\\n' '{bad json'; exit 0; fi
  inspect_count=0
  [ ! -f "$bin_dir/inspect-count" ] || inspect_count=$(cat "$bin_dir/inspect-count")
  inspect_count=$((inspect_count + 1))
  printf '%s\\n' "$inspect_count" > "$bin_dir/inspect-count"
  if [ "$inspect_count" -eq 2 ] && { [ "$scenario" = post-build-identity-change ] || [ "$scenario" = post-build-pid-limit-change ]; }; then
    cat "$bin_dir/container-inspect-second.json"
  else cat "$bin_dir/container-inspect.json"; fi
  exit 0
fi
if [ "$1" = buildx ] && [ "$2" = history ] && [ "$3" = ls ]; then
  [ "$4" = --builder ] && [ "$5" = '${builderName}' ] || exit 101
  [ "$6" = --format ] && [ "$7" = json ] && [ "$8" = --no-trunc ] || exit 102
  if [ ! -f "$bin_dir/build-started" ]; then exit 0; fi
  case "$scenario" in
    timeout-unreadable) exit 103 ;;
    timeout-terminal|interrupt-terminal|restart-resolved|timeout-inspect-missing-context|timeout-inspect-missing-target)
      build_ref=$(cat "$bin_dir/build-ref")
      created_at=$(cat "$bin_dir/build-started-at")
      completed_at=$(date -u +%Y-%m-%dT%H:%M:%SZ)
      printf '{"ref":"%s","name":"source/apps/kernel/slice-linux-docker/docker (rust-builder)","status":"Completed","created_at":"%s","completed_at":"%s","total_steps":24,"completed_steps":24,"cached_steps":0}\\n' "$build_ref" "$created_at" "$completed_at"
      ;;
    timeout-wrong-reference)
      created_at=$(cat "$bin_dir/build-started-at")
      completed_at=$(date -u +%Y-%m-%dT%H:%M:%SZ)
      printf '{"ref":"${builderName}/${buildkitNode}/wrongreferenceid0123456789ab","name":"source/apps/kernel/slice-linux-docker/docker (rust-builder)","status":"Completed","created_at":"%s","completed_at":"%s","total_steps":24,"completed_steps":24,"cached_steps":0}\\n' "$created_at" "$completed_at"
      ;;
    *) exit 0 ;;
  esac
  exit 0
fi
if [ "$1" = buildx ] && [ "$2" = history ] && [ "$3" = inspect ]; then
  [ "$4" = --builder ] && [ "$5" = '${builderName}' ] || exit 104
  [ "$6" = --format ] && [ "$7" = json ] || exit 105
  reference=$8
  build_ref=$(cat "$bin_dir/build-ref")
  started_at=$(cat "$bin_dir/build-started-at")
  printf '%s\\n' "$PWD" >> "$bin_dir/history-inspect-cwds"
  history_ref=\${build_ref##*/}
  case "$scenario" in
    timeout-wrong-reference) history_ref='different-reference-id' ;;
  esac
  case "$scenario" in
    timeout-metadata-running) status=running; completed_at='' ;;
    *) status=completed; completed_at=$(date -u +%Y-%m-%dT%H:%M:%SZ) ;;
  esac
  context_field='"Context":".",'
  target_field='"Target":"managed-release-artifacts",'
  completion_field=
  if [ -n "$completed_at" ]; then completion_field='"CompletedAt":"'"$completed_at"'",'; fi
  case "$scenario" in
    timeout-inspect-missing-context) context_field= ;;
    timeout-inspect-missing-target) target_field= ;;
  esac
  printf '{"Name":"source/apps/kernel/slice-linux-docker/docker (rust-builder)","Ref":"%s",%s%s"StartedAt":"%s",%s"Duration":100,"Status":"%s","KeepGitDir":false,"NumCompletedSteps":24,"NumTotalSteps":24,"NumCachedSteps":0,"Config":{}}\\n' "$history_ref" "$context_field" "$target_field" "$started_at" "$completion_field" "$status"
  exit 0
fi
if [ "$1" = buildx ] && [ "$2" = build ]; then
  metadata_path=
  context_path=
  previous=
  for argument do
    if [ "$previous" = --metadata-file ]; then metadata_path=$argument; fi
    context_path=$argument
    previous=$argument
  done
  build_id='${historyBuildId}'
  build_ref='${builderName}/${buildkitNode}/'"$build_id"
  printf '%s\\n' "$context_path" > "$bin_dir/build-context"
  printf '%s\\n' "$build_id" > "$bin_dir/build-id"
  printf '%s\\n' "$build_ref" > "$bin_dir/build-ref"
  date -u +%Y-%m-%dT%H:%M:%SZ > "$bin_dir/build-started-at"
  : > "$bin_dir/build-started"
  if [ "$scenario" = timeout-metadata-running ]; then
    printf '{"buildx.build.ref":"%s"}\\n' "$build_ref" > "$metadata_path"
  fi
  case "$scenario" in
    timeout-terminal|timeout-still-running|timeout-unreadable|timeout-wrong-reference|timeout-metadata-running|interrupt-terminal)
      build_pid=
      trap 'printf cancelled > "$bin_dir/build-cancelled"; [ -z "$build_pid" ] || kill "$build_pid" 2>/dev/null || true' TERM
      sleep 20 &
      build_pid=$!
      : > "$bin_dir/build-ready"
      wait "$build_pid"
      ;;
    build-timeout-escaped-holder)
    '${process.execPath}' -e 'const {spawn}=require("node:child_process"); const fs=require("node:fs"); const holder=spawn(process.execPath, ["-e", "setInterval(()=>{}, 1000)"], {detached:true, stdio:["ignore",1,2]}); holder.unref(); fs.writeFileSync(process.argv[1], String(holder.pid))' "$bin_dir/escaped-child-pid"
    sleep 20
    ;;
  esac
  destination=
  source_commit_arg=
  release_version_arg=
  previous=
  for argument do
    if [ "$previous" = --output ]; then
      case "$argument" in type=local,dest=*) destination=\${argument#type=local,dest=} ;; *) exit 96 ;; esac
    fi
    if [ "$previous" = --build-arg ]; then
      case "$argument" in
        CHARIOX_SOURCE_COMMIT=*) source_commit_arg=\${argument#CHARIOX_SOURCE_COMMIT=} ;;
        CHARIOX_RELEASE_VERSION=*) release_version_arg=\${argument#CHARIOX_RELEASE_VERSION=} ;;
      esac
    fi
    previous=$argument
  done
  [ -n "$destination" ] || exit 97
  mkdir "$destination"
  '${process.execPath}' --input-type=module -e '
    import { writeFileSync } from "node:fs";
    import { join } from "node:path";
    import { createMinimalLinuxElfFixture } from ${JSON.stringify(pathToFileURL(join(repositoryRoot, "scripts/lib/linux-elf-fixture.mjs")).href)};
    const dest = process.argv[1];
    for (const [name, marker] of [
      ["chariox-kernel", "kernel"],
      ["chariox-managed-bootstrap", "bootstrap"],
      ["chariox-relay", "relay"],
      ["chariox-app-package", "app package"],
      ["chariox-app-wasm-worker", "app wasm worker"],
      ["chariox-app-node-worker", "app node worker"],
      ["chariox", "chariox CLI"],
    ]) writeFileSync(join(dest, name), createMinimalLinuxElfFixture("linux-x64", "executable", marker));
    for (const [name, marker] of [
      ["libavcodec.so.61", "libavcodec"],
      ["libavutil.so.59", "libavutil"],
      ["libva.so.2", "libva"],
      ["libva-drm.so.2", "libva-drm"],
      ["libdrm.so.2", "libdrm"],
    ]) writeFileSync(join(dest, name), createMinimalLinuxElfFixture("linux-x64", "codec", marker));
  ' "$destination"
  case "$scenario" in
    source-commit-missing) ;;
    source-commit-mismatch) printf '0000000000000000000000000000000000000000\\n' > "$destination/chariox-kernel.source-commit" ;;
    *) [ -z "$source_commit_arg" ] || printf '%s\\n' "$source_commit_arg" > "$destination/chariox-kernel.source-commit" ;;
  esac
  effective_version="\${release_version_arg:-0.1.0}"
  case "$scenario" in
    kernel-version-missing)
      printf '%s\\n' "$effective_version" > "$destination/chariox.release-version"
      ;;
    cli-version-missing)
      printf '%s\\n' "$effective_version" > "$destination/chariox-kernel.release-version"
      ;;
    kernel-version-mismatch)
      printf '0.1.0\\n' > "$destination/chariox-kernel.release-version"
      printf '%s\\n' "$effective_version" > "$destination/chariox.release-version"
      ;;
    cli-version-mismatch)
      printf '%s\\n' "$effective_version" > "$destination/chariox-kernel.release-version"
      printf '0.1.0\\n' > "$destination/chariox.release-version"
      ;;
    *)
      printf '%s\\n' "$effective_version" > "$destination/chariox-kernel.release-version"
      printf '%s\\n' "$effective_version" > "$destination/chariox.release-version"
      ;;
  esac
  printf 'GNU LESSER GENERAL PUBLIC LICENSE Version 2.1\\n' > "$destination/COPYING.LGPLv2.1"
  printf 'MIT License\\n' > "$destination/COPYING.VAAPI-MIT"
  printf 'FFmpeg 7.1.6 notice\\n' > "$destination/FFMPEG-NOTICE.txt"
  printf 'export {};\\n' > "$destination/workflow-publication-main.mjs"
  printf 'export {};\\n' > "$destination/agent-trigger-main.mjs"
  printf '{"buildx.build.ref":"%s"}\\n' "$build_ref" > "$metadata_path"
  exit 0
fi
exit 98
`
  await writeFile(join(bin, "docker"), fakeDocker, { mode: 0o755 })
  await writeFile(trace, "")
  await writeFile(scenarioPath, "bounded")
  await writeFile(inspectPath, buildxInspect())
  await writeFile(containerPath, builderContainer())
  await writeFile(join(bin, "container-inspect-second.json"), builderContainer({ id: "e".repeat(64) }))
  await writeFile(join(bin, "inspect-count"), "0")

  return {
    root,
    bin,
    builtinApps,
    home,
    keys,
    output,
    source,
    state: stateDirectory(home),
    temp,
    trace,
    async configure({ scenario = "bounded", builderOutput, containerOutput, secondContainerOutput } = {}) {
      await writeFile(scenarioPath, scenario)
      await writeFile(inspectPath, builderOutput ?? buildxInspect())
      await writeFile(containerPath, containerOutput ?? builderContainer())
      await writeFile(join(bin, "container-inspect-second.json"), secondContainerOutput ?? builderContainer({ id: "e".repeat(64) }))
      await writeFile(join(bin, "inspect-count"), "0")
      await writeFile(trace, "")
    },
    environment() {
      return {
        ...process.env,
        PATH: `${bin}:${process.env.PATH ?? "/usr/bin:/bin"}`,
        HOME: home,
        TMPDIR: temp,
      }
    },
    options() {
      return {
        "source-repository": source,
        "source-commit": sourceCommit,
        "builder-signing-key": keyPath,
        "builtin-apps-dir": builtinApps,
        output,
        builder: builderName,
        "preflight-timeout-seconds": 5,
        "build-timeout-seconds": 30,
      }
    },
    run(extraArguments = [], includeBuilder = true, executionTimeoutMs, cwd, includeBuiltinApps = true) {
      return spawnSync(process.execPath, [
        builderScript,
        "--source-repository", source,
        "--source-commit", sourceCommit,
        "--builder-signing-key", keyPath,
        ...(includeBuilder ? ["--builder", builderName] : []),
        ...(includeBuiltinApps ? ["--builtin-apps-dir", builtinApps] : []),
        "--output", output,
        ...extraArguments,
      ], {
        encoding: "utf8",
        timeout: executionTimeoutMs,
        cwd,
        env: this.environment(),
      })
    },
    start(extraArguments = [], includeBuilder = true, includeBuiltinApps = true) {
      const child = spawn(process.execPath, [
        builderScript,
        "--source-repository", source,
        "--source-commit", sourceCommit,
        "--builder-signing-key", keyPath,
        ...(includeBuilder ? ["--builder", builderName] : []),
        ...(includeBuiltinApps ? ["--builtin-apps-dir", builtinApps] : []),
        "--output", output,
        ...extraArguments,
      ], {
        stdio: ["ignore", "ignore", "pipe"],
        env: this.environment(),
      })
      let stderr = ""
      child.stderr.setEncoding("utf8")
      child.stderr.on("data", (chunk) => { stderr += chunk })
      return { child, get stderr() { return stderr } }
    },
  }
}

async function waitForFile(path, timeoutMs = 5_000) {
  const deadline = Date.now() + timeoutMs
  while (Date.now() < deadline) {
    try {
      await readFile(path)
      return
    } catch {}
    await new Promise((resolvePromise) => setTimeout(resolvePromise, 25))
  }
  throw new Error(`timed out waiting for fixture marker ${path}`)
}

test("Buildx 0.30.1 history ls parses lowercase newline-delimited full references", () => {
  const firstRef = `${builderName}/${buildkitNode}/${historyBuildId}`
  const first = '{"cached_steps":0,"completed_at":"2026-09-26T19:03:38.396206506Z","completed_steps":24,"created_at":"2026-09-26T18:09:56.258036278Z","name":"source/apps/kernel/slice-linux-docker/docker (rust-builder)","ref":"' + firstRef + '","status":"Completed","total_steps":24}'
  const secondRef = `${builderName}/${buildkitNode}/blix8xemjjxks864hv4fmtwj1`
  const second = first.replace(firstRef, secondRef)
  assert.deepEqual(parseBuildHistoryList(""), [])
  assert.deepEqual(parseBuildHistoryList(first), [firstRef])
  assert.deepEqual(parseBuildHistoryList(`${first}\n${second}`), [firstRef, secondRef])
  assert.throws(() => parseBuildHistoryList('[{"ID":"blix8xemjjxks864hv4fmtwj0"}]'))
})

function waitForChild(child, timeoutMs = 10_000) {
  return new Promise((resolvePromise, reject) => {
    const timer = setTimeout(() => {
      assert.ok(Number.isSafeInteger(child.pid) && child.pid > 1)
      child.kill("SIGKILL")
      reject(new Error("release fixture process did not exit"))
    }, timeoutMs)
    child.once("close", (status, signal) => {
      clearTimeout(timer)
      resolvePromise({ status, signal })
    })
  })
}

function faultingBarrierFileOps(fixture, fault, beforeRename) {
  const barrierPath = builderBarrierPath(fixture.home)
  let injected = false
  const tempPath = (path) => path.startsWith(`${barrierPath}.`) && path.endsWith(".tmp")
  const ioFailure = (operation) => Object.assign(new Error(`injected barrier ${operation} failure`), { code: "EIO" })
  return {
    async open(path, ...args) {
      if (fault === "open" && tempPath(path) && !injected) {
        injected = true
        throw ioFailure("open")
      }
      const handle = await open(path, ...args)
      const kind = tempPath(path) ? "temp" : path === fixture.state ? "directory" : null
      if (!kind) return handle
      return new Proxy(handle, {
        get(target, property) {
          if (kind === "temp" && fault === "write" && property === "writeFile" && !injected) {
            injected = true
            return async () => { throw ioFailure("write") }
          }
          if (property === "sync" &&
              ((kind === "temp" && fault === "file-sync") ||
                (kind === "directory" && fault === "directory-sync")) && !injected) {
            injected = true
            return async () => { throw ioFailure(`${kind} sync`) }
          }
          const value = Reflect.get(target, property, target)
          return typeof value === "function" ? value.bind(target) : value
        },
      })
    },
    lstat: async (path) => {
      if (fault === "foreign-barrier" && path === barrierPath && !injected) {
        const entries = await readdir(dirname(barrierPath))
        if (entries.some((entry) => entry.startsWith(`${basename(barrierPath)}.`) && entry.endsWith(".tmp"))) {
          injected = true
          await writeFile(path, "foreign barrier\n", { flag: "wx", mode: 0o600 })
        }
      }
      return lstat(path)
    },
    readFile,
    rename: async (from, to) => {
      if (to === barrierPath && tempPath(from)) {
        await beforeRename?.()
        if (fault === "rename" || fault === "tampered-pending") throw ioFailure("rename")
      }
      return rename(from, to)
    },
    rm,
  }
}

function runBuildWithBarrierFault(fixture, fault, beforeRename) {
  const fileOps = faultingBarrierFileOps(fixture, fault, beforeRename)
  return runManagedKernelReleaseBuild(fixture.options(), {
    environment: fixture.environment(),
    acquireBuilderLease: ({ home, builderName: leasedBuilderName }) =>
      acquireManagedReleaseBuilderLease({
        home,
        builderName: leasedBuilderName,
        fileOps,
      }),
  })
}

test("managed release build requires a bounded, already-running Buildx builder before build", async (context) => {
  const root = await mkdtemp(join(tmpdir(), "chariox-managed-build-resource-"))
  context.after(() => rm(root, { recursive: true, force: true }))
  const fixture = await makeFixture(root)

  const rejected = [
    {
      label: "implicit default builder",
      scenario: "default-builder",
      includeBuilder: false,
      message: /usage:/,
    },
    {
      label: "uncapped builder",
      scenario: "uncapped",
      container: builderContainer({ nanoCpus: 0, cpuQuota: 0, cpuPeriod: 0, memory: 0, memorySwap: 0 }),
      message: /no hard CPU limit/,
    },
    {
      label: "missing PID limit",
      container: builderContainer({ omitPidsLimit: true }),
      message: /explicit finite positive PID limit/,
    },
    {
      label: "unlimited PID limit",
      container: builderContainer({ pidsLimit: null }),
      message: /explicit finite positive PID limit/,
    },
    {
      label: "zero PID limit",
      container: builderContainer({ pidsLimit: 0 }),
      message: /explicit finite positive PID limit/,
    },
    {
      label: "negative PID limit",
      container: builderContainer({ pidsLimit: -1 }),
      message: /explicit finite positive PID limit/,
    },
    {
      label: "malformed PID limit",
      container: builderContainer({ pidsLimit: "1024" }),
      message: /explicit finite positive PID limit/,
    },
    {
      label: "PID limit above the release-build envelope",
      container: builderContainer({ pidsLimit: 1025 }),
      message: /PID cap exceeds the release-build limit/,
    },
    {
      label: "CPU cap above the release-build envelope",
      scenario: "excessive-cpu",
      container: builderContainer({ cpuQuota: 900_000, cpuPeriod: 100_000 }),
      message: /CPU cap is outside/,
    },
    {
      label: "memory cap above the release-build envelope",
      scenario: "excessive-memory",
      container: builderContainer({ memory: 17 * memoryGiB, memorySwap: 17 * memoryGiB }),
      message: /memory cap is outside/,
    },
    {
      label: "swap cap above the release-build envelope",
      scenario: "excessive-swap",
      container: builderContainer({ memorySwap: 33 * memoryGiB }),
      message: /memory-plus-swap cap exceeds/,
    },
    {
      label: "malformed builder-container inspect",
      scenario: "malformed-container",
      message: /inspect output is malformed/,
    },
    {
      label: "wrong BuildKit container identity",
      scenario: "wrong-container",
      container: builderContainer({ name: "another-node" }),
      message: /does not match its inspected node/,
    },
    {
      label: "bare Buildx node name is not its backing container",
      scenario: "bare-node-container",
      container: builderContainer({ name: buildkitNode }),
      message: /does not match its inspected node/,
    },
    {
      label: "unbounded swap setting",
      scenario: "unbounded-swap",
      container: builderContainer({ memorySwap: -1 }),
      message: /MemorySwap is malformed/,
    },
    {
      label: "wrong driver",
      scenario: "wrong-driver",
      builder: buildxInspect("docker"),
      message: /docker-container driver/,
    },
    {
      label: "mismatched inspected builder identity",
      scenario: "wrong-builder",
      builder: buildxInspect().replace(builderName, "other-builder"),
      message: /identity does not match/,
    },
    {
      label: "inactive node",
      scenario: "inactive-node",
      builder: buildxInspect().replace("Status:        running", "Status:        inactive"),
      message: /already be running/,
    },
    {
      label: "inspection timeout",
      scenario: "inspect-timeout",
      message: /docker buildx inspect timed out/,
      extraArguments: ["--preflight-timeout-seconds", "1"],
    },
  ]

  for (const rejectedCase of rejected) {
    await fixture.configure({
      scenario: rejectedCase.scenario,
      builderOutput: rejectedCase.builder,
      containerOutput: rejectedCase.container,
    })
    const result = fixture.run(rejectedCase.extraArguments, rejectedCase.includeBuilder)
    assert.equal(result.status, 1, `${rejectedCase.label}: ${result.stderr}`)
    assert.match(result.stderr, rejectedCase.message, rejectedCase.label)
    assert.doesNotMatch(await readFile(fixture.trace, "utf8"), /buildx build/, rejectedCase.label)
    assert.equal(await readdir(root).then((entries) => entries.includes("output")), false, rejectedCase.label)
    assert.deepEqual((await readdir(root)).filter((name) => name.startsWith(".new-output-")), [], rejectedCase.label)
    assert.deepEqual(await readdir(fixture.temp), [], rejectedCase.label)
  }

  await fixture.configure()
  const admitted = fixture.run()
  assert.equal(admitted.status, 0, admitted.stderr)
  const trace = (await readFile(fixture.trace, "utf8")).trim().split("\n")
  assert.equal(trace.length, 7)
  assert.equal(trace[0], `buildx inspect ${builderName}`)
  assert.ok(trace[1].startsWith(`--host ${buildkitEndpoint} inspect --type container --format `), trace[1])
  assert.equal(trace[2], `buildx history ls --builder ${builderName} --format json --no-trunc`)
  assert.ok(trace[3].startsWith(`buildx build --builder ${builderName} --pull --platform linux/amd64 --target managed-release-artifacts --metadata-file `), trace[3])
  assert.match(trace[3], /--build-arg CHARIOX_CARGO_BUILD_JOBS=1/)
  assert.match(trace[3], new RegExp(`--build-arg CHARIOX_SOURCE_COMMIT=${fixture.options()["source-commit"]}`))
  assert.ok(trace[4].startsWith(`buildx history inspect --builder ${builderName} --format json `), trace[4])
  assert.equal(trace[4].slice(`buildx history inspect --builder ${builderName} --format json `.length), historyBuildId)
  assert.equal(trace[5], `buildx inspect ${builderName}`)
  assert.ok(trace[6].startsWith(`--host ${buildkitEndpoint} inspect --type container --format `), trace[6])
  assert.doesNotMatch(trace.join("\n"), /--bootstrap|buildx create|buildx stop|buildx rm/)
  assert.deepEqual((await readdir(fixture.output)).sort(), [
    "COPYING.LGPLv2.1", "COPYING.VAAPI-MIT", "FFMPEG-NOTICE.txt",
    "agent-trigger-main.mjs",
    "build-attestation.json", "build-attestation.sig", "builder-public-key", "builtin-apps",
    "chariox", "chariox-app-node-worker", "chariox-app-package", "chariox-app-wasm-worker",
    "chariox-kernel", "chariox-managed-bootstrap", "chariox-relay",
    "libavcodec.so.61", "libavutil.so.59", "libdrm.so.2", "libva-drm.so.2", "libva.so.2",
    "workflow-publication-main.mjs",
  ])
  const attestation = await readFile(join(fixture.output, "build-attestation.json"))
  const parsedAttestation = JSON.parse(attestation.toString("utf8"))
  assert.deepEqual(parsedAttestation.artifacts.map((entry) => entry.name), [
    "chariox-kernel", "chariox-managed-bootstrap", "chariox-relay",
    "chariox-app-package", "chariox-app-wasm-worker", "chariox-app-node-worker", "chariox",
    "libavcodec.so.61", "libavutil.so.59", "libva.so.2", "libva-drm.so.2", "libdrm.so.2",
    "COPYING.LGPLv2.1", "COPYING.VAAPI-MIT", "FFMPEG-NOTICE.txt",
    "workflow-publication-main.mjs",
    "agent-trigger-main.mjs",
    "chariox-builtin-apps",
  ])
  assert.equal((await lstat(join(fixture.output, "libavcodec.so.61"))).mode & 0o777, 0o644)
  assert.equal((await lstat(join(fixture.output, "libavutil.so.59"))).mode & 0o777, 0o644)
  assert.equal((await lstat(join(fixture.output, "libva.so.2"))).mode & 0o777, 0o644)
  assert.equal((await lstat(join(fixture.output, "libva-drm.so.2"))).mode & 0o777, 0o644)
  assert.equal((await lstat(join(fixture.output, "libdrm.so.2"))).mode & 0o777, 0o644)
  assert.equal((await lstat(join(fixture.output, "COPYING.LGPLv2.1"))).mode & 0o777, 0o644)
  assert.equal((await lstat(join(fixture.output, "COPYING.VAAPI-MIT"))).mode & 0o777, 0o644)
  assert.equal((await lstat(join(fixture.output, "FFMPEG-NOTICE.txt"))).mode & 0o777, 0o644)
  assert.equal((await lstat(join(fixture.output, "agent-trigger-main.mjs"))).mode & 0o777, 0o644)
  const signature = Buffer.from(await readFile(join(fixture.output, "build-attestation.sig"), "utf8"), "base64")
  assert.equal(verify(null, attestation, fixture.keys.publicKey, signature), true)
})

test("two Cargo jobs require explicit bounded CPU and memory headroom", async context => {
  const dockerfile = await readFile(join(repositoryRoot, 'apps/kernel/slice-linux-docker/docker/Dockerfile'), 'utf8')
  assert.match(dockerfile, /ARG CHARIOX_CARGO_BUILD_JOBS=1/)
  const guard = dockerfile.match(/case "\$CHARIOX_CARGO_BUILD_JOBS" in 1\|2\)[^\n]*?esac/)?.[0]
  assert.ok(guard, 'Dockerfile must validate the finite job choice')
  for (const jobs of ['0', '1', '2', '3', 'auto']) {
    const result = spawnSync('sh', ['-c', guard], { env: { ...process.env, CHARIOX_CARGO_BUILD_JOBS: jobs } })
    assert.equal(result.status, jobs === '1' || jobs === '2' ? 0 : 2)
  }
  for (const [label, container, jobs, accepted] of [
    ['insufficient both', builderContainer(), '2', false],
    ['insufficient memory', builderContainer({ cpuQuota: 400_000 }), '2', false],
    ['insufficient CPU', builderContainer({ memory: 12 * memoryGiB, memorySwap: 12 * memoryGiB }), '2', false],
    ['invalid jobs', builderContainer(), '3', false],
    ['bounded two', builderContainer({ cpuQuota: 400_000, memory: 12 * memoryGiB, memorySwap: 12 * memoryGiB }), '2', true],
  ]) {
    const root = await mkdtemp(join(tmpdir(), 'chariox-managed-build-jobs-'))
    context.after(() => rm(root, { recursive: true, force: true }))
    const fixture = await makeFixture(root)
    await fixture.configure({ containerOutput: container })
    const result = fixture.run(['--cargo-jobs', jobs])
    assert.equal(result.status, accepted ? 0 : 1, `${label}: ${result.stderr}`)
    const trace = await readFile(fixture.trace, 'utf8').catch(() => '')
    if (accepted) assert.match(trace, /--build-arg CHARIOX_CARGO_BUILD_JOBS=2/)
    else {
      assert.match(result.stderr, /cargo-jobs/)
      assert.doesNotMatch(trace, /buildx build/)
    }
  }
})

test("initial barrier write failures clean only owned scratch and never build or sign", async (context) => {
  for (const fault of ["open", "write", "file-sync", "rename"]) {
    const root = await mkdtemp(join(tmpdir(), `chariox-managed-build-barrier-${fault}-`))
    context.after(() => rm(root, { recursive: true, force: true }))
    const fixture = await makeFixture(root)
    await fixture.configure({ scenario: "bounded" })

    await assert.rejects(
      runBuildWithBarrierFault(fixture, fault),
      (error) => error.barrierDisposition === "absent",
      fault,
    )
    assert.equal(await readFile(builderBarrierPath(fixture.home)).then(() => true, () => false), false, fault)
    assert.equal(await lstat(fixture.output).then(() => true, () => false), false, fault)
    assert.deepEqual(await readdir(fixture.state), [], fault)
    assert.deepEqual((await readdir(root)).filter((name) => name.startsWith(".new-output-")), [], fault)
    assert.deepEqual(await readdir(fixture.temp), [], fault)
    assert.doesNotMatch(await readFile(fixture.trace, "utf8"), /buildx build/, fault)
    assert.equal(await readFile(join(fixture.output, "build-attestation.sig")).then(() => true, () => false), false, fault)
  }
})

test("a post-rename directory-sync failure retains a prepared barrier for safe recovery", async (context) => {
  const root = await mkdtemp(join(tmpdir(), "chariox-managed-build-barrier-directory-sync-"))
  context.after(() => rm(root, { recursive: true, force: true }))
  const fixture = await makeFixture(root)
  await fixture.configure({ scenario: "bounded" })

  await assert.rejects(
    runBuildWithBarrierFault(fixture, "directory-sync"),
    (error) => error.barrierDisposition === "persisted",
  )
  const barrierPath = builderBarrierPath(fixture.home)
  const barrier = JSON.parse(await readFile(barrierPath, "utf8"))
  assert.equal(barrier.buildStarted, false)
  assert.ok(await readFile(join(barrier.sourceDirectory, "apps/kernel/slice-linux-docker/docker/Dockerfile")))
  assert.deepEqual(await readdir(barrier.pendingDirectory), [])
  assert.doesNotMatch(await readFile(fixture.trace, "utf8"), /buildx build/)
  assert.equal(await readFile(join(fixture.output, "build-attestation.sig")).then(() => true, () => false), false)

  const recovered = await runManagedKernelReleaseBuild(fixture.options(), {
    environment: fixture.environment(),
  })
  assert.equal(recovered, undefined)
  assert.equal(await readFile(barrierPath).then(() => true, () => false), false)
  assert.equal(await lstat(barrier.sourceDirectory).then(() => true, () => false), false)
  assert.deepEqual((await readdir(fixture.output)).sort(), [
    "COPYING.LGPLv2.1", "COPYING.VAAPI-MIT", "FFMPEG-NOTICE.txt",
    "agent-trigger-main.mjs",
    "build-attestation.json", "build-attestation.sig", "builder-public-key", "builtin-apps",
    "chariox", "chariox-app-node-worker", "chariox-app-package", "chariox-app-wasm-worker",
    "chariox-kernel", "chariox-managed-bootstrap", "chariox-relay",
    "libavcodec.so.61", "libavutil.so.59", "libdrm.so.2", "libva-drm.so.2", "libva.so.2",
    "workflow-publication-main.mjs",
  ])
  assert.match(await readFile(join(fixture.output, "build-attestation.sig"), "utf8"), /^[A-Za-z0-9+/]+=*\n?$/)
  const trace = await readFile(fixture.trace, "utf8")
  assert.equal((trace.match(/buildx build --builder/g) ?? []).length, 1)
})

test("foreign barrier and replaced scratch paths fail closed", async (context) => {
  const foreignRoot = await mkdtemp(join(tmpdir(), "chariox-managed-build-foreign-barrier-"))
  context.after(() => rm(foreignRoot, { recursive: true, force: true }))
  const foreignFixture = await makeFixture(foreignRoot)
  await foreignFixture.configure({ scenario: "bounded" })
  await assert.rejects(
    runBuildWithBarrierFault(foreignFixture, "foreign-barrier"),
    (error) => error.barrierDisposition === "unknown",
  )
  assert.equal(await readFile(builderBarrierPath(foreignFixture.home), "utf8"), "foreign barrier\n")
  assert.doesNotMatch(await readFile(foreignFixture.trace, "utf8"), /buildx build/)
  assert.equal((await readdir(foreignFixture.state)).some((entry) => entry.startsWith("run-")), true)
  assert.equal((await readdir(foreignRoot)).some((name) => name.startsWith(".new-output-")), true)

  const tamperedRoot = await mkdtemp(join(tmpdir(), "chariox-managed-build-tampered-scratch-"))
  context.after(() => rm(tamperedRoot, { recursive: true, force: true }))
  const tamperedFixture = await makeFixture(tamperedRoot)
  await tamperedFixture.configure({ scenario: "bounded" })
  let pendingPath
  await assert.rejects(
    runBuildWithBarrierFault(tamperedFixture, "tampered-pending", async () => {
      pendingPath = (await readdir(tamperedRoot)).map((name) => join(tamperedRoot, name))
        .find((path) => basename(path).startsWith(".new-output-"))
      await rename(pendingPath, `${pendingPath}.foreign`)
      await mkdir(pendingPath)
      await writeFile(join(pendingPath, "foreign-sentinel"), "keep\n")
    }),
    /scratch path changed; refusing cleanup/,
  )
  assert.equal(await readFile(join(pendingPath, "foreign-sentinel"), "utf8"), "keep\n")
  assert.equal(await readdir(tamperedFixture.state).then((entries) => entries.some((entry) => entry.startsWith("run-"))), true)
  assert.doesNotMatch(await readFile(tamperedFixture.trace, "utf8"), /buildx build/)
})

test("managed release build timeout waits for the exact terminal history record before cleanup", async (context) => {
  const root = await mkdtemp(join(tmpdir(), "chariox-managed-build-timeout-"))
  context.after(() => rm(root, { recursive: true, force: true }))
  const fixture = await makeFixture(root)
  await fixture.configure({ scenario: "timeout-terminal" })

  const result = fixture.run(["--build-timeout-seconds", "1"])
  assert.equal(result.status, 1, result.stderr)
  assert.match(result.stderr, /managed release build timed out after remote settlement/)
  const trace = await readFile(fixture.trace, "utf8")
  assert.ok(trace.split("\n").some((line) => line.startsWith(`buildx build --builder ${builderName} `)))
  assert.ok(trace.split("\n").some((line) => line.startsWith(`buildx history inspect --builder ${builderName} --format json `)))
  assert.equal(await readFile(join(fixture.bin, "build-cancelled"), "utf8"), "cancelled")
  assert.equal(await readdir(root).then((entries) => entries.includes("output")), false)
  assert.deepEqual((await readdir(root)).filter((name) => name.startsWith(".new-output-")), [])
  assert.deepEqual(await readdir(fixture.temp), [])
  assert.equal(await readFile(builderBarrierPath(fixture.home)).then(() => true, () => false), false)
  assert.deepEqual(await readdir(fixture.state), [])
})

test("managed release build preserves its durable barrier when history is absent, unreadable, running, or mismatched", async (context) => {
  for (const scenario of [
    "timeout-still-running",
    "timeout-unreadable",
    "timeout-metadata-running",
    "timeout-wrong-reference",
    "timeout-inspect-missing-context",
    "timeout-inspect-missing-target",
  ]) {
    const root = await mkdtemp(join(tmpdir(), `chariox-managed-build-${scenario}-`))
    context.after(() => rm(root, { recursive: true, force: true }))
    const fixture = await makeFixture(root)
    await fixture.configure({ scenario })

    const result = fixture.run(["--build-timeout-seconds", "1"])
    assert.equal(result.status, 1, `${scenario}: ${result.stderr}`)
    assert.match(result.stderr, /managed release build settlement is unresolved/, scenario)
    const barrier = JSON.parse(await readFile(builderBarrierPath(fixture.home), "utf8"))
    assert.equal(barrier.builderName, builderName)
    assert.equal(barrier.sourceCommit, sourceCommit)
    assert.equal(barrier.builderFingerprint.nodes[0].containerId, "d".repeat(64))
    assert.ok(await readFile(join(barrier.sourceDirectory, "apps/kernel/slice-linux-docker/docker/Dockerfile")))
    assert.deepEqual(await readdir(barrier.pendingDirectory), [])
    assert.equal(await readFile(fixture.output).then(() => true, () => false), false)
    assert.deepEqual((await readdir(root)).filter((name) => name.startsWith(".new-output-")), [basename(barrier.pendingDirectory)])
  }
})

for (const duringSpawn of [false, true]) test(`managed release interruption ${duringSpawn ? "during spawn" : "after start"} waits for exact terminal history and does not publish`, async (context) => {
  const root = await mkdtemp(join(tmpdir(), "chariox-managed-build-interruption-"))
  context.after(() => rm(root, { recursive: true, force: true }))
  const fixture = await makeFixture(root)
  await fixture.configure({ scenario: "interrupt-terminal" })

  if (duringSpawn) {
    const hook = join(root, "interrupt-spawn.mjs")
    await writeFile(hook, `
import childProcess from 'node:child_process';
import {syncBuiltinESMExports} from 'node:module';
import {existsSync} from 'node:fs';
const spawn = childProcess.spawn;
childProcess.spawn = (command, args, options) => {
  const child = spawn(command, args, options);
  if (args[0] === 'buildx' && args[1] === 'build') {
    const deadline = Date.now() + 5000;
    while (!existsSync(${JSON.stringify(join(fixture.bin, "build-ready"))})) {
      if (Date.now() > deadline) throw Error('build did not start');
      Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 5);
    }
    const pid = process.pid;
    if (!Number.isSafeInteger(pid) || pid <= 1) throw Error('invalid own pid');
    process.kill(pid, 'SIGINT');
  }
  return child;
};
syncBuiltinESMExports();
`)
    const environment = fixture.environment.bind(fixture)
    fixture.environment = () => ({ ...environment(), NODE_OPTIONS: `${process.env.NODE_OPTIONS ?? ""} --import ${pathToFileURL(hook).href}` })
    context.after(() => rm(hook, { force: true }))
  }
  const run = fixture.start(["--build-timeout-seconds", "30"])
  const exited = waitForChild(run.child)
  if (!duringSpawn) {
    await waitForFile(join(fixture.bin, "build-ready"))
    assert.ok(Number.isSafeInteger(run.child.pid) && run.child.pid > 1)
    run.child.kill("SIGINT")
  }
  const result = await exited
  assert.equal(result.status, 1, run.stderr)
  assert.match(run.stderr, /interrupted by SIGINT/)
  assert.equal(await readFile(join(fixture.bin, "build-cancelled"), "utf8"), "cancelled")
  assert.equal(await readFile(builderBarrierPath(fixture.home)).then(() => true, () => false), false)
  assert.equal(await readFile(fixture.output).then(() => true, () => false), false)
  assert.deepEqual((await readdir(root)).filter(name => name !== "interrupt-spawn.mjs"), ["bin", "builder-key.pem", "builtin-apps", "docker-home", "docker-trace", "source-repository", "tmp"])
})

test("managed release restart keeps the builder leased until the exact prior source and builder history settles", async (context) => {
  const root = await mkdtemp(join(tmpdir(), "chariox-managed-build-restart-barrier-"))
  context.after(() => rm(root, { recursive: true, force: true }))
  const fixture = await makeFixture(root)
  const callerOne = join(fixture.root, "caller-one")
  const callerTwo = join(fixture.root, "caller-two")
  await Promise.all([mkdir(callerOne), mkdir(callerTwo)])
  await fixture.configure({ scenario: "timeout-still-running" })

  const first = fixture.run(["--build-timeout-seconds", "1"], true, undefined, callerOne)
  assert.equal(first.status, 1, first.stderr)
  const barrierPath = builderBarrierPath(fixture.home)
  const barrier = JSON.parse(await readFile(barrierPath, "utf8"))
  const originalSourceFile = join(barrier.sourceDirectory, "apps/kernel/slice-linux-docker/docker/Dockerfile")
  const originalSource = await readFile(originalSourceFile)

  await fixture.configure({ scenario: "restart-resolved" })
  await writeFile(originalSourceFile, "tampered source\n")
  const changedSource = fixture.run([], true, undefined, callerTwo)
  assert.equal(changedSource.status, 1, changedSource.stderr)
  assert.match(changedSource.stderr, /retained source does not match its invocation digest/)
  assert.equal(await readFile(barrierPath).then(() => true, () => false), true)
  assert.doesNotMatch(await readFile(fixture.trace, "utf8"), /buildx build/)

  await writeFile(originalSourceFile, originalSource)
  await fixture.configure({ scenario: "restart-resolved", containerOutput: builderContainer({ id: "f".repeat(64) }) })
  const changedBuilder = fixture.run([], true, undefined, callerTwo)
  assert.equal(changedBuilder.status, 1, changedBuilder.stderr)
  assert.match(changedBuilder.stderr, /unresolved prior build: builder fingerprint changed/)
  assert.equal(await readFile(barrierPath).then(() => true, () => false), true)
  assert.doesNotMatch(await readFile(fixture.trace, "utf8"), /buildx build/)

  await fixture.configure({ scenario: "restart-resolved" })
  const recovered = fixture.run([], true, undefined, callerTwo)
  assert.equal(recovered.status, 0, recovered.stderr)
  const trace = (await readFile(fixture.trace, "utf8")).trim().split("\n")
  const oldHistoryInspect = trace.findIndex((entry) => entry.startsWith(`buildx history inspect --builder ${builderName}`))
  const nextBuild = trace.findIndex((entry) => entry.startsWith(`buildx build --builder ${builderName}`))
  assert.ok(oldHistoryInspect >= 0 && oldHistoryInspect < nextBuild, trace.join("\n"))
  const inspectedDirectories = (await readFile(join(fixture.bin, "history-inspect-cwds"), "utf8")).trim().split("\n")
  assert.equal(inspectedDirectories[0], barrier.sourceDirectory)
  assert.notEqual(inspectedDirectories[0], callerTwo)
  assert.equal(await readFile(barrierPath).then(() => true, () => false), false)
  assert.equal(await readFile(originalSourceFile).then(() => true, () => false), false)
  assert.deepEqual((await readdir(fixture.output)).sort(), [
    "COPYING.LGPLv2.1", "COPYING.VAAPI-MIT", "FFMPEG-NOTICE.txt",
    "agent-trigger-main.mjs",
    "build-attestation.json", "build-attestation.sig", "builder-public-key", "builtin-apps",
    "chariox", "chariox-app-node-worker", "chariox-app-package", "chariox-app-wasm-worker",
    "chariox-kernel", "chariox-managed-bootstrap", "chariox-relay",
    "libavcodec.so.61", "libavutil.so.59", "libdrm.so.2", "libva-drm.so.2", "libva.so.2",
    "workflow-publication-main.mjs",
  ])
})

test("managed release build requires flat paired built-in Apps and attests their canonical tree digest", async (context) => {
  const root = await mkdtemp(join(tmpdir(), "chariox-managed-build-builtin-apps-"))
  context.after(() => rm(root, { recursive: true, force: true }))
  const fixture = await makeFixture(root)

  const missingFlag = fixture.run([], true, undefined, undefined, false)
  assert.equal(missingFlag.status, 1, missingFlag.stderr)
  assert.match(missingFlag.stderr, /usage:/)

  const invalidCases = [
    ["empty", async (dir) => { await mkdir(dir) }, /com\.chariox\.mail/],
    ["unpaired", async (dir) => {
      await mkdir(dir)
      await writeFile(join(dir, "com.chariox.mail.chariox-app"), "archive\n")
    }, /publisher\.json/],
    ["stray", async (dir) => {
      await mkdir(dir)
      await writeFile(join(dir, "com.chariox.mail.chariox-app"), "archive\n")
      await writeFile(join(dir, "com.chariox.mail.publisher.json"), "{}\n")
      await writeFile(join(dir, "._com.chariox.mail.chariox-app"), "appledouble\n")
      await writeFile(join(dir, "._com.chariox.mail.publisher.json"), "appledouble\n")
    }, /unsupported file/],
    ["nested", async (dir) => {
      await mkdir(join(dir, "nested"), { recursive: true })
      await writeFile(join(dir, "com.chariox.mail.chariox-app"), "archive\n")
      await writeFile(join(dir, "com.chariox.mail.publisher.json"), "{}\n")
    }, /flat|regular file/],
  ]
  for (const [label, populate, pattern] of invalidCases) {
    const dir = join(root, `invalid-${label}`)
    await populate(dir)
    const result = fixture.run(["--builtin-apps-dir", dir], true, undefined, undefined, false)
    assert.equal(result.status, 1, `${label}: ${result.stderr}`)
    assert.match(result.stderr, pattern, label)
    assert.doesNotMatch(await readFile(fixture.trace, "utf8"), /buildx build/, label)
  }

  const ok = fixture.run()
  assert.equal(ok.status, 0, ok.stderr)
  const stagedDir = join(fixture.output, "builtin-apps")
  assert.equal((await lstat(stagedDir)).mode & 0o7777, 0o755)
  const entries = (await readdir(stagedDir)).sort()
  assert.deepEqual(entries, ["com.chariox.mail.chariox-app", "com.chariox.mail.publisher.json"])
  const expectedTreeHash = createHash("sha256")
  expectedTreeHash.update(`directory:1:.:${0o755}:`)
  for (const name of entries) {
    const entryPath = join(stagedDir, name)
    const meta = await lstat(entryPath)
    assert.equal(meta.mode & 0o7777, 0o644)
    const bytes = await readFile(entryPath)
    expectedTreeHash.update(`file:${Buffer.byteLength(name)}:${name}:${0o644}:${bytes.length}:`)
    expectedTreeHash.update(bytes)
  }
  const attestationBytes = await readFile(join(fixture.output, "build-attestation.json"))
  const attestation = JSON.parse(attestationBytes)
  assert.deepEqual(attestation.artifacts.at(-1), {
    name: "chariox-builtin-apps",
    sha256: `sha256:${expectedTreeHash.digest("hex")}`,
  })
  const signature = Buffer.from((await readFile(join(fixture.output, "build-attestation.sig"), "utf8")).trim(), "base64")
  assert.equal(verify(null, attestationBytes, fixture.keys.publicKey, signature), true)
})

test("managed release build closes inherited pipes after a detached descendant survives cancellation", async (context) => {
  const root = await mkdtemp(join(tmpdir(), "chariox-managed-build-escaped-output-"))
  const fixture = await makeFixture(root)
  context.after(async () => {
    try {
      const pid = Number(await readFile(join(fixture.bin, "escaped-child-pid"), "utf8"))
      if (Number.isSafeInteger(pid) && pid > 1) process.kill(pid, "SIGKILL")
    } catch {}
    await rm(root, { recursive: true, force: true })
  })
  await fixture.configure({ scenario: "build-timeout-escaped-holder" })

  const startedAt = Date.now()
  const result = fixture.run(["--build-timeout-seconds", "1"], true, 20_000)
  const elapsedMs = Date.now() - startedAt
  assert.equal(result.status, 1, result.stderr)
  assert.match(result.stderr, /managed release build settlement is unresolved/)
  assert.ok(elapsedMs < 19_000, `script remained open for ${elapsedMs}ms`)
  assert.ok(Number(await readFile(join(fixture.bin, "escaped-child-pid"), "utf8")) > 0)
  assert.equal(await readdir(root).then((entries) => entries.includes("output")), false)
  assert.equal((await readdir(root)).filter((name) => name.startsWith(".new-output-")).length, 1)
  const barrier = JSON.parse(await readFile(builderBarrierPath(fixture.home), "utf8"))
  assert.ok(await readFile(join(barrier.sourceDirectory, "apps/kernel/slice-linux-docker/docker/Dockerfile")))
  assert.equal((await readdir(barrier.pendingDirectory)).length, 0)
  assert.deepEqual(await readdir(fixture.temp), [])
})

test("managed release build withholds signing if its inspected builder changes during build", async (context) => {
  const root = await mkdtemp(join(tmpdir(), "chariox-managed-build-builder-change-"))
  context.after(() => rm(root, { recursive: true, force: true }))
  const fixture = await makeFixture(root)
  for (const changed of [
    { scenario: "post-build-identity-change", secondContainerOutput: builderContainer({ id: "e".repeat(64) }) },
    { scenario: "post-build-pid-limit-change", secondContainerOutput: builderContainer({ pidsLimit: 512 }) },
  ]) {
    await fixture.configure(changed)
    const result = fixture.run()
    assert.equal(result.status, 1, result.stderr)
    assert.match(result.stderr, /identity or resource limits changed during the release build/)
    const trace = (await readFile(fixture.trace, "utf8")).trim().split("\n")
    assert.ok(trace[3].startsWith(`buildx build --builder ${builderName}`))
    assert.equal(await readdir(root).then((entries) => entries.includes("output")), false)
    assert.deepEqual((await readdir(root)).filter((name) => name.startsWith(".new-output-")), [])
    assert.deepEqual(await readdir(fixture.temp), [])
  }
})

test("Row 1451: managed release build embeds CHARIOX_SOURCE_COMMIT and checks the in-build --source-commit record before signing", async (context) => {
  const dockerfile = await readFile(join(repositoryRoot, "apps/kernel/slice-linux-docker/docker/Dockerfile"), "utf8")
  assert.match(dockerfile, /^ARG CHARIOX_SOURCE_COMMIT=""$/m)
  const commitGuard = dockerfile.match(/if \[ -n "\$CHARIOX_SOURCE_COMMIT" \]; then[\s\S]*?unset CHARIOX_SOURCE_COMMIT;\s*\\?\n\s*fi/)?.[0]?.replace(/\\\n/g, "\n")
  assert.ok(commitGuard, "Dockerfile must validate CHARIOX_SOURCE_COMMIT and unset when empty")
  for (const [value, expectedStatus, expectedExported] of [
    ["", 0, "unset"],
    ["b8f9cdc9e0185a973a92d72155dd618e4e628013", 0, "b8f9cdc9e0185a973a92d72155dd618e4e628013"],
    ["b8f9cdc9e0", 2, null],
    ["B8F9CDC9E0185A973A92D72155DD618E4E628013", 2, null],
    ["b8f9cdc9e0185a973a92d72155dd618e4e62801g", 2, null],
  ]) {
    const check = spawnSync(
      "sh",
      ["-c", `${commitGuard}; if [ "\${CHARIOX_SOURCE_COMMIT+set}" = set ]; then printf '%s' "$CHARIOX_SOURCE_COMMIT"; else printf 'unset'; fi`],
      { encoding: "utf8", env: { PATH: process.env.PATH ?? "/usr/bin:/bin", CHARIOX_SOURCE_COMMIT: value } },
    )
    assert.equal(check.status, expectedStatus, `guard status for ${JSON.stringify(value)}: ${check.stderr}`)
    if (expectedStatus === 0) assert.equal(check.stdout, expectedExported)
  }
  assert.match(dockerfile, /"target\/\$profile_dir\/chariox-kernel" --source-commit/)
  assert.match(dockerfile, /\/opt\/chariox-prebuilt\/chariox-kernel --source-commit/)
  assert.match(dockerfile, /printf '%s\\n' "\$actual_commit" > "target\/\$profile_dir\/chariox-kernel\.source-commit"/)
  assert.match(
    dockerfile,
    /^COPY --from=rust-builder \/opt\/chariox-source\/target\/release\/chariox-kernel\.source-commit \/chariox-kernel\.source-commit$/m,
  )

  for (const [scenario, pattern] of [
    ["source-commit-missing", /unexpected file set/],
    ["source-commit-mismatch", /does not match expected source commit/],
  ]) {
    const root = await mkdtemp(join(tmpdir(), `chariox-managed-build-${scenario}-`))
    context.after(() => rm(root, { recursive: true, force: true }))
    const fixture = await makeFixture(root)
    await fixture.configure({ scenario })
    const result = fixture.run()
    assert.equal(result.status, 1, result.stderr)
    assert.match(result.stderr, pattern)
    assert.equal(await readdir(root).then((entries) => entries.includes("output")), false)
    assert.deepEqual((await readdir(root)).filter((name) => name.startsWith(".new-output-")), [])
    assert.deepEqual(await readdir(fixture.temp), [])
  }
})

test("managed release build supports aarch64-unknown-linux-gnu target and rejects unsupported targets", async (context) => {
  const root = await mkdtemp(join(tmpdir(), "chariox-managed-build-arm64-"))
  context.after(() => rm(root, { recursive: true, force: true }))
  const fixture = await makeFixture(root)
  await fixture.configure({ scenario: "success" })

  const badTarget = fixture.run(["--target", "riscv64-unknown-linux-gnu"])
  assert.equal(badTarget.status, 1)
  assert.match(badTarget.stderr, /target must be x86_64-unknown-linux-gnu or aarch64-unknown-linux-gnu/)

  const armResult = fixture.run(["--target", "aarch64-unknown-linux-gnu"])
  assert.equal(armResult.status, 0, armResult.stderr)
  const trace = (await readFile(fixture.trace, "utf8")).trim().split("\n")
  const buildLine = trace.find((line) => line.startsWith(`buildx build --builder ${builderName}`))
  assert.ok(buildLine, trace.join("\n"))
  assert.match(buildLine, /--platform linux\/arm64/)
  const attestation = JSON.parse(await readFile(join(fixture.output, "build-attestation.json"), "utf8"))
  assert.equal(attestation.target, "aarch64-unknown-linux-gnu")
})

test("managed release Dockerfile cli-builder derives compile target and ELF arch from TARGETARCH", async () => {
  const dockerfile = await readFile(join(repositoryRoot, "apps/kernel/slice-linux-docker/docker/Dockerfile"), "utf8")
  const stageStart = dockerfile.indexOf(" AS cli-builder")
  const stageEnd = dockerfile.indexOf("FROM scratch AS managed-release-artifacts")
  assert.ok(stageStart >= 0 && stageEnd > stageStart, "cli-builder stage must precede managed-release-artifacts")
  const stage = dockerfile.slice(stageStart, stageEnd)
  assert.match(stage, /^ARG TARGETARCH$/m)
  assert.doesNotMatch(stage, /compile\.mjs --target linux-x64\b/)
  assert.match(stage, /compile\.mjs --target "\$cli_target"/)
  // Verify the stage maps amd64 -> linux-x64 (EM_X86_64=62) and arm64 -> linux-arm64 (EM_AARCH64=183)
  assert.match(stage, /amd64.*cli_target="linux-x64".*expected_e_machine=62/s)
  assert.match(stage, /arm64.*cli_target="linux-arm64".*expected_e_machine=183/s)
})

test("Rows 2314 + 2973: managed release build embeds CHARIOX_RELEASE_VERSION in kernel and CLI and rejects 0.1.0 mismatches", async (context) => {
  const dockerfile = await readFile(join(repositoryRoot, "apps/kernel/slice-linux-docker/docker/Dockerfile"), "utf8")
  const rustStageStart = dockerfile.indexOf(" AS rust-builder")
  const cliStageStart = dockerfile.indexOf(" AS cli-builder")
  const artifactStageStart = dockerfile.indexOf("FROM scratch AS managed-release-artifacts")
  assert.ok(rustStageStart > 0 && cliStageStart > rustStageStart && artifactStageStart > cliStageStart)
  const rustStage = dockerfile.slice(rustStageStart, cliStageStart)
  const cliStage = dockerfile.slice(cliStageStart, artifactStageStart)

  assert.match(rustStage, /^ARG CHARIOX_RELEASE_VERSION=""$/m)
  assert.match(cliStage, /^ARG CHARIOX_RELEASE_VERSION=""$/m)
  const versionGuard = rustStage.match(/if \[ -n "\$CHARIOX_RELEASE_VERSION" \]; then[\s\S]*?unset CHARIOX_RELEASE_VERSION;\s*\\?\n\s*fi/)?.[0]?.replace(/\\\n/g, "\n")
  assert.ok(versionGuard, "rust-builder must validate CHARIOX_RELEASE_VERSION and unset when empty")
  for (const [value, expectedStatus, expectedExported] of [
    ["", 0, "unset"],
    ["0.1.3", 0, "0.1.3"],
    ["0.2.0-rc.1", 0, "0.2.0-rc.1"],
    ["v0.1.3", 2, null],
    ["0.1.3;id", 2, null],
    ["0.1.3\n0.1.4", 2, null],
  ]) {
    const check = spawnSync(
      "sh",
      ["-c", `${versionGuard}; if [ "\${CHARIOX_RELEASE_VERSION+set}" = set ]; then printf '%s' "$CHARIOX_RELEASE_VERSION"; else printf 'unset'; fi`],
      { encoding: "utf8", env: { PATH: process.env.PATH ?? "/usr/bin:/bin", CHARIOX_RELEASE_VERSION: value } },
    )
    assert.equal(check.status, expectedStatus, `version guard status for ${JSON.stringify(value)}: ${check.stderr}`)
    if (expectedStatus === 0) assert.equal(check.stdout, expectedExported)
  }
  assert.match(rustStage, /"target\/\$profile_dir\/chariox-kernel" --version/)
  assert.match(rustStage, /\/opt\/chariox-prebuilt\/chariox-kernel --version/)
  assert.match(rustStage, /\/opt\/chariox-prebuilt\/chariox --version/)
  assert.match(rustStage, /chariox-kernel\.release-version/)
  assert.match(cliStage, /version="\$\{CHARIOX_RELEASE_VERSION:-\$\(awk -F '"' '\/\^version = \/ \{print \$2; exit\}' apps\/kernel\/Cargo\.toml\)\}"/)
  assert.match(cliStage, /test "\$\(\/out\/chariox --version\)" = "chariox \$version"/)
  assert.match(cliStage, /\/out\/chariox\.release-version/)
  assert.match(dockerfile, /^COPY --from=cli-builder \/out\/chariox\.release-version \/chariox\.release-version$/m)
  assert.match(dockerfile, /^COPY --from=rust-builder \/opt\/chariox-source\/target\/release\/chariox-kernel\.release-version \/chariox-kernel\.release-version$/m)

  const okRoot = await mkdtemp(join(tmpdir(), "chariox-managed-build-version-ok-"))
  context.after(() => rm(okRoot, { recursive: true, force: true }))
  const okFixture = await makeFixture(okRoot)
  await okFixture.configure({ scenario: "bounded" })
  const badVersion = okFixture.run(["--version", "v0.1.3"])
  assert.equal(badVersion.status, 1)
  assert.match(badVersion.stderr, /semantic version without a leading v/)

  const okResult = okFixture.run(["--version", "0.1.3"])
  assert.equal(okResult.status, 0, okResult.stderr)
  const trace = (await readFile(okFixture.trace, "utf8")).trim().split("\n")
  const buildLine = trace.find((line) => line.startsWith(`buildx build --builder ${builderName}`))
  assert.ok(buildLine, trace.join("\n"))
  assert.match(buildLine, /--build-arg CHARIOX_RELEASE_VERSION=0\.1\.3\b/)
  const attestation = JSON.parse(await readFile(join(okFixture.output, "build-attestation.json"), "utf8"))
  // The kernel and verify-rootfs read exactly these fields and refuse any other.
  assert.deepEqual(Object.keys(attestation), ["schemaVersion", "sourceCommit", "sourceTree", "target", "artifacts"])

  for (const [scenario, pattern] of [
    ["kernel-version-missing", /unexpected file set/],
    ["cli-version-missing", /unexpected file set/],
    ["kernel-version-mismatch", /chariox-kernel\.release-version \(0\.1\.0\) does not match expected release version \(0\.1\.3\)/],
    ["cli-version-mismatch", /chariox\.release-version \(0\.1\.0\) does not match expected release version \(0\.1\.3\)/],
  ]) {
    const root = await mkdtemp(join(tmpdir(), `chariox-managed-build-${scenario}-`))
    context.after(() => rm(root, { recursive: true, force: true }))
    const fixture = await makeFixture(root)
    await fixture.configure({ scenario })
    const result = fixture.run(["--version", "0.1.3"])
    assert.equal(result.status, 1, `${scenario} must fail`)
    assert.match(result.stderr, pattern)
    assert.equal(await readdir(root).then((entries) => entries.includes("output")), false)
  }
})
