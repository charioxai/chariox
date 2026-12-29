// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 3003 live follow-up:
// 1. Hide the duplicate "Agent ... Stopped" receipt stripe when the loaded conversation already shows that turn's failure,
//    while keeping it for unloaded turns, cancelled goals, and stops whose reason stands nowhere else.
// 2. Render a sub-agent's own read-only pane usage stop as the calm "Usage is over on <account>." card with no buttons.
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { Navigator, RoomAgent, RoomBanner, RoomSession, RoomUsageLimit, SessionHistoryOutlineTurn } from "@chariox/terminal-domain"
import { AgentPane, CrossRoomSubAgentPane } from "./agent-pane.js"
import { CarryProvider } from "./carry-state.js"
import { PasskeyContext, usePasskeyHub } from "./passkey-context.js"
import { subAgentRows } from "./sub-agent-list.js"
import type { AgentTree } from "./sub-agent-tree.js"

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const createStore = <T,>(initial: T) => ({ get: () => initial, subscribe: () => () => {} })

async function renderPane(
  t: test.TestContext,
  {
    width,
    agent,
    turns,
    subAgent,
  }: {
    readonly width: number
    readonly agent: RoomAgent
    readonly turns: readonly SessionHistoryOutlineTurn[] | undefined
    readonly subAgent?: Parameters<typeof AgentPane>[0]["subAgent"]
  },
) {
  const prevWidth = window.innerWidth
  Object.defineProperty(window, "innerWidth", { configurable: true, value: width })
  const prevRaf = window.requestAnimationFrame
  const prevCancelRaf = window.cancelAnimationFrame
  window.requestAnimationFrame = (() => 1) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = () => {}

  const roomState = {
    phase: "ready" as const,
    title: "room-b",
    agents: [agent],
    transcripts: turns === undefined ? {} : { [agent.id]: { turns, blobs: {}, revision: "1", paging: false, cursor: null, loadingBlobs: [], blobErrors: {}, error: null } },
    interactions: [],
    decisions: [],
    operationStatuses: [],
    trees: [],
    waits: [],
    sudoWindows: [],
    setup: [],
    connectionLost: false,
    manualRetry: false,
    roomNotices: [],
    error: null,
  }
  const session = {
    kernelId: "k1",
    roomId: "r1",
    state: createStore(roomState),
    stops: createStore({ waits: [], wakes: [] }),
    refreshHistory: async () => {},
  } as unknown as RoomSession

  const navigator = {
    kernels: createStore({ byId: {}, order: [] }),
    launch: createStore({ byKernel: {} }),
    prompts: {
      pending: createStore([]),
      failures: createStore([]),
      creationIssues: createStore({}),
      queueChanges: createStore([]),
      steerRefusals: createStore({}),
      settingRefusals: createStore([]),
      shown: () => {},
    },
    restarts: createStore({}),
    stops: { turns: createStore([]), ends: createStore([]) },
    personInbox: createStore({ entries: [], loadedKernels: new Set(), unreadCount: 0, doNotDisturb: false, quietKernels: new Set() }),
    usageLimitResume: createStore({ byKernel: {} }),
    warmLaunch: () => {},
  } as unknown as Navigator

  const passkeyHub = {
    state: createStore({ entries: [] }),
    errors: createStore([]),
    installFailures: createStore([]),
  } as unknown as NonNullable<ReturnType<typeof usePasskeyHub>>

  const host = document.createElement("div")
  host.className = "terminal-os"
  document.body.appendChild(host)
  const root = createRoot(host)
  let cleaned = false
  const cleanup = async () => {
    if (cleaned) return
    cleaned = true
    await act(async () => root.unmount())
    host.remove()
    Object.defineProperty(window, "innerWidth", { configurable: true, value: prevWidth })
    window.requestAnimationFrame = prevRaf
    window.cancelAnimationFrame = prevCancelRaf
  }
  t.after(cleanup)

  await act(async () => {
    root.render(
      <CarryProvider state={null} change={undefined} navigator={navigator}>
        <PasskeyContext.Provider value={passkeyHub}>
          <AgentPane
            navigator={navigator}
            session={session}
            kernelId={"k1" as never}
            roomId="r1"
            agent={agent}
            subAgent={subAgent}
            transcript={roomState.transcripts[agent.id] as never}
            focused={true}
            active={true}
            ready={true}
            deskActive={true}
            windowTab={() => ({ id: "t1", kind: "room", title: "room-b", kernel: "k1" as never, roomId: "r1" }) as never}
            audit={[]}
          />
        </PasskeyContext.Provider>
      </CarryProvider>,
    )
  })
  return { host, cleanup }
}

const makeAgent = (banners: readonly RoomBanner[], overrides: Partial<RoomAgent> = {}): RoomAgent => ({
  id: "fail-agent",
  name: "fail-agent",
  provider: "claude",
  model: "claude-sonnet-4-5",
  hidden: false,
  status: "error",
  unread: false,
  banners,
  ...overrides,
})

const failedTurn = (
  promptId: string,
  reason: string,
  kind: "other" | "cancelled" | "usage_limit" | "interrupted_by_restart" | "overloaded" | "sign_in_required" | "provider_crashed" | "network" | "stream_ended" | "model_refused" | "unknown" = "other",
  turnId = `turn-${promptId}`,
  retryable = false,
): SessionHistoryOutlineTurn => ({
  turn_id: turnId,
  prompt_id: promptId,
  started_at_ms: Date.UTC(2026, 11, 29, 8, 47, 0),
  completed_at_ms: Date.UTC(2026, 11, 29, 8, 47, 1),
  lifecycle: kind === "cancelled" ? "cancelled" : "failed",
  outcome: { kind, retryable, reason },
  user_prompt: { entry_index: 1, entry: { kind: "user_prompt", text: "TRIGGER_OTHER_FAIL" } },
  entries: [],
}) as unknown as SessionHistoryOutlineTurn

// Every advice-appended notice produced by apps/kernel/base/src/provider/turn_outcome.rs (recovery() + notice_resuming()).
const KERNEL_ADVICE_CASES = [
  { id: "restart", kind: "interrupted_by_restart", retryable: true, reason: "Chariox restarted during this turn.", banner: "Chariox restarted during this turn. Check the agent's work, then send the request again; the agent continues the same conversation." },
  { id: "overloaded-retry", kind: "overloaded", retryable: true, reason: "The provider is at capacity.", banner: "The provider is at capacity. Try again in a moment or choose another model." },
  { id: "overloaded-fixed", kind: "overloaded", retryable: false, reason: "The provider is at capacity.", banner: "The provider is at capacity. Choose another model, then send the request again." },
  { id: "usage-retry", kind: "usage_limit", retryable: true, reason: "The provider's usage limit was reached.", banner: "The provider's usage limit was reached. The provider is rate limiting requests; wait a minute, then send the request again." },
  { id: "usage-fixed", kind: "usage_limit", retryable: false, reason: "The provider's usage limit was reached.", banner: "The provider's usage limit was reached. Wait for the limit to reset or choose another model or account, then send the request again." },
  { id: "usage-resuming", kind: "usage_limit", retryable: true, reason: "You've hit your limit", banner: "You've hit your limit. Resumes automatically when usage is back." },
  { id: "signin-verify", kind: "sign_in_required", retryable: false, reason: "Account verification required.", banner: "Account verification required. Complete the provider's account verification in your browser, then send the request again." },
  { id: "signin-normal", kind: "sign_in_required", retryable: false, reason: "Not signed in.", banner: "Not signed in. Sign in again in Provider Accounts, then send the request again." },
  { id: "crashed", kind: "provider_crashed", retryable: true, reason: "The provider process stopped unexpectedly.", banner: "The provider process stopped unexpectedly. The provider process ended; send the request again to start it." },
  { id: "network", kind: "network", retryable: true, reason: "Network is unreachable.", banner: "Network is unreachable. Check the connection to the provider, then send the request again." },
  { id: "stream-ended", kind: "stream_ended", retryable: true, reason: "Claude stopped responding, so Chariox stopped this reply.", banner: "Claude stopped responding, so Chariox stopped this reply. Send the request again." },
  { id: "model-schema", kind: "model_refused", retryable: false, reason: "Invalid tool input schema.", banner: "Invalid tool input schema. The model rejected a tool input schema; disable the incompatible tool or choose another model, then send the request again." },
  { id: "model-refused", kind: "model_refused", retryable: false, reason: "The model refused the request.", banner: "The model refused the request. Change the request or choose another model." },
  { id: "other-fixed", kind: "other", retryable: false, reason: "Upstream backend returned 503 Service Unavailable", banner: "Upstream backend returned 503 Service Unavailable. Check the provider account and model settings, then send the request again." },
  { id: "other-bang", kind: "other", retryable: false, reason: "Upstream backend returned 503!", banner: "Upstream backend returned 503! Check the provider account and model settings, then send the request again." },
] as const

const answeredTurn = (promptId: string, answer: string, turnId = `turn-${promptId}-ok`): SessionHistoryOutlineTurn => ({
  turn_id: turnId,
  prompt_id: promptId,
  started_at_ms: Date.UTC(2026, 11, 29, 8, 48, 0),
  completed_at_ms: Date.UTC(2026, 11, 29, 8, 48, 1),
  lifecycle: "completed",
  outcome: { kind: "completed", retryable: false, reason: "" },
  user_prompt: { entry_index: 2, entry: { kind: "user_prompt", text: "RETRY" } },
  entries: [{ entry_index: 3, entry: { kind: "provider_output", text: answer } }],
}) as unknown as SessionHistoryOutlineTurn

for (const width of [1440, 390]) {
  test(`row 3003 (${width}px): hides duplicate Agent Stopped stripe when loaded conversation already shows that turn's failure`, async t => {
    const reason = "Upstream backend returned 503 Service Unavailable"
    const { host, cleanup } = await renderPane(t, {
      width,
      agent: makeAgent([{ id: "task:w-503", label: "Agent", stoppedPromptId: "p-503", text: reason, outcome: "Stopped" }]),
      turns: [failedTurn("p-503", reason)],
    })
    assert.equal(host.querySelectorAll("[data-banner-id='task:w-503']").length, 0, "duplicate bottom Stopped stripe must not render when conversation already shows the failure")
    const text = host.textContent ?? ""
    assert.equal(text.split(reason).length - 1, 1, "503 failure reason must appear exactly once in the pane")
    assert.match(text, /This turn could not finish\./)
    await cleanup()

    // Every real advice-appended notice from kernel turn_outcome.rs hides its duplicate Stopped stripe.
    for (const item of KERNEL_ADVICE_CASES) {
      const promptId = `p-${item.id}`
      const bannerId = `task:w-${item.id}`
      const rendered = await renderPane(t, {
        width,
        agent: makeAgent([{ id: bannerId, label: "Agent", stoppedPromptId: promptId, text: item.banner, outcome: "Stopped" }]),
        turns: [failedTurn(promptId, item.reason, item.kind, `turn-${promptId}`, item.retryable)],
      })
      assert.equal(rendered.host.querySelectorAll(`[data-banner-id='${bannerId}']`).length, 0, `${item.id}: advice-suffixed Stopped stripe must not duplicate the conversation card`)
      assert.equal((rendered.host.textContent ?? "").split(item.reason).length - 1, 1, `${item.id}: failure reason must appear once`)
      await rendered.cleanup()
    }
  })

  test(`row 3003 (${width}px): keeps Stopped stripe when turn is unloaded, for a goal, or when stop reason stands nowhere else`, async t => {
    const unloaded = await renderPane(t, {
      width,
      agent: makeAgent([{ id: "task:w-unloaded", label: "Agent", stoppedPromptId: "p-missing", text: "Upstream backend returned 503", outcome: "Stopped" }]),
      turns: [],
    })
    assert.equal(unloaded.host.querySelectorAll("[data-banner-id='task:w-unloaded']").length, 1, "stripe stays when turn is not in the loaded conversation")
    await unloaded.cleanup()

    const goalHost = await renderPane(t, {
      width,
      agent: makeAgent([{ id: "task:w-goal", label: "/goal · CANCELLED", text: "Finish migration", outcome: "Stopped" }]),
      turns: [failedTurn("p-goal", "Finish migration")],
    })
    assert.equal(goalHost.host.querySelectorAll("[data-banner-id='task:w-goal']").length, 1, "goal cancelled stripe always stays")
    await goalHost.cleanup()

    const cancelledHost = await renderPane(t, {
      width,
      agent: makeAgent([{ id: "task:w-cancel", label: "Agent", stoppedPromptId: "p-cancel", text: "Stopped by the user", outcome: "Stopped" }]),
      turns: [failedTurn("p-cancel", "", "cancelled")],
    })
    assert.equal(cancelledHost.host.querySelectorAll("[data-banner-id='task:w-cancel']").length, 1, "cancelled stop whose reason stands nowhere else stays")
    await cancelledHost.cleanup()

    const emptyOutcomeHost = await renderPane(t, {
      width,
      agent: makeAgent([{ id: "task:w-guard", label: "Agent", stoppedPromptId: "p-guard", text: "Stopped by memory guard", outcome: "Stopped" }]),
      turns: [failedTurn("p-guard", "", "other")],
    })
    assert.equal(emptyOutcomeHost.host.querySelectorAll("[data-banner-id='task:w-guard']").length, 1, "failed turn with empty outcome reason keeps distinct stop stripe")
    await emptyOutcomeHost.cleanup()

    const diffReasonHost = await renderPane(t, {
      width,
      agent: makeAgent([{ id: "task:w-diff", label: "Agent", stoppedPromptId: "p-diff", text: "Stopped by memory guard", outcome: "Stopped" }]),
      turns: [failedTurn("p-diff", "Upstream backend returned 503 Service Unavailable", "other")],
    })
    assert.equal(diffReasonHost.host.querySelectorAll("[data-banner-id='task:w-diff']").length, 1, "stopped stripe with a different reason than the turn card must stay visible")
    assert.match(diffReasonHost.host.textContent ?? "", /Stopped by memory guard/)
    assert.match(diffReasonHost.host.textContent ?? "", /Upstream backend returned 503 Service Unavailable/)
    await diffReasonHost.cleanup()

    const diffUsageHost = await renderPane(t, {
      width,
      agent: makeAgent([{ id: "task:w-diff-usage", label: "Agent", stoppedPromptId: "p-diff-usage", text: "Stopped by memory guard", outcome: "Stopped" }]),
      turns: [failedTurn("p-diff-usage", "You've hit your limit", "usage_limit")],
    })
    assert.equal(diffUsageHost.host.querySelectorAll("[data-banner-id='task:w-diff-usage']").length, 1, "stopped stripe with a different reason than a usage_limit turn must stay visible")
    await diffUsageHost.cleanup()
  })

  test(`row 3003 (${width}px): superseded failure card keeps Stopped stripe; later non-superseded matching turn hides it`, async t => {
    const reason = "Upstream backend returned 503 Service Unavailable"
    const supersededHost = await renderPane(t, {
      width,
      agent: makeAgent([{ id: "task:w-superseded", label: "Agent", stoppedPromptId: "p-sup", text: reason, outcome: "Stopped" }]),
      turns: [
        failedTurn("p-sup", reason, "other", "turn-p-sup-1"),
        answeredTurn("p-sup", "Recovered answer", "turn-p-sup-2"),
      ],
    })
    assert.equal(supersededHost.host.querySelectorAll("[data-banner-id='task:w-superseded']").length, 1, "superseded failure card is hidden so stopped stripe must stay visible")
    assert.match(supersededHost.host.textContent ?? "", /Upstream backend returned 503 Service Unavailable/)
    await supersededHost.cleanup()

    const secondMatchingHost = await renderPane(t, {
      width,
      agent: makeAgent([{ id: "task:w-second", label: "Agent", stoppedPromptId: "p-dup", text: reason, outcome: "Stopped" }]),
      turns: [
        failedTurn("p-dup", "You've hit your limit", "usage_limit", "turn-p-dup-1"),
        failedTurn("p-dup", reason, "other", "turn-p-dup-2"),
      ],
    })
    assert.equal(secondMatchingHost.host.querySelectorAll("[data-banner-id='task:w-second']").length, 0, "later non-superseded matching failed turn hides duplicate stripe even when first turn with same prompt_id was superseded")
    assert.equal((secondMatchingHost.host.textContent ?? "").split(reason).length - 1, 1, "failure reason appears once")
    await secondMatchingHost.cleanup()
  })

  test(`row 3003 (${width}px): sub-agent own read-only pane shows calm Usage is over on <account>. card without buttons in loaded and unloaded states`, async t => {
    const prevTz = process.env.TZ
    process.env.TZ = "Europe/Helsinki"
    t.after(() => { if (prevTz === undefined) delete process.env.TZ; else process.env.TZ = prevTz })
    const resumesAtMs = Date.UTC(2026, 11, 29, 23, 0, 0) // Dec 30 01:00 in Europe/Helsinki
    const limit: RoomUsageLimit = {
      promptId: "p-sub-usage",
      provider: "claude",
      accountProfile: "work-pro",
      accountLabel: "Work Pro",
      resumesAtMs,
      decision: { state: "armed", atMs: resumesAtMs },
    }
    const tree: AgentTree = {
      root: "parent-1",
      totals: { running: 0, waiting: 0, done: 0, failed: 1 },
      nodes: [{
        agent_id: "sub-1",
        parent_agent_id: "parent-1",
        alias: "child-1",
        state: "error",
        outcome: "usage_limit",
        reason: "You've hit your limit",
        provider: "claude",
        model: "claude-sonnet-4-5",
        created_at_ms: 1,
        usageLimit: limit,
      }],
    } as unknown as AgentTree
    const [row] = subAgentRows(tree)
    assert.ok(row, "expected sub-agent row")
    assert.equal(row.usageLimit, limit, "subAgentRows must preserve node.usageLimit for the sub-agent pane")
    const subAgent = {
      path: [{ id: "parent-1", name: "labeled-agent" }, { id: "sub-1", name: "child-1" }],
      open: () => {},
      settings: { provider: "claude", model: "claude-sonnet-4-5" },
      reason: row.reason,
      usageLimit: row.usageLimit,
    }

    for (const [label, turns] of [
      ["loaded with usage turn", [failedTurn("p-sub-usage", "You've hit your limit", "usage_limit")]],
      ["loaded with empty turns", []],
      ["unloaded transcript", undefined],
    ] as const) {
      const { host, cleanup } = await renderPane(t, {
        width,
        agent: makeAgent([], { id: "sub-1", name: "child-1" }),
        turns,
        subAgent,
      })
      const cards = host.querySelectorAll("[data-usage-limit-card]")
      assert.equal(cards.length, 1, `${label}: sub-agent pane must render exactly 1 calm usage-limit card`)
      assert.match(cards[0]!.textContent ?? "", /^Usage is over on Work Pro\. Goes on at /)
      assert.doesNotMatch(host.textContent ?? "", /The provider's usage limit was reached\.|You've hit your limit|UTC/)
      assert.equal(host.querySelectorAll("[data-usage-limit-action]").length, 0, `${label}: sub-agent read-only pane must render no buttons`)
      assert.equal(host.querySelectorAll("[data-sub-agent-failure-reason]").length, 0, `${label}: raw sub-agent failure reason must not duplicate the usage card`)
      await cleanup()
    }

    // Cross-room / remote-machine sub-agent pane (row.roomId set): exactly 1 calm card, no buttons.
    const crossTree: AgentTree = {
      root: "parent-1",
      totals: { running: 0, waiting: 0, done: 0, failed: 1 },
      nodes: [{
        agent_id: "sub-remote",
        parent_agent_id: "parent-1",
        room_id: "remote-room-1",
        room_alias: "remote-room",
        alias: "remote-child",
        state: "error",
        outcome: "usage_limit",
        reason: "You've hit your limit",
        provider: "claude",
        model: "claude-sonnet-4-5",
        created_at_ms: 1,
        usageLimit: limit,
      }],
    } as unknown as AgentTree
    const [remoteRow] = subAgentRows(crossTree)
    assert.ok(remoteRow?.roomId, "expected cross-room sub-agent row with roomId")
    const prevWidth = window.innerWidth
    Object.defineProperty(window, "innerWidth", { configurable: true, value: width })
    const remoteHost = document.createElement("div")
    remoteHost.className = "terminal-os"
    document.body.appendChild(remoteHost)
    const remoteRoot = createRoot(remoteHost)
    try {
      await act(async () => {
        remoteRoot.render(<CrossRoomSubAgentPane row={remoteRow} unreachable={false} active={true} onSelect={() => {}} />)
      })
      const remoteCards = remoteHost.querySelectorAll("[data-usage-limit-card]")
      assert.equal(remoteCards.length, 1, "cross-room sub-agent pane must render exactly 1 calm usage-limit card")
      assert.match(remoteCards[0]!.textContent ?? "", /^Usage is over on Work Pro\. Goes on at /)
      assert.doesNotMatch(remoteHost.textContent ?? "", /The provider's usage limit was reached\.|You've hit your limit|UTC/)
      assert.equal(remoteHost.querySelectorAll("[data-usage-limit-action]").length, 0, "cross-room sub-agent pane must render no buttons")
      assert.equal(remoteHost.querySelectorAll("[data-sub-agent-failure-reason]").length, 0, "cross-room sub-agent pane must not duplicate raw failure reason")
    } finally {
      await act(async () => remoteRoot.unmount())
      remoteHost.remove()
      Object.defineProperty(window, "innerWidth", { configurable: true, value: prevWidth })
    }
  })
}
