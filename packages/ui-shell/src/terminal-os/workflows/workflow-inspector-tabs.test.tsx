// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { KernelId, Navigator, RoomSession } from "@chariox/terminal-domain"
import type { RuntimeWorkflowNodeSummary, RuntimeWorkflowSummary } from "@chariox/kernel-transport/runtime-types"
import { phoneServiceStyles } from "../phone-service-styles.js"
import { NodeSettings } from "./node-settings.js"
import type { WorkflowSession } from "../data/workflow-session.js"
import { workflowWorkbenchStyles } from "./workflow-workbench-styles.js"

const store = <T,>(value: T) => ({ get: () => value, subscribe: () => () => {} })

test("Row 2486: sticky workflow inspector Configuration/Traces tabs use an opaque backdrop on desktop and sit below phone sheet controls", async () => {
  const host = document.createElement("div")
  host.className = "terminal-os"
  host.innerHTML = `<div class="shell"><aside class="workflow-inspector workflow-settings-inspector"><div class="workflow-inspector-body"></div></aside></div>`
  document.body.appendChild(host)
  const inspector = host.querySelector<HTMLElement>(".workflow-settings-inspector")!
  const body = host.querySelector<HTMLElement>(".workflow-inspector-body")!
  const root = createRoot(body)

  const navigator = {
    kernels: store({
      byId: { k1: { id: "k1", name: "Laptop", link: { state: "ready", protocol: 1100 }, availability: { listed: true }, connectivity: { state: "connected" } } },
      order: ["k1"],
    }),
    launch: store({ byKernel: {} }),
    stops: { turns: store([]), ends: store([]), stop: async () => {} },
    prompts: { failures: store([]), configuration: async () => null, submit: async () => {} },
  } as unknown as Navigator
  const room = { state: store({ agents: [], transcripts: {} }) } as unknown as RoomSession
  const controller = { state: store({ providerRuns: new Map() }), design: async () => {} } as unknown as WorkflowSession
  const workflow = { id: "wf-1", alias: "daily_brief", endpoints: [], nodes: [] } as unknown as RuntimeWorkflowSummary
  const node = { id: "node-1", agent_id: "agent-1", public_label: "agent-1" } as unknown as RuntimeWorkflowNodeSummary

  try {
    await act(async () => {
      root.render(
        <NodeSettings
          node={node}
          workflow={workflow}
          agent={undefined}
          controller={controller}
          room={room}
          navigator={navigator}
          kernelId={"k1" as KernelId}
          roomId="room-1"
        />,
      )
    })

    const tabs = body.querySelector<HTMLElement>(".workflow-settings-tabs")
    assert.ok(tabs, "NodeSettings must render .workflow-settings-tabs")

    const tabsRule = workflowWorkbenchStyles.match(/^\.terminal-os \.workflow-settings-tabs \{([^}]*)\}/m)?.[1] ?? ""
    assert.ok(tabsRule, "expected .terminal-os .workflow-settings-tabs rule")
    assert.doesNotMatch(tabsRule, /background:\s*color-mix\([^;]*transparent\)/, "sticky tabs must not use a transparent background that reveals scrolled controls underneath")
    assert.match(tabsRule, /background:\s*color-mix\([^;]*var\(--paper\)\)/, "sticky tabs must mix onto opaque var(--paper)")

    const backdropMatch = workflowWorkbenchStyles.match(/^(\.terminal-os \.workflow-inspector-body > \.workflow-settings > \.workflow-settings-tabs) \{([^}]*)\}/m)
    assert.ok(backdropMatch, "expected opaque sticky backdrop rule for inspector tabs")
    assert.equal(tabs.matches(backdropMatch[1]!), true, "sticky backdrop selector must match real rendered NodeSettings DOM")
    assert.match(backdropMatch[2]!, /background:\s*var\(--paper\);/, "sticky backdrop must paint solid var(--paper) across the top scroll gap")
    assert.match(backdropMatch[2]!, /margin:\s*calc\(var\(--density-gap\) \* -1\.5\)/, "sticky backdrop must span into the top/side padding of .workflow-inspector-body")

    const pillTrackMatch = workflowWorkbenchStyles.match(/^(\.terminal-os \.workflow-inspector-body > \.workflow-settings > \.workflow-settings-tabs)::before \{([^}]*)\}/m)
    assert.ok(pillTrackMatch, "expected ::before pill track rule")
    assert.equal(tabs.matches(pillTrackMatch[1]!), true, "pill track selector must match real rendered NodeSettings DOM")
    assert.match(pillTrackMatch[2]!, /background:\s*color-mix\([^;]*var\(--paper\)\)/, "pill track must stay opaque on var(--paper)")

    inspector.setAttribute("data-phone-sheet", "")
    const phoneMatch = phoneServiceStyles.match(/(\.terminal-os \.shell \.workflow-settings-inspector\[data-phone-sheet\] \.workflow-inspector-body > \.workflow-settings > \.workflow-settings-tabs) \{([^}]*)\}/)
    assert.ok(phoneMatch, "expected phone-sheet sticky tab offset rule")
    assert.equal(tabs.matches(phoneMatch[1]!), true, "phone-sheet rule must match real rendered NodeSettings tabs inside [data-phone-sheet]")
    assert.match(phoneMatch[2]!, /top:\s*calc\(var\(--touch-target\)/, "phone-sheet tabs must stick below .phone-sheet-controls instead of covering Back")
    assert.match(phoneMatch[2]!, /background:\s*var\(--panel\);/, "phone-sheet tabs backdrop must match the sheet's var(--panel) surface")
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
  }
})
