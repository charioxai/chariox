// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { renderToStaticMarkup } from "react-dom/server"
import { readLiveness, type SessionHistoryOutlineTurn } from "@chariox/terminal-domain"
import { mount } from "./shell-test-support.js"
import { OpenPhoneContext, PaneTurnInfo, TurnClock } from "./pane-turn-info.js"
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

test("row 1967: the Room's line about a phone call opens exactly that call, next to the agent's other steps", async t => {
  const tool = (index: number, row: object) => ({ entry_index: index, entry: { kind: "provider_tool", text: JSON.stringify(row), merge_key: `t${index}` } })
  const turn = {
    turn_id: "turn-call", started_at_ms: 1_000, completed_at_ms: 9_000, lifecycle: "completed",
    user_prompt: { entry_index: 1, entry: { kind: "user_prompt", text: "Phone call from Mia Berg" } },
    entries: [
      tool(2, { id: "s1", tool: "chariox.call.speak", status: "completed", input: {}, output: "The text of this call is in Recents." }),
      tool(3, { id: "call-room:call-7", tool: "chariox.call.text", status: "completed", input: { with: "Mia Berg", call_started_at_ms: 2_000, call_id: "call-7", kept: "recents" } }),
      tool(4, { id: "s2", tool: "chariox.call.note", status: "completed", input: {}, output: "The text of this call is in Recents." }),
      tool(5, { id: "call-text:call-8:p", tool: "chariox.call.text", status: "completed", input: { with: "Ben Kohl", call_started_at_ms: 3_000, call_id: "call-8", kernel_id: "phone-2" } }),
    ],
  } as unknown as SessionHistoryOutlineTurn
  const opened: unknown[] = []
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => { root.unmount() }); host.remove() })
  await act(async () => {
    root.render(<OpenPhoneContext.Provider value={(...target) => { opened.push(target) }}>
      <RoomTranscript
        agentId="a1"
        transcript={{ turns: [turn], blobs: {}, revision: "", paging: false, cursor: null, loadingBlobs: [], blobErrors: {}, error: null }}
        session={{ kernelId: "k1" as never, roomId: "r1" } as never}
      />
    </OpenPhoneContext.Provider>)
  })
  const row = host.querySelector<HTMLButtonElement>("[data-phone-call-row='call-7']")
  const there = host.querySelector<HTMLButtonElement>("[data-phone-call-row='call-8']")
  assert.ok(row && there, host.innerHTML)
  assert.equal(row.textContent, "The text of this call is in Recents")
  await act(async () => { row.click() })
  assert.deepEqual(opened, [["k1", "recents", "call-7"]])
  await act(async () => { there.click() })
  assert.deepEqual(opened[1], ["phone-2", "recents", "call-8"], "a call of another machine's phone opens there")
})
