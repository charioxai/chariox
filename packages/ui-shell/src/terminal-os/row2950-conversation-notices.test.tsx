// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { renderToStaticMarkup } from "react-dom/server"
import { JSDOM } from "jsdom"
import { createStore, usageLimitWording, type AgentRef, type Navigator, type RoomBanner, type RoomSession, type RoomUsageLimit, type SessionHistoryOutlineTurn } from "@chariox/terminal-domain"
import { RoomTranscript } from "./room-transcript.js"
import { RoomWork } from "./room-work.js"
import { SettingRefusalNotice } from "./setting-refusal.js"
import { UsageLimitStripe } from "./usage-limit-stripe.js"
import { paneStyles } from "./pane-styles.js"
import { terminalRuntimeNoticeShouldRenderInAgentPane } from "../terminal-runtime-notice.js"

const FIVE_STATUS_LINES = [
  "Agent inbox: event 42 delivery uncertain; reconcile before any retry",
  "Wake 'build-check' fired (due 2026-12-28T12:51:00Z)",
  "Wake 'poll-status' fired (due 2026-12-28T12:52:00Z)",
  "Wake alert: watched process is lost/unsettled after bounded retries; survivors may still be running and require operator cleanup",
  "Wake alert: watched process 'cargo' is lost/unsettled; survivors may still be running and require operator cleanup",
] as const

test("row 2950: RoomTranscript and history projection hide the owner's 5 lines, unknown kinds and missing kinds (new and stored) while showing real error and usage-over in local time", () => {
  const stamp = Date.UTC(2026, 11, 28, 12, 30, 0)
  const storedNotice = (entry_index: number, text: string, notice_kind?: unknown, extra: Record<string, unknown> = {}) => ({
    entry_index,
    entry: {
      kind: "notice",
      text,
      timestamp_ms: stamp,
      ...(notice_kind !== undefined ? { notice_kind } : {}),
      ...extra,
    },
  })

  // Missing and unknown kinds must never default to "status" or render.
  assert.equal(terminalRuntimeNoticeShouldRenderInAgentPane(FIVE_STATUS_LINES[0], "status"), false)
  assert.equal(terminalRuntimeNoticeShouldRenderInAgentPane(FIVE_STATUS_LINES[1]), false)
  assert.equal(terminalRuntimeNoticeShouldRenderInAgentPane("Future kind", "future_kind" as never), false)
  assert.equal(terminalRuntimeNoticeShouldRenderInAgentPane("Could not send your message.", "error"), true)

  // Missing, unknown, and target-side internal deadline notices stay hidden in RoomTranscript;
  // sender-side deadline refusal emitted as error stays visible inline in an open turn.
  const openSenderHtml = renderToStaticMarkup(
    <RoomTranscript
      agentId="a1"
      transcript={{
        turns: [{
          turn_id: "turn-deadline-open",
          started_at_ms: stamp,
          lifecycle: "open",
          user_prompt: null,
          entries: [
            storedNotice(1, FIVE_STATUS_LINES[0]),
            storedNotice(2, "Unknown notice kind", "future_kind"),
            storedNotice(3, "Agent worker's time limit ended at 2026-12-28 12:30:00 UTC.", "internal", { notice_reason: "agent_deadline_reached" }),
            storedNotice(4, "The target’s available time ended. Start another agent to continue.", "error", { notice_reason: "agent_deadline_reached" }),
          ],
        } as unknown as SessionHistoryOutlineTurn],
        blobs: {}, revision: "", paging: false, cursor: null, loadingBlobs: [], blobErrors: {}, error: null,
      } as never}
      session={{ kernelId: "k1" as never, roomId: "r1" } as never}
    />,
  )
  assert.doesNotMatch(openSenderHtml, /Agent inbox: event 42 delivery/, "missing notice_kind in stored history must be hidden")
  assert.doesNotMatch(openSenderHtml, /Unknown notice kind/, "unknown notice_kind must be hidden")
  assert.doesNotMatch(openSenderHtml, /time limit ended/, "deadline ended notice must obey the one rule when its card stands there")
  assert.match(openSenderHtml, /class="ap-queue-notice"[^>]*>.*The target’s available time ended\. Start another agent to continue\./)
  assert.doesNotMatch(openSenderHtml, /ap-error-final/, "in-turn sender deadline refusal must not render as a fatal turn-ending error")
  assert.doesNotMatch(openSenderHtml, />Writing</, "in-turn sender deadline refusal must not flip the open turn clock to Writing")

  const turnEntries = [
    storedNotice(10, FIVE_STATUS_LINES[0], "status"),
    storedNotice(11, FIVE_STATUS_LINES[1], "status"),
    storedNotice(12, FIVE_STATUS_LINES[2], "status"),
    storedNotice(13, FIVE_STATUS_LINES[3], "status"),
    storedNotice(14, FIVE_STATUS_LINES[4]),
    storedNotice(15, "Chariox trusted /work/repo for Claude Code.", "status"),
    storedNotice(16, "Kernel: your turn ended with `grep -rln` still running; you show as waiting on it.", "status"),
    storedNotice(17, "Future notice", "unknown_kind"),
    storedNotice(18, "Could not send your message: connection timed out.", "error"),
    storedNotice(19, "Usage limit reached on Work. Resumes at 12:51 UTC.", "error"),
  ]
  const snapshotBefore = JSON.stringify(turnEntries)

  const html = renderToStaticMarkup(
    <RoomTranscript
      agentId="a1"
      transcript={{
        turns: [{
          turn_id: "turn-2950",
          started_at_ms: stamp,
          lifecycle: "completed",
          user_prompt: { entry_index: 9, entry: { kind: "user_prompt", text: "Run the checks" } },
          entries: turnEntries,
        } as unknown as SessionHistoryOutlineTurn],
        notices: [
          storedNotice(1, FIVE_STATUS_LINES[1], "status"),
          storedNotice(2, "Unknown leading notice", "future_kind"),
          storedNotice(3, "Storage on this machine is full. New messages are not saved until you free space.", "error"),
        ],
        blobs: {}, revision: "", paging: false, cursor: null, loadingBlobs: [], blobErrors: {}, error: null,
      } as never}
      session={{ kernelId: "k1" as never, roomId: "r1" } as never}
    />,
  )

  for (const hidden of FIVE_STATUS_LINES) {
    assert.doesNotMatch(html, new RegExp(hidden.slice(0, 28).replace(/[.*+?^${}()|[\]\\]/g, "\\$&")), `hidden line must not render: ${hidden}`)
  }
  assert.doesNotMatch(html, /Chariox trusted/)
  assert.doesNotMatch(html, /your turn ended with/)
  assert.doesNotMatch(html, /Future notice/)
  assert.doesNotMatch(html, /Unknown leading notice/)
  assert.match(html, /Could not send your message: connection timed out\./)
  assert.match(html, /Storage on this machine is full\./)
  assert.match(html, /Usage limit reached on Work\. Resumes at /)
  assert.doesNotMatch(html, /\bUTC\b/, "shown usage-over notice must use local time, not UTC")

  // Stored history objects were never modified.
  assert.equal(JSON.stringify(turnEntries), snapshotBefore)
})

test("row 2950: 'Usage is back, work goes on' stays hidden (work simply goes on)", () => {
  const now = Date.UTC(2026, 11, 28, 12, 51, 0)
  const stillLimitedTurn = {
    turn_id: "usage-resume-a1-1",
    prompt_id: "usage-resume-a1-1",
    system_prompt: true,
    started_at_ms: now,
    completed_at_ms: now + 2_000,
    lifecycle: "failed",
    outcome: { kind: "usage_limit", retryable: true, reason: "Still limited on Work." },
    user_prompt: { entry_index: 20, entry: { kind: "user_prompt", text: "Usage is back, work goes on" } },
    entries: [],
  } as unknown as SessionHistoryOutlineTurn

  const openWithoutAnswerTurn = {
    turn_id: "usage-resume-a1-2",
    prompt_id: "usage-resume-a1-2",
    system_prompt: true,
    started_at_ms: now + 60_000,
    completed_at_ms: null,
    lifecycle: "open",
    user_prompt: { entry_index: 22, entry: { kind: "user_prompt", text: "Usage is back, work goes on" } },
    entries: [],
  } as unknown as SessionHistoryOutlineTurn

  const answeredTurn = {
    turn_id: "usage-resume-a1-3",
    prompt_id: "usage-resume-a1-3",
    system_prompt: true,
    started_at_ms: now + 120_000,
    completed_at_ms: now + 125_000,
    lifecycle: "completed",
    user_prompt: { entry_index: 23, entry: { kind: "user_prompt", text: "Usage is back, work goes on" } },
    summary: { entry_index: 24, entry: { kind: "provider_output", text: "Back online and continuing." } },
    entries: [],
  } as unknown as SessionHistoryOutlineTurn

  const limitedHtml = renderToStaticMarkup(
    <RoomTranscript
      agentId="a1"
      transcript={{ turns: [stillLimitedTurn], blobs: {}, revision: "", paging: false, cursor: null, loadingBlobs: [], blobErrors: {}, error: null }}
      session={{ kernelId: "k1" as never, roomId: "r1" } as never}
    />,
  )
  assert.doesNotMatch(limitedHtml, /Usage is back, work goes on/, "must never appear above 'Still limited'")

  const openHtml = renderToStaticMarkup(
    <RoomTranscript
      agentId="a1"
      transcript={{ turns: [openWithoutAnswerTurn], blobs: {}, revision: "", paging: false, cursor: null, loadingBlobs: [], blobErrors: {}, error: null }}
      session={{ kernelId: "k1" as never, roomId: "r1" } as never}
    />,
  )
  assert.doesNotMatch(openHtml, /Usage is back, work goes on/, "must stay hidden while open")

  const answeredHtml = renderToStaticMarkup(
    <RoomTranscript
      agentId="a1"
      transcript={{ turns: [answeredTurn], blobs: {}, revision: "", paging: false, cursor: null, loadingBlobs: [], blobErrors: {}, error: null }}
      session={{ kernelId: "k1" as never, roomId: "r1" } as never}
    />,
  )
  assert.doesNotMatch(answeredHtml, /Usage is back, work goes on/, "must stay hidden — work simply goes on")
  assert.match(answeredHtml, /Back online and continuing\./)
})

test("row 2979: empty usage-resume user_prompt from session_outline renders no orphan PaneTurnInfo while keeping the reply", () => {
  const now = Date.UTC(2026, 11, 28, 12, 51, 0)
  const emptyPromptAnsweredTurn = {
    turn_id: "usage-resume-a1-empty",
    prompt_id: "usage-resume-a1-empty",
    system_prompt: true,
    started_at_ms: now + 120_000,
    completed_at_ms: now + 125_000,
    lifecycle: "completed",
    user_prompt: { entry_index: 23, entry: { kind: "user_prompt", text: "" } },
    summary: { entry_index: 24, entry: { kind: "provider_output", text: "Back online and continuing." } },
    entries: [],
  } as unknown as SessionHistoryOutlineTurn

  const html = renderToStaticMarkup(
    <RoomTranscript
      agentId="a1"
      transcript={{ turns: [emptyPromptAnsweredTurn], blobs: {}, revision: "", paging: false, cursor: null, loadingBlobs: [], blobErrors: {}, error: null }}
      session={{ kernelId: "k1" as never, roomId: "r1" } as never}
    />,
  )
  assert.doesNotMatch(html, /class="ap-info"/, "must not render an orphan PaneTurnInfo above a usage-resume reply")
  assert.doesNotMatch(html, /sent at/i, "must not render an orphan 'sent at' timestamp line")
  assert.doesNotMatch(html, /Usage is back, work goes on/, "must never show the removed resume banner")
  assert.match(html, /Back online and continuing\./, "resumed reply stays visible")
})

test("row 2950: paused usage-limit stripe uses plain words ('Paused' / 'sub-2398 is paused') with no 'agent resume' command", async t => {
  const paused: RoomUsageLimit = {
    promptId: "p1",
    provider: "codex",
    accountProfile: "work",
    accountLabel: "Work",
    resumesAtMs: null,
    decision: { state: "declined" },
  }
  assert.equal(usageLimitWording(paused, () => "14:05"), "Paused")
  assert.doesNotMatch(usageLimitWording(paused, () => "14:05"), /agent resume|left paused/i)

  const dom = new JSDOM('<!doctype html><main class="terminal-os"><div id="app"></div></main>')
  Object.assign(globalThis, { window: dom.window, document: dom.window.document, IS_REACT_ACT_ENVIRONMENT: true })
  const root = createRoot(dom.window.document.getElementById("app")!)
  t.after(async () => { await act(async () => root.unmount()); dom.window.close() })

  const navigator = { launch: createStore({ byKernel: {} }), warmLaunch: () => {} } as unknown as Navigator
  const session = {} as RoomSession
  const agent = { kernelId: "k1", sessionId: "r1", agentId: "sub-2398" } as AgentRef

  await act(async () => root.render(<UsageLimitStripe navigator={navigator} session={session} agent={agent} model="gpt-5" limit={paused} />))
  const ownText = dom.window.document.querySelector(".work-copy")!.textContent
  const ownHtml = dom.window.document.getElementById("app")!.innerHTML
  assert.equal(ownText, "Paused")
  assert.match(ownHtml, />Resume</)
  assert.doesNotMatch(ownHtml, /agent resume|left paused/i)

  await act(async () => root.render(<UsageLimitStripe navigator={navigator} session={session} agent={agent} model="gpt-5" limit={paused} askedBy="sub-2398" />))
  const subText = dom.window.document.querySelector(".work-copy")!.textContent
  const subHtml = dom.window.document.getElementById("app")!.innerHTML
  assert.equal(subText, "sub-2398 is paused")
  assert.match(subHtml, />Resume</)
  assert.doesNotMatch(subHtml, /agent resume|left paused/i)
})

test("row 2950: consecutive usage_limit turns keep only the newest calm card in local time and hide the older card", () => {
  const prevTz = process.env.TZ
  process.env.TZ = "Europe/Madrid"
  try {
    const t1 = Date.UTC(2026, 11, 28, 12, 30, 0)
    const t2 = Date.UTC(2026, 11, 28, 12, 51, 0)
    const t3 = Date.UTC(2026, 11, 28, 13, 21, 0)
    const turns: SessionHistoryOutlineTurn[] = [
      {
        turn_id: "t-usage-1",
        prompt_id: "p-usage-1",
        started_at_ms: t1,
        completed_at_ms: t1 + 5_000,
        lifecycle: "failed",
        outcome: { kind: "usage_limit", retryable: true, reason: "Usage is over on Work. Goes on at 12:51 UTC." },
        user_prompt: { entry_index: 1, entry: { kind: "user_prompt", text: "Run checks" } },
        entries: [
          { entry_index: 2, entry: { kind: "provider_output", text: "Started checks." } },
          { entry_index: 3, entry: { kind: "notice", notice_kind: "internal", timestamp_ms: t1 + 4_500, text: "Usage limit reached on Work. Resumes at 12:51 UTC." } },
        ],
      },
      {
        turn_id: "usage-resume-a1-1",
        prompt_id: "usage-resume-a1-1",
        system_prompt: true,
        started_at_ms: t2,
        completed_at_ms: t2 + 2_000,
        lifecycle: "failed",
        outcome: { kind: "usage_limit", retryable: true, reason: "Usage is over on Work. Goes on at 13:21 UTC." },
        user_prompt: { entry_index: 10, entry: { kind: "user_prompt", text: "Usage is back, work goes on" } },
        entries: [],
      },
      {
        turn_id: "usage-resume-a1-2",
        prompt_id: "usage-resume-a1-2",
        system_prompt: true,
        started_at_ms: t3,
        completed_at_ms: t3 + 8_000,
        lifecycle: "completed",
        user_prompt: { entry_index: 20, entry: { kind: "user_prompt", text: "Usage is back, work goes on" } },
        summary: { entry_index: 21, entry: { kind: "provider_output", text: "All checks green." } },
        entries: [],
      },
    ] as unknown as SessionHistoryOutlineTurn[]

    // While still stopped on the second usage limit (before Turn 3 answers), only the newest calm card stays.
    const stillStoppedHtml = renderToStaticMarkup(
      <RoomTranscript
        agentId="a1"
        transcript={{ turns: turns.slice(0, 2), blobs: {}, revision: "", paging: false, cursor: null, loadingBlobs: [], blobErrors: {}, error: null }}
        session={{ kernelId: "k1" as never, roomId: "r1" } as never}
      />,
    )
    assert.equal((stillStoppedHtml.match(/class="ap-error-final"/g) ?? []).length, 1, "only the newest usage card stays while stopped")
    assert.match(stillStoppedHtml, /Usage is over on Work\. Goes on at 14:21\./, "newest usage card shows local time")
    assert.doesNotMatch(stillStoppedHtml, /13:51/, "older usage card is hidden")
    assert.doesNotMatch(stillStoppedHtml, /\bUTC\b/, "no UTC leaks")
    assert.doesNotMatch(stillStoppedHtml, /Usage limit reached on Work/, "internal usage notice stays hidden")
    assert.doesNotMatch(stillStoppedHtml, /Usage is back, work goes on/, "no resume banner")

    // Once Turn 3 resumes and answers, the superseded usage card disappears too.
    const html = renderToStaticMarkup(
      <RoomTranscript
        agentId="a1"
        transcript={{ turns, blobs: {}, revision: "", paging: false, cursor: null, loadingBlobs: [], blobErrors: {}, error: null }}
        session={{ kernelId: "k1" as never, roomId: "r1" } as never}
      />,
    )
    assert.equal((html.match(/class="ap-error-final"/g) ?? []).length, 0, "once work went on and answered, no stale usage card remains")
    assert.doesNotMatch(html, /Usage is over on Work|13:51|14:21|Usage is back, work goes on/, "no stale usage card or resume banner after answer")
    assert.match(html, /All checks green\./, "normal answer stands cleanly")
  } finally {
    if (prevTz === undefined) delete process.env.TZ
    else process.env.TZ = prevTz
  }
})

test("row 2950: error notice + failed turn card never duplicate (exact same words, nearly the same words, and real error alone share one card shape)", () => {
  const now = Date.UTC(2026, 11, 28, 12, 30, 0)
  const renderTurn = (turn: SessionHistoryOutlineTurn) => renderToStaticMarkup(
    <RoomTranscript
      agentId="a1"
      transcript={{ turns: [turn], blobs: {}, revision: "", paging: false, cursor: null, loadingBlobs: [], blobErrors: {}, error: null }}
      session={{ kernelId: "k1" as never, roomId: "r1" } as never}
    />,
  )

  // 1. Notice + failed turn card with the exact same words -> shown ONCE.
  const exactHtml = renderTurn({
    turn_id: "t-exact",
    prompt_id: "p-exact",
    started_at_ms: now,
    completed_at_ms: now + 1_000,
    lifecycle: "failed",
    outcome: { kind: "network", retryable: true, reason: "Connection reset by peer." },
    user_prompt: { entry_index: 1, entry: { kind: "user_prompt", text: "Check status" } },
    entries: [
      { entry_index: 2, entry: { kind: "notice", notice_kind: "error", timestamp_ms: now + 900, text: "Connection reset by peer." } },
    ],
  } as unknown as SessionHistoryOutlineTurn)
  assert.equal((exactHtml.match(/class="ap-error-final"/g) ?? []).length, 1, "exact-same notice + card renders once")
  assert.equal((exactHtml.match(/Connection reset by peer/g) ?? []).length, 1, "exact words appear once")
  assert.doesNotMatch(exactHtml, /pane-transcript-progress/, "no second look")

  // 2. Notice + failed turn card with same failure after leading prefix -> shown ONCE.
  const nearHtml = renderTurn({
    turn_id: "t-near",
    prompt_id: "p-near",
    started_at_ms: now,
    completed_at_ms: now + 1_000,
    lifecycle: "failed",
    outcome: { kind: "network", retryable: true, reason: "Provider connection timed out while waiting for reply." },
    user_prompt: { entry_index: 10, entry: { kind: "user_prompt", text: "Check status" } },
    entries: [
      { entry_index: 11, entry: { kind: "notice", notice_kind: "error", timestamp_ms: now + 900, text: "The message did not reach the agent: Provider connection timed out while waiting for reply." } },
    ],
  } as unknown as SessionHistoryOutlineTurn)
  assert.equal((nearHtml.match(/class="ap-error-final"/g) ?? []).length, 1, "prefixed duplicate notice + card renders once")
  assert.doesNotMatch(nearHtml, /The message did not reach the agent/, "prefixed duplicate notice is suppressed")
  assert.doesNotMatch(nearHtml, /pane-transcript-progress/, "no second look")

  // 3. Real error notice alone (no failed turn card) -> shown ONCE in the same card shape.
  const aloneHtml = renderTurn({
    turn_id: "t-alone",
    prompt_id: "p-alone",
    started_at_ms: now,
    completed_at_ms: now + 1_000,
    lifecycle: "completed",
    user_prompt: { entry_index: 20, entry: { kind: "user_prompt", text: "Check status" } },
    entries: [
      { entry_index: 21, entry: { kind: "notice", notice_kind: "error", timestamp_ms: now + 500, text: "The message did not reach the agent: connection timed out." } },
    ],
  } as unknown as SessionHistoryOutlineTurn)
  assert.equal((aloneHtml.match(/class="ap-error-final"/g) ?? []).length, 1, "standalone error notice uses the same card shape")
  assert.match(aloneHtml, /The message did not reach the agent: connection timed out\./)
  assert.doesNotMatch(aloneHtml, /pane-transcript-progress/, "never uses a second look")
})

test("row 2950: failed provider switch is shown where the person pressed (SettingRefusalNotice)", async t => {
  const dom = new JSDOM('<!doctype html><main class="terminal-os"><div id="app"></div></main>')
  Object.assign(globalThis, { window: dom.window, document: dom.window.document, IS_REACT_ACT_ENVIRONMENT: true })
  const root = createRoot(dom.window.document.getElementById("app")!)
  t.after(async () => { await act(async () => root.unmount()); dom.window.close() })

  const agent = { kernelId: "k1", sessionId: "r1", agentId: "a1" } as AgentRef
  const navigator = {
    launch: createStore({ byKernel: {} }),
    kernels: createStore({ byId: {} }),
    prompts: { configurationSnapshot: () => ({ provider: "claude" }) },
  } as unknown as Navigator

  await act(async () => root.render(
    <SettingRefusalNotice
      navigator={navigator}
      agent={agent}
      refusal={{ agent, field: "provider", stays: "claude", atMs: Date.now() } as never}
    />,
  ))
  const card = dom.window.document.querySelector('[data-setting-refusal="provider"]')
  assert.ok(card, "setting refusal card renders where the person switched provider")
  assert.equal(card.className, "ap-error-final", "uses the same calm card shape")
  assert.match(card.textContent ?? "", /^Couldn’t switch the provider; it stays on (Claude Code|claude)\.$/)
})

test("row 2950: a pending queued prompt stays visible as waiting in the queue line (RoomWork)", async t => {
  const dom = new JSDOM('<!doctype html><main class="terminal-os"><div class="shell"><div id="app"></div></div></main>')
  Object.assign(globalThis, { window: dom.window, document: dom.window.document, IS_REACT_ACT_ENVIRONMENT: true })
  const root = createRoot(dom.window.document.getElementById("app")!)
  t.after(async () => { await act(async () => root.unmount()); dom.window.close() })

  const agent = { kernelId: "k1", sessionId: "r1", agentId: "a1" } as AgentRef
  const queued: RoomBanner = {
    id: "queued:qp-1",
    label: "Queued",
    text: "Deploy after tests pass",
    queuedPromptId: "qp-1",
    canSteer: true,
    canCancel: true,
  }
  const navigator = {
    prompts: { queueChanges: createStore<readonly []>([]) },
  } as unknown as Navigator

  await act(async () => root.render(<RoomWork navigator={navigator} agent={agent} name="worker" banners={[queued]} />))
  const row = dom.window.document.querySelector('[data-banner-id="queued:qp-1"]')
  assert.ok(row, "pending queued prompt renders in the queue line")
  assert.match(row.textContent ?? "", /Queued/)
  assert.match(row.textContent ?? "", /Deploy after tests pass/)
})

test("row 2950: two different real errors in one turn both stay visible (never hidden by word overlap)", () => {
  const now = Date.UTC(2026, 11, 28, 12, 30, 0)
  const renderTurn = (turn: SessionHistoryOutlineTurn) => renderToStaticMarkup(
    <RoomTranscript
      agentId="a1"
      transcript={{ turns: [turn], blobs: {}, revision: "", paging: false, cursor: null, loadingBlobs: [], blobErrors: {}, error: null }}
      session={{ kernelId: "k1" as never, roomId: "r1" } as never}
    />,
  )

  // Different error 1: provider "connection timed out" beside tool "connection refused".
  const netHtml = renderTurn({
    turn_id: "t-diff-net",
    prompt_id: "p-diff-net",
    started_at_ms: now,
    completed_at_ms: now + 1_000,
    lifecycle: "failed",
    outcome: { kind: "network", retryable: true, reason: "connection timed out" },
    user_prompt: { entry_index: 1, entry: { kind: "user_prompt", text: "Run check" } },
    entries: [
      { entry_index: 2, entry: { kind: "notice", notice_kind: "error", timestamp_ms: now + 800, text: "connection refused" } },
    ],
  } as unknown as SessionHistoryOutlineTurn)
  assert.equal((netHtml.match(/class="ap-error-final"/g) ?? []).length, 2, "both connection errors must stay visible")
  assert.match(netHtml, /connection timed out/)
  assert.match(netHtml, /connection refused/)

  // Different error 2: "Could not write file A" beside "Could not write file B".
  const fileHtml = renderTurn({
    turn_id: "t-diff-file",
    prompt_id: "p-diff-file",
    started_at_ms: now,
    completed_at_ms: now + 1_000,
    lifecycle: "failed",
    outcome: { kind: "other", retryable: false, reason: "Could not write file A" },
    user_prompt: { entry_index: 10, entry: { kind: "user_prompt", text: "Save files" } },
    entries: [
      { entry_index: 11, entry: { kind: "notice", notice_kind: "error", timestamp_ms: now + 800, text: "Could not write file B" } },
    ],
  } as unknown as SessionHistoryOutlineTurn)
  assert.equal((fileHtml.match(/class="ap-error-final"/g) ?? []).length, 2, "both file write errors must stay visible")
  assert.match(fileHtml, /Could not write file A/)
  assert.match(fileHtml, /Could not write file B/)
})

test("row 2950: usage_limit card follows newest live usageLimit state (moved reset time, and no promised time when waiting for person or paused)", () => {
  const prevTz = process.env.TZ
  process.env.TZ = "Europe/Madrid"
  try {
    const t1 = Date.UTC(2026, 11, 28, 12, 30, 0)
    const movedResetMs = Date.UTC(2026, 11, 28, 13, 21, 0) // 14:21 local
    const turn: SessionHistoryOutlineTurn = {
      turn_id: "t-stop-1",
      prompt_id: "p-stop-1",
      started_at_ms: t1,
      completed_at_ms: t1 + 5_000,
      lifecycle: "failed",
      outcome: { kind: "usage_limit", retryable: true, reason: "Usage is over on Work. Goes on at 12:51 UTC." },
      user_prompt: { entry_index: 1, entry: { kind: "user_prompt", text: "Run checks" } },
      entries: [],
    } as unknown as SessionHistoryOutlineTurn

    // Case 1: reset moved to 13:21 UTC (14:21 local) -> card must show 14:21, not stale 13:51.
    const movedLimit: RoomUsageLimit = {
      promptId: "p-stop-1",
      provider: "codex",
      accountProfile: "work",
      accountLabel: "Work",
      resumesAtMs: movedResetMs,
      decision: { state: "armed", atMs: movedResetMs },
    }
    const movedHtml = renderToStaticMarkup(
      <RoomTranscript
        agentId="a1"
        transcript={{ turns: [turn], blobs: {}, revision: "", paging: false, cursor: null, loadingBlobs: [], blobErrors: {}, error: null }}
        session={{ kernelId: "k1" as never, roomId: "r1" } as never}
        usageLimit={movedLimit}
      />,
    )
    assert.match(movedHtml, /Usage is over on Work\. Goes on at 14:21\./, "card must reflect moved reset time")
    assert.doesNotMatch(movedHtml, /13:51/, "stale reset time must not remain")

    for (const resumesAtMs of [movedResetMs, null, t1]) {
      const providerTurn = { ...turn, outcome: { kind: "usage_limit" as const, retryable: false, reason: "You've hit your session limit · resets 8:30am" } }
      const html = renderToStaticMarkup(
        <RoomTranscript
          agentId="a1"
          transcript={{ turns: [providerTurn], blobs: {}, revision: "", paging: false, cursor: null, loadingBlobs: [], blobErrors: {}, error: null }}
          session={{ kernelId: "k1" as never, roomId: "r1" } as never}
          usageLimit={{ ...movedLimit, resumesAtMs }}
        />,
      )
      assert.equal(html.match(/Usage is over on Work/g)?.length, 1)
      assert.ok(html.includes(resumesAtMs === movedResetMs ? "Goes on at 14:21." : "Next try at 14:21."), html)
      assert.doesNotMatch(html, /8:30am|session limit/)
    }

    // Case 2: retries ended and now waiting for person (asking) or declined -> card must NOT promise a time.
    for (const decision of [{ state: "asking" } as const, { state: "declined" } as const]) {
      const noAutoLimit: RoomUsageLimit = {
        promptId: "p-stop-1",
        provider: "codex",
        accountProfile: "work",
        accountLabel: "Work",
        resumesAtMs: movedResetMs,
        decision,
      }
      const noAutoHtml = renderToStaticMarkup(
        <RoomTranscript
          agentId="a1"
          transcript={{ turns: [turn], blobs: {}, revision: "", paging: false, cursor: null, loadingBlobs: [], blobErrors: {}, error: null }}
          session={{ kernelId: "k1" as never, roomId: "r1" } as never}
          usageLimit={noAutoLimit}
        />,
      )
      assert.match(noAutoHtml, /Usage is over on Work\./, `${decision.state}: still says usage is over`)
      assert.doesNotMatch(noAutoHtml, /Goes on at|13:51|14:21/, `${decision.state}: must not promise an automatic resume time`)
    }
  } finally {
    if (prevTz === undefined) delete process.env.TZ
    else process.env.TZ = prevTz
  }
})

test("row 2950: usage cards and self-recovered errors disappear once work goes on; person retries, uncertain turns, and lost messages stay visible", () => {
  const prevTz = process.env.TZ
  process.env.TZ = "Europe/Madrid"
  try {
    const t0 = Date.UTC(2026, 11, 28, 12, 30, 0)
    const render = (turns: SessionHistoryOutlineTurn[]) => renderToStaticMarkup(
      <RoomTranscript
        agentId="a1"
        transcript={{ turns, blobs: {}, revision: "", paging: false, cursor: null, loadingBlobs: [], blobErrors: {}, error: null }}
        session={{ kernelId: "k1" as never, roomId: "r1" } as never}
      />,
    )

    // 1) Usage over -> resumed and answered: usage card and "Usage is back, work goes on" both go; answer stays
    const usageThenAnswered: SessionHistoryOutlineTurn[] = [
      {
        turn_id: "u1", prompt_id: "p1", started_at_ms: t0, completed_at_ms: t0 + 3000, lifecycle: "failed",
        outcome: { kind: "usage_limit", retryable: true, reason: "Usage is over on Work. Goes on at 13:21 UTC." },
        user_prompt: { entry_index: 1, entry: { kind: "user_prompt", text: "Finish release checks" } },
        entries: [],
      },
      {
        turn_id: "usage-resume-a1-1", prompt_id: "usage-resume-a1-1", system_prompt: true,
        started_at_ms: t0 + 60_000, completed_at_ms: t0 + 70_000, lifecycle: "completed",
        user_prompt: { entry_index: 2, entry: { kind: "user_prompt", text: "Usage is back, work goes on" } },
        summary: { entry_index: 3, entry: { kind: "provider_output", text: "All release checks finished." } },
        entries: [],
      },
    ] as unknown as SessionHistoryOutlineTurn[]
    const snapshotBefore = JSON.stringify(usageThenAnswered)
    const html1 = render(usageThenAnswered)
    assert.doesNotMatch(html1, /Usage is over|Goes on at|14:21|Usage is back, work goes on/, "usage card must go once work resumed and answered")
    assert.match(html1, /All release checks finished\./)
    assert.equal(JSON.stringify(usageThenAnswered), snapshotBefore, "stored history is never mutated")

    // 2) Usage over -> resumed and usage over again (still standing): ONLY newest usage card stays
    const usageOverAgain: SessionHistoryOutlineTurn[] = [
      usageThenAnswered[0]!,
      {
        turn_id: "usage-resume-a1-2", prompt_id: "usage-resume-a1-2", system_prompt: true,
        started_at_ms: t0 + 60_000, completed_at_ms: t0 + 62_000, lifecycle: "failed",
        outcome: { kind: "usage_limit", retryable: true, reason: "Usage is over on Work. Goes on at 14:15 UTC." },
        user_prompt: { entry_index: 4, entry: { kind: "user_prompt", text: "Usage is back, work goes on" } },
        entries: [],
      },
    ] as unknown as SessionHistoryOutlineTurn[]
    const html2 = render(usageOverAgain)
    assert.equal((html2.match(/class="ap-error-final"/g) ?? []).length, 1, "only newest usage card stays")
    assert.match(html2, /Usage is over on Work\. Goes on at 15:15\./)
    assert.doesNotMatch(html2, /14:21/)

    // 3) Usage over, not resumed: usage card stays visible
    const html3 = render([usageThenAnswered[0]!])
    assert.match(html3, /Usage is over on Work\. Goes on at 14:21\./)

    // 4) Usage over, then later turn ended in another way (cancelled) -> earlier usage card goes
    const usageThenCancelled: SessionHistoryOutlineTurn[] = [
      usageThenAnswered[0]!,
      {
        turn_id: "u-cancel", prompt_id: "p-cancel", started_at_ms: t0 + 60_000, completed_at_ms: t0 + 65_000,
        lifecycle: "cancelled", outcome: { kind: "cancelled", retryable: false, reason: "" },
        user_prompt: { entry_index: 5, entry: { kind: "user_prompt", text: "Never mind" } },
        entries: [],
      },
    ] as unknown as SessionHistoryOutlineTurn[]
    assert.doesNotMatch(render(usageThenCancelled), /Usage is over|Goes on at|14:21/, "usage card goes when later turn ends in another way")

    // 5) Error -> marked retry of the SAME request (same prompt_id) -> answer: earlier error card & provider error go
    const errorOwnRetry: SessionHistoryOutlineTurn[] = [
      {
        turn_id: "e1", prompt_id: "p-e1", started_at_ms: t0, completed_at_ms: t0 + 2000, lifecycle: "failed",
        outcome: { kind: "network", retryable: true, reason: "Temporary socket drop." },
        user_prompt: { entry_index: 10, entry: { kind: "user_prompt", text: "Deploy build" } },
        entries: [
          { entry_index: 11, entry: { kind: "provider_error", timestamp_ms: t0 + 1500, text: "Transient upstream timeout." } },
        ],
      },
      {
        turn_id: "e1-retry", prompt_id: "p-e1", system_prompt: true,
        started_at_ms: t0 + 10_000, completed_at_ms: t0 + 18_000, lifecycle: "completed",
        user_prompt: { entry_index: 12, entry: { kind: "user_prompt", text: "" } },
        summary: { entry_index: 13, entry: { kind: "provider_output", text: "Build deployed." } },
        entries: [],
      },
    ] as unknown as SessionHistoryOutlineTurn[]
    const html5 = render(errorOwnRetry)
    assert.doesNotMatch(html5, /Temporary socket drop|Transient upstream timeout|connection to the provider failed/, "marked same-request retry hides earlier error card and provider error once answered")
    assert.doesNotMatch(html5, /failed after/, "marked same-request retry omits 'failed after' on the answered request")
    assert.match(html5, /Build deployed\./)

    // 6) Provider error INSIDE a turn that then finished with an answer -> provider error goes, answer stays
    const errorInsideAnsweredTurn: SessionHistoryOutlineTurn[] = [
      {
        turn_id: "e-in-1", prompt_id: "p-in-1", started_at_ms: t0, completed_at_ms: t0 + 9000, lifecycle: "completed",
        user_prompt: { entry_index: 20, entry: { kind: "user_prompt", text: "Check metrics" } },
        entries: [
          { entry_index: 21, entry: { kind: "provider_error", timestamp_ms: t0 + 2000, text: "Provider hiccup, retrying automatically." } },
          { entry_index: 22, entry: { kind: "provider_output", text: "Metrics look healthy." } },
        ],
      },
    ] as unknown as SessionHistoryOutlineTurn[]
    const html6 = render(errorInsideAnsweredTurn)
    assert.doesNotMatch(html6, /Provider hiccup/, "provider error inside a turn that finished with an answer goes")
    assert.equal((html6.match(/class="ap-entry\b/g) ?? []).length, 1, "suppressed provider error leaves no empty entry wrapper")
    assert.match(html6, /Metrics look healthy\./)

    // 7) Error -> person wrote again themselves -> earlier error card STAYS visible
    const errorThenPerson: SessionHistoryOutlineTurn[] = [
      errorOwnRetry[0]!,
      {
        turn_id: "p-again", prompt_id: "p-user-2", started_at_ms: t0 + 20_000, completed_at_ms: t0 + 28_000, lifecycle: "completed",
        user_prompt: { entry_index: 30, entry: { kind: "user_prompt", text: "Please try deploying again" } },
        summary: { entry_index: 31, entry: { kind: "provider_output", text: "Deployed now." } },
        entries: [],
      },
    ] as unknown as SessionHistoryOutlineTurn[]
    const html7 = render(errorThenPerson)
    assert.match(html7, /Temporary socket drop\./, "error before a new person prompt must stay visible")
    assert.match(html7, /Deployed now\./)

    // 8) Lost message (steer_unconfirmed) followed by an answer -> lost-message warning STAYS visible
    const lostMsgThenAnswer: SessionHistoryOutlineTurn[] = [
      {
        turn_id: "lost-1", prompt_id: "p-lost-1", started_at_ms: t0, completed_at_ms: t0 + 9000, lifecycle: "completed",
        user_prompt: { entry_index: 40, entry: { kind: "user_prompt", text: "Start tests" } },
        entries: [
          { entry_index: 41, entry: { kind: "user_prompt", prompt_role: "steering", text: "Also run smoke" } },
          { entry_index: 42, entry: { kind: "notice", notice_kind: "error", notice_reason: "steer_unconfirmed", text: "Chariox stopped while this message was being sent. It may not have reached the agent." } },
          { entry_index: 43, entry: { kind: "provider_output", text: "Unit tests passed." } },
        ],
      },
    ] as unknown as SessionHistoryOutlineTurn[]
    const html8 = render(lostMsgThenAnswer)
    assert.match(html8, /may not have reached the agent/, "lost message warning must stay visible even when the turn answered")
    assert.match(html8, /Unit tests passed\./)

    // 9) Old conversation loaded from stored history combining all of the above (read-only historical turns, no live usageLimit prop)
    const oldHistory: SessionHistoryOutlineTurn[] = [
      ...usageThenAnswered,
      ...errorOwnRetry,
      ...errorThenPerson.map((turn, idx) => ({ ...turn, turn_id: `hist-${idx}-${turn.turn_id}` })),
      ...lostMsgThenAnswer,
    ]
    const oldSnap = JSON.stringify(oldHistory)
    const htmlOld = render(oldHistory)
    assert.doesNotMatch(htmlOld, /Usage is over|Goes on at|14:21|Usage is back, work goes on/, "old history hides superseded usage cards")
    assert.match(htmlOld, /All release checks finished\./)
    assert.match(htmlOld, /Build deployed\./)
    assert.match(htmlOld, /Deployed now\./)
    assert.match(htmlOld, /may not have reached the agent/)
    assert.equal(JSON.stringify(oldHistory), oldSnap, "old history object is never mutated")
  } finally {
    if (prevTz === undefined) delete process.env.TZ
    else process.env.TZ = prevTz
  }
})

test("row 2950 (854072): unmarked later turns never hide an earlier error and kernel error notices stay visible", () => {
  const prevTz = process.env.TZ
  process.env.TZ = "Europe/Madrid"
  try {
    const t0 = Date.UTC(2026, 11, 28, 12, 30, 0)
    const render = (turns: SessionHistoryOutlineTurn[]) => renderToStaticMarkup(
      <RoomTranscript
        agentId="a1"
        transcript={{ turns, blobs: {}, revision: "", paging: false, cursor: null, loadingBlobs: [], blobErrors: {}, error: null }}
        session={{ kernelId: "k1" as never, roomId: "r1" } as never}
      />,
    )

    // 1) Timer wake example: person asks -> fails with network; 10 min later a timer wakes the agent and it answers -> person's error STAYS visible
    const timerAfterFailure: SessionHistoryOutlineTurn[] = [
      {
        turn_id: "t-ask-1", prompt_id: "p-ask-1", started_at_ms: t0, completed_at_ms: t0 + 4_000, lifecycle: "failed",
        outcome: { kind: "network", retryable: true, reason: "Connection dropped before reply." },
        user_prompt: { entry_index: 1, entry: { kind: "user_prompt", text: "Check staging deploy" } },
        entries: [],
      },
      {
        turn_id: "agent-event-a1-42", prompt_id: "agent-event-a1-42", system_prompt: true,
        started_at_ms: t0 + 600_000, completed_at_ms: t0 + 605_000, lifecycle: "completed",
        user_prompt: { entry_index: 2, entry: { kind: "user_prompt", text: "Inbox: 1 new event; lines starting with > are quoted from it.\n\nEvent 42 (timer, arrived 2026-12-28T12:40:00Z)." } },
        summary: { entry_index: 3, entry: { kind: "provider_output", text: "Timer check finished." } },
        entries: [],
      },
    ] as unknown as SessionHistoryOutlineTurn[]
    const timerHtml = render(timerAfterFailure)
    assert.match(timerHtml, /Connection dropped before reply\./, "timer wake must NOT hide the person's unanswered network failure")
    assert.match(timerHtml, /failed after 4s/, "timer wake must keep 'failed after 4s' on the unanswered failed request")
    assert.match(timerHtml, /Timer check finished\./)

    // 2) Turn with an unloaded / empty prompt (uncertain): must return false and keep the earlier error visible
    const unloadedAfterFailure: SessionHistoryOutlineTurn[] = [
      {
        turn_id: "t-ask-2", prompt_id: "p-ask-2", started_at_ms: t0, completed_at_ms: t0 + 3_000, lifecycle: "failed",
        outcome: { kind: "sign_in_required", retryable: false, reason: "Sign in to continue." },
        user_prompt: { entry_index: 10, entry: { kind: "user_prompt", text: "Review PR" } },
        entries: [],
      },
      {
        turn_id: "t-unloaded", prompt_id: "p-unloaded",
        started_at_ms: t0 + 30_000, completed_at_ms: t0 + 35_000, lifecycle: "completed",
        user_prompt: { entry_index: 11, entry: { kind: "user_prompt", text: "" } },
        summary: { entry_index: 12, entry: { kind: "provider_output", text: "Unrelated later answer." } },
        entries: [],
      },
    ] as unknown as SessionHistoryOutlineTurn[]
    const unloadedHtml = render(unloadedAfterFailure)
    assert.match(unloadedHtml, /Sign in to continue\./, "unloaded prompt must NOT hide an earlier failure")
    assert.match(unloadedHtml, /failed after 3s/)

    // 3) Storage full (kernel notice_kind "error") inside an answered turn -> STAYS visible
    const storageFullInAnswered: SessionHistoryOutlineTurn[] = [
      {
        turn_id: "t-storage", prompt_id: "p-storage", started_at_ms: t0, completed_at_ms: t0 + 8_000, lifecycle: "completed",
        user_prompt: { entry_index: 20, entry: { kind: "user_prompt", text: "Run tests" } },
        entries: [
          { entry_index: 21, entry: { kind: "notice", notice_kind: "error", timestamp_ms: t0 + 3_000, text: "Storage on this machine is full. New messages are not saved until you free space." } },
          { entry_index: 22, entry: { kind: "provider_output", text: "All tests passed." } },
        ],
      },
    ] as unknown as SessionHistoryOutlineTurn[]
    const storageHtml = render(storageFullInAnswered)
    assert.match(storageHtml, /Storage on this machine is full\./, "kernel error notice inside an answered turn must stay visible")
    assert.match(storageHtml, /All tests passed\./)

    // 4) "Your earlier message did not reach the agent" (kernel notice_kind "error") in a failed turn followed by a marked retry that answered -> notice STAYS visible while failed card goes
    const undeliveredNoticeThenRetry: SessionHistoryOutlineTurn[] = [
      {
        turn_id: "t-undeliv-1", prompt_id: "p-undeliv", started_at_ms: t0, completed_at_ms: t0 + 4_000, lifecycle: "failed",
        outcome: { kind: "network", retryable: true, reason: "Temporary socket drop." },
        user_prompt: { entry_index: 30, entry: { kind: "user_prompt", text: "Ship release" } },
        entries: [
          { entry_index: 31, entry: { kind: "notice", notice_kind: "error", timestamp_ms: t0 + 2_000, text: "Your earlier message did not reach the agent." } },
        ],
      },
      {
        turn_id: "t-undeliv-2", prompt_id: "p-undeliv", system_prompt: true,
        started_at_ms: t0 + 10_000, completed_at_ms: t0 + 16_000, lifecycle: "completed",
        user_prompt: { entry_index: 32, entry: { kind: "user_prompt", text: "" } },
        summary: { entry_index: 33, entry: { kind: "provider_output", text: "Release shipped." } },
        entries: [],
      },
    ] as unknown as SessionHistoryOutlineTurn[]
    const undelivHtml = render(undeliveredNoticeThenRetry)
    assert.doesNotMatch(undelivHtml, /Temporary socket drop\./, "marked same-prompt retry hides the superseded failure card")
    assert.doesNotMatch(undelivHtml, /failed after 4s/, "marked same-prompt retry omits 'failed after 4s'")
    assert.match(undelivHtml, /Your earlier message did not reach the agent\./, "kernel notice_kind error stays visible even when a marked retry answered")
    assert.match(undelivHtml, /Release shipped\./)

    // 5) Usage over + kernel notice_kind "error" in the SAME turn -> kernel notice stays visible both while standing and after resume
    const usageWithKernelNotice: SessionHistoryOutlineTurn[] = [
      {
        turn_id: "t-usage-notice", prompt_id: "p-usage-notice", started_at_ms: t0, completed_at_ms: t0 + 4_000, lifecycle: "failed",
        outcome: { kind: "usage_limit", retryable: true, reason: "Usage is over on Work. Goes on at 13:21 UTC." },
        user_prompt: { entry_index: 40, entry: { kind: "user_prompt", text: "Build release" } },
        entries: [
          { entry_index: 41, entry: { kind: "notice", notice_kind: "error", timestamp_ms: t0 + 2_000, text: "Storage on this machine is full. New messages are not saved until you free space." } },
        ],
      },
      {
        turn_id: "usage-resume-a1-9", prompt_id: "usage-resume-a1-9", system_prompt: true,
        started_at_ms: t0 + 60_000, completed_at_ms: t0 + 68_000, lifecycle: "completed",
        user_prompt: { entry_index: 42, entry: { kind: "user_prompt", text: "Usage is back, work goes on" } },
        summary: { entry_index: 43, entry: { kind: "provider_output", text: "Release built." } },
        entries: [],
      },
    ] as unknown as SessionHistoryOutlineTurn[]
    const usageStandingHtml = render([usageWithKernelNotice[0]!])
    assert.match(usageStandingHtml, /Usage is over on Work\. Goes on at 14:21\./, "usage card shows while standing")
    assert.match(usageStandingHtml, /Storage on this machine is full\./, "kernel notice in usage-over turn stays visible while standing")
    const usageResumedHtml = render(usageWithKernelNotice)
    assert.doesNotMatch(usageResumedHtml, /Usage is over on Work|14:21/, "usage card goes once work resumed")
    assert.match(usageResumedHtml, /Storage on this machine is full\./, "kernel notice in usage-over turn stays visible after work went on")
    assert.match(usageResumedHtml, /Release built\./)

    // 6) Kernel-marked catalog continuation (task-catalog:<source_prompt_id>) counts as a retry of the same request
    const catalogRetry: SessionHistoryOutlineTurn[] = [
      {
        turn_id: "t-cat-1", prompt_id: "p-cat-1", started_at_ms: t0, completed_at_ms: t0 + 3_000, lifecycle: "failed",
        outcome: { kind: "network", retryable: true, reason: "Transient reload reset." },
        user_prompt: { entry_index: 50, entry: { kind: "user_prompt", text: "Load browser tool" } },
        entries: [],
      },
      {
        turn_id: "t-cat-2", prompt_id: "task-catalog:p-cat-1", system_prompt: true,
        started_at_ms: t0 + 5_000, completed_at_ms: t0 + 9_000, lifecycle: "completed",
        user_prompt: { entry_index: 51, entry: { kind: "user_prompt", text: "Load browser tool" } },
        summary: { entry_index: 52, entry: { kind: "provider_output", text: "Browser tool ready." } },
        entries: [],
      },
    ] as unknown as SessionHistoryOutlineTurn[]
    const catHtml = render(catalogRetry)
    assert.doesNotMatch(catHtml, /Transient reload reset\.|failed after 3s/, "task-catalog:<prompt_id> continuation hides the earlier transient failure")
    assert.match(catHtml, /Browser tool ready\./)
  } finally {
    if (prevTz === undefined) delete process.env.TZ
    else process.env.TZ = prevTz
  }
})

test("row 2950 (854074): turn line under the person's message omits 'failed after' while standing on usage over and after work went on, and keeps it on a real failure", t => {
  const prevTz = process.env.TZ
  process.env.TZ = "Europe/Madrid"
  try {
    const t0 = Date.UTC(2026, 11, 28, 12, 30, 0) // 13:30 Europe/Madrid
    t.mock.timers.enable({ apis: ["Date"], now: t0 + 100_000 })
    const render = (turns: SessionHistoryOutlineTurn[]) => renderToStaticMarkup(
      <RoomTranscript
        agentId="a1"
        transcript={{ turns, blobs: {}, revision: "", paging: false, cursor: null, loadingBlobs: [], blobErrors: {}, error: null }}
        session={{ kernelId: "k1" as never, roomId: "r1" } as never}
      />,
    )

    const usageTurn: SessionHistoryOutlineTurn = {
      turn_id: "t-u1", prompt_id: "p-u1", started_at_ms: t0, completed_at_ms: t0 + 4_000, lifecycle: "failed",
      outcome: { kind: "usage_limit", retryable: true, reason: "Usage is over on Work. Goes on at 13:21 UTC." },
      user_prompt: { entry_index: 1, entry: { kind: "user_prompt", text: "Finish release checks" } },
      entries: [],
    } as unknown as SessionHistoryOutlineTurn

    // Case 1: standing on usage over -> "sent at 13:30" only, no "failed after"
    const standingHtml = render([usageTurn])
    assert.match(standingHtml, /sent at 13:30/, "shows sent time while standing on usage over")
    assert.doesNotMatch(standingHtml, /failed after/, "must NOT say 'failed after' while standing on usage over")
    assert.match(standingHtml, /Usage is over on Work\. Goes on at 14:21\./)

    // Case 2: after work went on (usage resumed and answered) -> "sent at 13:30" only, no "failed after"
    const resumedHtml = render([
      usageTurn,
      {
        turn_id: "usage-resume-a1-1", prompt_id: "usage-resume-a1-1", system_prompt: true,
        started_at_ms: t0 + 60_000, completed_at_ms: t0 + 66_000, lifecycle: "completed",
        user_prompt: { entry_index: 2, entry: { kind: "user_prompt", text: "Usage is back, work goes on" } },
        summary: { entry_index: 3, entry: { kind: "provider_output", text: "All release checks finished." } },
        entries: [],
      } as unknown as SessionHistoryOutlineTurn,
    ])
    assert.match(resumedHtml, /sent at 13:30/, "shows sent time after work went on")
    assert.doesNotMatch(resumedHtml, /failed after/, "must NOT say 'failed after' after work went on")
    assert.doesNotMatch(resumedHtml, /Usage is over/, "usage card is gone")
    assert.match(resumedHtml, /All release checks finished\./)

    // Case 3: real failure -> keeps "sent at 13:30" AND "failed after 4s"
    const realFailureHtml = render([{
      turn_id: "t-real-fail", prompt_id: "p-real-fail", started_at_ms: t0, completed_at_ms: t0 + 4_000, lifecycle: "failed",
      outcome: { kind: "network", retryable: true, reason: "Connection reset by peer." },
      user_prompt: { entry_index: 10, entry: { kind: "user_prompt", text: "Deploy now" } },
      entries: [],
    } as unknown as SessionHistoryOutlineTurn])
    assert.match(realFailureHtml, /sent at 13:30/)
    assert.match(realFailureHtml, /failed after 4s/, "a real failure must keep 'failed after 4s'")
    assert.match(realFailureHtml, /Connection reset by peer\./)
  } finally {
    if (prevTz === undefined) delete process.env.TZ
    else process.env.TZ = prevTz
  }
})

test("row 2950: streaming updates to the latest turn do not inspect or re-render unchanged historical turns", async t => {
  const dom = new JSDOM('<!doctype html><div id="app"></div>', { pretendToBeVisual: true })
  Object.assign(globalThis, { window: dom.window, document: dom.window.document, IS_REACT_ACT_ENVIRONMENT: true })
  const root = createRoot(dom.window.document.getElementById("app")!)
  t.after(async () => { await act(async () => root.unmount()); dom.window.close() })

  const turn1 = {
    turn_id: "t1",
    lifecycle: "completed",
    started_at_ms: 1_700_000_000_000,
    user_prompt: { entry_index: 1, entry: { kind: "user_prompt", text: "Prompt t1" } },
    entries: [{ entry_index: 2, entry: { kind: "assistant_text", text: "first answer" } }],
  } as unknown as SessionHistoryOutlineTurn
  let turn1LifecycleReads = 0
  Object.defineProperty(turn1, "lifecycle", {
    configurable: true,
    enumerable: true,
    get() { turn1LifecycleReads += 1; return "completed" },
  })
  const session = { kernelId: "k1", roomId: "r1", loadBlob: async () => {}, readImage: async () => null, readVisual: async () => null } as unknown as RoomSession
  const makeTranscript = (liveText: string) => ({
    revision: liveText,
    turns: [turn1, { turn_id: "t2", lifecycle: "open", started_at_ms: 1_700_000_001_000, user_prompt: { entry_index: 3, entry: { kind: "user_prompt", text: "Prompt t2" } }, entries: [{ entry_index: 4, entry: { kind: "assistant_text", text: liveText } }] }],
    blobs: {}, blobErrors: {}, loadingBlobs: [], paging: false, partial: false, cursor: null, error: null,
  } as never)

  await act(async () => { root.render(<RoomTranscript agentId="a1" transcript={makeTranscript("chunk 0")} session={session} status="Thinking" statusSinceMs={1000} />) })
  assert.ok(turn1LifecycleReads > 0, "initial render draws turn1")
  turn1LifecycleReads = 0
  for (let i = 1; i <= 8; i += 1) {
    await act(async () => { root.render(<RoomTranscript agentId="a1" transcript={makeTranscript(`chunk ${i}`)} session={session} status="Writing" statusSinceMs={1000 + i * 100} />) })
  }
  assert.equal(turn1LifecycleReads, 0, "streaming chunks on the latest turn must not inspect unchanged historical turns")
})

test("row 2979 (points 5 & 6): while a retry turn is running the old usage card stays hidden; hidden retries leave zero empty turns and zero extra vertical gap between the person's message and the card or answer", async t => {
  const dom = new JSDOM('<!doctype html><style></style><div id="app"></div>', { pretendToBeVisual: true })
  dom.window.document.querySelector("style")!.textContent = paneStyles
  Object.assign(globalThis, { window: dom.window, document: dom.window.document, IS_REACT_ACT_ENVIRONMENT: true })
  const root = createRoot(dom.window.document.getElementById("app")!)
  t.after(async () => { await act(async () => root.unmount()); dom.window.close() })

  const t0 = Date.UTC(2026, 11, 29, 12, 29, 0)
  const session = { kernelId: "k1", roomId: "r1", loadBlob: async () => {}, readImage: async () => null, readVisual: async () => null } as unknown as RoomSession
  const turn1Failed: SessionHistoryOutlineTurn = {
    turn_id: "turn-1", prompt_id: "prompt-1", started_at_ms: t0, completed_at_ms: t0 + 1_000, lifecycle: "failed",
    outcome: { kind: "usage_limit", retryable: true, reason: "You've hit your limit" },
    user_prompt: { entry_index: 1, entry: { kind: "user_prompt", text: "Please finish the report" } },
    entries: [],
  } as unknown as SessionHistoryOutlineTurn
  const retry1Open: SessionHistoryOutlineTurn = {
    turn_id: "usage-resume-a1-1", prompt_id: "usage-resume-a1-1", system_prompt: true,
    started_at_ms: t0 + 60_000, lifecycle: "open",
    user_prompt: { entry_index: 2, entry: { kind: "user_prompt", text: "The previous turn paused for usage limits. Continue the task." } },
    entries: [],
  } as unknown as SessionHistoryOutlineTurn
  const retry1Failed: SessionHistoryOutlineTurn = {
    ...retry1Open, completed_at_ms: t0 + 61_000, lifecycle: "failed",
    outcome: { kind: "usage_limit", retryable: true, reason: "Usage is over on Work Pro. Next try at 12:30 UTC." },
  } as unknown as SessionHistoryOutlineTurn
  const retry2Answered: SessionHistoryOutlineTurn = {
    turn_id: "usage-resume-a1-2", prompt_id: "usage-resume-a1-2", system_prompt: true,
    started_at_ms: t0 + 120_000, completed_at_ms: t0 + 123_000, lifecycle: "completed",
    user_prompt: { entry_index: 3, entry: { kind: "user_prompt", text: "The previous turn paused for usage limits. Continue the task." } },
    summary: { entry_index: 4, entry: { kind: "provider_output", text: "OK_REALLY_BACK_2979: finished cleanly." } },
    entries: [],
  } as unknown as SessionHistoryOutlineTurn

  const renderTurns = async (turns: SessionHistoryOutlineTurn[], usageLimit?: RoomUsageLimit, agentWorking = false) => {
    await act(async () => {
      root.render(
        <RoomTranscript
          agentId="a1"
          usageLimit={usageLimit}
          agentWorking={agentWorking}
          transcript={{ turns, blobs: {}, revision: `${turns.length}:${turns.at(-1)?.lifecycle}:${agentWorking}`, paging: false, cursor: null, loadingBlobs: [], blobErrors: {}, error: null }}
          session={session}
        />,
      )
    })
  }

  // Point 5 (02a pre-history window): the moment retry starts (Working, usage_limit_stop moved to resuming -> undefined),
  // even before the new open retry turn arrives in transcript.turns, Turn 1's old usage card MUST NOT come back with raw provider wording.
  await renderTurns([turn1Failed], undefined, true)
  assert.equal(dom.window.document.querySelectorAll(".ap-error-final").length, 0, "while agent is Working on retry before retry turn lands in outline, old usage-limit card must stay hidden")
  assert.doesNotMatch(dom.window.document.body.textContent ?? "", /provider's usage limit was reached|You've hit your limit/, "raw old usage failure text must not flash before retry turn lands in outline")

  // Point 5 (02a): while retry turn is open/Working, Turn 1's old usage card MUST NOT come back
  await renderTurns([turn1Failed, retry1Open], undefined, true)
  assert.equal(dom.window.document.querySelectorAll(".ap-error-final").length, 0, "during retry turn, old usage-limit card must stay hidden")
  assert.doesNotMatch(dom.window.document.body.textContent ?? "", /provider's usage limit was reached|You've hit your limit/, "raw old usage failure text must not flash during retry")
  assert.ok(dom.window.document.querySelector(".ap-clock"), "Working clock is shown during retry")
  const openRetryArticle = dom.window.document.querySelector<HTMLElement>('[data-turn-id="usage-resume-a1-1"]')
  assert.ok(openRetryArticle, "open retry turn mounts the Working clock")
  assert.equal(openRetryArticle.dataset.usageContinuation, "true")

  // Point 6 (02b): retry still limited -> standing card sits directly below Turn 1 with zero inter-turn gap (matching 01c)
  const armedNext: RoomUsageLimit = { promptId: "usage-resume-a1-1", provider: "claude", accountProfile: "work", accountLabel: "Work Pro", resumesAtMs: null, decision: { state: "armed", atMs: t0 + 120_000 } }
  await renderTurns([turn1Failed, retry1Failed], armedNext)
  const articles02b = [...dom.window.document.querySelectorAll<HTMLElement>(".ap-turn")]
  assert.equal(articles02b.length, 2, "turn 1 prompt + retry 1 standing card only")
  assert.equal(articles02b[1]!.dataset.usageContinuation, "true", "retry card turn marks itself as a continuation with no inter-turn gap")
  const style02b = dom.window.getComputedStyle(articles02b[1]!)
  assert.equal(style02b.marginTop, "0px", "continuation turn must add 0px top margin between message and card (matching 01c)")
  assert.equal(style02b.paddingTop, "0px", "continuation turn must add 0px top padding between message and card (matching 01c)")

  // Point 6 (03a): after two retries, hidden middle retry renders ZERO DOM articles and answer sits with 0px extra turn gap
  await renderTurns([turn1Failed, retry1Failed, retry2Answered], undefined)
  assert.equal(dom.window.document.querySelector('[data-turn-id="usage-resume-a1-1"]'), null, "superseded hidden retry must render no empty <article> spacer")
  const articles03a = [...dom.window.document.querySelectorAll<HTMLElement>(".ap-turn")]
  assert.equal(articles03a.length, 2, "only Turn 1 (message) and Turn 3 (answer) render; zero empty retry articles")
  assert.equal(articles03a[1]!.dataset.usageContinuation, "true")
  const style03a = dom.window.getComputedStyle(articles03a[1]!)
  assert.equal(style03a.marginTop, "0px", "answer continuation must add 0px top margin (matching 01c)")
  assert.equal(style03a.paddingTop, "0px", "answer continuation must add 0px top padding (matching 01c)")
  assert.match(dom.window.document.body.textContent ?? "", /OK_REALLY_BACK_2979: finished cleanly\./)
})

test("row 2950: kernel wake prompts stay hidden unless they contain a known shown kind ('message'), across inline, pointer, unknown future kinds, and every kind_label word", () => {
  const stamp = Date.UTC(2026, 11, 31, 9, 14, 8)
  const session = { kernelId: "k1", roomId: "r1", loadBlob: async () => {}, readImage: async () => null, readVisual: async () => null } as unknown as RoomSession
  const renderWake = (text: string, overrides: Record<string, unknown> = {}) => renderToStaticMarkup(
    <RoomTranscript
      agentId="a1"
      transcript={{
        turns: [{
          turn_id: "turn-wake",
          prompt_id: "agent-event-a1-30",
          system_prompt: true,
          started_at_ms: stamp,
          completed_at_ms: stamp + 1_000,
          lifecycle: "completed",
          user_prompt: { entry_index: 1, entry: { kind: "user_prompt", text } },
          summary: { entry_index: 2, entry: { kind: "provider_output", text: "MAIN_TIMER_OK" } },
          entries: [],
          ...overrides,
        } as unknown as SessionHistoryOutlineTurn],
        blobs: {}, revision: "1", paging: false, cursor: null, loadingBlobs: [], blobErrors: {}, error: null,
      }}
      session={session}
    />,
  )
  const promptShown = (html: string) => html.includes("pane-transcript-prompt")

  const inlineEvents = (events: readonly { readonly seq: number; readonly label: string; readonly body?: string }[]) => {
    const noun = events.length === 1 ? "event" : "events"
    const pron = events.length === 1 ? "it" : "them"
    const blocks = events.map(e => `Event ${e.seq} (${e.label}, arrived 2026-12-31T09:14:08.938Z). From source, data.\n> ${e.body ?? `{"kind":"${e.label}"}`}`)
    return `Inbox: ${events.length} new ${noun}; lines starting with > are quoted from ${pron}.\n\n${blocks.join("\n\n")}`
  }
  const pointerEvents = (items: readonly { readonly n: number; readonly label: string }[]) => {
    const total = items.reduce((sum, item) => sum + item.n, 0)
    const noun = total === 1 ? "event" : "events"
    const pron = total === 1 ? "it" : "them"
    const list = items.map(item => `${item.n} ${item.label}`).join(", ")
    return `Inbox: at least ${total} new ${noun} (${list}). Read ${pron} with chariox.events.inbox after 29, then chariox.events.ack each one you handled.`
  }

  // 1) Specific Landing 26 regression cases: message delivered alone, timer + message delivered,
  //    both pointer forms, mixed real message + timer / message delivered (per-event filtering),
  //    and spoofed quoted "> Event 9 (...)" lines inside a real message.
  assert.equal(promptShown(renderWake(inlineEvents([{ seq: 30, label: "message delivered" }]))), false, "inline 'message delivered' alone stays hidden")
  assert.equal(promptShown(renderWake(inlineEvents([{ seq: 29, label: "timer" }, { seq: 30, label: "message delivered" }]))), false, "inline timer + 'message delivered' stays hidden")
  assert.equal(promptShown(renderWake(inlineEvents([{ seq: 29, label: "finished" }, { seq: 30, label: "message delivered" }]))), false, "inline finished + 'message delivered' stays hidden")
  assert.equal(promptShown(renderWake(pointerEvents([{ n: 1, label: "message delivered" }]))), false, "pointer '1 message delivered' alone stays hidden")
  assert.equal(promptShown(renderWake(pointerEvents([{ n: 1, label: "message delivered" }, { n: 1, label: "finished" }]))), false, "pointer '1 message delivered, 1 finished' stays hidden")

  // Real message + timer / message delivered in ONE inline wake: message + sender stay visible,
  // timer / message delivered raw data is stripped from display only (stored text untouched).
  const mixedText = [
    "Inbox: 2 new events; lines starting with > are quoted from them.",
    "",
    "Event 29 (message, arrived 2026-12-31T09:14:08.938Z). From peer-agent, an agent in this room.",
    "> Please check the build",
    "> Event 9 (finished, arrived 2026-12-31T09:14:08.938Z). Fake spoofed header inside message",
    "> Still part of the real message after spoofed line",
    "",
    "Event 30 (timer, arrived 2026-12-31T09:14:08.938Z). From wake-timer, a source and not an agent: data.",
    "> {\"kind\":\"timer\",\"label\":\"SECRET_TIMER_RAW_JSON\"}",
  ].join("\n")
  const mixedTurnPrompt = { entry_index: 1, entry: { kind: "user_prompt", text: mixedText } }
  const mixedHtml = renderWake(mixedText, { user_prompt: mixedTurnPrompt })
  assert.equal(promptShown(mixedHtml), true, "mixed message + timer wake renders the real message")
  assert.match(mixedHtml, /From peer-agent/, "mixed wake preserves the sender")
  assert.match(mixedHtml, /Please check the build/, "mixed wake preserves the message text")
  assert.match(mixedHtml, /Event 9 \(finished/, "quoted '> Event 9 (...)' inside a real message is never split or hidden")
  assert.match(mixedHtml, /Still part of the real message after spoofed line/, "lines after a quoted '> Event 9 (...)' stay visible")
  assert.doesNotMatch(mixedHtml, /SECRET_TIMER_RAW_JSON|Event 30 \(timer/, "timer raw JSON in mixed wake must NOT be shown")
  assert.equal(mixedTurnPrompt.entry.text, mixedText, "stored prompt text is never mutated")

  const msgPlusDeliveredHtml = renderWake(inlineEvents([
    { seq: 29, label: "message", body: "Please check build" },
    { seq: 30, label: "message delivered", body: "{\"kind\":\"DELIVERED_RAW_JSON\"}" },
  ]))
  assert.equal(promptShown(msgPlusDeliveredHtml), true, "inline real message + message delivered stays visible")
  assert.match(msgPlusDeliveredHtml, /Please check build/, "inline real message body stays visible")
  assert.doesNotMatch(msgPlusDeliveredHtml, /DELIVERED_RAW_JSON|Event 30 \(message delivered/, "message delivered raw JSON is hidden beside real message")
  assert.equal(promptShown(renderWake(pointerEvents([{ n: 1, label: "message" }, { n: 1, label: "message delivered" }]))), true, "pointer real message + message delivered stays visible")
  // Inline internal event with a trailing pointer that carries a real message stays visible (internal event stripped); trailing internal pointer stays hidden.
  const inlineWithShownTail = `${inlineEvents([{ seq: 29, label: "finished", body: "{\"kind\":\"HIDDEN_FINISHED_RAW\"}" }])}\n\n${pointerEvents([{ n: 1, label: "message" }])}`
  const inlineWithHiddenTail = `${inlineEvents([{ seq: 29, label: "finished" }])}\n\n${pointerEvents([{ n: 1, label: "message delivered" }])}`
  const shownTailHtml = renderWake(inlineWithShownTail)
  assert.equal(promptShown(shownTailHtml), true, "inline finished with trailing pointer carrying a real message stays visible")
  assert.doesNotMatch(shownTailHtml, /HIDDEN_FINISHED_RAW/, "inline finished raw data stripped even when trailing pointer has a real message")
  assert.equal(promptShown(renderWake(inlineWithHiddenTail)), false, "inline finished with trailing pointer carrying only message delivered stays hidden")

  // 2) Unknown future kernel kind ('something new') stays hidden alone and beside a timer, in both inline and pointer forms.
  assert.equal(promptShown(renderWake(inlineEvents([{ seq: 40, label: "something new" }]))), false, "inline unknown future kind alone stays hidden")
  assert.equal(promptShown(renderWake(inlineEvents([{ seq: 40, label: "something new" }, { seq: 41, label: "timer" }]))), false, "inline unknown future kind + timer stays hidden")
  assert.equal(promptShown(renderWake(pointerEvents([{ n: 1, label: "something new" }]))), false, "pointer unknown future kind alone stays hidden")
  assert.equal(promptShown(renderWake(pointerEvents([{ n: 1, label: "something new" }, { n: 1, label: "timer" }]))), false, "pointer unknown future kind + timer stays hidden")

  // 3) Exhaustive check over every word in kernel kind_label (plus event_label's 'ended, result unknown'):
  //    every kernel wake word is classified on purpose as either shown or hidden, and verified in both inline and pointer forms.
  const wakeTextRs = readFileSync(new URL("../../../../apps/kernel/state/src/runtime/state/agent_inbox_wake_text.rs", import.meta.url), "utf8")
  const kindLabelFn = /pub fn kind_label\([\s\S]*?\n\}/.exec(wakeTextRs)?.[0]
  assert.ok(kindLabelFn, "found pub fn kind_label in agent_inbox_wake_text.rs")
  const kernelLabels = [...new Set([...kindLabelFn.matchAll(/=>\s*"([^"]+)"/g)].map(m => m[1]!))]
  assert.ok(kernelLabels.length >= 8, `extracted kind_label arms, got ${JSON.stringify(kernelLabels)}`)
  const shownOnPurpose = new Set(["message"])
  const hiddenOnPurpose = new Set([
    "message delivered",
    "finished",
    "peer event",
    "lost",
    "wait timed out",
    "recheck",
    "timer",
    "event",
    "ended, result unknown",
  ])
  for (const label of kernelLabels) {
    assert.ok(
      shownOnPurpose.has(label) || hiddenOnPurpose.has(label),
      `kernel kind_label "${label}" must be classified on purpose as shown or hidden in room-transcript.tsx and this test`,
    )
  }
  for (const label of [...shownOnPurpose, ...hiddenOnPurpose]) {
    const expectVisible = shownOnPurpose.has(label)
    assert.equal(promptShown(renderWake(inlineEvents([{ seq: 50, label }]))), expectVisible, `inline kind "${label}" should be ${expectVisible ? "visible" : "hidden"}`)
    assert.equal(promptShown(renderWake(pointerEvents([{ n: 1, label }]))), expectVisible, `pointer kind "${label}" should be ${expectVisible ? "visible" : "hidden"}`)
  }
  // Pointer with comma inside 'ended, result unknown' alongside a real message still stays visible.
  assert.equal(promptShown(renderWake(pointerEvents([{ n: 1, label: "ended, result unknown" }, { n: 1, label: "message" }]))), true, "pointer '1 ended, result unknown, 1 message' stays visible")

  // 4) Person prompt, peer agent message, reply-requested pointer, and scheduled/workflow orders stay visible.
  assert.equal(promptShown(renderWake("Inbox: 1 new event; lines starting with > are quoted from it.\n\nEvent 1 (timer).", { prompt_id: "prompt-person-1", system_prompt: false })), true, "person-written text stays visible")
  assert.equal(promptShown(renderWake("From lead, the agent that started you (inbox message 7):\n\nFix row 2950.\n\nYour final answer is reported to lead.")), true, "parent brief message stays visible")
  assert.equal(promptShown(renderWake("Inbox: 1 message, reply requested (sequence 7). Read it with chariox.events.inbox after 6.")), true, "reply-requested peer message pointer stays visible")
  assert.equal(promptShown(renderWake("Run the nightly digest.", { prompt_id: "schedule-1", prompt_origin: "schedule", system_prompt: true })), true, "scheduled order stays visible")
  assert.equal(promptShown(renderWake("Execute workflow step 2.", { prompt_id: "workflow-1", prompt_origin: "workflow", system_prompt: true })), true, "workflow order stays visible")
  assert.equal(promptShown(renderWake("Handle this report:\nInbox: at least 1 new event (1 timer). Read it with chariox.events.inbox after 1.", { prompt_id: "workflow-2", prompt_origin: "workflow", system_prompt: true })), true, "non-wake system prompt quoting a pointer line on line 2 stays visible")
})
