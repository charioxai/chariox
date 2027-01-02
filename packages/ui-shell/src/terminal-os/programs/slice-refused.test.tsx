// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act, cleanup, fireEvent, render } from "@testing-library/react"
import { BrowserKernelRequestError } from "@chariox/kernel-transport/browser-kernel-errors"
import { createDataStore, type KernelId, type Navigator } from "@chariox/terminal-domain"
import { ActionNoticeProvider, DataProvider } from "../data/data-context.js"
import { formatRollbackReason } from "../data/use-action.js"
import { sliceFailureReason } from "../data/slice-failure.js"
import { slicesStyles } from "./slices-styles.js"
import { SlicesWindow } from "./slices-window.js"

test.afterEach(cleanup)

const kernelId = "k1" as KernelId
const lockMissing = "local transport `slice.memory.admission` failed: cannot safely admit a slice because failed to open Docker engine admission lock /tmp/chariox-docker-memory-admission.lock: failed to open admission lock: No such file or directory (os error 2) [chariox.docker-admission-locks.read-only.v1]; provision the host-wide locks as root"

function machine(
  startAnswer: () => unknown,
  slice: Record<string, unknown> = { id: "s1", name: "check-320", status: "stopped" },
  getAnswer?: () => unknown,
  repairAnswer?: () => unknown,
) {
  const calls: Array<{ kernel: KernelId; kind: string }> = []
  const navigator = {
    kernels: { get: () => ({ byId: { [kernelId]: { id: kernelId, name: "builder" } } }), subscribe: () => () => {} },
    requestKernel: async (kernel: KernelId, request: Record<string, unknown> | string) => {
      const kind = typeof request === "string" ? request : Object.keys(request)[0]!
      calls.push({ kernel, kind })
      if (kind === "ListSlices") return { SlicesListed: { slices: [slice] } }
      if (kind === "GetSlice") return getAnswer?.() ?? { Slice: { slice } }
      if (kind === "StartSlice") return startAnswer()
      if (kind === "RepairMachineSlices") return repairAnswer ? repairAnswer() : { MachineSlicesRepaired: { machine: "builder", status: "repaired", detail: "Slices are ready on this machine." } }
      if (kind === "GetSliceLogs") return { SliceLogs: { entries: [] } }
      throw new Error(`unexpected ${kind}`)
    },
  } as unknown as Navigator
  return { navigator, slice, calls }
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
  assert.deepEqual(page.notices, ["Couldn’t start check-320: Slices aren’t set up on builder yet."])
  assert.doesNotMatch(page.notices[0]!, /administrator|chariox-setup|--repair/i)
  assert.equal(page.find("[data-slice-row='s1']")!.dataset.sliceStatus, "unhealthy")

  await act(async () => { fireEvent.click(page.find("[data-slice-inspect='s1']")!) })
  assert.equal(page.find("[data-slice-last-error]")!.textContent, "Slices aren’t set up on builder yet.")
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

test("row 3136: admission-lock failure offers one Repair button, sends RepairMachineSlices to the target machine, and starts the slice automatically on success", async () => {
  let repaired = false
  const { navigator, slice, calls } = machine(
    () => {
      if (!repaired) {
        Object.assign(slice, { status: "unhealthy", last_operation: "start", last_error: lockMissing })
        return { Error: { message: lockMissing } }
      }
      Object.assign(slice, { status: "running", last_operation: "start", last_error: undefined })
      return { SliceStarted: { slice } }
    },
    { id: "s1", name: "check-320", status: "stopped" },
    undefined,
    () => {
      repaired = true
      return { MachineSlicesRepaired: { machine: "builder", status: "repaired", detail: "Slices are ready on this machine." } }
    },
  )

  const page = await open(navigator)
  assert.equal(page.view.container.querySelectorAll("[data-slice-action='repair']").length, 0, "no Repair button before admission-lock failure")

  await act(async () => { fireEvent.click(page.find("[data-slice-action='start']")!) })
  const rowButtons = page.view.container.querySelectorAll("[data-slice-action='repair']")
  assert.equal(rowButtons.length, 1, "exactly one Repair button at the failure")
  assert.equal(rowButtons[0]!.textContent, "Repair")
  assert.doesNotMatch(page.view.container.textContent!, /administrator|chariox-setup/i)

  // Inspecting the failed slice keeps exactly one Repair button (moved to the detail failure, not duplicated).
  await act(async () => { fireEvent.click(page.find("[data-slice-inspect='s1']")!) })
  assert.equal(page.view.container.querySelectorAll("[data-slice-action='repair']").length, 1, "still only one Repair button when detail is open")

  // Clicking Repair sends RepairMachineSlices to builder and then automatically runs StartSlice.
  await act(async () => { fireEvent.click(page.find("[data-slice-action='repair']")!) })
  const actionKinds = calls.filter(c => c.kind === "RepairMachineSlices" || c.kind === "StartSlice").map(c => `${c.kernel}:${c.kind}`)
  assert.deepEqual(actionKinds, ["k1:StartSlice", "k1:RepairMachineSlices", "k1:StartSlice"])
  assert.equal(page.find("[data-slice-row='s1']")!.dataset.sliceStatus, "running")
  assert.equal(page.view.container.querySelectorAll("[data-slice-action='repair']").length, 0, "Repair button clears once started")
})

test("row 3136: locked-Vault repair refusal names the Vault inline without administrator or commands, and non-admission failures show no Repair button", async () => {
  const locked = machine(
    () => ({ Error: { message: lockMissing } }),
    { id: "s1", name: "check-320", status: "unhealthy", last_operation: "start", last_error: lockMissing },
    undefined,
    () => ({ Error: { message: "The Vault is locked. Unlock the Vault to use its saved machine sign-in, then try again." } }),
  )
  const page = await open(locked.navigator)
  await act(async () => { fireEvent.click(page.find("[data-slice-action='repair']")!) })
  const errText = page.find("[data-slice-repair-error]")!.textContent!
  assert.match(errText, /Vault is locked/)
  assert.doesNotMatch(errText, /administrator|sudo|chariox-setup/i)
  cleanup()

  // Non-admission failure (no space left) must NOT show a Repair button.
  const storageFull = machine(
    () => ({ Error: { message: "no space left on device" } }),
    { id: "s1", name: "check-320", status: "unhealthy", last_operation: "start", last_error: "no space left on device" },
  )
  const page2 = await open(storageFull.navigator)
  assert.equal(page2.view.container.querySelectorAll("[data-slice-action='repair']").length, 0)
})

test("row 3136: SlicesWindow Repair strips transport framing from real BrowserKernelRequestError refusals", async () => {
  for (const sentence of ["Slices repair was cancelled.", "Slices repair could not be started."]) {
    const refused = machine(
      () => ({ Error: { message: lockMissing } }),
      { id: "s1", name: "check-320", status: "unhealthy", last_operation: "start", last_error: lockMissing },
      undefined,
      () => {
        throw new BrowserKernelRequestError({
          code: "local_transport_error",
          message: `local transport \`slice.repair\` failed: ${sentence}`,
          retryable: true,
        })
      },
    )
    const page = await open(refused.navigator)
    await act(async () => { fireEvent.click(page.find("[data-slice-action='repair']")!) })
    const errText = page.find("[data-slice-repair-error]")!.textContent!
    assert.equal(errText, sentence)
    assert.doesNotMatch(errText, /local transport|code=|retryable=/i)
    cleanup()
  }
})

test("row 3136: slices row wraps actions under text in narrow desktop panes via container query", () => {
  assert.match(slicesStyles, /\.slices-window\s*\{[^}]*container-type:\s*inline-size/s)
  assert.match(slicesStyles, /@container\s*\(max-width:\s*\d+px\)\s*\{[^}]*\.slices-row\s*\{[^}]*flex-wrap:\s*wrap/s)
})
