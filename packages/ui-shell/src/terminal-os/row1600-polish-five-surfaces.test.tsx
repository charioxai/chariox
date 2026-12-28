// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react"
import { type KernelId, type Navigator, type PromptAgentSubstitute } from "@chariox/terminal-domain"
import { CalendarPopover } from "./calendar-popover.js"
import { PowerPanel } from "./device-settings/power-panel.js"
import { OwnerVoiceSettings } from "./owner-voice-settings.js"
import { predictSubstituteList, SubstitutesDialogContent } from "./substitutes-dialog.js"

test.afterEach(cleanup)

test("row 1600: CalendarPopover renders remembered month synchronously on reopen without Loading flash and refreshes quietly", async () => {
  const now = new Date(2028, 1, 29, 13)
  const day = (date: number, hour = 0) => new Date(2028, 1, date, hour).getTime()
  let call = 0
  let finishSecond!: (items: { id: string; title: string; startMs: number; endMs: number }[]) => void
  const loadEvents = async () => {
    call += 1
    if (call === 1) return [{ id: "e1", title: "Standup", startMs: day(29, 9), endMs: day(29, 10) }]
    return new Promise<{ id: string; title: string; startMs: number; endMs: number }[]>(resolve => { finishSecond = resolve })
  }
  const tree = () => (
    <div className="terminal-os"><div className="shell">
      <button>Clock</button>
      <CalendarPopover now={now} loadEvents={loadEvents} onDismiss={() => {}} openCalendar={() => {}} />
    </div></div>
  )
  const first = render(tree())
  await screen.findByText("Standup")
  first.unmount()

  // Reopening with the same callback renders remembered events immediately on frame 0 while refreshing in the background.
  render(tree())
  assert.ok(screen.getByText("Standup"), "warm reopen must show remembered events on frame 0")
  assert.equal(screen.queryByText("Loading events…"), null, "warm reopen must not flash Loading events…")

  await act(async () => {
    finishSecond([{ id: "e2", title: "Design review", startMs: day(29, 11), endMs: day(29, 12) }])
  })
  assert.ok(screen.getByText("Design review"), "background refresh updates events once settled")
})

test("row 1600: SubstitutesDialogContent updates list optimistically on move/remove/clear and rolls back on failure", async () => {
  const first: PromptAgentSubstitute = { provider: "openai", model: "gpt-5" }
  const second: PromptAgentSubstitute = { provider: "anthropic", model: "claude-sonnet" }
  assert.deepEqual(predictSubstituteList([first, second], { Move: { from_index: 1, to_index: 0 } }), [second, first])
  assert.deepEqual(predictSubstituteList([first, second], { Remove: { index: 0 } }), [second])
  assert.deepEqual(predictSubstituteList([first, second], { Clear: {} }), [])

  let rejectUpdate!: (error: Error) => void
  const navigator = {
    launch: {
      subscribe: () => () => {},
      get: () => ({ byKernel: {} }),
    },
    warmLaunch: () => {},
    prompts: {
      updateSubstitutes: () => new Promise<readonly PromptAgentSubstitute[]>((_, reject) => { rejectUpdate = reject }),
    },
  } as unknown as Navigator

  render(
    <div className="terminal-os">
      <SubstitutesDialogContent
        navigator={navigator}
        agent={{ kernelId: "k1" as KernelId, sessionId: "s1", agentId: "a1" }}
        config={{ provider: "codex", model: "gpt-5", substitutes: [first, second] } as never}
        onClose={() => {}}
      />
    </div>,
  )

  // Clicking Clear all removes the list immediately (<=16ms) before RPC settles.
  fireEvent.click(screen.getByRole("button", { name: "Clear all" }))
  assert.ok(screen.getByText(/No fallback substitutes configured/), "list must update optimistically before RPC settles")

  // Rejection rolls back to the previous list and surfaces the error inline.
  await act(async () => { rejectUpdate(new Error("permission denied")) })
  assert.equal(screen.queryByText(/No fallback substitutes configured/), null, "rollback must restore previous substitutes")
  assert.ok(screen.getByRole("alert"), "rollback must show inline error")
})

test("row 1600: PowerPanel Battery saving toggle flips optimistically and reverts on failure with tabular Charge digits", async () => {
  const kernelId = "k-power" as KernelId
  let rejectSave!: (error: Error) => void
  const navigator = {
    watchKernelResource: (_k: KernelId, _r: unknown, _p: unknown, _o: unknown, onValue: (value: unknown) => void) => {
      onValue({
        battery_percent: 64,
        state: "discharging",
        on_external_power: false,
        warning: "none",
        battery_saving: false,
      })
      return () => {}
    },
    requestKernel: () => new Promise((_, reject) => { rejectSave = reject }),
  } as unknown as Navigator

  render(<PowerPanel navigator={navigator} kernelId={kernelId} />)

  const toggle = screen.getByRole("switch", { name: "Battery saving" }) as HTMLInputElement
  assert.equal(toggle.checked, false)
  fireEvent.click(toggle)
  assert.equal(toggle.checked, true, "Battery saving switch must flip immediately before RPC settles")

  await act(async () => { rejectSave(new Error("busy")) })
  assert.equal(toggle.checked, false, "Battery saving switch must revert cleanly on failure")

  const charge = screen.getByText("64%")
  assert.equal(charge.style.fontVariantNumeric, "tabular-nums")
})

test("row 1600: OwnerVoiceSettings uses tabular-nums on countdown status and steady min-width on Record button", () => {
  const { container } = render(
    <OwnerVoiceSettings
      voice={{ recordOwnerVoice: async () => ({}) as never, deleteOwnerVoice: async () => ({}) as never } as never}
      microphone={{ begin: async () => ({ stop: async () => new Float32Array(), abort: () => {} }) } as never}
      kernel={{ id: "k1" as KernelId, name: "Phone", online: true, projects: [] } as never}
      recordedAtMs={null}
      pause={() => {}}
      refresh={() => {}}
      changed={() => {}}
    />,
  )
  const status = container.querySelector<HTMLElement>("[role='status']")!
  const recordBtn = container.querySelector<HTMLButtonElement>("[data-action='record-owner-voice']")!
  assert.equal(status.style.fontVariantNumeric, "tabular-nums")
  assert.equal(recordBtn.style.minWidth, "16ch")
})

test("row 1600: AppFolderGrantsPanel keeps steady minWidth on Revoke button", async () => {
  const { readFileSync } = await import("node:fs")
  const src = readFileSync(new URL("../../src/terminal-os/programs/app-folder-grants-panel.tsx", import.meta.url), "utf8")
  assert.match(src, /data-folder-action="revoke"[\s\S]*?style=\{\{\s*minWidth:\s*"10ch"\s*\}\}/)
})
