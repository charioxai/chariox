// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"

import { FakeKernel, mount } from "../../shell-test-support.js"

/** A machine whose home folder holds one file. */
class MachineWithFiles extends FakeKernel {
  override async send<T>(request: Parameters<FakeKernel["send"]>[0]): Promise<T> {
    const about = { modified_ms: 1, revision: "r1", mode: 0o644 }
    if ("StatKernelFile" in request) return { KernelFileStat: { stat: { path: "/home/me", exists: true, kind: "directory", size: 0, sha256: null, partial_size: null, ...about } } } as T
    if ("ListKernelDirectory" in request) return { KernelDirectoryListed: { path: (request.ListKernelDirectory as { path: string }).path, entries: [{ name: "plan.md", kind: "file", size: 1, ...about }], truncated: false } } as T
    if ("ListFileTransfers" in request) return { FileTransfers: { jobs: [] } } as T
    return super.send<T>(request)
  }
}

// The page keeps the picture from before a reload over the window until the window says it is ready. It may not say so while its rows wait for the first picture.
test("the first Files window is ready only when its rows are drawn", async t => {
  const machine = new MachineWithFiles("k1" as ConstructorParameters<typeof FakeKernel>[0]), shell = await mount(t, { kernels: [machine] })
  await act(async () => machine.setStatus({ state: "ready", protocol: 1041 }))
  const frames: FrameRequestCallback[] = [], { requestAnimationFrame, cancelAnimationFrame } = globalThis
  Object.assign(globalThis, { requestAnimationFrame: (callback: FrameRequestCallback) => frames.push(callback), cancelAnimationFrame() {} })
  t.after(() => { Object.assign(globalThis, { requestAnimationFrame, cancelAnimationFrame }) })
  const settle = () => act(async () => { await new Promise(done => setTimeout(done, 20)) })
  const ready = () => shell.doc.querySelector("[data-files-window]")?.getAttribute("data-cached-window-ready")

  await shell.click("[data-dock-item='files']")
  await settle()
  assert.equal(shell.doc.querySelector("[data-files-window]")?.getAttribute("data-files-finder-mode"), "columns")
  assert.equal(ready(), "false", "its columns stand, their rows are not drawn yet")
  await act(async () => { for (const frame of frames.splice(0)) frame(0) })
  await settle()
  assert.equal(ready(), "true")
  assert.match(shell.doc.querySelector("[data-files-window]")?.textContent ?? "", /plan\.md/)
})
