// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { readdir, readFile } from "node:fs/promises"
import { join, relative, resolve } from "node:path"
import test from "node:test"
import { fileURLToPath } from "node:url"

const kernelManifest = fileURLToPath(new URL("../Cargo.toml", import.meta.url))
const dockerfilePath = fileURLToPath(new URL("./docker/Dockerfile", import.meta.url))
const provisionerPath = fileURLToPath(new URL("./provision-linux-docker-slice.sh", import.meta.url))
const runtimeSourceRootsPath = fileURLToPath(new URL("./runtime-source-roots.txt", import.meta.url))
const selkiesLifecycleTestPath = fileURLToPath(new URL("./docker/test_slice_selkies.py", import.meta.url))

test("slice images copy and fingerprint every kernel package path dependency", async () => {
  const [manifest, dockerfile, provisioner, runtimeSourceRoots] = await Promise.all([
    readFile(kernelManifest, "utf8"),
    readFile(dockerfilePath, "utf8"),
    readFile(provisionerPath, "utf8"),
    readFile(runtimeSourceRootsPath, "utf8"),
  ])
  const roots = runtimeSourceRoots.split("\n").filter(Boolean)
  const dependencies = [...manifest.matchAll(/path\s*=\s*"\.\.\/\.\.\/packages\/([^"/]+)"/g)]
    .map((match) => match[1])
  assert.ok(dependencies.length > 0, "fixture should discover at least one local package dependency")
  assert.match(provisioner, /runtime-source-roots\.txt/)
  for (const dependency of dependencies) {
    assert.match(dockerfile, new RegExp(`packages/${dependency}\\s+(?:/opt/chariox-source/)?packages/${dependency}`))
    assert.ok(roots.includes(`packages/${dependency}`), `runtime source roots omit packages/${dependency}`)
  }
})

test("slice images copy and fingerprint every workspace member", async () => {
  const [manifest, dockerfile, runtimeSourceRoots] = await Promise.all([
    readFile(new URL("../../../Cargo.toml", import.meta.url), "utf8"),
    readFile(dockerfilePath, "utf8"),
    readFile(runtimeSourceRootsPath, "utf8"),
  ])
  const roots = runtimeSourceRoots.split("\n").filter(Boolean)
  const members = [...manifest.match(/\nmembers\s*=\s*\[([^\]]*)\]/)[1].matchAll(/"([^"]+)"/g)]
    .map((match) => match[1])
  assert.ok(members.length > 0, "fixture should discover workspace members")
  // Cargo resolves the whole workspace, so a member missing from the build stage fails `cargo build --locked`.
  for (const member of members) {
    // A nested crate travels with its parent directory.
    const root = roots.find(path => path === member || member.startsWith(path + "/"))
    assert.ok(root, `runtime source roots omit workspace member ${member}`)
    assert.ok(dockerfile.split("\n").includes(`COPY ${root} ${root}`),
      `Rust build stage omits workspace member ${member}`)
  }
})

test("slice images copy and fingerprint workspace path patches", async () => {
  const [manifest, dockerfile, runtimeSourceRoots] = await Promise.all([
    readFile(new URL("../../../Cargo.toml", import.meta.url), "utf8"),
    readFile(dockerfilePath, "utf8"),
    readFile(runtimeSourceRootsPath, "utf8"),
  ])
  const roots = runtimeSourceRoots.split("\n").filter(Boolean)
  const patches = [...manifest.split("[patch.crates-io]")[1].split(/\n\[/)[0]
    .matchAll(/path\s*=\s*"([^"]+)"/g)].map((match) => match[1])
  assert.ok(patches.length > 0, "fixture should discover workspace path patches")
  for (const path of patches) {
    assert.ok(dockerfile.split("\n").includes(`COPY ${path} ${path}`),
      `Rust build stage omits workspace patch ${path}`)
    assert.ok(roots.includes(path), `runtime source roots omit workspace patch ${path}`)
  }
})

test("slice image build runs the discoverable Selkies lifecycle tests", async () => {
  const [dockerfile, lifecycleTest] = await Promise.all([
    readFile(dockerfilePath, "utf8"),
    readFile(selkiesLifecycleTestPath, "utf8"),
  ])

  assert.match(lifecycleTest, /class SelkiesStopTests/)
  assert.match(dockerfile, /python[^\n]*-m unittest discover\s*\\?\s*-s [^\n]* -p 'test_\*\.py'/)
})

test("slice image provides the desktop terminal command advertised by Openbox", async () => {
  const dockerfile = await readFile(dockerfilePath, "utf8")

  assert.match(dockerfile, /\n    xterm \\\n/)
  assert.match(dockerfile, /test -x \/usr\/bin\/x-terminal-emulator/)
})

// MP-08/MP-11 (r36b): agent keyboard input requires a proved AT-SPI focus.
// xterm exposes none, so the Openbox terminal must be an accessible GTK one,
// and the Room desktop carries an installed accessible editor.
test("slice image gives agents an accessible terminal and installed editor", async () => {
  const dockerfile = await readFile(dockerfilePath, "utf8")

  assert.match(dockerfile, /\n    mousepad \\\n/)
  assert.match(dockerfile, /\n    xfce4-terminal \\\n/)
  assert.match(dockerfile, /update-alternatives --set x-terminal-emulator \/usr\/bin\/xfce4-terminal\.wrapper/)
})

test("slice image renders CJK text and emoji in the Room browser", async () => {
  const dockerfile = await readFile(dockerfilePath, "utf8")

  assert.match(dockerfile, /\n    fonts-noto-cjk \\\n/)
  assert.match(dockerfile, /\n    fonts-noto-color-emoji \\\n/)
})

// MP-08/MP-10/MP-11: saved images need the same proved keyboard focus.
test("restored images upgrade to the accessible terminal and editor", async () => {
  const provisioner = await readFile(provisionerPath, "utf8")
  const refresh = provisioner.slice(provisioner.indexOf("refresh_slice_support_files()"), provisioner.indexOf("copy_required_slice_overlay", provisioner.indexOf("refresh_slice_support_files()")))
  assert.match(refresh, /command -v xfce4-terminal/)
  assert.match(refresh, /command -v mousepad/)
  assert.match(refresh, /install[^\n]*xfce4-terminal[^\n]*mousepad/)
  assert.match(refresh, /update-alternatives --set x-terminal-emulator \/usr\/bin\/xfce4-terminal\.wrapper/)
})

test("slice images copy and fingerprint every repository path the kernel embeds at compile time", async () => {
  const kernelSource = fileURLToPath(new URL("../src", import.meta.url))
  const repository = fileURLToPath(new URL("../../..", import.meta.url))
  const [dockerfile, runtimeSourceRoots] = await Promise.all([
    readFile(dockerfilePath, "utf8"),
    readFile(runtimeSourceRootsPath, "utf8"),
  ])
  const roots = runtimeSourceRoots.split("\n").filter(Boolean)
  const embedded = new Set()
  const walk = async (directory) => {
    for (const entry of await readdir(directory, { withFileTypes: true })) {
      const path = join(directory, entry.name)
      // lib.rs declares this module only under cfg(test).
      if (["test_support", "test_support.rs"].includes(relative(kernelSource, path))) continue
      if (entry.isDirectory()) await walk(path)
      else if (entry.name.endsWith(".rs") && !/(^|[\\/])tests?(\.rs|[\\/])/.test(relative(kernelSource, path))) {
        // A test function may embed documentation or test budgets. Keep looking
        // for production imports after the function, up to the inline test module.
        const runtime = (await readFile(path, "utf8"))
          .split(/^#\[cfg\(test\)\]\s*\nmod \w+ \{/m)[0]
          .replace(/^#\[cfg\(test\)\]\s*\n(?:#\[[^\n]+\]\n)*(?:pub(?:\(crate\))? )?(?:async )?fn \w+[\s\S]*?^\}/gm, "")
        for (const match of runtime.matchAll(/include_(?:str|bytes)!\(\s*"([^"]+)"/g)) {
          embedded.add(relative(repository, resolve(path, "..", match[1])))
        }
      }
    }
  }
  await walk(kernelSource)
  assert.ok(embedded.size > 0, "fixture should discover embedded files")
  for (const file of embedded) {
    const root = roots.find((candidate) => file === candidate || file.startsWith(`${candidate}/`))
    assert.ok(root, `runtime source roots omit ${file}`)
    assert.match(dockerfile, new RegExp(`COPY ${root.replaceAll("/", "\\/")}\\s+${root.replaceAll("/", "\\/")}`), `Dockerfile does not copy ${root} into the Rust build stage`)
  }
})

test("every Rust image receives the Store origin from the same client source", async () => {
  const origin = "packages/kernel-client/src/default-control-plane.ts"
  const root = new URL("../../../", import.meta.url)
  for (const file of ["apps/kernel/slice-linux-docker/docker/Dockerfile", "docker/publication/Dockerfile", "docker/lab/Dockerfile"]) {
    const body = await readFile(new URL(file, root), "utf8")
    const stage = body.split(/ AS rust-builder\n/)[1]?.split(/\nFROM /)[0]
    assert.ok(stage?.includes(`COPY ${origin} ${origin}\n`), file)
  }
  assert.ok((await readFile(runtimeSourceRootsPath, "utf8")).split("\n").includes(origin))
})
