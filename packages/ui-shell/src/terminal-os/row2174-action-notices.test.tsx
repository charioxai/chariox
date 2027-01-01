// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { fireEvent } from "@testing-library/react"
import { createStore, type AssistantView, type KernelEntry, type PromptFailure, type RoomSession, type RoomState } from "@chariox/terminal-domain"
import { initialShellState, openWindow } from "@chariox/terminal-os-model"
import { openProgram } from "./programs/open-program.js"
import { FakeKernel, id, memoryStorage, mount } from "./shell-test-support.js"
import { NodeSettings } from "./workflows/node-settings.js"
import { promptBarStyles } from "./prompt-bar-styles.js"

const tick = (ms = 25) => act(async () => { await new Promise(resolve => setTimeout(resolve, ms)) })

test("row 2174: Room and Assistant Prompt bar show Stop failure inline in the prompt box without a standing card, at 1440 and 390", async t => {
  assert.match(promptBarStyles, /\.prompt-bar-note\.prompt-bar-error\s*\{[^}]*color:\s*var\(--danger\)/, "prompt-bar-error uses danger color in base prompt styles")
  assert.match(promptBarStyles, /\[data-phone-expanded="false"\] \.prompt-box:has\(> \.prompt-bar-note\)\s*\{[^}]*flex-wrap:\s*wrap/, "phone collapsed prompt box wraps full-width note row above controls")
  assert.match(promptBarStyles, /\[data-phone-expanded="false"\] \.prompt-box > \.prompt-bar-note\s*\{[^}]*flex:\s*0 0 100%/, "phone prompt note spans full row width")

  for (const width of [1440, 390] as const) {
    for (const place of ["room", "assistant"] as const) {
      const kernel = new FakeKernel(id("k1"))
      const entries: KernelEntry[] = [{ kernelId: kernel.kernelId, displayName: "studio", issuer: "cloud", presence: "online" }]
      const assistant: AssistantView = {
        assistant_id: "asst-1",
        name: "Helper",
        provider: "claude",
        is_default: true,
        thread: { session_id: "hidden-1", agent_id: "helper-1" },
        created_at_ms: 1,
        activity: "working",
      }
      if (place === "assistant") {
        kernel.assistants = [assistant]
      } else {
        kernel.working = true
      }
      kernel.setStatus({ state: "ready", protocol: 1041 })

      const shell = place === "assistant"
        ? openProgram(initialShellState(), { programId: "assistants", kernelId: null, assistantKey: "k1/asst-1" })
        : openWindow(initialShellState(), { id: "", kind: "room", title: "Release", kernel: "k1", roomId: "room-1" })

      const page = await mount(t, {
        compact: width === 390,
        entries,
        kernels: [kernel],
        storage: memoryStorage(),
        shell,
        beforeStart: ({ doc }) => { Object.defineProperty(doc.defaultView!, "innerWidth", { value: width }) },
      })
      await tick(40)

      const targetAgent = place === "assistant"
        ? { kernelId: kernel.kernelId, sessionId: "hidden-1", agentId: "helper-1" }
        : { kernelId: kernel.kernelId, sessionId: "room-1", agentId: "agent-1" }

      assert.equal(page.doc.querySelector("[data-prompt-stop-error]"), null, `${place} ${width}: quiet before stop fails`)

      await act(async () => {
        page.navigator.prompts.fail({
          agent: targetAgent,
          action: "stop",
          kernelName: "studio",
          cause: { kind: "refused", reason: "the machine has not answered the Stop and this turn is still running" },
        })
      })
      await tick(40)

      const note = page.doc.querySelector<HTMLElement>("[data-prompt-bar] .prompt-box > [data-prompt-stop-error]")
      assert.ok(note, `${place} ${width}: Stop failure renders inline inside .prompt-box`)
      assert.equal(note.tagName, "P")
      assert.equal(note.getAttribute("role"), "alert")
      assert.equal(note.closest(".ap-error-final"), null, "no standing error card in the way")
      assert.match(note.textContent ?? "", /did not stop this turn.*Press Stop to try again\./)

      await act(async () => {
        page.navigator.prompts.dismissFailure(targetAgent, "stop")
      })
      await tick(20)
      assert.equal(page.doc.querySelector("[data-prompt-stop-error]"), null, `${place} ${width}: clears once dismissed`)
      await page.dispose()
    }
  }
})

test("row 2174: Workflow NodeSettings shows Stop failure, button refusal, and room notices inline", async t => {
  const originalWindow = globalThis.window
  const originalDocument = globalThis.document
  const originalAct = (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
    Object.assign(globalThis, { window: originalWindow, document: originalDocument, IS_REACT_ACT_ENVIRONMENT: originalAct })
  })

  const agentRef = { kernelId: id("k1"), sessionId: "room-1", agentId: "agent-1" }
  const failures = createStore<readonly PromptFailure[]>([])
  const navigator = {
    launch: createStore({ byKernel: {} }),
    kernels: createStore({ byId: { k1: { name: "studio" } } }),
    prompts: {
      failures,
      configuration: async () => null,
      submit: async () => {},
    },
    stops: {
      turns: createStore([]),
      ends: createStore({}),
      stop: () => {},
    },
  } as unknown as Parameters<typeof NodeSettings>[0]["navigator"]

  const roomState = createStore<RoomState>({
    refreshing: false,
    phase: "ready",
    title: "NoticeRoom",
    setup: [],
    viewerOwnsRoom: true,
    collaborators: [],
    agents: [{
      id: "agent-1",
      name: "worker",
      provider: "codex",
      model: "stand-in-model",
      effort: "low",
      mode: "build",
      permission: "yolo",
      status: "working",
      unread: false,
      hidden: false,
      banners: [],
    }],
    interactions: [],
    decisions: [],
    sudoWindows: [],
    transcripts: {
      "agent-1": {
        revision: "r1",
        turns: [],
        cursor: null,
        paging: false,
        error: null,
        blobs: {},
        blobErrors: {},
        loadingBlobs: [],
      },
    },
    roomNotices: [{
      entry_index: 1,
      entry: {
        kind: "notice",
        notice_kind: "error",
        text: "Notification for workflow run `run-1` expired before entry submission.",
        timestamp_ms: Date.UTC(2027, 0, 1, 12, 0, 0),
      },
    }] as unknown as RoomState["roomNotices"],
    error: null,
  })
  const room = { kernelId: id("k1"), roomId: "room-1", state: roomState } as unknown as RoomSession
  const controller = {
    state: createStore({ phase: "ready", session: null, providerRuns: new Map(), error: null }),
    design: async () => { throw new Error("Node alias is already taken (code=conflict retryable=false)") },
  } as unknown as Parameters<typeof NodeSettings>[0]["controller"]

  const node = { id: "node-1", agent_id: "agent-1", public_label: "worker", instructions: "", max_turns: null } as Parameters<typeof NodeSettings>[0]["node"]
  const workflow = { id: "wf-1", alias: "NoticeFlow", nodes: [node], edges: [], endpoints: [], schemas: [] } as unknown as Parameters<typeof NodeSettings>[0]["workflow"]

  await act(async () => {
    root.render(
      <NodeSettings
        node={node}
        workflow={workflow}
        agent={{ id: "agent-1", alias: "worker", provider: "codex", model: "stand-in-model", variant: "low", mode: "build", permission: "yolo" } as never}
        controller={controller}
        room={room}
        navigator={navigator}
        kernelId={id("k1")}
        roomId="room-1"
      />,
    )
  })

  // 1. Clicking Save alias when refused shows inline alert sentence beside the inspector controls.
  const saveAlias = [...host.querySelectorAll<HTMLButtonElement>("button")].find(b => b.textContent === "Save alias")!
  await act(async () => { fireEvent.click(saveAlias) })
  await tick(20)
  const actionAlert = host.querySelector<HTMLElement>(".workflow-settings-notice.error[role='alert']:not([data-stop-outcome])")
  assert.ok(actionAlert && !actionAlert.hidden, "failed Save alias shows inline alert sentence")
  assert.match(actionAlert.textContent ?? "", /Node alias is already taken/)

  // 2. Stop failure shows inline alert sentence in the stop outcome line.
  await act(async () => {
    failures.update(() => [{
      agent: agentRef,
      action: "stop",
      kernelName: "studio",
      cause: { kind: "refused", reason: "the machine has not answered the Stop and this turn is still running" },
    }])
  })
  await tick(20)
  const stopAlert = host.querySelector<HTMLElement>("[data-stop-outcome][role='alert']")
  assert.ok(stopAlert && !stopAlert.hidden, "failed Stop shows inline alert sentence")
  assert.match(stopAlert.textContent ?? "", /did not stop this turn.*Press Stop to try again\./)

  // 3. Traces tab displays room-level workflow error notices inside RoomTranscript and places stop failure right above the Stop button.
  const tracesTab = [...host.querySelectorAll<HTMLButtonElement>("[role='tab']")].find(b => b.textContent === "Traces")!
  await act(async () => { fireEvent.click(tracesTab) })
  await tick(20)
  assert.match(host.textContent ?? "", /Notification for workflow run `run-1` expired before entry submission\./)
  const traceStopAlerts = host.querySelectorAll<HTMLElement>(".workflow-node-traces [data-stop-outcome][role='alert']")
  assert.equal(traceStopAlerts.length, 1, "Traces tab renders a single inline stop failure notice")
  assert.equal(host.querySelectorAll("[data-stop-outcome]").length, 1, "stop outcome is never duplicated across inspector regions")
  const actionsRow = host.querySelector(".workflow-node-traces .workflow-node-field-actions")
  assert.equal(traceStopAlerts[0]?.nextElementSibling, actionsRow, "stop failure sits immediately above the Stop button row")
})

test("row 2174: inbox_deferred notice renders inline without a bordered alert box and clears once a later turn starts", async t => {
  const { RoomTranscript } = await import("./room-transcript.js")
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })

  const noticeText = "A message from lead is waiting for worker, which you stopped. It is delivered after your next prompt to worker, or once worker gets a new parent."
  const roomState = createStore<RoomState>({
    phase: "ready",
    refreshing: false,
    title: "NoticeRoom",
    setup: [],
    viewerOwnsRoom: true,
    collaborators: [],
    agents: [],
    interactions: [],
    decisions: [],
    sudoWindows: [],
    transcripts: {},
    roomNotices: [],
    error: null,
  })
  const session = { kernelId: id("k1"), roomId: "room-1", state: roomState } as unknown as RoomSession

  // 1. In-turn inbox_deferred notice after a stopped turn: rendered inline (ap-queue-notice, role="status"), NO bordered red .ap-error-final box.
  const stoppedTurn = {
    turn_id: "turn-1",
    prompt_id: "p1",
    lifecycle: "cancelled",
    started_at_ms: Date.UTC(2027, 0, 1, 12, 0, 0),
    completed_at_ms: Date.UTC(2027, 0, 1, 12, 0, 1),
    user_prompt: { entry_index: 1, text: "Run task" },
    entries: [
      { entry_index: 1, entry: { kind: "user_prompt", agent_id: "worker", text: "Run task", timestamp_ms: Date.UTC(2027, 0, 1, 12, 0, 0) } },
      { entry_index: 2, entry: { kind: "notice", agent_id: "worker", notice_kind: "error", notice_reason: "inbox_deferred", text: noticeText, timestamp_ms: Date.UTC(2027, 0, 1, 12, 0, 5) } },
    ],
  }
  const transcriptWaiting = {
    revision: "r1",
    turns: [stoppedTurn],
    cursor: null,
    paging: false,
    error: null,
    blobs: {},
    blobErrors: {},
    loadingBlobs: [],
  } as never

  await act(async () => {
    root.render(<RoomTranscript progressive={false} agentId="worker" transcript={transcriptWaiting} session={session} />)
  })
  const inlineNotice = host.querySelector<HTMLElement>(".ap-queue-notice[role='status']")
  assert.ok(inlineNotice, "inbox_deferred renders as inline .ap-queue-notice with role='status'")
  assert.match(inlineNotice.textContent ?? "", /is waiting for worker, which you stopped/)
  assert.equal(host.querySelector(".ap-error-final"), null, "inbox_deferred must NOT render inside a bordered red .ap-error-final alert box")

  // 2. Once a later turn starts (owner sends next prompt or new parent delivers held message), the waiting-message notice goes away by itself.
  const nextTurn = {
    turn_id: "turn-2",
    prompt_id: "p2",
    lifecycle: "completed",
    started_at_ms: Date.UTC(2027, 0, 1, 12, 1, 0),
    completed_at_ms: Date.UTC(2027, 0, 1, 12, 1, 2),
    user_prompt: { entry_index: 3, text: "Continue" },
    entries: [
      { entry_index: 3, entry: { kind: "user_prompt", agent_id: "worker", text: "Continue", timestamp_ms: Date.UTC(2027, 0, 1, 12, 1, 0) } },
      { entry_index: 4, entry: { kind: "agent_output", agent_id: "worker", text: "Done.", timestamp_ms: Date.UTC(2027, 0, 1, 12, 1, 2) } },
    ],
  }
  const transcriptDelivered = {
    revision: "r2",
    turns: [stoppedTurn, nextTurn],
    cursor: null,
    paging: false,
    error: null,
    blobs: {},
    blobErrors: {},
    loadingBlobs: [],
  } as never

  await act(async () => {
    root.render(<RoomTranscript progressive={false} agentId="worker" transcript={transcriptDelivered} session={session} />)
  })
  assert.equal(host.querySelector(".ap-queue-notice"), null, "inbox_deferred notice clears by itself once a later turn starts")
  assert.doesNotMatch(host.textContent ?? "", /is waiting for worker, which you stopped/)

  // 3. Leading inbox_deferred notice (before any turn): renders inline without .ap-error-final, then clears once a turn starts.
  const leadingNotice = [{
    entry_index: 1,
    entry: { kind: "notice", agent_id: "worker", notice_kind: "error", notice_reason: "inbox_deferred", text: noticeText, timestamp_ms: Date.UTC(2027, 0, 1, 12, 0, 5) },
  }]
  const transcriptLeadingObj = {
    revision: "r3",
    turns: [],
    notices: leadingNotice,
    cursor: null,
    paging: false,
    error: null,
    blobs: {},
    blobErrors: {},
    loadingBlobs: [],
  }
  await act(async () => {
    root.render(<RoomTranscript progressive={false} agentId="worker" transcript={transcriptLeadingObj as never} session={session} />)
  })
  assert.ok(host.querySelector(".ap-queue-notice[role='status']"), "leading inbox_deferred renders inline without .ap-error-final")
  assert.equal(host.querySelector(".ap-error-final"), null, "leading inbox_deferred must NOT render inside .ap-error-final")

  const transcriptLeadingDelivered = { ...transcriptLeadingObj, revision: "r4", turns: [nextTurn] } as never
  await act(async () => {
    root.render(<RoomTranscript progressive={false} agentId="worker" transcript={transcriptLeadingDelivered} session={session} />)
  })
  assert.equal(host.querySelector(".ap-queue-notice"), null, "leading inbox_deferred clears once a turn starts")
  assert.doesNotMatch(host.textContent ?? "", /is waiting for worker, which you stopped/)
})

test("row 2174: sudo_inbox_deferred notice stays visible across correlated sudo wakes and clears once sudo ends", async t => {
  const { RoomTranscript } = await import("./room-transcript.js")
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })

  const sudoNoticeText = "Deferred inbox event 7 from lead: agent worker is running sudo-bound work for its owner. It is delivered as a regular turn once that work ends, its window expires or it is revoked."
  const roomState = createStore<RoomState>({
    phase: "ready",
    refreshing: false,
    title: "NoticeRoom",
    setup: [],
    viewerOwnsRoom: true,
    collaborators: [],
    agents: [],
    interactions: [],
    decisions: [],
    sudoWindows: [{ id: "sudo-1", agentId: "worker" } as never],
    transcripts: {},
    roomNotices: [],
    error: null,
  })
  const session = { kernelId: id("k1"), roomId: "room-1", state: roomState } as unknown as RoomSession

  const deferredTurn = {
    turn_id: "turn-1",
    prompt_id: "p1",
    lifecycle: "completed",
    started_at_ms: Date.UTC(2027, 0, 1, 12, 0, 0),
    completed_at_ms: Date.UTC(2027, 0, 1, 12, 0, 1),
    user_prompt: { entry_index: 1, text: "Start sudo work" },
    entries: [
      { entry_index: 1, entry: { kind: "user_prompt", agent_id: "worker", text: "Start sudo work", timestamp_ms: Date.UTC(2027, 0, 1, 12, 0, 0) } },
      { entry_index: 2, entry: { kind: "notice", agent_id: "worker", notice_kind: "error", notice_reason: "sudo_inbox_deferred", text: sudoNoticeText, timestamp_ms: Date.UTC(2027, 0, 1, 12, 0, 5) } },
    ],
  }
  const correlatedSudoWakeTurn = {
    turn_id: "turn-2",
    prompt_id: "p2",
    lifecycle: "completed",
    started_at_ms: Date.UTC(2027, 0, 1, 12, 0, 10),
    completed_at_ms: Date.UTC(2027, 0, 1, 12, 0, 12),
    user_prompt: { entry_index: 3, text: "Correlated sudo wake" },
    entries: [
      { entry_index: 3, entry: { kind: "user_prompt", agent_id: "worker", text: "Correlated sudo wake", timestamp_ms: Date.UTC(2027, 0, 1, 12, 0, 10) } },
      { entry_index: 4, entry: { kind: "agent_output", agent_id: "worker", text: "Still in sudo.", timestamp_ms: Date.UTC(2027, 0, 1, 12, 0, 12) } },
    ],
  }

  // 1. Correlated sudo wake started turn-2 while sudo window is still active: unrelated message is still waiting,
  //    so the sudo_inbox_deferred notice MUST remain visible inline (no .ap-error-final box).
  await act(async () => {
    root.render(<RoomTranscript progressive={false} agentId="worker" transcript={{ revision: "r1", turns: [deferredTurn, correlatedSudoWakeTurn], cursor: null, paging: false, error: null, blobs: {}, blobErrors: {}, loadingBlobs: [] } as never} session={session} />)
  })
  const stillWaiting = host.querySelector<HTMLElement>(".ap-queue-notice[role='status']")
  assert.ok(stillWaiting, "sudo_inbox_deferred stays visible inline while sudo window is active despite correlated wake turn")
  assert.match(stillWaiting.textContent ?? "", /running sudo-bound work/)
  assert.equal(host.querySelector(".ap-error-final"), null, "sudo_inbox_deferred must NOT render inside .ap-error-final")

  // 2. Once sudo ends (sudoWindows clears) and a later turn has run, the notice goes away by itself.
  await act(async () => {
    roomState.update(current => ({ ...current, sudoWindows: [] }))
  })
  assert.equal(host.querySelector(".ap-queue-notice"), null, "sudo_inbox_deferred clears by itself once sudo ends")
  assert.doesNotMatch(host.textContent ?? "", /running sudo-bound work/)
})
