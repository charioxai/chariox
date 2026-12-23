// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { renderToStaticMarkup } from "react-dom/server"
import { readLiveness, type SessionHistoryOutlineTurn } from "@chariox/terminal-domain"
import { mount } from "./shell-test-support.js"
import { PaneTurnInfo, TurnClock } from "./pane-turn-info.js"
import { ActivityRow, PaneWaitContext } from "./pane-activity.js"
import { RoomTranscript } from "./room-transcript.js"

const connected = { state: "ready", protocol: 1041 } as const

test("row 1477: live running tool during an open turn shows inside transcript with elapsed time and NOT below the goal stripe", async t => {
  const since = Date.now() - 33_000
  const shell = await mount(t, {
    beforeStart: ({ kernel }) => {
      kernel.working = true
      kernel.openTurn = { id: "turn-open", text: "Run MCP check" }
      kernel.agentLiveness = {
        last_activity_at_ms: since,
        waiting_on: { kind: "tool", detail: "mcp_chariox_events_inbox", since_ms: since },
      }
    },
  })
  const now = Date.now(), send = shell.kernel.send.bind(shell.kernel)
  shell.kernel.send = (async request => "GetDaemonHealth" in request ? { DaemonHealth: { projection: { metadata: { generated_at_ms: now } } } } : send(request)) as typeof shell.kernel.send
  await act(async () => { shell.kernel.setStatus(connected) })
  await shell.openRoom()

  const pane = shell.doc.querySelector("[data-room-pane='agent-1']")!
  assert.ok(pane, "agent pane is mounted")
  const footer = pane.querySelector("[data-wait-reason]")
  assert.ok(!footer, "running tool in an open turn must NOT render a [data-wait-reason] footer under the goal stripe")

  const terminal = pane.querySelector(".agent-terminal")!
  const clock = terminal.querySelector(".ap-clock")!
  assert.ok(clock, "running tool activity renders inside .agent-terminal transcript")
  assert.match(clock.textContent ?? "", /Running mcp_chariox_events_inbox/, "running tool name appears in transcript clock")
  assert.match(clock.textContent ?? "", /no output for 3\d s/, "33s silence note renders inside transcript clock")
})

test("row 1477: TurnClock and ActivityRow show live elapsed time and 33s no-output wait note for running tools", () => {
  const now = Date.now()
  const turn = { turn_id: "t-open", lifecycle: "open", started_at_ms: now - 40_000 } as unknown as SessionHistoryOutlineTurn
  const liveness = readLiveness({
    last_activity_at_ms: now - 33_000,
    waiting_on: { kind: "tool", detail: "mcp_chariox_tools_find", since_ms: now - 33_000 },
  })
  const clockHtml = renderToStaticMarkup(<TurnClock turn={turn} step="Working" liveness={liveness} />)
  assert.match(clockHtml, /Running mcp_chariox_tools_find/)
  assert.match(clockHtml, /no output for 33 s/)

  const rowHtml = renderToStaticMarkup(
    <PaneWaitContext.Provider value={{ liveness }}>
      <ActivityRow title="mcp_chariox_tools_find" status="running" time={{ since: now - 33_000, until: undefined }} />
    </PaneWaitContext.Provider>,
  )
  assert.match(rowHtml, /ap-clock-time/, "running ActivityRow renders live elapsed time")
  assert.match(rowHtml, /data-step-wait/, "running ActivityRow renders live silence note")
  assert.match(rowHtml, /no output for 33 s/)
})

test("row 1477: steer prompt in an open turn shows Steered and never worked for 0s", () => {
  const now = Date.now()
  const openTurn = {
    turn_id: "turn-1",
    started_at_ms: now - 60_000,
    lifecycle: "open",
    user_prompt: { entry_index: 1, entry: { kind: "user_prompt", text: "Initial task" } },
    entries: [
      { entry_index: 2, entry: { kind: "user_prompt", text: "Steer into running turn", merge_key: "steering-prompt:steer-1" } },
    ],
  } as unknown as SessionHistoryOutlineTurn
  const transcriptHtml = renderToStaticMarkup(
    <RoomTranscript
      agentId="a1"
      transcript={{ turns: [openTurn], blobs: {}, revision: "", paging: false, cursor: null, loadingBlobs: [], blobErrors: {}, error: null }}
      session={{ kernelId: "k1" as never, roomId: "r1" } as never}
    />,
  )
  assert.match(transcriptHtml, /Steered/, "inline steering message shows Steered tag")
  assert.doesNotMatch(transcriptHtml, /worked for 0s/, "steered message must never display worked for 0s")

  // Defense-in-depth: even if a legacy history turn had steering metadata at turn root, PaneTurnInfo never renders worked for 0s
  const legacySteerTurn = {
    turn_id: "turn-steer",
    started_at_ms: now - 10_000,
    completed_at_ms: now - 10_000,
    lifecycle: "completed",
    user_prompt: { entry_index: 5, entry: { kind: "user_prompt", text: "Steered prompt", merge_key: "steering-prompt:steer-2" } },
  } as unknown as SessionHistoryOutlineTurn
  const infoHtml = renderToStaticMarkup(<PaneTurnInfo turn={legacySteerTurn} steered />)
  assert.match(infoHtml, /delivered into turn/)
  assert.doesNotMatch(infoHtml, /worked for 0s/)
})

test("a settled turn keeps the message nobody confirmed and says so in full right after it", () => {
  const now = Date.now()
  const note = "The turn ended before the agent confirmed this message. It may not have reached the agent. Send it again if you still need it."
  const turnWith = (answer: boolean) => ({
    turn_id: "turn-1",
    started_at_ms: now - 60_000,
    completed_at_ms: now,
    lifecycle: "completed",
    user_prompt: { entry_index: 1, entry: { kind: "user_prompt", text: "Initial task" } },
    entries: [
      ...(answer ? [{ entry_index: 2, entry: { kind: "provider_output", text: "The answer", merge_key: "answer" } }] : []),
      { entry_index: 3, entry: { kind: "user_prompt", text: "Also the second file", merge_key: "steering-prompt:steer-1" } },
      { entry_index: 4, entry: { kind: "notice", text: note } },
    ],
  }) as unknown as SessionHistoryOutlineTurn
  for (const answer of [true, false]) {
    const html = renderToStaticMarkup(
      <RoomTranscript
        agentId="a1"
        transcript={{ turns: [turnWith(answer)], blobs: {}, revision: "", paging: false, cursor: null, loadingBlobs: [], blobErrors: {}, error: null }}
        session={{ kernelId: "k1" as never, roomId: "r1" } as never}
      />,
    )
    const message = html.indexOf("Also the second file")
    assert.ok(message > html.indexOf("Initial task"), "the message is still there")
    assert.ok(html.indexOf(note) > message, "the whole note stands after the message")
    assert.ok(html.includes(`role="status"><p>${note}</p>`), "as a plain line, not folded behind a label")
    if (answer) assert.match(html, /ap-final/, "the answer is still the answer")
  }
})

test("row 1509: failed unresponsive turn explains why in plain words with next step and clears running tool indicators at once", () => {
  const now = Date.now()
  const failedTurn = {
    turn_id: "turn-hung",
    started_at_ms: now - 45_000,
    completed_at_ms: now,
    lifecycle: "failed",
    outcome: {
      kind: "stream_ended",
      retryable: true,
      reason: "OpenCode stopped responding, so Chariox stopped this reply. Send your message again to continue.",
    },
    user_prompt: { entry_index: 1, entry: { kind: "user_prompt", text: "Check build status" } },
    entries: [
      {
        entry_index: 2,
        entry: {
          kind: "provider_tool",
          text: JSON.stringify({ tool: "run_command", status: "running", input: { command: "pnpm test" } }),
          merge_key: "tool:call-1",
        },
      },
    ],
  } as unknown as SessionHistoryOutlineTurn
  const html = renderToStaticMarkup(
    <RoomTranscript
      agentId="a1"
      transcript={{ turns: [failedTurn], blobs: {}, revision: "", paging: false, cursor: null, loadingBlobs: [], blobErrors: {}, error: null }}
      session={{ kernelId: "k1" as never, roomId: "r1" } as never}
    />,
  )
  assert.match(html, /The provider stopped responding\./, "plain headline appears in conversation")
  assert.match(html, /OpenCode stopped responding, so Chariox stopped this reply\./, "provider-specific plain explanation appears")
  assert.match(html, /Send your message again to continue\./, "next step appears in conversation")
  assert.doesNotMatch(html, /ap-call-running|data-status="running"|class="[^"]*(?:running|\blive\b)[^"]*"/, "failed turn must clear every running indicator at once")
  assert.doesNotMatch(html, /ap-clock-time/, "failed turn must not leave a live elapsed clock ticking")
})

test("row 1509: settled turn preserves running background commands and jobs while stopping regular running calls", () => {
  const now = Date.now()
  const entries = [
    {
      entry_index: 2,
      entry: {
        kind: "provider_tool",
        text: JSON.stringify({
          tool: "run_command",
          status: "completed",
          background: true,
          started_at_ms: now - 25_000,
          input: { command: "pnpm build" },
        }),
        merge_key: "tool:bg-1",
      },
    },
    {
      entry_index: 3,
      entry: {
        kind: "provider_tool",
        text: JSON.stringify({
          id: "job:build-42",
          tool: "chariox.jobs.run",
          status: "running",
          started_at_ms: now - 20_000,
          input: { command: "cargo test" },
        }),
        merge_key: "tool:job-42",
      },
    },
  ]
  const completedTurn = {
    turn_id: "turn-bg",
    started_at_ms: now - 30_000,
    completed_at_ms: now - 1_000,
    lifecycle: "completed",
    user_prompt: { entry_index: 1, entry: { kind: "user_prompt", text: "Start build in background" } },
    entries,
  } as unknown as SessionHistoryOutlineTurn
  const html = renderToStaticMarkup(
    <RoomTranscript
      agentId="a1"
      transcript={{ turns: [completedTurn], blobs: {}, revision: "", paging: false, cursor: null, loadingBlobs: [], blobErrors: {}, error: null }}
      session={{ kernelId: "k1" as never, roomId: "r1" } as never}
    />,
  )
  assert.match(html, /class="ap-step ap-run live"/, "group containing still-running background command/job keeps live state")
  assert.match(html, /ap-clock-time/, "still-running background command/job group keeps live elapsed clock")

  // Single-call turns verify individual ToolCall rows stay live too (background command + chariox.jobs.run job).
  for (const entry of entries) {
    const singleTurn = { ...completedTurn, turn_id: `turn-single-${entry.entry_index}`, entries: [entry] } as unknown as SessionHistoryOutlineTurn
    const singleHtml = renderToStaticMarkup(
      <RoomTranscript
        agentId="a1"
        transcript={{ turns: [singleTurn], blobs: {}, revision: "", paging: false, cursor: null, loadingBlobs: [], blobErrors: {}, error: null }}
        session={{ kernelId: "k1" as never, roomId: "r1" } as never}
      />,
    )
    assert.match(singleHtml, /class="ap-step live"/, `individual settled-turn call ${entry.entry_index} stays live`)
    assert.match(singleHtml, /ap-clock-time/, `individual settled-turn call ${entry.entry_index} keeps live elapsed clock`)
  }
})
