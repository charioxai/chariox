// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { KernelId } from "@chariox/terminal-domain"
import { KernelStatusOf, OutlineKernelStatus } from "./kernel-status.js"

test("OutlineKernelStatus renders status dot and accessible label from an OutlineKernel", async t => {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })

  await act(async () => {
    root.render(
      <OutlineKernelStatus
        kernel={{
          id: "k1" as KernelId,
          name: "studio",
          connectivity: { state: "connected", protocol: 1100 },
        }}
      />,
    )
  })
  const dot = host.querySelector<HTMLElement>(".kernel-status-dot")
  assert.ok(dot)
  assert.equal(dot.dataset.kernelStatus, "connected")
  assert.equal(dot.getAttribute("aria-label"), "Machine studio reachable")
})

test("KernelStatusOf renders connected, unreachable, and missing kernel dots without view-side connectivity reads", async t => {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })

  const kernels = {
    byId: {
      k1: { connectivity: { state: "connected" as const, protocol: 1100 } },
      k2: { connectivity: { state: "unreachable" as const, reason: "offline" } },
    },
  }

  await act(async () => {
    root.render(
      <>
        <KernelStatusOf kernels={kernels} id="k1" />
        <KernelStatusOf kernels={kernels} id="k2" />
        <KernelStatusOf kernels={kernels} id="k3" />
      </>,
    )
  })

  const dots = [...host.querySelectorAll<HTMLElement>(".kernel-status-dot")]
  assert.deepEqual(dots.map(dot => dot.dataset.kernelStatus), ["connected", "unreachable", "unknown"])
})
