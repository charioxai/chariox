// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { createHash } from "node:crypto"
import { spawn, spawnSync } from "node:child_process"
import { cp, mkdir, mkdtemp, readFile, readdir, rm, writeFile } from "node:fs/promises"
import { createServer } from "node:http"
import { tmpdir } from "node:os"
import { dirname, join } from "node:path"
import test, { describe } from "node:test"
import { fileURLToPath } from "node:url"
import { createMinimalLinuxElfFixture } from "../../../scripts/lib/linux-elf-fixture.mjs"
import { writeSliceImageFixture } from "../../../scripts/lib/slice-image-fixture.mjs"
import { assemble, exportSliceBuildContext, PLATFORMS, SLICE_CONTEXT } from "../../../scripts/release-bundle.mjs"

const sliceDirectory = dirname(fileURLToPath(import.meta.url))
const revision = `sha256:${"a".repeat(64)}`
const layers = [`sha256:${"1".repeat(64)}`, `sha256:${"2".repeat(64)}`]
const archiveBytes = Buffer.from("not a real image, only bytes that docker load must receive unchanged\n".repeat(50000))

// The stub keeps what Docker would know: loaded tags, their layers and the calls made.
const dockerStub = `#!/usr/bin/env node
const { appendFileSync, existsSync, readFileSync, writeFileSync } = require("node:fs");
const args = process.argv.slice(2);
const statePath = process.env.CHARIOX_TEST_DOCKER_STATE;
const state = existsSync(statePath) ? JSON.parse(readFileSync(statePath, "utf8")) : { tags: {} };
const save = () => writeFileSync(statePath, JSON.stringify(state));
appendFileSync(process.env.CHARIOX_TEST_DOCKER_LOG, JSON.stringify(args) + "\\n");
const labels = { "io.chariox.relay-peer-protocol-version": "128", "io.chariox.runtime-source-revision": process.env.CHARIOX_TEST_IMAGE_REVISION,
  "io.chariox.selkies-version": "1", "io.chariox.selkies-source-revision": "f".repeat(40),
  "io.chariox.selkies-source": "https://github.com/selkies-project/selkies/commit/" + "f".repeat(40), "io.chariox.selkies-license": "MPL-2.0" };
if (args[0] === "info") { if (args.includes("--format")) console.log("x86_64"); process.exit(0); }
if (args[0] === "image" && args[1] === "inspect") {
  const image = state.tags[args[args.length - 1]];
  if (!image) process.exit(1);
  const format = args[3];
  if (format === "{{.Id}}") console.log(image.id);
  else if (format.includes("RootFS")) process.stdout.write(image.layers.map(layer => layer + ",").join(""));
  else { const label = /index \\.Config\\.Labels "([^"]+)"/.exec(format); console.log(labels[label[1]] ?? ""); }
  process.exit(0);
}
if (args[0] === "load") {
  const chunks = []; process.stdin.on("data", chunk => chunks.push(chunk));
  process.stdin.on("end", () => {
    const bytes = Buffer.concat(chunks);
    appendFileSync(process.env.CHARIOX_TEST_DOCKER_LOG, JSON.stringify({ loadedBytes: bytes.length }) + "\\n");
    const id = process.env.CHARIOX_TEST_STORE_IMAGE_ID || "sha256:" + "c".repeat(64);
    state.tags[id] = { id, layers: JSON.parse(process.env.CHARIOX_TEST_LOADED_LAYERS) };
    console.log("Loaded image ID: " + id);
    save(); process.exit(0);
  });
  return;
}
if (args[0] === "tag") { state.tags[args[2]] = state.tags[args[1]]; save(); process.exit(0); }
if (args[0] === "rmi") { delete state.tags[args[1]]; save(); process.exit(0); }
if (args[0] === "buildx" || args[0] === "build") {
  if (process.env.CHARIOX_TEST_BUILD_SUCCESS === "1" && args[1] === "version") process.exit(0);
  appendFileSync(process.env.CHARIOX_TEST_DOCKER_LOG, "BUILD\\n");
  if (process.env.CHARIOX_TEST_BUILD_SUCCESS !== "1") process.exit(1);
  state.tags[args[args.indexOf("-t") + 1]] = { id: "sha256:" + "c".repeat(64), layers: JSON.parse(process.env.CHARIOX_TEST_LOADED_LAYERS) };
  save(); process.exit(0);
}
console.error("unexpected Docker operation " + JSON.stringify(args)); process.exit(2);
`

async function install(root, { descriptor = {}, archive = archiveBytes, withImage = true } = {}) {
  const context = join(root, "slice-build-context")
  const provisionerDirectory = join(context, "apps/kernel/slice-linux-docker")
  await mkdir(dirname(provisionerDirectory), { recursive: true })
  await cp(sliceDirectory, provisionerDirectory, { recursive: true, filter: source => !source.includes("/node_modules") })
  await mkdir(join(provisionerDirectory, "prebuilt"), { recursive: true })
  await writeFile(join(provisionerDirectory, "prebuilt/.managed-release"), "builder-attested\n")
  await mkdir(join(context, "apps/kernel/base/src/transport"), { recursive: true })
  await writeFile(join(context, "apps/kernel/base/src/transport/relay_peer.rs"), "pub const RELAY_PEER_PROTOCOL_VERSION: u32 = 128;\n")
  if (withImage) {
    const image = join(root, "slice-image")
    await mkdir(image, { mode: 0o755 })
    await writeFile(join(image, "chariox-slice-linux.tar.gz"), archive, { mode: 0o644 })
    await writeFile(join(image, "slice-image.json"), JSON.stringify({
      schema: "chariox.slice-image.v1", architecture: "amd64", tag: "chariox-slice-release:fixture",
      runtimeSourceRevision: revision, relayPeerProtocolVersion: "128", imageId: `sha256:${"c".repeat(64)}`, rootfsLayers: layers,
      archive: { name: "chariox-slice-linux.tar.gz", size: archiveBytes.length, sha256: createHash("sha256").update(archiveBytes).digest("hex") },
      ...descriptor,
    }), { mode: 0o644 })
  }
  await writeFile(join(root, "docker"), dockerStub, { mode: 0o700 })
  return join(provisionerDirectory, "provision-linux-docker-slice.sh")
}

function provisionerEnvironment(root, { loadedLayers = layers, buildSuccess = false, storeImageId = "", imageRevision = revision } = {}) {
  const environment = Object.fromEntries(Object.entries(process.env).filter(([name]) => !name.startsWith("CHARIOX_SLICE_")))
  return {
    ...environment, PATH: `${root}:${environment.PATH}`, TMPDIR: root,
    CHARIOX_TEST_DOCKER_LOG: join(root, "docker.log"), CHARIOX_TEST_DOCKER_STATE: join(root, "docker.json"),
    CHARIOX_TEST_IMAGE_REVISION: imageRevision, CHARIOX_TEST_LOADED_LAYERS: JSON.stringify(loadedLayers),
    CHARIOX_TEST_BUILD_SUCCESS: buildSuccess ? "1" : "0", CHARIOX_TEST_STORE_IMAGE_ID: storeImageId,
    CHARIOX_SLICE_NAME: "chariox-released-image-fixture",
  }
}

function run(root, provisioner, { action = "build-image", ...options } = {}) {
  return spawnSync("bash", [provisioner, action], {
    encoding: "utf8", timeout: 60_000,
    env: { ...provisionerEnvironment(root, options), CHARIOX_SLICE_BUILD_CONTEXT_DIGEST: revision },
  })
}

const dockerCalls = async root => (await readFile(join(root, "docker.log"), "utf8").catch(() => "")).trim().split("\n").filter(Boolean)
const withRoot = async body => {
  const root = await mkdtemp(join(tmpdir(), "chariox-released-image-"))
  try { await body(root) } finally { await rm(root, { recursive: true, force: true }) }
}

test("a release install loads its verified image and never builds", () => withRoot(async root => {
  const result = run(root, await install(root))
  assert.equal(result.status, 0, result.stderr)
  const calls = await dockerCalls(root)
  assert.ok(!calls.includes("BUILD"), "a release install must not build the image")
  assert.ok(calls.includes(JSON.stringify({ loadedBytes: archiveBytes.length })), "docker load receives the archive bytes")
  assert.ok(calls.includes(JSON.stringify(["tag", "sha256:" + "c".repeat(64), "chariox-slice-linux:0.1.0"])))
  const mb = archiveBytes.length >> 20
  assert.match(result.stderr, new RegExp(`progress: Verifying the runtime image \\d+ MB of ${mb} MB \\(100%\\)`))
  assert.match(result.stderr, new RegExp(`progress: Loading the runtime image ${mb} MB of ${mb} MB \\(100%\\)`))
}))

test("an image that is already loaded and matches is not loaded again", () => withRoot(async root => {
  const provisioner = await install(root)
  assert.equal(run(root, provisioner).status, 0)
  await rm(join(root, "docker.log"))
  const result = run(root, provisioner)
  assert.equal(result.status, 0, result.stderr)
  assert.ok(!(await dockerCalls(root)).some(call => call.includes("loadedBytes")))
}))

// The release builder's Docker may use the containerd image store (the image id is the OCI index digest) while a managed
// machine runs the classic store (the id is the config digest): the id of the loaded image is the store's own, the
// layers and labels are what the signed release pins.
test("an image store that names the loaded image differently still loads the signed layers once", () => withRoot(async root => {
  const provisioner = await install(root)
  const storeImageId = `sha256:${"d".repeat(64)}`
  const result = run(root, provisioner, { storeImageId })
  assert.equal(result.status, 0, result.stderr)
  assert.ok((await dockerCalls(root)).includes(JSON.stringify(["tag", storeImageId, "chariox-slice-linux:0.1.0"])))
  await rm(join(root, "docker.log"))
  const again = run(root, provisioner, { storeImageId })
  assert.equal(again.status, 0, again.stderr)
  assert.ok(!(await dockerCalls(root)).some(call => call.includes("loadedBytes")), "a matching loaded image is not loaded again")
}))

test("an archive that differs from the signed digest never reaches docker load", () => withRoot(async root => {
  const tampered = Buffer.from(archiveBytes)
  tampered[100] ^= 1
  const result = run(root, await install(root, { archive: tampered }))
  assert.notEqual(result.status, 0)
  assert.match(result.stderr, /does not match the SHA-256 the signed release lists/)
  const calls = await dockerCalls(root)
  assert.ok(!calls.includes("BUILD") && !calls.some(call => call.includes("loadedBytes")))
}))

test("a loaded image with other layers is removed and refused", () => withRoot(async root => {
  const result = run(root, await install(root), { loadedLayers: [`sha256:${"9".repeat(64)}`] })
  assert.notEqual(result.status, 0)
  assert.match(result.stderr, /does not match the signed release; it was removed/)
  const calls = await dockerCalls(root)
  assert.ok(calls.includes(JSON.stringify(["rmi", "sha256:" + "c".repeat(64)])))
  assert.ok(!calls.includes("BUILD"))
}))

test("an image built from other sources fails loudly instead of building locally", () => withRoot(async root => {
  const result = run(root, await install(root, { descriptor: { runtimeSourceRevision: `sha256:${"b".repeat(64)}` } }))
  assert.notEqual(result.status, 0)
  assert.match(result.stderr, /built from different runtime sources/)
  assert.ok(!(await dockerCalls(root)).includes("BUILD"))
}))

test("a world-writable archive is refused", () => withRoot(async root => {
  const provisioner = await install(root)
  const { chmodSync } = await import("node:fs")
  chmodSync(join(root, "slice-image/chariox-slice-linux.tar.gz"), 0o666)
  const result = run(root, provisioner)
  assert.notEqual(result.status, 0)
  assert.match(result.stderr, /writable by other users/)
}))

test("a default start without a shipped image refuses instead of building", () => withRoot(async root => {
  const result = run(root, await install(root, { withImage: false }), { action: "provision" })
  assert.notEqual(result.status, 0)
  assert.ok(!(await dockerCalls(root)).includes("BUILD"))
  assert.match(result.stderr, /prebuilt runtime image is missing/)
}))

test("the kernel build-image action has no source-build fallback", () => withRoot(async root => {
  const result = run(root, await install(root, {withImage: false}))
  assert.notEqual(result.status, 0)
  assert.match(result.stderr, /prebuilt runtime image is missing/)
  assert.ok(!(await dockerCalls(root)).includes("BUILD"))
}))

test("only the explicit release-builder action can construct image layers", () => withRoot(async root => {
  const result = run(root, await install(root, {withImage: false}), {action: "build-source-image"})
  assert.notEqual(result.status, 0)
  assert.ok((await dockerCalls(root)).includes("BUILD"))
}))

// A release bundle names its image; the archive is another file of the same release.
describe("a release bundle's image", { concurrency: 4 }, () => {
  // `answer` sees every request first and returns true when it has answered it itself.
  const withBundle = (body, install = installedBundle) => withRoot(async root => {
    const requests = []
    const release = { archive: archiveBytes, answer: () => false }
    const server = createServer((request, response) => {
      const start = Number(/^bytes=(\d+)-$/.exec(request.headers.range ?? "")?.[1] ?? 0)
      requests.push({ url: request.url, start })
      if (release.answer(request, response, start, requests.length)) return
      response.writeHead(start ? 206 : 200, { "content-length": release.archive.length - start,
        ...(start ? { "content-range": `bytes ${start}-${release.archive.length - 1}/${release.archive.length}` } : {}) })
      response.end(release.archive.subarray(start))
    })
    await new Promise(resolve => server.listen(0, "127.0.0.1", resolve))
    try {
      const home = join(root, "home"), context = join(home, "slice-build-context")
      const { protocol, imageRevision, archive } = await install(root, context, `http://127.0.0.1:${server.address().port}`)
      await writeFile(join(root, "docker"), dockerStub.replace('"128"', JSON.stringify(protocol)), { mode: 0o700 })
      const provisioner = join(context, "apps/kernel/slice-linux-docker/provision-linux-docker-slice.sh")
      const downloads = join(home, ".cache/chariox/slice-image")
      const start = ({ action = "build-image", ...options } = {}) => new Promise((resolve, reject) => {
        const child = spawn("bash", [provisioner, action], { stdio: ["ignore", "ignore", "pipe"],
          env: { ...provisionerEnvironment(root, { imageRevision, ...options }), HOME: home, XDG_CACHE_HOME: "" } })
        let stderr = ""
        child.stderr.setEncoding("utf8").on("data", text => { stderr += text })
        child.on("error", reject).on("close", status => resolve({ status, stderr }))
      })
      await body({ root, home, release, requests, start, downloads, partial: join(downloads, `${archive.sha256}.tar.gz`) })
    } finally { server.closeAllConnections(); server.close() }
  })

  // The provisioner with few sources to fingerprint, and the descriptor `assemble` writes for them.
  async function installedBundle(root, context, releaseBase) {
    const protocol = "128", directory = join(context, "apps/kernel/slice-linux-docker")
    await cp(sliceDirectory, directory, { recursive: true, filter: source => !source.includes("/node_modules") })
    await writeFile(join(directory, "runtime-source-roots.txt"), "apps/kernel/base/src/transport\n")
    await mkdir(join(context, "apps/kernel/base/src/transport"), { recursive: true })
    await writeFile(join(context, "apps/kernel/base/src/transport/relay_peer.rs"), `pub const RELAY_PEER_PROTOCOL_VERSION: u32 = ${protocol};\n`)
    const image = await writeSliceImageFixture(join(root, "slice-image"), context, "amd64", { archive: archiveBytes, layers, relayPeerProtocolVersion: protocol })
    const descriptor = JSON.parse(await readFile(join(image, "slice-image.json"), "utf8"))
    descriptor.archive.url = `${releaseBase}/v0.1.0/chariox-0.1.0-slice-image-amd64.tar.gz`
    await writeFile(join(context, "slice-image.json"), JSON.stringify(descriptor))
    return { protocol, imageRevision: descriptor.runtimeSourceRevision, archive: descriptor.archive }
  }

  async function assembledBundle(root, installed, releaseBase) {
    const repository = join(sliceDirectory, "../../..")
    const context = join(root, "context")
    const commit = spawnSync("git", ["-C", repository, "rev-parse", "HEAD"], { encoding: "utf8" }).stdout.trim()
    await exportSliceBuildContext(repository, commit, context)
    // Exercise the working provisioner, including an uncommitted regression fix.
    for (const name of ["provision-linux-docker-slice.sh", "released-slice-image.py"])
      await cp(join(sliceDirectory, name), join(context, "apps/kernel/slice-linux-docker", name))
    const protocol = /^pub const RELAY_PEER_PROTOCOL_VERSION: u32 = (\d+);$/m.exec(await readFile(join(context, "apps/kernel/base/src/transport/relay_peer.rs"), "utf8"))[1]
    const sliceImage = await writeSliceImageFixture(join(root, "slice-image"), context, "amd64", { archive: archiveBytes, layers, relayPeerProtocolVersion: protocol })
    const executables = join(root, "executables")
    await mkdir(join(executables, "bin"), { recursive: true })
    for (const name of PLATFORMS["linux-x64"].bin)
      await writeFile(join(executables, "bin", name), createMinimalLinuxElfFixture("linux-x64", "executable", name), { mode: 0o755 })
    for (const rel of PLATFORMS["linux-x64"].lib) {
      const dest = join(executables, "lib", rel)
      await mkdir(dirname(dest), { recursive: true })
      await writeFile(dest, /\.so(?:\.\d+)*$/.test(rel) ? createMinimalLinuxElfFixture("linux-x64", "codec", rel) : "stub-codec\n", { mode: 0o644 })
    }
    const agentTriggerGateway = join(root, "agent-trigger-gateway")
    await mkdir(join(agentTriggerGateway, "agent-trigger-assets"), { recursive: true })
    await writeFile(join(agentTriggerGateway, "agent-trigger-main.mjs"), "export {}\n")
    await writeFile(join(agentTriggerGateway, "workflow-publication-main.mjs"), "export {}\n")
    await writeFile(join(agentTriggerGateway, "agent-trigger-assets/viewer.js"), "export {}\n")
    const output = join(root, "bundle")
    await assemble({ platform: "linux-x64", version: "0.1.0", sourceCommit: commit, executables, sliceBuildContext: context, sliceImage,
      agentTriggerGateway, releaseBase, output })
    await cp(join(output, SLICE_CONTEXT), installed, { recursive: true })
    const { runtimeSourceRevision, archive } = JSON.parse(await readFile(join(sliceImage, "slice-image.json"), "utf8"))
    return { protocol, imageRevision: runtimeSourceRevision, archive }
  }
  const loads = async root => (await dockerCalls(root)).filter(call => call.includes("loadedBytes"))
  const reason = result => result.stderr.trim().split("\n").at(-1)

  test("is downloaded once at the first start, loaded and never built", () => withBundle(async ({ root, requests, start, downloads }) => {
    const first = await start()
    assert.equal(first.status, 0, first.stderr)
    assert.deepEqual(requests, [{ url: "/v0.1.0/chariox-0.1.0-slice-image-amd64.tar.gz", start: 0 }])
    assert.deepEqual(await loads(root), [JSON.stringify({ loadedBytes: archiveBytes.length })])
    assert.ok(!(await dockerCalls(root)).includes("BUILD"), "a release install must not build the image")
    const mb = archiveBytes.length >> 20
    assert.match(first.stderr, new RegExp(`^\\[slice-linux\\] progress: Downloading the runtime image 0 MB of ${mb} MB \\(0%\\)$`, "m"))
    assert.match(first.stderr, new RegExp(`^\\[slice-linux\\] progress: Downloading the runtime image ${mb} MB of ${mb} MB \\(100%\\)$`, "m"))
    assert.deepEqual(await readdir(downloads), ["lock"], "Docker has the image, so the archive goes away")
    const second = await start()
    assert.equal(second.status, 0, second.stderr)
    assert.equal(requests.length, 1, "a loaded image is not downloaded again")
  }, assembledBundle))

  test("goes on where a broken connection stopped", () => withBundle(async ({ root, release, requests, start }) => {
    const sent = 1_500_000
    release.answer = (_request, response, _start, count) => {
      if (count > 1) return false
      response.writeHead(200, { "content-length": archiveBytes.length })
      response.write(archiveBytes.subarray(0, sent), () => setTimeout(() => response.destroy(), 200))
      return true
    }
    const result = await start()
    assert.equal(result.status, 0, result.stderr)
    assert.deepEqual(requests.map(request => request.start), [0, sent])
    assert.match(result.stderr, /progress: Waiting for the connection to 127\.0\.0\.1, 1 MB of \d+ MB are here/)
    assert.equal((await loads(root)).length, 1)
  }))

  test("without a connection says so, keeps what is there and goes on at the next start", () => withBundle(async ({ root, release, requests, start, downloads, partial }) => {
    await mkdir(downloads, { recursive: true })
    await writeFile(partial, archiveBytes.subarray(0, 2 << 20))
    await writeFile(join(downloads, `${"0".repeat(64)}.tar.gz`), "left by another release")
    release.answer = request => { request.socket.destroy(); return true }
    const offline = await start()
    assert.notEqual(offline.status, 0)
    assert.equal(reason(offline), "[slice-image] error: The runtime image could not be downloaded from 127.0.0.1. Check this machine's internet connection, "
      + `then start the slice again: the download continues after 2 MB of ${archiveBytes.length >> 20} MB.`)
    assert.ok(!(await dockerCalls(root)).includes("BUILD"))
    requests.length = 0
    release.answer = () => false
    const online = await start()
    assert.equal(online.status, 0, online.stderr)
    assert.deepEqual(requests.map(request => request.start), [2 << 20])
    assert.deepEqual(await readdir(downloads), ["lock"])
  }))

  test("starts over when the server cannot continue a file", () => withBundle(async ({ release, start, downloads, partial }) => {
    await mkdir(downloads, { recursive: true })
    await writeFile(partial, Buffer.alloc(1000, "x"))
    release.answer = (_request, response) => { response.end(archiveBytes); return true }
    const result = await start()
    assert.equal(result.status, 0, result.stderr)
  }))

  test("with other bytes is removed and never reaches docker load", () => withBundle(async ({ root, release, start, downloads }) => {
    release.archive = Buffer.from(archiveBytes)
    release.archive[100] ^= 1
    const result = await start()
    assert.notEqual(result.status, 0)
    assert.equal(reason(result), "[slice-image] error: The downloaded runtime image does not match the signed release and was removed. Start the slice again to download it once more.")
    assert.deepEqual(await readdir(downloads), ["lock"])
    assert.equal((await loads(root)).length, 0)
  }))

  test("that the release does not have is said at once", () => withBundle(async ({ release, requests, start }) => {
    release.answer = (_request, response) => { response.writeHead(404); response.end(); return true }
    const result = await start()
    assert.notEqual(result.status, 0)
    assert.equal(reason(result), "[slice-image] error: 127.0.0.1 answered 404 for this release's runtime image. Try again later, or install the current Chariox release.")
    assert.equal(requests.length, 1)
  }))

  test("is downloaded once for two slices that start together", () => withBundle(async ({ root, release, requests, start }) => {
    release.answer = (_request, response) => { setTimeout(() => response.end(archiveBytes), 3000); return true }
    const results = await Promise.all([start(), start()])
    for (const result of results) assert.equal(result.status, 0, result.stderr)
    assert.equal(requests.length, 1)
    assert.equal((await loads(root)).length, 1)
    assert.equal(results.filter(result => result.stderr.includes("progress: Waiting for another slice that is getting the runtime image")).length, 1)
  }))

  test("goes on after a start that was stopped in the middle", () => withBundle(async ({ requests, start, downloads, partial }) => {
    await mkdir(downloads, { recursive: true })
    await writeFile(partial, archiveBytes.subarray(0, 1000))
    const result = await start()
    assert.equal(result.status, 0, result.stderr)
    assert.deepEqual(requests.map(request => request.start), [1000])
  }))

  test("fits an installation below a home folder kept in Git", () => withBundle(async ({ home, start }) => {
    assert.equal(spawnSync("git", ["init", "-q", home]).status, 0)
    await writeFile(join(home, ".gitignore"), "*\n")
    const result = await start()
    assert.equal(result.status, 0, result.stderr)
  }))

  test("is not needed by the release builder", () => withBundle(async ({ root, requests, start }) => {
    const result = await start({ action: "build-source-image", buildSuccess: true })
    assert.equal(result.status, 0, result.stderr)
    assert.ok((await dockerCalls(root)).includes("BUILD"))
    assert.equal(requests.length, 0)
    assert.ok((await dockerCalls(root)).some(call => call.includes("CHARIOX_CARGO_BUILD_JOBS=2")), "the builder compiles with two jobs")
  }))

  test("that does not fit on the disk is refused before the download", () => {
    const result = spawnSync("python3", ["-B", "-c", `
import importlib.util, shutil, sys
spec = importlib.util.spec_from_file_location("image", sys.argv[1])
image = importlib.util.module_from_spec(spec)
spec.loader.exec_module(image)
shutil.disk_usage = lambda _path: shutil._ntuple_diskusage(0, 0, 200 << 20)
image.download("http://127.0.0.1:9/image", sys.argv[2] + "/image.tar.gz", 1500 << 20, "0" * 64)
`, join(sliceDirectory, "released-slice-image.py"), sliceDirectory], { encoding: "utf8" })
    assert.equal(result.status, 1, result.stderr)
    assert.equal(reason(result), "[slice-image] error: The runtime image needs 1500 MB of free disk space for its download, but only 200 MB are free. Free some space and start the slice again.")
  })
})
