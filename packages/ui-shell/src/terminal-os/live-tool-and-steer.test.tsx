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
import { PaneTurnInfo, TurnClock } from "./pane-turn-info.js"
import { paneStyles } from "./pane-styles.js"
import { ActivityRow, PaneWaitContext } from "./pane-activity.js"
import { RoomTranscript } from "./room-transcript.js"
import { SettingRefusalNotice } from "./setting-refusal.js"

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

test("row 1783: an unconfirmed steered message omits the Steered heading and styles its note like prompt metadata with a warning icon", async () => {
  const now = Date.now()
  const note = "The turn ended before the agent confirmed this message. It may not have reached the agent. Send it again if you still need it."
  const turnWith = (answer: boolean, promptText = "Also the second file") => ({
    turn_id: "turn-1",
    started_at_ms: now - 60_000,
    completed_at_ms: now,
    lifecycle: "completed",
    user_prompt: { entry_index: 1, entry: { kind: "user_prompt", text: "Initial task" } },
    entries: [
      ...(answer ? [{ entry_index: 2, entry: { kind: "provider_output", text: "The answer", merge_key: "answer" } }] : []),
      { entry_index: 3, entry: { kind: "user_prompt", text: promptText, merge_key: "steering-prompt:steer-1" } },
      { entry_index: 4, entry: { kind: "notice", text: note } },
    ],
  }) as unknown as SessionHistoryOutlineTurn
  for (const [answer, promptText] of [[true, "Also the second file"], [false, "Also check `foo.ts`"]] as const) {
    const html = renderToStaticMarkup(
      <RoomTranscript
        agentId="a1"
        transcript={{ turns: [turnWith(answer, promptText)], blobs: {}, revision: "", paging: false, cursor: null, loadingBlobs: [], blobErrors: {}, error: null }}
        session={{ kernelId: "k1" as never, roomId: "r1" } as never}
      />,
    )
    const message = html.indexOf("Also ")
    assert.ok(message > html.indexOf("Initial task"), "the message is still there")
    assert.ok(html.indexOf(note) > message, "the whole note stands after the message")
    assert.match(html, /class="ap-queue-notice" role="status"><svg class="icon icon-warning"[^>]*>.*<\/svg><p>The turn ended before the agent confirmed this message\. It may not have reached the agent\. Send it again if you still need it\.<\/p><\/div>/, "rendered in ap-queue-notice with warning icon and full text")
    assert.doesNotMatch(html, />Steered</, "unconfirmed steered message must not claim Steered in its heading")
    if (answer) assert.match(html, /ap-final/, "the answer is still the answer")
  }

  // Confirmed steered prompt (no unconfirmed notice after it) keeps its Steered heading; a second unconfirmed one does not.
  const mixedTurn = {
    turn_id: "turn-mixed",
    started_at_ms: now - 60_000,
    completed_at_ms: now,
    lifecycle: "completed",
    user_prompt: { entry_index: 1, entry: { kind: "user_prompt", text: "Initial task" } },
    entries: [
      { entry_index: 2, entry: { kind: "user_prompt", text: "Confirmed steer", merge_key: "steering-prompt:ok" } },
      { entry_index: 3, entry: { kind: "provider_output", text: "Done.", merge_key: "answer" } },
      { entry_index: 4, entry: { kind: "user_prompt", text: "Unconfirmed steer", merge_key: "steering-prompt:lost" } },
      { entry_index: 5, entry: { kind: "notice", text: "Chariox stopped while this message was being sent. It may not have reached the agent. Send it again if the agent does not answer it." } },
    ],
  } as unknown as SessionHistoryOutlineTurn
  const mixedHtml = renderToStaticMarkup(
    <RoomTranscript
      agentId="a1"
      transcript={{ turns: [mixedTurn], blobs: {}, revision: "", paging: false, cursor: null, loadingBlobs: [], blobErrors: {}, error: null }}
      session={{ kernelId: "k1" as never, roomId: "r1" } as never}
    />,
  )
  assert.equal((mixedHtml.match(/>Steered</g) ?? []).length, 1, "only the confirmed steered message shows the Steered heading")
  assert.ok(mixedHtml.indexOf(">Steered<") < mixedHtml.indexOf("Confirmed steer"), "Steered belongs to the confirmed steer")

  // Blobbed unconfirmed steered prompt followed by a notice in the next flow item must also omit "Steered".
  const blobbedTurn = {
    turn_id: "t-blob",
    prompt_id: "p-blob",
    lifecycle: "completed",
    started_at_ms: 1000,
    completed_at_ms: 5000,
    user_prompt: { entry_index: 1, entry: { kind: "user_prompt", text: "Initial task" } },
    blobs: [{ blob_id: "b-steer", kind: "user_prompt", sequence_start: 2, sequence_end: 2, entry_count: 1 }],
    entries: [
      { entry_index: 3, entry: { kind: "notice", text: "Chariox stopped while this message was being sent. It may not have reached the agent. Send it again if the agent does not answer it." } },
    ],
  } as unknown as SessionHistoryOutlineTurn
  const blobbedHtml = renderToStaticMarkup(
    <RoomTranscript
      agentId="a1"
      transcript={{
        turns: [blobbedTurn],
        blobs: {
          "b-steer": {
            blob_id: "b-steer",
            entries: [{ entry_index: 2, entry: { kind: "user_prompt", text: "Blobbed unconfirmed steer", merge_key: "steering-prompt:blob-lost" } }],
          } as never,
        },
        revision: "",
        paging: false,
        cursor: null,
        loadingBlobs: [],
        blobErrors: {},
        error: null,
      }}
      session={{ kernelId: "k1" as never, roomId: "r1" } as never}
    />,
  )
  assert.doesNotMatch(blobbedHtml, />Steered</, "blobbed unconfirmed steered prompt must not show Steered")
  assert.match(blobbedHtml, /Blobbed unconfirmed steer/)

  // Unconfirmed turn-root steered prompt (recovered with no active turn) shows only "sent at", neither "delivered into turn" nor "worked for 0s".
  const rootUnconfirmedTurn = {
    turn_id: "t-root-unconfirmed",
    prompt_id: "p-root-unconfirmed",
    lifecycle: "completed",
    started_at_ms: 1000,
    completed_at_ms: 1000,
    user_prompt: { entry_index: 1, entry: { kind: "user_prompt", text: "Recovered unconfirmed steer", merge_key: "steering-prompt:root-lost" } },
    entries: [
      { entry_index: 2, entry: { kind: "notice", text: "Chariox stopped while this message was being sent. It may not have reached the agent. Send it again if the agent does not answer it." } },
    ],
  } as unknown as SessionHistoryOutlineTurn
  const rootUnconfirmedHtml = renderToStaticMarkup(
    <RoomTranscript
      agentId="a1"
      transcript={{ turns: [rootUnconfirmedTurn], blobs: {}, revision: "", paging: false, cursor: null, loadingBlobs: [], blobErrors: {}, error: null }}
      session={{ kernelId: "k1" as never, roomId: "r1" } as never}
    />,
  )
  assert.doesNotMatch(rootUnconfirmedHtml, />Steered</, "unconfirmed turn-root steer omits Steered")
  assert.doesNotMatch(rootUnconfirmedHtml, /delivered into turn/, "unconfirmed turn-root steer omits delivered into turn")
  assert.doesNotMatch(rootUnconfirmedHtml, /worked for/, "unconfirmed turn-root steer never regresses to worked for 0s")
  assert.match(rootUnconfirmedHtml, /sent at /)

  // Deferred queue notice in SettingRefusalNotice gets the exact same warning-icon + ap-queue-notice metadata look.
  const noopNav = { launch: { subscribe: () => () => {}, get: () => ({}) }, kernels: { subscribe: () => () => {}, get: () => ({ byId: {} }) }, prompts: { configurationSnapshot: () => null } } as never
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  let deferredHtml = ""
  try {
    await act(async () => {
      root.render(<SettingRefusalNotice navigator={noopNav} agent={{ kernelId: "k1" as never, sessionId: "r1", agentId: "a1" }} refusal={{ field: "queue", stays: "deferred" } as never} />)
    })
    deferredHtml = host.innerHTML
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
  }
  assert.match(deferredHtml, /class="ap-info"><div class="ap-queue-notice" role="status" data-queue-deferred="true"><svg class="icon icon-warning"[^>]*>.*<\/svg><p>Queued; it will be delivered after the current step\.<\/p><\/div><\/div>/)

  // Styling contract: right-aligned under the bubble with prompt width cap, --ap-meta size, --muted colour, wrapping in full.
  const noticeRule = paneStyles.match(/\.ap-queue-notice\s*\{[^}]+\}/)?.[0] ?? ""
  assert.match(noticeRule, /max-width:\s*min\(85%,\s*640px\)/, "same width limit as user prompt bubble")
  assert.match(noticeRule, /margin:\s*0 0 6px auto/, "right-aligned under bubble")
  assert.match(noticeRule, /font-size:\s*var\(--ap-meta\)/, "uses --ap-meta size")
  assert.match(noticeRule, /color:\s*var\(--muted\)/, "uses --muted colour")
  assert.doesNotMatch(noticeRule, /white-space:\s*nowrap/, "wraps in full without nowrap truncation")
})
