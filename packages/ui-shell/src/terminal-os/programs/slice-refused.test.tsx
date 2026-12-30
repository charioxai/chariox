// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act, cleanup, fireEvent, render } from "@testing-library/react"
import { createDataStore, type KernelId, type Navigator } from "@chariox/terminal-domain"
import { ActionNoticeProvider, DataProvider } from "../data/data-context.js"
import { formatRollbackReason } from "../data/use-action.js"
import { sliceFailureReason } from "../data/slice-failure.js"
import { SlicesWindow } from "./slices-window.js"

test.afterEach(cleanup)

const kernelId = "k1" as KernelId
const lockMissing = "local transport `slice.memory.admission` failed: cannot safely admit a slice because failed to open Docker engine admission lock /tmp/chariox-docker-memory-admission.lock: failed to open admission lock: No such file or directory (os error 2) [chariox.docker-admission-locks.read-only.v1]; provision the host-wide locks as root"

function machine(startAnswer: () => unknown, slice: Record<string, unknown> = { id: "s1", name: "check-320", status: "stopped" }, getAnswer?: () => unknown) {
  const navigator = {
    kernels: { get: () => ({ byId: { [kernelId]: { id: kernelId, name: "builder" } } }), subscribe: () => () => {} },
    requestKernel: async (_kernel: KernelId, request: Record<string, unknown> | string) => {
      const kind = typeof request === "string" ? request : Object.keys(request)[0]!
      if (kind === "ListSlices") return { SlicesListed: { slices: [slice] } }
      if (kind === "GetSlice") return getAnswer?.() ?? { Slice: { slice } }
      if (kind === "StartSlice") return startAnswer()
      if (kind === "GetSliceLogs") return { SliceLogs: { entries: [] } }
      throw new Error(`unexpected ${kind}`)
    },
  } as unknown as Navigator
  return { navigator, slice }
}

async function open(navigator: Navigator) {
  const notices: string[] = []
  const store = createDataStore({ principal: "user-1", persistence: null })
  let view!: ReturnType<typeof render>
  await act(async () => { view = render(<DataProvider store={store}><ActionNoticeProvider notify={message => { notices.push(message) }}><SlicesWindow navigator={navigator} kernelId={kernelId} title="Slices" current /></ActionNoticeProvider></DataProvider>) })
  return { view, notices, find: (selector: string) => view.container.querySelector<HTMLElement>(selector) }
}

test("a refused slice start names the machine's reason, and the row shows the state the machine left it in", async () => {
  const { navigator, slice } = machine(() => { Object.assign(slice, { status: "unhealthy", last_error: lockMissing }); return { Error: { message: lockMissing } } })
  const page = await open(navigator)
  await act(async () => { fireEvent.click(page.find("[data-slice-action='start']")!) })
  assert.deepEqual(page.notices, ["Couldn’t start check-320: Docker isn’t set up for slices on builder yet. Run Chariox Setup’s repair on builder."])
  assert.doesNotMatch(page.notices[0]!, /administrator/i)
  assert.equal(page.find("[data-slice-row='s1']")!.dataset.sliceStatus, "unhealthy")

  await act(async () => { fireEvent.click(page.find("[data-slice-inspect='s1']")!) })
  assert.equal(page.find("[data-slice-last-error]")!.textContent, "Docker isn’t set up for slices on builder yet. Run Chariox Setup’s repair on builder.")
  assert.match(page.find("[data-slice-logs]")!.textContent!, /^\[last error\] local transport/, "the machine's own text stays readable")
})

test("a slice that is still stopped after a refusal reads as back to Stopped", async () => {
  const { navigator } = machine(() => ({ Error: { message: "local transport `slice.memory.admission` failed: slice needs 4096 MiB but Docker has 1536 MiB safely available (16384 MiB total, 12800 MiB committed, 2048 MiB reserved); stop an active slice" } }))
  const page = await open(navigator)
  await act(async () => { fireEvent.click(page.find("[data-slice-action='start']")!) })
  assert.deepEqual(page.notices, ["Couldn’t start check-320: it needs 4 GB of memory and builder has 1.5 GB free. Stop another slice, or give this one less memory. It’s back to Stopped."])
})

test("a refusal that speaks of a timeout still shows the state the machine left the slice in", async () => {
  const late = "local transport `connect relay metadata socket` failed: timed out after 30000ms"
  const { navigator, slice } = machine(() => { Object.assign(slice, { status: "unhealthy", last_error: late }); return { Error: { message: late } } })
  const page = await open(navigator)
  await act(async () => { fireEvent.click(page.find("[data-slice-action='start']")!) })
  assert.deepEqual(page.notices, ["Couldn’t start check-320: it took too long on builder."])
  assert.equal(page.find("[data-slice-row='s1']")!.dataset.sliceStatus, "unhealthy")
})

test("a state nobody confirmed is not claimed: a slice deleted elsewhere, and one another client is starting", async () => {
  const gone = machine(() => ({ Error: { message: "local transport `slice.resolve` failed: unknown slice `s1`" } }), undefined, () => ({ Error: { message: "local transport `slice.resolve` failed: unknown slice `s1`" } }))
  const page = await open(gone.navigator)
  await act(async () => { fireEvent.click(page.find("[data-slice-action='start']")!) })
  assert.deepEqual(page.notices, ["Couldn’t start check-320: it no longer exists."])
  cleanup()

  const busy = machine(() => { Object.assign(busy.slice, { status: "starting" }); return { Error: { message: "local transport `slice.operation` failed: slice `check-320` already has another operation" } } })
  const other = await open(busy.navigator)
  await act(async () => { fireEvent.click(other.find("[data-slice-action='start']")!) })
  assert.equal(other.notices.length, 1)
  assert.doesNotMatch(other.notices[0]!, /It’s back to/)
  assert.equal(other.find("[data-slice-row='s1']")!.dataset.sliceStatus, "starting")
})

test("a file, program or container the machine misses never reads as the thing being gone", () => {
  for (const raw of [lockMissing, "failed to run docker: No such file or directory (os error 2)", "Error response from daemon: No such container: chariox-slice-a", "slice Docker provisioner not found at /opt/chariox/provision.sh"]) {
    assert.doesNotMatch(formatRollbackReason("Couldn’t start a", new Error(raw)), /no longer exists/, raw)
  }
  assert.equal(formatRollbackReason("Couldn’t start a", new Error("local transport `slice.resolve` failed: unknown slice `a`")), "Couldn’t start a: it no longer exists.")
  assert.equal(formatRollbackReason("Couldn’t stop a", new Error("local transport `slice.local_docker` failed: slice Docker provisioner not found at /usr/lib/chariox/provision.sh; install the release's slice build context"), { machineName: "builder", reason: sliceFailureReason }), "Couldn’t stop a: the Chariox installation on builder is incomplete. Install Chariox there again.")
  assert.equal(sliceFailureReason("anything else"), null)
})
