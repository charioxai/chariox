// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import {
  createDataStore,
  createStore,
  type KernelEventRecord,
  type KernelId,
  type KernelLink,
  type KernelLinkStatus,
} from "@chariox/terminal-domain"
import { FilesRegistry } from "@chariox/terminal-domain/files"
import { FakeKernel } from "@chariox/terminal-domain/dist/files/fake-kernel.testing.js"
import { DataProvider } from "../../data/data-context.js"
import { FilesBrowser } from "./files-browser.js"
import { initialFilesState } from "./files-state.js"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

const k1 = "k1" as KernelId

const parentOf = (path: string): string | null => {
  const cut = path.lastIndexOf("/")
  return cut < 0 || path === "/" ? null : cut === 0 ? "/" : path.slice(0, cut)
}

/** Matches apps/kernel/base/src/machine_files/watch.rs relevance: path == interest || interest.starts_with(path) || path.parent() == interest. */
function isRelevant(changedPath: string, interest: string): boolean {
  if (changedPath === interest) return true
  if (interest.startsWith(changedPath.endsWith("/") ? changedPath : `${changedPath}/`)) return true
  return parentOf(changedPath) === interest
}

const settle = async (rounds = 8) => {
  for (let i = 0; i < rounds; i++) {
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 15)) })
  }
}

test("row 2680 step A: column view open at /a/b/c shows a file created in /a without navigating back", async t => {
  const prevMatchMedia = window.matchMedia
  window.matchMedia = ((query: string) => ({
    matches: false,
    media: query,
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia
  t.after(() => { window.matchMedia = prevMatchMedia })

  const kernel = new FakeKernel()
  kernel.put("/a/b/c/leaf.txt", "leaf")

  let watchedPaths: string[] = []
  let listener: (event: KernelEventRecord) => void = () => {}
  let sequence = 0
  const link = {
    onEvent: (cb: (event: KernelEventRecord) => void) => { listener = cb; return () => { listener = () => {} } },
    watchResources: async (watches: readonly { readonly params?: unknown }[]) => {
      const params = (watches[0]?.params ?? { paths: [] }) as { readonly paths: readonly string[] }
      watchedPaths = [...params.paths]
      listener({
        event: "kernel_resource_changed",
        resource: "file_changes",
        revision: `epoch:0`,
        body: { snapshot: { data: { resync: true, error: null } } },
      } as unknown as KernelEventRecord)
      return []
    },
    send: (request: Parameters<FakeKernel["send"]>[0]) => kernel.send(request),
    status: (): KernelLinkStatus => ({ state: "ready", protocol: 1124 }),
    close: async () => {},
  } as unknown as KernelLink

  const data = createDataStore({ principal: null, persistence: null })
  const kernels = createStore({ byId: {}, order: [] })
  const registry = new FilesRegistry(
    {
      kernels,
      requestKernel: (_id, request) => kernel.send(request as never),
      openFileWatchLink: () => link,
    },
    { data },
  )
  t.after(() => registry.close())

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })

  const state = {
    ...initialFilesState,
    view: "finder" as const,
    mode: "columns" as const,
    machines: {
      [k1]: {
        folder: "/a/b/c",
        treeRoot: "/a/b/c",
        expanded: [] as readonly string[],
        selection: [] as readonly string[],
        chosenRow: null,
        pendingSelection: null,
        anchor: null,
        active: null,
        line: null,
        tabs: [] as readonly string[],
      },
    },
  }
  const emptyList: readonly never[] = []
  const device = { get: () => emptyList, update: () => {}, subscribe: () => () => {} }

  await act(async () => {
    root.render(
      <DataProvider store={data}>
        <FilesBrowser
          registry={registry as never}
          kernel={{ id: k1, name: "Machine" }}
          picker={null}
          names={() => "Machine"}
          state={state}
          dispatch={() => {}}
          device={device as never}
          start="/a/b/c"
          request={null}
        />
      </DataProvider>,
    )
  })
  await settle(10)

  const colA = () => host.querySelector<HTMLElement>('[data-files-column="/a"]')
  assert.ok(colA(), "column for /a is drawn")
  assert.ok(!colA()!.textContent?.includes("new.txt"), "new.txt does not exist before creation")

  kernel.requests.length = 0
  // Create a file in /a while staying at /a/b/c.
  kernel.put("/a/new.txt", "hello")
  if (watchedPaths.some(interest => isRelevant("/a/new.txt", interest))) {
    sequence += 1
    listener({
      event: "kernel_resource_changed",
      resource: "file_changes",
      revision: `epoch:${sequence}`,
      body: { snapshot: { data: { resync: true, error: null } } },
    } as unknown as KernelEventRecord)
  }
  await settle(10)

  const listPaths = kernel.requests
    .filter((req): req is { ListKernelDirectory: { path: string } } => "ListKernelDirectory" in req)
    .map(req => req.ListKernelDirectory.path)
  assert.ok(
    colA()!.textContent?.includes("new.txt"),
    `column /a must show new.txt without navigating back (watched=${JSON.stringify(watchedPaths)}, listed=${JSON.stringify(listPaths)})`,
  )
})

test("row 2680: 10 new files vs 10 rewritten files in /a/b list only affected columns and keep folder b's date current in column /a", async t => {
  const prevMatchMedia = window.matchMedia
  window.matchMedia = ((query: string) => ({
    matches: false,
    media: query,
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia
  t.after(() => { window.matchMedia = prevMatchMedia })

  const kernel = new FakeKernel()
  kernel.put("/a/b/c/leaf.txt", "leaf")
  kernel.put("/a/b/existing.txt", "v0")

  // Track directory mtimes as Linux does: creating a file in /a/b updates /a/b's mtime in /a's listing.
  let bModifiedMs = 1_700_000_000_000
  const sendWithMtime = async (request: Parameters<FakeKernel["send"]>[0]) => {
    const answer = await kernel.send(request) as Record<string, unknown>
    const listReq = "ListKernelDirectory" in request ? request.ListKernelDirectory as { path?: string } : null
    if (listReq?.path === "/a") {
      const listed = answer.KernelDirectoryListed as { entries: { name: string; modified_ms: number | null }[] }
      for (const entry of listed.entries) {
        if (entry.name === "b") entry.modified_ms = bModifiedMs
      }
    }
    return answer
  }

  let listener: (event: KernelEventRecord) => void = () => {}
  let sequence = 0
  const link = {
    onEvent: (cb: (event: KernelEventRecord) => void) => { listener = cb; return () => { listener = () => {} } },
    watchResources: async () => {
      listener({
        event: "kernel_resource_changed",
        resource: "file_changes",
        revision: "epoch:0",
        body: { snapshot: { data: { resync: true, error: null } } },
      } as unknown as KernelEventRecord)
      return []
    },
    send: sendWithMtime,
    status: (): KernelLinkStatus => ({ state: "ready", protocol: 1146 }),
    close: async () => {},
  } as unknown as KernelLink

  const data = createDataStore({ principal: null, persistence: null })
  const kernels = createStore({ byId: {}, order: [] })
  const registry = new FilesRegistry(
    {
      kernels,
      requestKernel: (_id, request) => sendWithMtime(request as never),
      openFileWatchLink: () => link,
    },
    { data },
  )
  t.after(() => registry.close())

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })

  const state = {
    ...initialFilesState,
    view: "finder" as const,
    mode: "columns" as const,
    machines: {
      [k1]: {
        folder: "/a/b/c",
        treeRoot: "/a/b/c",
        expanded: [] as readonly string[],
        selection: [] as readonly string[],
        chosenRow: null,
        pendingSelection: null,
        anchor: null,
        active: null,
        line: null,
        tabs: [] as readonly string[],
      },
    },
  }
  const emptyList: readonly never[] = []
  const device = { get: () => emptyList, update: () => {}, subscribe: () => () => {} }

  await act(async () => {
    root.render(
      <DataProvider store={data}>
        <FilesBrowser
          registry={registry as never}
          kernel={{ id: k1, name: "Machine" }}
          picker={null}
          names={() => "Machine"}
          state={state}
          dispatch={() => {}}
          device={device as never}
          start="/a/b/c"
          request={null}
        />
      </DataProvider>,
    )
  })
  await settle(10)

  const listRequests = () => kernel.requests
    .filter((req): req is { ListKernelDirectory: { path: string } } => "ListKernelDirectory" in req)
    .map(req => req.ListKernelDirectory.path)

  // First prove why the parent path is required: if an event named only /a/b after creating a file in /a/b,
  // folder b's mtime in column /a would stay stale.
  kernel.requests.length = 0
  kernel.put("/a/b/probe.txt", "probe")
  bModifiedMs = 1_700_000_030_000
  sequence += 1
  listener({
    event: "kernel_resource_changed",
    resource: "file_changes",
    revision: `epoch:${sequence}`,
    body: { snapshot: { data: { resync: false, paths: ["/a/b"], error: null } } },
  } as unknown as KernelEventRecord)
  await settle(4)
  assert.equal(
    registry.forKernel(k1).cached("/a")?.entries.find(entry => entry.path === "/a/b")?.modifiedMs,
    1_700_000_000_000,
    "without /a in paths, folder b's date in column /a stays old",
  )

  // Case 1: 10 new files in /a/b -> only /a/b and parent /a re-list (20 total, never / or /a/b/c), and b's date in /a updates.
  kernel.requests.length = 0
  for (let i = 1; i <= 10; i++) {
    kernel.put(`/a/b/new-${i}.txt`, `file-${i}`)
    bModifiedMs = 1_700_000_000_000 + i * 60_000
    sequence += 1
    listener({
      event: "kernel_resource_changed",
      resource: "file_changes",
      revision: `epoch:${sequence}`,
      body: { snapshot: { data: { resync: false, paths: ["/a", "/a/b"], error: null } } },
    } as unknown as KernelEventRecord)
    await settle(4)
  }
  const newFileLists = listRequests()
  assert.equal(newFileLists.length, 20, `10 new files in /a/b must list only /a and /a/b (got ${newFileLists.length}: ${JSON.stringify(newFileLists)})`)
  assert.ok(newFileLists.every(path => path === "/a" || path === "/a/b"), "never re-lists / or /a/b/c")
  assert.ok(host.querySelector('[data-files-column="/a/b"]')?.textContent?.includes("new-10.txt"), "column /a/b shows all 10 new files")
  const bInColA = registry.forKernel(k1).cached("/a")?.entries.find(entry => entry.path === "/a/b")
  assert.equal(bInColA?.modifiedMs, 1_700_000_600_000, "date of b in column /a is updated when files are created inside /a/b")

  // Case 2: 10 in-place rewrites of /a/b/existing.txt (no symlinks in upper folders) -> only /a/b re-lists (10 total, never /, /a or /a/b/c).
  kernel.requests.length = 0
  for (let i = 1; i <= 10; i++) {
    kernel.put("/a/b/existing.txt", `v${i}`)
    sequence += 1
    listener({
      event: "kernel_resource_changed",
      resource: "file_changes",
      revision: `epoch:${sequence}`,
      body: { snapshot: { data: { resync: false, paths: ["/a/b"], error: null } } },
    } as unknown as KernelEventRecord)
    await settle(4)
  }
  const rewriteLists = listRequests()
  assert.equal(rewriteLists.length, 10, `10 rewrites in /a/b must list only /a/b (got ${rewriteLists.length}: ${JSON.stringify(rewriteLists)})`)
  assert.ok(rewriteLists.every(path => path === "/a/b"), "rewrites never re-list /, /a or /a/b/c")

  // Case 3: upper folder /a contains a symlink (latest.txt -> b/existing.txt): 10 in-place rewrites in /a/b
  // re-list /a and /a/b (20 total, never / or /a/b/c) so latest.txt in column /a stays current.
  kernel.requests.length = 0
  for (let i = 1; i <= 10; i++) {
    kernel.put("/a/b/existing.txt", `link-v${i}`)
    bModifiedMs = 1_700_001_000_000 + i * 60_000
    sequence += 1
    listener({
      event: "kernel_resource_changed",
      resource: "file_changes",
      revision: `epoch:${sequence}`,
      body: { snapshot: { data: { resync: false, paths: ["/a", "/a/b"], error: null } } },
    } as unknown as KernelEventRecord)
    await settle(4)
  }
  const rewriteWithUpperLinkLists = listRequests()
  assert.equal(
    rewriteWithUpperLinkLists.length,
    20,
    `10 rewrites in /a/b with a symlink in /a must list only /a and /a/b (got ${rewriteWithUpperLinkLists.length}: ${JSON.stringify(rewriteWithUpperLinkLists)})`,
  )
  assert.ok(
    rewriteWithUpperLinkLists.every(path => path === "/a" || path === "/a/b"),
    "upper-folder symlink re-lists /a and /a/b, never / or /a/b/c",
  )
  assert.equal(
    registry.forKernel(k1).cached("/a")?.entries.find(entry => entry.path === "/a/b")?.modifiedMs,
    1_700_001_600_000,
    "column /a refreshes on every rewrite when /a contains a symlink",
  )
})
