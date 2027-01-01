// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { readFile } from "node:fs/promises"
import test from "node:test"
import { SLICE_DOCKERFILE, SLICE_ROOTS } from "./slice-build-context.mjs"

// The kernel embeds the template, so Cargo cannot discover this dependency.
const template = "packages/app-sdk-js/template"
const read = path => readFile(new URL(`../${path}`, import.meta.url), "utf8")

test("a private App template edit invalidates the slice image", async () => {
  const roots = (await read(SLICE_ROOTS)).split(/\r?\n/)
  assert.ok(roots.some(root => root === template || template.startsWith(root + "/")))
})

for (const path of [SLICE_DOCKERFILE, "docker/publication/Dockerfile"]) {
  test(`${path} copies the private App template before compiling the kernel`, async () => {
    const dockerfile = await read(path)
    const build = dockerfile.search(/cargo build .*--bin chariox-kernel\b/)
    assert.ok(build >= 0)
    const stage = dockerfile.slice(dockerfile.lastIndexOf("\nFROM ", build), build)
    assert.ok(stage.split(/\r?\n/).includes(`COPY ${template} ${template}`))
  })
}
