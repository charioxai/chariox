// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { renderToStaticMarkup } from "react-dom/server"
import { readLiveness, type SessionHistoryOutlineTurn } from "@chariox/terminal-domain"
import { structure } from "@chariox/terminal-os-model"
import { mount } from "./shell-test-support.js"
import { OpenPhoneContext, PaneTurnInfo, TurnClock } from "./pane-turn-info.js"
import { paneStyles } from "./pane-styles.js"
import { ActivityRow, PaneWaitContext } from "./pane-activity.js"
import { RoomTranscript } from "./room-transcript.js"
import { SettingRefusalNotice } from "./setting-refusal.js"

const connected = { state: "ready", protocol: 1041 } as const

test("row 1477: live running tool during an open turn shows inside transcript with elapsed time and NOT below the goal stripe", async t => {
  // The time stands still, so a slow machine cannot make the silence longer than the test says.
  t.mock.timers.enable({ apis: ["Date"], now: Date.now() })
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

test("row 1964: a question about a standing command stays in sight above the conversation", async t => {
  const shell = await mount(t, {
    beforeStart: ({ kernel }) => {
      kernel.openTurn = { id: "turn-open", text: "Wait for the pipe" }
      kernel.interactions = [{ id: "provider-stall-1", related_agent_id: "agent-1", surface: "pane_status", kind: "choice", level: "warning", title: "Command stands still", message: "agent-1 is waiting for a command that has not run for 10 minutes: cat pipe.", requested_at_ms: 1, choices: [{ id: "end_command", label: "End command" }, { id: "keep_waiting", label: "Keep waiting" }] }]
    },
  })
  await act(async () => { shell.kernel.setStatus(connected) })
  await shell.openRoom()

  const pane = shell.doc.querySelector("[data-room-pane='agent-1']")!, question = pane.querySelector("[data-operation-status='provider-stall-1']")!
  assert.ok(question, "the pane asks")
  assert.deepEqual([...question.querySelectorAll("button")].map(button => button.textContent), ["End command", "Keep waiting"])
  assert.ok(!question.closest(".agent-terminal"), "it does not scroll away with the conversation")
  assert.ok(question.compareDocumentPosition(pane.querySelector(".agent-terminal")!) & Node.DOCUMENT_POSITION_FOLLOWING, "it stands above the conversation")
})

test("row 2628: disk waits explain automatic saving until space returns", () => {
  const turn = { turn_id: "open", lifecycle: "open", started_at_ms: Date.now() } as SessionHistoryOutlineTurn
  const liveness = readLiveness({ waiting_on: { kind: "provider", resource: "disk", since_ms: Date.now() } })
  const waiting = renderToStaticMarkup(<TurnClock turn={turn} step="Working" liveness={liveness} />)
  assert.match(waiting, /This computer’s disk is full, so Chariox will keep the answer and save it automatically when space is available/)
  assert.doesNotMatch(waiting, /Working/)
  const fenced = readLiveness({ waiting_on: { kind: "provider", resource: "disk", since_ms: Date.now(), detail: "Saving stopped, so restart Chariox to recover the answer." } })
  const restart = renderToStaticMarkup(<TurnClock turn={turn} step="Working" liveness={fenced} />)
  assert.match(restart, /restart Chariox/)
  assert.doesNotMatch(restart, /automatically/)
  const stopping = renderToStaticMarkup(<TurnClock turn={turn} step="Stopping…" liveness={liveness} />)
  assert.match(stopping, /Stopping…/)
  assert.doesNotMatch(stopping, /disk is full/)
  const next = { ...turn, started_at_ms: Date.now() + 1 }
  assert.equal(renderToStaticMarkup(<TurnClock turn={next} step="Working" liveness={liveness} />), "")
  const resumed = renderToStaticMarkup(<TurnClock turn={turn} step="Working" />)
  assert.doesNotMatch(resumed, /disk is full/)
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
      { entry_index: 4, entry: { kind: "notice", notice_kind: "error", notice_reason: "steer_unconfirmed", text: note } },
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
      { entry_index: 5, entry: { kind: "notice", notice_kind: "error", notice_reason: "steer_unconfirmed", text: "Chariox stopped while this message was being sent. It may not have reached the agent. Send it again if the agent does not answer it." } },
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
      { entry_index: 3, entry: { kind: "notice", notice_kind: "error", notice_reason: "steer_unconfirmed", text: "Chariox stopped while this message was being sent. It may not have reached the agent. Send it again if the agent does not answer it." } },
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
      { entry_index: 2, entry: { kind: "notice", notice_kind: "error", notice_reason: "steer_unconfirmed", text: "Chariox stopped while this message was being sent. It may not have reached the agent. Send it again if the agent does not answer it." } },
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
  const tokens = structure as Record<string, string>
  const resolveStructure = (value: string) => value
    .replace(/var\(--([a-z0-9-]+)\)/g, (_, name: string) => {
      assert.ok(name in tokens, `expected structural token --${name}`)
      return tokens[name]!
    })
    .replace(/calc\(\s*([0-9.]+)px\s*\*\s*([0-9.]+)\s*\)/g, (_, px: string, mult: string) => `${Number(px) * Number(mult)}px`)
  const noticeRule = paneStyles.match(/\.ap-queue-notice\s*\{[^}]+\}/)?.[0] ?? ""
  const promptRule = paneStyles.match(/\.terminal-os \.ap-turn \.pane-transcript-prompt\s*\{[^}]+\}/)?.[0] ?? ""
  const noticeWidth = noticeRule.match(/max-width:\s*([^;]+);/)?.[1]?.trim() ?? ""
  const promptWidth = promptRule.match(/max-width:\s*([^;]+);/)?.[1]?.trim() ?? ""
  const noticeMargin = noticeRule.match(/margin:\s*([^;]+);/)?.[1]?.trim() ?? ""
  assert.equal(resolveStructure(noticeWidth), "min(85%, 640px)", "same width limit as user prompt bubble")
  assert.equal(resolveStructure(noticeWidth), resolveStructure(promptWidth), "matches user prompt bubble width cap")
  assert.equal(resolveStructure(noticeMargin), "0 0 6px auto", "right-aligned under bubble")
  assert.match(noticeRule, /font-size:\s*var\(--ap-meta\)/, "uses --ap-meta size")
  assert.match(noticeRule, /color:\s*var\(--muted\)/, "uses --muted colour")
  assert.doesNotMatch(noticeRule, /white-space:\s*nowrap/, "wraps in full without nowrap truncation")
})

test("row 1727 / row 2950: usage resume stays hidden (never rendered as a person message or 'Usage is back, work goes on') while keeping the resumed reply", () => {
  const now = Date.now()
  const makeUsageResumeTurn = (text: string, systemPrompt: boolean) => ({
    turn_id: "usage-resume-a1-1",
    prompt_id: "usage-resume-a1-1",
    system_prompt: systemPrompt,
    started_at_ms: now - 5_000,
    completed_at_ms: now - 1_000,
    lifecycle: "completed",
    user_prompt: { entry_index: 10, entry: { kind: "user_prompt", text } },
    summary: { entry_index: 11, entry: { kind: "provider_output", text: "Resumed and finished the remaining step." } },
    entries: [],
  }) as unknown as SessionHistoryOutlineTurn

  for (const [label, turn] of [
    ["kernel-projected outline", makeUsageResumeTurn("Usage is back, work goes on", true)],
    ["raw legacy/live usage resume text", makeUsageResumeTurn("[Chariox usage resume] The provider usage limit has reset. Continue the work you were doing when it stopped. Do not repeat completed work.", false)],
  ] as const) {
    const html = renderToStaticMarkup(
      <RoomTranscript
        agentId="a1"
        transcript={{ turns: [turn], blobs: {}, revision: "", paging: false, cursor: null, loadingBlobs: [], blobErrors: {}, error: null }}
        session={{ kernelId: "k1" as never, roomId: "r1" } as never}
      />,
    )
    assert.doesNotMatch(html, /data-usage-resume-line/, `${label}: does not render usage-resume line`)
    assert.doesNotMatch(html, /Usage is back, work goes on/, `${label}: stays hidden so work simply goes on`)
    assert.doesNotMatch(html, /freeform-user-prompt/, `${label}: must never render a user prompt bubble`)
    assert.doesNotMatch(html, /Chariox usage resume/, `${label}: must never leak internal resume text`)
    assert.doesNotMatch(html, /System<\/strong> prompt:/, `${label}: must not render a heavy System prompt box`)
    assert.match(html, /Resumed and finished the remaining step\./, `${label}: keeps the agent's resumed reply visible`)
  }
})

test("a request of an HTTP trigger that reaches the agent during its turn reads as normal text, also with code in it", () => {
  const now = Date.now()
  const framed = (request: string) => `Answer guests.\n\n<chariox-trigger-input kind="http">\n${JSON.stringify({ http: { body_base64: "e30=" }, input: { prompt: request } }).replaceAll("<", "\\u003c")}\n</chariox-trigger-input>`
  const show = (request: string, origin: string) => renderToStaticMarkup(<RoomTranscript
    agentId="a1"
    transcript={{ turns: [{
      turn_id: "turn-1", started_at_ms: now - 60_000, lifecycle: "open",
      user_prompt: { entry_index: 1, entry: { kind: "user_prompt", text: "Initial task" } },
      entries: [{ entry_index: 2, entry: { kind: "user_prompt", text: framed(request), prompt_origin: origin, merge_key: "steering-prompt:steer-1" } }],
    } as unknown as SessionHistoryOutlineTurn], blobs: {}, revision: "", paging: false, cursor: null, loadingBlobs: [], blobErrors: {}, error: null }}
    session={{ kernelId: "k1" as never, roomId: "r1" } as never}
  />)
  for (const request of ["A room for two", "Run `npm test` please", "What does <workflow-level-prompt> mean?"]) {
    const html = show(request, "http")
    assert.doesNotMatch(html, /chariox-trigger-input|body_base64|e30=/, request)
    assert.ok(html.includes("HTTP trigger") && html.includes("Steered") && html.includes("Answer guests."), "where it comes from and that it was steered")
  }
  assert.match(show("A room for two", "chariox"), /chariox-trigger-input/, "a person who typed the same words keeps them")
})

test("an open turn says under the prompt that another machine has not confirmed it, until the agent's output follows", () => {
  const now = Date.now()
  const notes = [
    "The other machine has not confirmed this message yet. Chariox keeps asking it and will not send the message twice. If that machine is off or not connected, start it again. To end this turn without its answer, press Stop.",
    "The connection to the other machine was replaced before that machine confirmed this message. Chariox does not send the message again, because the agent may already be working on it. To end this turn, press Stop. Then check what the agent has done before you send the message again.",
    "The other machine has this message, but this machine could not save that yet. Chariox keeps trying and will not send the message twice. To end this turn now, press Stop.",
  ]
  const shown = (note: string, lifecycle: "open" | "failed", answer: boolean) => renderToStaticMarkup(
    <RoomTranscript
      agentId="a1"
      transcript={{ turns: [{
        turn_id: "turn-1",
        started_at_ms: now - 60_000,
        ...(lifecycle === "open" ? {} : { completed_at_ms: now }),
        lifecycle,
        user_prompt: { entry_index: 1, entry: { kind: "user_prompt", text: "Check the build" } },
        entries: [
          { entry_index: 2, entry: { kind: "notice", notice_kind: "status", text: "Helper: Worker connection uncertain. The kernel is checking for reconnection." } },
          { entry_index: 3, entry: { kind: "notice", notice_kind: "error", notice_reason: "prompt_unconfirmed", text: note } },
          ...(answer ? [{ entry_index: 6, entry: { kind: "provider_output", text: "The answer", merge_key: "answer" } }] : []),
        ],
        // The kernel reports the same sentence as an error each time it asks again; the page folds those away.
        blobs: [{ blob_id: "history:4:5", revision: "1", kind: "provider_error", title: "error", summary: note, sequence_start: 4, sequence_end: 5, entry_count: 2, total_chars: 400, timestamp_ms: now }],
      } as unknown as SessionHistoryOutlineTurn], blobs: {}, revision: "", paging: false, cursor: null, loadingBlobs: [], blobErrors: {}, error: null }}
      session={{ kernelId: "k1" as never, roomId: "r1" } as never}
    />,
  )
  for (const note of notes) {
    const waiting = shown(note, "open", false)
    assert.ok(waiting.indexOf(note) > waiting.indexOf("Check the build"), "the whole note stands under the prompt")
    assert.equal(waiting.split(note).length, 2, "the note stands there once")
    assert.ok(!shown(note, "open", true).includes(note), "the agent's output says that the message arrived")
    assert.ok(!shown(note, "failed", false).includes(note), "a turn that ended no longer waits for it")
  }
})

test("Row 1643 / Row 2950: settings-change notices stay hidden in conversation while user prompt words stay as written", () => {
  const change = (entry_index: number, value: string) => ({ entry_index, entry: { kind: "notice", notice_kind: "internal", text: `Permission changed to ${value} by you.` } })
  const turn = {
    turn_id: "turn-1", started_at_ms: Date.now() - 60_000, lifecycle: "completed",
    user_prompt: { entry_index: 2, entry: { kind: "user_prompt", text: "Leave my word yolo alone" } },
    entries: [change(3, "required")],
  } as unknown as SessionHistoryOutlineTurn
  const html = renderToStaticMarkup(
    <RoomTranscript
      agentId="a1"
      transcript={{ turns: [turn], notices: [change(1, "yolo")], blobs: {}, revision: "", paging: false, cursor: null, loadingBlobs: [], blobErrors: {}, error: null } as never}
      session={{ kernelId: "k1" as never, roomId: "r1" } as never}
    />,
  )
  assert.doesNotMatch(html, /Permission changed/)
  assert.doesNotMatch(html, /changed to (yolo|required)/)
  assert.match(html, /Leave my word yolo alone/, "what a person wrote stays as written")
})

test("Row 2175 / Row 2950: lost-context error notices render in the conversation while status/internal notices stay hidden", () => {
  const notice = (entry_index: number, text: string, notice_kind: "status" | "error" | "internal" = "status") => ({ entry_index, entry: { kind: "notice", text, notice_kind } })
  const turn = {
    turn_id: "turn-2175", started_at_ms: Date.now() - 60_000, lifecycle: "completed",
    user_prompt: { entry_index: 3, entry: { kind: "user_prompt", text: "Continue the work" } },
    entries: [
      notice(4, "Agent worker's time limit ends in about 5 minutes.", "status"),
      notice(5, "Claude compaction failed. The next turn will start a new session with the protected conversation handoff.", "error"),
      notice(6, "Attachment `att-1` queued prompt `p1` for agent `a1`.", "internal"),
      notice(7, "Agent inbox: event 9 from parent (message)", "internal"),
    ],
  } as unknown as SessionHistoryOutlineTurn
  const html = renderToStaticMarkup(
    <RoomTranscript
      agentId="a1"
      transcript={{
        turns: [turn],
        notices: [
          notice(1, "Instructions changed by you.", "status"),
          notice(2, "Storage on this machine is full. New messages are not saved until you free space.", "error"),
        ],
        blobs: {}, revision: "", paging: false, cursor: null, loadingBlobs: [], blobErrors: {}, error: null,
      } as never}
      session={{ kernelId: "k1" as never, roomId: "r1" } as never}
    />,
  )
  assert.match(html, /data-room-notices[^]*Storage on this machine is full\./)
  assert.match(html, /Claude compaction failed\./)
  assert.doesNotMatch(html, /Instructions changed by you\./)
  assert.doesNotMatch(html, /time limit ends in about 5 minutes\./)
  assert.doesNotMatch(html, /Attachment `att-1` queued prompt/)
  assert.doesNotMatch(html, /Agent inbox: event 9/)
})

test("row 1509: failed unresponsive turn explains why in plain words and clears running tool indicators at once", () => {
  const now = Date.now()
  const failedTurn = {
    turn_id: "turn-hung",
    started_at_ms: now - 45_000,
    completed_at_ms: now,
    lifecycle: "failed",
    outcome: {
      kind: "stream_ended",
      retryable: true,
      reason: "OpenCode stopped responding, so Chariox stopped this reply.",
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
  assert.doesNotMatch(html, /again/, "the kernel may be sending the message again itself: the card does not ask for it")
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

test("row 2468: agent pane keeps a live working clock in the transcript while continuing across a tool reload between turns", async t => {
  t.mock.timers.enable({ apis: ["Date"], now: Date.now() })
  const since = Date.now() - 4_000
  const shell = await mount(t, {
    beforeStart: ({ kernel }) => {
      kernel.working = true
      kernel.openTurn = null
      kernel.agentLiveness = {
        last_activity_at_ms: since,
        waiting_on: { kind: "provider", detail: "Continuing", since_ms: since },
      }
    },
  })
  await act(async () => { shell.kernel.setStatus(connected) })
  await shell.openRoom()

  const pane = shell.doc.querySelector("[data-room-pane='agent-1']")!
  assert.ok(pane, "agent pane is mounted")
  const continuing = pane.querySelector("[data-continuing-indicator]")
  assert.ok(continuing, "working agent between settled turns must show continuing indicator in transcript")
  assert.match(continuing.textContent ?? "", /Working/, "continuing indicator shows Working")
  assert.match(continuing.textContent ?? "", /4s/, "continuing indicator shows elapsed reload time")
})

test("v0.1.3 failed turn: error stands once in the red box without a duplicate status stopped row", () => {
  const renderFailed = (outcome: Record<string, unknown>, notices: readonly { text: string; kind?: "status" | "error" | "internal" }[]) => {
    const turn = {
      turn_id: "turn-failed-1",
      started_at_ms: 1_000,
      completed_at_ms: 2_000,
      lifecycle: "failed",
      outcome,
      user_prompt: { entry_index: 1, entry: { kind: "user_prompt", text: "Inspect the layout." } },
      entries: notices.map((notice, index) => ({
        entry_index: index + 2,
        entry: { kind: "notice", agent_id: "a1", text: notice.text, ...(notice.kind ? { notice_kind: notice.kind } : {}) },
      })),
    } as unknown as SessionHistoryOutlineTurn
    return renderToStaticMarkup(
      <RoomTranscript
        agentId="a1"
        transcript={{ turns: [turn], blobs: {}, revision: "", paging: false, cursor: null, loadingBlobs: [], blobErrors: {}, error: null }}
        session={{ kernelId: "k1" as never, roomId: "r1" } as never}
      />,
    )
  }

  const streamEndedHtml = renderFailed(
    { kind: "stream_ended", reason: "The provider stopped responding, so Chariox stopped this reply.", retryable: true },
    [
      { text: "tour-agent stopped: The provider stopped responding, so Chariox stopped this reply. Send the request again.", kind: "status" },
      { text: "Permission changed to Full access.", kind: "status" },
      { text: "Live voice stopped: The phone's voice took over.", kind: "error" },
    ],
  )
  assert.equal((streamEndedHtml.match(/class="ap-error-final"/g) ?? []).length, 2, "failed turn card and unrelated error notice share the same card shape")
  assert.equal(
    (streamEndedHtml.match(/The provider stopped responding, so Chariox stopped this reply\./g) ?? []).length,
    1,
    "error reason appears once (in the red box only), not repeated in a status row above it",
  )
  assert.doesNotMatch(streamEndedHtml, /tour-agent stopped:/, "duplicate stopped status row is suppressed")
  assert.doesNotMatch(streamEndedHtml, /Permission changed to Full access\./, "status-only settings notices stay hidden")
  assert.match(streamEndedHtml, /Live voice stopped: The phone&#x27;s voice took over\.|Live voice stopped: The phone&#39;s voice took over\.|Live voice stopped: The phone's voice took over\./, "unrelated error notices stay visible")

  const usageLimitHtml = renderFailed(
    { kind: "usage_limit", reason: "Claude reached its usage limit. Try again after 12:00.", retryable: false },
    [{ text: "tour-agent stopped: Claude reached its usage limit.", kind: "status" }],
  )
  assert.equal((usageLimitHtml.match(/class="ap-error-final"/g) ?? []).length, 1, "usage-limit red box renders once")
  assert.doesNotMatch(usageLimitHtml, /tour-agent stopped:/, "duplicate usage-limit stopped status row is suppressed")
})

test("Row 2589 / Row 2950: mid-turn model switch status notices stay hidden in conversation", () => {
  const notice = { entry_index: 3, entry: { kind: "notice", notice_kind: "internal", text: "Model changes to opencode/mimo-v2.6-flash-free by you when this turn ends." } }
  const turn = {
    turn_id: "turn-1", started_at_ms: Date.now() - 60_000, lifecycle: "open",
    user_prompt: { entry_index: 2, entry: { kind: "user_prompt", text: "OPEN_TODO: Open an app for me." } },
    entries: [notice],
  } as unknown as SessionHistoryOutlineTurn
  const html = renderToStaticMarkup(
    <RoomTranscript
      agentId="a1"
      transcript={{ turns: [turn], notices: [], blobs: {}, revision: "", paging: false, cursor: null, loadingBlobs: [], blobErrors: {}, error: null } as never}
      session={{ kernelId: "k1" as never, roomId: "r1" } as never}
    />,
  )
  assert.doesNotMatch(html, /Model changes to/)
  assert.doesNotMatch(html, /opencode\/mimo-v2\.6-flash-free/)
  assert.doesNotMatch(html, /by you/)

  const catalogHtml = renderToStaticMarkup(
    <RoomTranscript
      agentId="a1"
      catalog={{ connected: ["opencode"], default: {}, all: [{ id: "opencode", name: "OpenCode Zen", models: { "customx-v1": { id: "customx-v1", name: "CustomX V1", status: "active", variants: {} } } }] }}
      transcript={{
        turns: [{
          ...turn,
          entries: [{ entry_index: 3, entry: { kind: "notice", notice_kind: "status", text: "Model changes to opencode/customx-v1 by you when this turn ends." } }],
        }],
        notices: [], blobs: {}, revision: "", paging: false, cursor: null, loadingBlobs: [], blobErrors: {}, error: null,
      } as never}
      session={{ kernelId: "k1" as never, roomId: "r1" } as never}
    />,
  )
  assert.doesNotMatch(catalogHtml, /Model changes to/)
  assert.doesNotMatch(catalogHtml, /opencode\/customx-v1/)
})
