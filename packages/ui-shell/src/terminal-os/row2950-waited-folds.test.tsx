// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import { createStore, type AgentRef, type KernelId, type Navigator, type RoomLiveness, type RoomSession, type RoomTranscript as Transcript, type RoomWaitEvent, type SessionHistoryOutlineTurn } from "@chariox/terminal-domain"
import { RoomTranscript } from "./room-transcript.js"
import { PaneWaitContext, TranscriptWaitRow, transcriptWaitActive } from "./pane-activity.js"
import { paneStyles } from "./pane-styles.js"

function setupDom(t: { after: (fn: () => Promise<void> | void) => void }) {
  const dom = new JSDOM('<!doctype html><div id="app"></div>', { pretendToBeVisual: true })
  const prevWindow = globalThis.window
  const prevDocument = globalThis.document
  const prevNode = globalThis.Node
  const prevHTMLElement = globalThis.HTMLElement
  Object.assign(globalThis, {
    window: dom.window,
    document: dom.window.document,
    Node: dom.window.Node,
    HTMLElement: dom.window.HTMLElement,
    IS_REACT_ACT_ENVIRONMENT: true,
  })
  const container = dom.window.document.getElementById("app")!
  const root = createRoot(container)
  t.after(async () => {
    await act(async () => root.unmount())
    dom.window.close()
    Object.assign(globalThis, { window: prevWindow, document: prevDocument, Node: prevNode, HTMLElement: prevHTMLElement })
  })
  return { dom, doc: dom.window.document, root }
}

function makeSession(): RoomSession {
  return {
    kernelId: "k1" as KernelId,
    roomId: "r1",
    stops: createStore({ waits: [] as string[], wakes: [] as string[] }),
    loadBlob: async () => {},
    readImage: async () => null,
    readVisual: async () => null,
    cancelWait: async () => ({ done: true as const }),
    cancelWake: async () => ({ done: true as const }),
  } as unknown as RoomSession
}

function makeTranscript(turns: SessionHistoryOutlineTurn[], blobs: Transcript["blobs"] = {}): Transcript {
  return {
    revision: `rev-${turns.length}-${Object.keys(blobs).length}`,
    cursor: null,
    paging: false,
    partial: false,
    error: null,
    blobs,
    blobErrors: {},
    loadingBlobs: [],
    turns,
  } as unknown as Transcript
}

function waitRecord(overrides: Record<string, unknown> = {}): string {
  return JSON.stringify({
    id: "wait:work-1:1000000",
    tool: "chariox.wait",
    work_id: "work-1",
    status: "completed",
    background: true,
    input: { reason: "the build" },
    started_at_ms: 1_000_000,
    finished_at_ms: 1_000_000 + (14 * 60 + 58) * 1000,
    woken_by: { kind: "its_source_event", source_id: "wake-1" },
    ...overrides,
  })
}

function toolEntry(entryIndex: number, text: string) {
  return { entry_index: entryIndex, entry: { agent_id: "a1", kind: "provider_tool", text } }
}

test("row 2950: finished wait ('Waited 14 min 58 s · woken by its source event') folds into 'Called 1 tool' and reveals its title only when opened", async t => {
  const { doc, root } = setupDom(t)
  const session = makeSession()
  const transcript = makeTranscript([{
    turn_id: "turn-mac",
    lifecycle: "completed",
    started_at_ms: 1_000_000,
    completed_at_ms: 1_900_000,
    user_prompt: { entry_index: 1, entry: { kind: "user_prompt", text: "Watch the build" } },
    entries: [toolEntry(2, waitRecord())],
  } as unknown as SessionHistoryOutlineTurn])

  await act(async () => root.render(<RoomTranscript agentId="a1" transcript={transcript} session={session} suppressLiveWait />))

  const collapsedText = doc.body.textContent ?? ""
  assert.doesNotMatch(collapsedText, /Waited 14 min 58 s/, "finished wait must not stand as its own visible line when collapsed")
  assert.doesNotMatch(collapsedText, /woken by its source event/, "finished wait wake reason must not be shown unexpanded")
  assert.match(collapsedText, /Called 1 tool/, "standalone finished wait folds into 'Called 1 tool'")

  const toggle = doc.querySelector<HTMLElement>(".ap-run [aria-expanded]")
  assert.ok(toggle, "finished wait renders behind a collapsed CallRun disclosure")
  assert.equal(toggle.getAttribute("aria-expanded"), "false")
  assert.equal(doc.querySelector(".ap-run.failed"), null, "finished wait must not turn the folded run red")

  await act(async () => { toggle.click() })
  assert.equal(toggle.getAttribute("aria-expanded"), "true")
  assert.match(doc.body.textContent ?? "", /Waited 14 min 58 s · woken by its source event/, "opening 'Called 1 tool' reveals the wait title")
  assert.equal(doc.querySelector('[data-action="cancel-wait"]'), null, "finished wait inside opened group has no remove button")
})

const waitTurn = (turnId: string, texts: readonly string[], lifecycle = "completed") => ({
  turn_id: turnId,
  lifecycle,
  started_at_ms: 1_000_000,
  ...lifecycle === "completed" ? { completed_at_ms: 1_900_000 } : {},
  user_prompt: { entry_index: 1, entry: { kind: "user_prompt", text: "Watch the build" } },
  entries: texts.map((text, index) => toolEntry(index + 2, text)),
} as unknown as SessionHistoryOutlineTurn)

test("row 2950: every wait that ended normally (its source, a message, a sub-agent, timed out) folds cleanly without error styling", async t => {
  const { doc, root } = setupDom(t)
  const session = makeSession()
  const endings: readonly { readonly kind: string; readonly status: string; readonly expectedTitle: RegExp }[] = [
    { kind: "source_completed", status: "completed", expectedTitle: /Waited 14 min 58 s · woken by its source ending/ },
    { kind: "message", status: "completed", expectedTitle: /Waited 14 min 58 s · woken by a message/ },
    { kind: "child_finished", status: "completed", expectedTitle: /Waited 14 min 58 s · woken by a sub-agent finishing/ },
    { kind: "deadline_reached", status: "completed", expectedTitle: /Timed out after 14 min 58 s/ },
    { kind: "deadline_reached", status: "failed", expectedTitle: /Timed out after 14 min 58 s/ },
  ]

  for (const [idx, ending] of endings.entries()) {
    const transcript = makeTranscript([waitTurn(`turn-end-${idx}`, [waitRecord({ id: `wait:w-${idx}:1000000`, status: ending.status, woken_by: { kind: ending.kind, source_id: `s-${idx}` } })])])

    await act(async () => root.render(<RoomTranscript agentId="a1" transcript={transcript} session={session} suppressLiveWait />))
    const collapsed = doc.body.textContent ?? ""
    assert.doesNotMatch(collapsed, /Waited |Timed out after/, `${ending.kind} must not show its own line when collapsed`)
    assert.match(collapsed, /Called 1 tool/, `${ending.kind} folds into 'Called 1 tool'`)
    assert.equal(doc.querySelector(".ap-run.failed"), null, `${ending.kind} must not mark the folded run failed`)

    const toggle = doc.querySelector<HTMLElement>(".ap-run [aria-expanded]")!
    await act(async () => { toggle.click() })
    assert.match(doc.body.textContent ?? "", ending.expectedTitle, `opening ${ending.kind} shows its wait title`)
    await act(async () => { toggle.click() })
  }
})

// The kernel stores every ended wait as "completed" and names the ending in `woken_by.kind`; an older or outside record may carry it in its status.
for (const ending of [
  { name: "was stopped", kind: "cancelled", status: "cancelled", state: "stopped", title: "Waited 14 min 58 s · cancelled" },
  { name: "lost its source", kind: "source_lost", status: "error", state: "failed", title: "Waited 14 min 58 s · wait ended" },
  { name: "lost its connection", kind: "connection_lost", status: "failed", state: "failed", title: "Waited 14 min 58 s · connection lost" },
  { name: "lost its machine", kind: "machine_removed", status: "error", state: "failed", title: "Waited 14 min 58 s · machine removed" },
]) test(`row 2950: a wait that ${ending.name} stays a visible row of its own`, async t => {
  const { doc, root } = setupDom(t)
  const session = makeSession()
  const rows = () => [...doc.querySelectorAll<HTMLElement>(".ap-steps > .ap-step")]
  for (const status of ["completed", ending.status]) {
    const text = waitRecord({ status, woken_by: { kind: ending.kind, source_id: "s-1" } })
    const draw = async (transcript: Transcript, readOnly: boolean) => { await act(async () => root.render(<RoomTranscript key={`${status}:${transcript.revision}:${readOnly}`} agentId="a1" transcript={transcript} session={session} readOnly={readOnly} suppressLiveWait />)) }
    const stands = (where: string) => {
      const row = rows().find(candidate => candidate.querySelector(".ap-what")?.textContent?.startsWith(ending.title))
      assert.ok(row, `${where}, stored ${status}: the wait stands as its own row (got: ${doc.body.textContent})`)
      assert.equal(row.querySelector(".ap-step-body"), null, `${where}, stored ${status}: the row is its title, without the stored record`)
      const state = status === "completed" ? null : ending.state
      assert.equal(row.classList.contains("failed"), state === "failed", `${where}, stored ${status}: red only when the record says it failed`)
      assert.equal(row.classList.contains("live"), false, `${where}, stored ${status}: never looks like it is still running`)
      assert.equal(row.querySelector(".sr-only")?.textContent ?? null, state && ` (${state})`, `${where}, stored ${status}: spoken state`)
    }

    await draw(makeTranscript([waitTurn("turn-alone", [text])]), false)
    stands("alone")
    assert.doesNotMatch(doc.body.textContent ?? "", /Called/)

    // Between two calls on each side: both groups fold around it and neither counts it or turns red.
    const call = (id: string) => JSON.stringify({ id, tool: "bash", status: "completed", title: `Ran step ${id}`, input: { command: `echo ${id}` } })
    await draw(makeTranscript([waitTurn("turn-between", [call("a"), call("b"), text, call("c"), call("d")])]), false)
    stands("between calls")
    assert.equal(doc.querySelectorAll(".ap-steps > .ap-run").length, 2)
    assert.equal(doc.querySelector(".ap-run.failed"), null)

    // The last thing so far in a turn that goes on: the wait has ended all the same.
    await draw(makeTranscript([waitTurn("turn-open", [text], "open")]), false)
    stands("last in an open turn")
    await draw(makeTranscript([waitTurn("turn-open-after-calls", [call("a"), call("b"), text], "open")]), false)
    stands("last in an open turn, after calls")

    // The preview of a stored call that is not loaded yet, in a sub-agent's conversation.
    const blobTurn = { ...waitTurn("turn-blob", []), blobs: [{ blob_id: "blob-1", kind: "provider_tool", sequence_start: 2, sequence_end: 2, entry_count: 1, total_chars: text.length, timestamp_ms: 1_900_000, preview: text }] } as unknown as SessionHistoryOutlineTurn
    await draw(makeTranscript([blobTurn]), true)
    stands("stored preview")
  }
})

test("row 2950: live waiting row at bottom of pane stays intact, wait-only turn leaves no empty turn, and waking transitions cleanly into folded 'Called 1 tool'", async t => {
  const { doc, root } = setupDom(t)
  const session = makeSession()
  const navigator = { kernels: createStore({ byId: {}, order: [] }), kernel: () => null } as unknown as Navigator
  const agent: AgentRef = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "a1" }
  const liveEvent: RoomWaitEvent = {
    id: "ev-timer-1",
    kind: "timer",
    label: "release check",
    sinceMs: Date.now() - 5_000,
    dueAtMs: Date.now() + 60_000,
    taskId: "work-live",
    waitStartedAtMs: 1_000_000,
    cancelWakeId: "wake-1",
  }

  // 1) Hidden-wake wait-only turn while still waiting: NO empty <article class="ap-turn">, NO empty .ap-work,
  // and TranscriptWaitRow keeps the one Waiting line at the bottom of the pane.
  const waitingTranscript = makeTranscript([{
    turn_id: "turn-wait-only",
    lifecycle: "open",
    system_prompt: true,
    prompt_id: "agent-event-a1-1",
    started_at_ms: 1_000_000,
    user_prompt: { entry_index: 1, entry: { kind: "user_prompt", text: "Inbox: 1 new event; lines starting with > are quoted from it.\n\nEvent 1 (finished). From wake-0.\n> {\"kind\":\"timer\"}" } },
    entries: [toolEntry(2, waitRecord({ id: "wait:work-live:1000000", work_id: "work-live", status: "running", finished_at_ms: null, woken_by: undefined }))],
  } as unknown as SessionHistoryOutlineTurn])

  await act(async () => root.render(
    <PaneWaitContext.Provider value={{ waitEvents: [liveEvent] }}>
      <RoomTranscript agentId="a1" transcript={waitingTranscript} session={session} suppressLiveWait hideClock />
      <TranscriptWaitRow navigator={navigator} agent={agent} events={[liveEvent]} liveness={undefined} session={session} />
    </PaneWaitContext.Provider>,
  ))
  assert.equal(doc.querySelectorAll("article.ap-turn").length, 0, "hidden-wake wait-only turn must not leave an empty turn article while waiting")
  assert.equal(doc.querySelectorAll(".ap-entry.ap-work").length, 0, "suppressed live wait must not leave an empty .ap-work wrapper")
  assert.match(doc.querySelector("[data-wait-row]")?.textContent ?? "", /Waiting for release check/, "bottom Waiting row stays intact while agent waits")

  // 2) Wait wakes up while turn is still open (before next tool call): folds cleanly and is NOT misclassified back to running.
  const wokenOpenTranscript = makeTranscript([{
    turn_id: "turn-wait-only",
    lifecycle: "open",
    system_prompt: true,
    prompt_id: "agent-event-a1-1",
    started_at_ms: 1_000_000,
    user_prompt: { entry_index: 1, entry: { kind: "user_prompt", text: "Inbox: 1 new event; lines starting with > are quoted from it.\n\nEvent 1 (finished). From wake-0.\n> {\"kind\":\"timer\"}" } },
    entries: [toolEntry(2, waitRecord({ id: "wait:work-live:1000000", work_id: "work-live", status: "completed", finished_at_ms: 1_005_000, woken_by: { kind: "source_completed", source_id: "wake-1" } }))],
  } as unknown as SessionHistoryOutlineTurn])

  await act(async () => root.render(
    <PaneWaitContext.Provider value={{ waitEvents: [] }}>
      <RoomTranscript agentId="a1" transcript={wokenOpenTranscript} session={session} suppressLiveWait />
      <TranscriptWaitRow navigator={navigator} agent={agent} events={[]} liveness={undefined} session={session} />
    </PaneWaitContext.Provider>,
  ))
  assert.equal(doc.querySelector("[data-wait-row]"), null, "bottom Waiting row clears once wait ends")
  assert.doesNotMatch(doc.body.textContent ?? "", /Waited 5 s/, "finished wait never flashes as its own line when waking in an open turn")

  // 3) Turn settles with only that wait (plus person-prompt wait-only turn): folds into 'Called 1 tool', no empty turn.
  const settledWaitOnly = makeTranscript([{
    turn_id: "turn-wait-only",
    lifecycle: "completed",
    started_at_ms: 1_000_000,
    completed_at_ms: 1_005_000,
    user_prompt: { entry_index: 1, entry: { kind: "user_prompt", text: "Wait 5s" } },
    entries: [toolEntry(2, waitRecord({ id: "wait:work-live:1000000", work_id: "work-live", status: "completed", finished_at_ms: 1_005_000, woken_by: { kind: "source_completed", source_id: "wake-1" } }))],
  } as unknown as SessionHistoryOutlineTurn])

  await act(async () => root.render(<RoomTranscript agentId="a1" transcript={settledWaitOnly} session={session} suppressLiveWait />))
  assert.equal(doc.querySelectorAll("article.ap-turn").length, 1)
  assert.match(doc.body.textContent ?? "", /Called 1 tool/)
  assert.doesNotMatch(doc.body.textContent ?? "", /Waited 5 s/)
})

test("row 2950: two waits in a row, sub-agent readOnly pane, reload mid-wait & post-wait blobs, old conversations without background/finished_at_ms, and real errors", async t => {
  const { doc, root } = setupDom(t)
  const session = makeSession()

  // 1) Two waits in a row in the same turn -> fold together into 'Called 2 tools'
  const twoWaitsSameTurn = makeTranscript([{
    turn_id: "turn-twice",
    lifecycle: "completed",
    started_at_ms: 1_000_000,
    completed_at_ms: 1_060_000,
    user_prompt: { entry_index: 1, entry: { kind: "user_prompt", text: "Wait twice" } },
    entries: [
      toolEntry(2, waitRecord({ id: "wait:w1:1000000", finished_at_ms: 1_020_000, woken_by: { kind: "source_completed", source_id: "t1" } })),
      toolEntry(3, waitRecord({ id: "wait:w2:1025000", started_at_ms: 1_025_000, finished_at_ms: 1_055_000, woken_by: { kind: "message", source_id: "m2" } })),
    ],
  } as unknown as SessionHistoryOutlineTurn])

  await act(async () => root.render(<RoomTranscript agentId="a1" transcript={twoWaitsSameTurn} session={session} suppressLiveWait />))
  assert.match(doc.body.textContent ?? "", /Called 2 tools/)
  assert.doesNotMatch(doc.body.textContent ?? "", /Waited /)
  await act(async () => { doc.querySelector<HTMLElement>(".ap-run [aria-expanded]")!.click() })
  assert.match(doc.body.textContent ?? "", /Waited 20 s · woken by its source ending/)
  assert.match(doc.body.textContent ?? "", /Waited 30 s · woken by a message/)

  // 2) Sub-agent readOnly conversation + reloaded unloaded provider_tool blob preview + old conversation missing background/finished_at_ms
  const oldPreview = waitRecord({ id: "wait:old-1:1000", background: undefined, finished_at_ms: 1_012_000, started_at_ms: 1_000_000, woken_by: { kind: "child_finished", source_id: "sub-1" } })
  const legacyNoFinished = JSON.stringify({ id: "wait:legacy:1", tool: "chariox.wait", status: "cancelled", background: true, started_at_ms: 1_000_000 })
  const realErrorTool = JSON.stringify({ id: "call-err", tool: "bash", status: "error", title: "Ran npm test", input: { command: "npm test" }, error: "exit code 1", blocks: [{ kind: "text", text: "exit code 1" }] })

  const mixedTranscript = makeTranscript([
    {
      turn_id: "turn-sub-blob",
      lifecycle: "completed",
      started_at_ms: 1_000_000,
      completed_at_ms: 1_020_000,
      user_prompt: { entry_index: 1, entry: { kind: "user_prompt", text: "Sub-agent task" } },
      entries: [],
      blobs: [{
        blob_id: "blob-wait-1",
        kind: "provider_tool",
        sequence_start: 2,
        sequence_end: 2,
        entry_count: 1,
        total_chars: oldPreview.length,
        timestamp_ms: 1_012_000,
        preview: oldPreview,
      }],
    } as unknown as SessionHistoryOutlineTurn,
    {
      turn_id: "turn-legacy-and-err",
      lifecycle: "completed",
      started_at_ms: 2_000_000,
      completed_at_ms: 2_005_000,
      user_prompt: { entry_index: 3, entry: { kind: "user_prompt", text: "Old wait and real error" } },
      entries: [
        toolEntry(4, legacyNoFinished),
        { entry_index: 5, entry: { agent_id: "a1", kind: "provider_output", text: "Done waiting." } },
        toolEntry(6, realErrorTool),
      ],
    } as unknown as SessionHistoryOutlineTurn,
  ])

  await act(async () => root.render(<RoomTranscript agentId="a1" transcript={mixedTranscript} session={session} readOnly suppressLiveWait />))
  const text = doc.body.textContent ?? ""
  assert.doesNotMatch(text, /Waited 12 s/, "reloaded blob preview of a finished wait stays folded in sub-agent conversations")
  assert.match(text, /Waited · cancelled/, "an old stopped wait without its end time stays visible and never reads as still waiting")
  assert.doesNotMatch(text, /Waiting/)
  assert.match(text, /Called 1 tool/, "reloaded blob preview folds immediately before blob loads")
  assert.match(text, /Ran npm test/, "real failed tool call stays visible")
  assert.ok(doc.querySelector(".ap-step.failed"), "real failed tool call keeps .failed class")

  // 3) Reload in the middle of a wait (unloaded running chariox.wait blob preview) -> suppressed in RoomTranscript with no empty turn,
  // then once wait ends after reload -> folds into 'Called 1 tool' with no standalone 'Waited ...' line.
  const midWaitPreview = waitRecord({ id: "wait:reload-mid:1000", status: "running", finished_at_ms: null, woken_by: undefined })
  const midWaitReload = makeTranscript([{
    turn_id: "turn-reload-mid",
    lifecycle: "open",
    system_prompt: true,
    prompt_id: "agent-event-a1-reload",
    started_at_ms: 1_000_000,
    user_prompt: { entry_index: 1, entry: { kind: "user_prompt", text: "Inbox: 1 new event; lines starting with > are quoted from it.\n\nEvent 9 (finished). From wake-9.\n> {\"kind\":\"timer\"}" } },
    entries: [],
    blobs: [{ blob_id: "blob-mid", kind: "provider_tool", sequence_start: 2, sequence_end: 2, entry_count: 1, total_chars: midWaitPreview.length, timestamp_ms: 1_000_000, preview: midWaitPreview }],
  } as unknown as SessionHistoryOutlineTurn])

  await act(async () => root.render(<RoomTranscript agentId="a1" transcript={midWaitReload} session={session} suppressLiveWait hideClock />))
  assert.equal(doc.querySelectorAll("article.ap-turn").length, 0, "reload mid-wait on a wait-only turn leaves zero empty turns")
  assert.doesNotMatch(doc.body.textContent ?? "", /\bWaiting\b|\bWaited\b/)
})

test("row 2950: progressive draw with limit=0 after a trailing entry disappears never drops a real turn", async (t) => {
  const { doc, root } = setupDom(t)
  const frames: Array<() => void> = []
  const origRaf = doc.defaultView!.requestAnimationFrame
  const origCaf = doc.defaultView!.cancelAnimationFrame
  let nextId = 1
  const pending = new Map<number, () => void>()
  doc.defaultView!.requestAnimationFrame = (cb) => {
    const id = nextId++
    pending.set(id, () => cb(performance.now()))
    frames.push(() => {
      const fn = pending.get(id)
      if (fn) { pending.delete(id); fn() }
    })
    return id
  }
  doc.defaultView!.cancelAnimationFrame = (id) => { pending.delete(id) }
  t.after(() => {
    doc.defaultView!.requestAnimationFrame = origRaf
    doc.defaultView!.cancelAnimationFrame = origCaf
  })

  const session = makeSession()
  // Frame 1: progressive draw with initialParts=2 draws the tail of t-prog-1 (parts.length=3, shownFrom=2).
  const initialTranscript = makeTranscript([{
    turn_id: "t-prog-1",
    lifecycle: "open",
    started_at_ms: 1_000_000,
    user_prompt: { entry_index: 1, entry: { kind: "user_prompt", text: "User question 1" } },
    entries: [
      { entry_index: 2, entry: { agent_id: "a1", kind: "provider_output", text: "Real answer 1" } },
      { entry_index: 3, entry: { agent_id: "a1", kind: "provider_error", text: "transient provider error 1" } },
      { entry_index: 4, entry: { agent_id: "a1", kind: "provider_error", text: "transient provider error 2" } },
    ],
  } as unknown as SessionHistoryOutlineTurn])

  await act(async () => root.render(<RoomTranscript agentId="a1" transcript={initialTranscript} session={session} progressive initialParts={2} suppressLiveWait />))

  // Before rAF advances budget: t-prog-1 completes (suppressProviderErrors removes its trailing provider_errors,
  // shrinking parts.length from 3 to 1) and t-prog-2 arrives (2 parts = budget), so t-prog-1 receives limit=0 while shownFrom=2.
  const settledWithSecondTurn = makeTranscript([
    {
      turn_id: "t-prog-1",
      lifecycle: "completed",
      started_at_ms: 1_000_000,
      completed_at_ms: 1_005_000,
      user_prompt: { entry_index: 1, entry: { kind: "user_prompt", text: "User question 1" } },
      entries: [
        { entry_index: 2, entry: { agent_id: "a1", kind: "provider_output", text: "Real answer 1" } },
        { entry_index: 3, entry: { agent_id: "a1", kind: "provider_error", text: "transient provider error 1" } },
        { entry_index: 4, entry: { agent_id: "a1", kind: "provider_error", text: "transient provider error 2" } },
      ],
    } as unknown as SessionHistoryOutlineTurn,
    {
      turn_id: "t-prog-2",
      lifecycle: "completed",
      started_at_ms: 2_000_000,
      completed_at_ms: 2_002_000,
      user_prompt: { entry_index: 5, entry: { kind: "user_prompt", text: "User question 2" } },
      entries: [
        { entry_index: 6, entry: { agent_id: "a1", kind: "provider_output", text: "Real answer 2" } },
      ],
    } as unknown as SessionHistoryOutlineTurn,
  ])

  await act(async () => root.render(<RoomTranscript agentId="a1" transcript={settledWithSecondTurn} session={session} progressive initialParts={2} suppressLiveWait />))

  // Flush progressive rAF ticks (up to 6 frames).
  for (let tick = 0; tick < 6 && frames.length > 0; tick++) {
    const batch = frames.splice(0)
    await act(async () => { for (const fn of batch) fn() })
  }

  const turnIds = [...doc.querySelectorAll("article.ap-turn")].map(el => el.getAttribute("data-turn-id"))
  assert.deepEqual(turnIds, ["t-prog-1", "t-prog-2"], "both turns must stay rendered after progressive draw settles")
  const text = doc.body.textContent ?? ""
  assert.match(text, /User question 1/)
  assert.match(text, /Real answer 1/)
  assert.match(text, /User question 2/)
  assert.match(text, /Real answer 2/)
})

test("row 2950: large readOnly sub-agent turn (>32 rows) ending in >=4 suppressed running waits never vanishes", async (t) => {
  const { doc, root } = setupDom(t)
  const frames: Array<() => void> = []
  const origRaf = doc.defaultView!.requestAnimationFrame
  const origCaf = doc.defaultView!.cancelAnimationFrame
  let nextId = 1
  const pending = new Map<number, () => void>()
  doc.defaultView!.requestAnimationFrame = (cb) => {
    const id = nextId++
    pending.set(id, () => cb(performance.now()))
    frames.push(() => {
      const fn = pending.get(id)
      if (fn) { pending.delete(id); fn() }
    })
    return id
  }
  doc.defaultView!.cancelAnimationFrame = (id) => { pending.delete(id) }
  t.after(() => {
    doc.defaultView!.requestAnimationFrame = origRaf
    doc.defaultView!.cancelAnimationFrame = origCaf
  })

  const entries: Array<Record<string, unknown>> = []
  for (let i = 1; i <= 34; i++) {
    entries.push(toolEntry(i * 2, JSON.stringify({ id: `cmd-${i}`, tool: "bash", status: "completed", title: `Ran step ${i}`, input: { command: `echo step-${i}` } })))
    entries.push({ entry_index: i * 2 + 1, entry: { agent_id: "a1", kind: "provider_output", text: `Sub-agent step ${i}` } })
  }
  for (let w = 0; w < 4; w++) {
    entries.push(toolEntry(100 + w, waitRecord({ id: `wait:sub-${w}:1000`, status: "running", finished_at_ms: null, woken_by: undefined })))
  }

  const transcript = makeTranscript([{
    turn_id: "t-large-readonly",
    lifecycle: "open",
    system_prompt: true,
    prompt_id: "agent-event-a1-99",
    started_at_ms: 1_000_000,
    user_prompt: { entry_index: 1, entry: { kind: "user_prompt", text: "Inbox: 1 new event; lines starting with > are quoted from it.\n\nEvent 99 (finished). From wake-99.\n> {\"kind\":\"timer\"}" } },
    entries,
  } as unknown as SessionHistoryOutlineTurn])

  await act(async () => root.render(<RoomTranscript agentId="a1" transcript={transcript} session={makeSession()} readOnly suppressLiveWait hideClock />))
  for (let tick = 0; tick < 6 && frames.length > 0; tick++) {
    const batch = frames.splice(0)
    await act(async () => { for (const fn of batch) fn() })
  }

  assert.equal(doc.querySelectorAll("article.ap-turn").length, 1, "large readOnly turn must stay mounted and expand")
  const text = doc.body.textContent ?? ""
  assert.match(text, /Sub-agent step 1/, "earliest row must be revealed after rAF grows visibleRows")
  assert.match(text, /Sub-agent step 34/, "newest non-wait row must render immediately")
  assert.doesNotMatch(text, /\bWaiting\b|\bWaited\b/)
})

test("row 2950 (1): active non-stalled 'running opencode-pty since ...' never shows in TranscriptWaitRow or transcriptWaitActive while stalled and long-silent warnings stay", async (t) => {
  const { doc, root } = setupDom(t)
  const session = makeSession()
  const navigator = { kernels: createStore({ byId: {}, order: [] }) } as unknown as Navigator
  const agent: AgentRef = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "a1" }
  const now = Date.now()
  const emptyStops = { waits: [], wakes: [] }

  // Active long command with recent output (or no lastActivityAtMs) -> must NOT render "running opencode-pty since ..."
  const activePty: RoomLiveness = {
    stalled: false,
    events: [],
    lastActivityAtMs: now - 2_000,
    waitingOn: { kind: "tool", detail: "opencode-pty", sinceMs: now - 5 * 60_000 },
  }
  const activePtyNoActivity: RoomLiveness = {
    stalled: false,
    events: [],
    waitingOn: { kind: "tool", detail: "opencode-pty", sinceMs: now - 5 * 60_000 },
  }
  assert.equal(transcriptWaitActive([], activePty, emptyStops, now), false, "active non-stalled tool must not mark transcriptWaitActive")
  assert.equal(transcriptWaitActive([], activePtyNoActivity, emptyStops, now), false, "active non-stalled tool without lastActivityAtMs must not mark transcriptWaitActive")

  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={agent} events={[]} liveness={activePty} session={session} />))
  assert.equal(doc.querySelector("[data-wait-row]"), null, "active 'running opencode-pty since ...' must not render in conversation")
  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={agent} events={[]} liveness={activePtyNoActivity} session={session} />))
  assert.equal(doc.querySelector("[data-wait-row]"), null, "active 'running opencode-pty since ...' (no lastActivityAtMs) must not render in conversation")

  // Truly silent tool (no output for 2 min, row 1283) and stalled provider still show
  const silentTool: RoomLiveness = {
    stalled: false,
    events: [],
    lastActivityAtMs: now - 2 * 60_000,
    waitingOn: { kind: "tool", detail: "bash", sinceMs: now - 2 * 60_000 },
  }
  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={agent} events={[]} liveness={silentTool} session={session} />))
  assert.match(doc.querySelector("[data-wait-row]")?.textContent ?? "", /Running bash · 2 min, no output for 2 min/)

  const stalled: RoomLiveness = {
    stalled: true,
    events: [],
    lastActivityAtMs: now - 4 * 60_000,
    waitingOn: { kind: "tool", detail: "opencode-pty", sinceMs: now - 4 * 60_000 },
  }
  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={agent} events={[]} liveness={stalled} session={session} />))
  assert.match(doc.querySelector('[data-wait-row][data-wait-reason="stalled"]')?.textContent ?? "", /stalled: no provider activity/)
})

test("row 2950 (2): Waiting line shows local 24h screen time without Z in collapsed line and expanded list", async (t) => {
  const prevTz = process.env.TZ
  process.env.TZ = "Europe/Madrid"
  t.after(() => {
    if (prevTz === undefined) delete process.env.TZ
    else process.env.TZ = prevTz
  })
  const { doc, root } = setupDom(t)
  const session = makeSession()
  const navigator = { kernels: createStore({ byId: {}, order: [] }) } as unknown as Navigator
  const agent: AgentRef = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "a1" }
  // 2027-01-01T14:30:00Z -> 15:30 in Europe/Madrid (UTC+1 in January)
  const due1 = Date.UTC(2027, 0, 1, 14, 30, 0)
  const due2 = Date.UTC(2027, 0, 1, 15, 45, 0)
  const now = Date.UTC(2027, 0, 1, 13, 0, 0)
  const events: RoomWaitEvent[] = [
    { id: "w1", kind: "timer", label: "timer check build", sinceMs: now, dueAtMs: due1, taskId: "t1", waitStartedAtMs: now, cancelWakeId: "w1" },
    { id: "w2", kind: "timer", label: "timer release check", sinceMs: now, dueAtMs: due2, taskId: "t1", waitStartedAtMs: now, cancelWakeId: "w2" },
  ]
  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={agent} events={events} liveness={undefined} session={session} />))
  const collapsed = doc.querySelector("[data-wait-row]")?.textContent ?? ""
  assert.match(collapsed, /Waiting for check build \(due 15:30\) and 1 more/)
  assert.doesNotMatch(collapsed, /Z|UTC|AM|PM/i)

  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-wait-row] button[aria-expanded]")!.click() })
  const expanded = doc.querySelector("[data-wait-row]")?.textContent ?? ""
  assert.match(expanded, /due 15:30/)
  assert.match(expanded, /due 16:45/)
  assert.doesNotMatch(expanded, /Z|UTC|AM|PM/i)
})

test("row 2950 (3): hidden wake turns in parent and readOnly sub-agent panes close the empty inter-turn gap", async (t) => {
  const { dom, doc, root } = setupDom(t)
  const style = doc.createElement("style")
  style.textContent = paneStyles
  doc.head.appendChild(style)

  const session = makeSession()
  const turns: SessionHistoryOutlineTurn[] = [
    {
      turn_id: "t-first",
      lifecycle: "completed",
      started_at_ms: 1_000_000,
      completed_at_ms: 1_005_000,
      user_prompt: { entry_index: 1, entry: { kind: "user_prompt", text: "Set a timer and reply SUB-AWAKE-26." } },
      entries: [
        toolEntry(2, waitRecord({ id: "wait:sub:1000", status: "completed", woken_by: { kind: "source_completed" } })),
        { entry_index: 3, entry: { agent_id: "sub-1", kind: "provider_output", text: "Scheduled timer." } },
      ],
    } as unknown as SessionHistoryOutlineTurn,
    {
      turn_id: "t-wake",
      lifecycle: "completed",
      system_prompt: true,
      prompt_id: "agent-event-sub-1-40",
      started_at_ms: 1_045_000,
      completed_at_ms: 1_046_000,
      user_prompt: {
        entry_index: 4,
        entry: {
          kind: "user_prompt",
          text: "Inbox: 1 new event; lines starting with > are quoted from it.\n\nEvent 40 (finished, arrived 2027-01-01T19:22:00.000Z). From wake-40.\n> {\"kind\":\"timer\"}",
        },
      },
      entries: [
        { entry_index: 5, entry: { agent_id: "sub-1", kind: "provider_output", text: "SUB-AWAKE-26" } },
      ],
    } as unknown as SessionHistoryOutlineTurn,
  ]

  for (const readOnly of [false, true]) {
    await act(async () => root.render(<RoomTranscript agentId="sub-1" transcript={makeTranscript(turns)} session={session} readOnly={readOnly} suppressLiveWait />))
    const articles = [...doc.querySelectorAll<HTMLElement>("article.ap-turn")]
    assert.equal(articles.length, 2, `readOnly=${readOnly}: both turns render`)
    assert.equal(articles[1]!.dataset.hiddenHead, "true", `readOnly=${readOnly}: hidden-head wake turn must mark data-hidden-head`)
    const wakeStyle = dom.window.getComputedStyle(articles[1]!)
    assert.equal(wakeStyle.marginTop, "0px", `readOnly=${readOnly}: hidden-head wake turn must leave 0px inter-turn margin gap`)
    assert.equal(wakeStyle.paddingTop, "0px", `readOnly=${readOnly}: hidden-head wake turn must leave 0px top padding gap`)
  }
})

test("row 2950 (4): 'Waited for updates' from provider-prefixed events.yield folds into 'Called 1 tool' before and after wake", async (t) => {
  const { doc, root } = setupDom(t)
  const session = makeSession()
  const yieldToolNames = [
    "chariox.events.yield",
    "mcp__chariox__events_yield",
    "mcp__chariox__chariox_events_yield",
    "mcp__chariox_local__chariox_events_yield",
    "chariox_chariox_events_yield",
    "mcp_chariox_chariox_events_yield",
  ]
  for (const toolName of yieldToolNames) {
    const transcript = makeTranscript([
      {
        turn_id: `t-yield-${toolName}`,
        lifecycle: "completed",
        started_at_ms: 1_000_000,
        completed_at_ms: 1_002_000,
        user_prompt: { entry_index: 1, entry: { kind: "user_prompt", text: "Wait 60s and check again." } },
        entries: [
          { entry_index: 2, entry: { agent_id: "a1", kind: "provider_output", text: "I set a 60-second timer." } },
          toolEntry(3, JSON.stringify({ id: "yield-1", tool: toolName, status: "completed", input: { registration_ids: ["r1"], reason: "60s check" }, output: "{\"yield_requested\":true}" })),
          { entry_index: 4, entry: { agent_id: "a1", kind: "provider_output", text: "I will report after it fires." } },
        ],
      } as unknown as SessionHistoryOutlineTurn,
      {
        turn_id: `t-after-wake-${toolName}`,
        lifecycle: "completed",
        system_prompt: true,
        prompt_id: "agent-event-a1-55",
        started_at_ms: 1_062_000,
        completed_at_ms: 1_064_000,
        user_prompt: { entry_index: 5, entry: { kind: "user_prompt", text: "Inbox: 1 new event; lines starting with > are quoted from it.\n\nEvent 55 (finished). From wake-55.\n> {\"kind\":\"timer\"}" } },
        entries: [
          toolEntry(6, waitRecord({ id: "wait:w1:1000", status: "completed", woken_by: { kind: "source_completed" } })),
          { entry_index: 7, entry: { agent_id: "a1", kind: "provider_output", text: "Second reading: 20:51:15" } },
        ],
      } as unknown as SessionHistoryOutlineTurn,
    ])
    await act(async () => root.render(<RoomTranscript agentId="a1" transcript={transcript} session={session} suppressLiveWait />))
    const collapsed = doc.body.textContent ?? ""
    assert.doesNotMatch(collapsed, /Waited for updates|Waited 14 min/, `${toolName}: 'Waited for updates' must never stand as a collapsed line`)
    assert.match(collapsed, /Called 1 tool/, `${toolName}: single yield call must fold into 'Called 1 tool'`)
  }
})
