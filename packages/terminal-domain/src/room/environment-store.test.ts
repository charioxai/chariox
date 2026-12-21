// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import {
  RoomEnvironmentStore,
  isValidRoomEnvironmentKeyboardKey,
  projectRoomEnvironment,
} from "./environment-store.js"
import { parseRoomEnvironmentStateResponse } from "@chariox/kernel-transport/room-environment-requests"

test("Room Environment store exposes explicit loading, unsupported, and unavailable states", () => {
  const store = new RoomEnvironmentStore()

  assert.equal(store.stateFor("session-1", 336, true).status, "loading")
  assert.equal(store.stateFor("session-1", 268, true).status, "unsupported")
  assert.equal(store.stateFor("session-1", 336, false).status, "unavailable")
  assert.equal(store.stateFor(null, 336, true).status, "unavailable")

  const load = store.beginLoad("session-1", 336, true)
  assert.ok(load)
  assert.equal(store.stateFor("session-1", 336, true).status, "loading")
  assert.equal(store.beginLoad("session-1", 336, true), null)

  store.loadSucceeded("session-1", load, roomEnvironmentResponse("session-1"))
  assert.equal(store.stateFor("session-1", 336, true).status, "ready")

  const refresh = store.beginLoad("session-2", 336, true)
  assert.ok(refresh)
  assert.equal(store.loadSucceeded("session-1", refresh, roomEnvironmentResponse("session-1")), false)
  assert.equal(store.loadFailed("session-2", refresh, new Error("kernel unavailable")), true)
  assert.equal(store.stateFor("session-2", 336, true).status, "error")
  assert.match(store.stateFor("session-2", 336, true).message, /kernel unavailable/)
})

test("Room Environment keyboard chord validation matches the kernel's ASCII graphic fence", () => {
  assert.equal(isValidRoomEnvironmentKeyboardKey("Ctrl+A"), true)
  assert.equal(isValidRoomEnvironmentKeyboardKey("Enter"), true)
  assert.equal(isValidRoomEnvironmentKeyboardKey(""), false)
  assert.equal(isValidRoomEnvironmentKeyboardKey("-invalid"), false)
  assert.equal(isValidRoomEnvironmentKeyboardKey("Ctrl A"), false)
  assert.equal(isValidRoomEnvironmentKeyboardKey("é"), false)
  assert.equal(isValidRoomEnvironmentKeyboardKey("A".repeat(129)), false)
})

test("Room Environment projection keeps mode, focused tab, actor presence, ownership, and active actions read-only", () => {
  const snapshot = parseRoomEnvironmentStateResponse(roomEnvironmentResponse("session-1"), "session-1")
  const projection = projectRoomEnvironment(snapshot)

  assert.equal(projection.mode, "mixed")
  assert.equal(projection.focusedTab?.title, "Example")
  assert.equal(projection.actors[0]?.display_label, "Browser agent")
  assert.equal(projection.inputOwners[0]?.actor_id, "agent-1")
  assert.equal(projection.activeActions.length, 2)
  assert.equal(projection.completedActions.length, 2)
  assert.equal(projection.completedActions[0]?.action_id, "action-3")
  assert.equal(projection.completedActions[0]?.actor_id, "agent-1")
  assert.deepEqual(projection.completedActions[0]?.targets, [{ kind: "desktop" }])
  assert.deepEqual(projection.completedActions[0]?.outcome, { status: "completed" })
  assert.equal(projection.completedActions[1]?.state, "failed")
  assert.deepEqual(projection.completedActions[1]?.outcome, { status: "failed", code: "process_lost" })
  assert.equal(projection.actorLabelById.get("agent-1"), "Browser agent")
})

test("Room Environment store replays only from the current cursor and refreshes authoritatively on events", () => {
  const store = new RoomEnvironmentStore()
  const load = store.beginLoad("session-1", 336, true)
  assert.ok(load)
  assert.equal(store.loadSucceeded("session-1", load, roomEnvironmentResponse("session-1")), true)
  assert.equal(store.beginReplay("session-1", 274, true), null)

  const replay = store.beginReplay("session-1", 336, true)
  assert.ok(replay)
  assert.deepEqual(replay, {
    sessionId: "session-1",
    sequence: 2,
    cursor: 9,
    environmentId: "environment-1",
    runtimeGeneration: 4,
    expectedViewportRevision: 2,
  })
  assert.deepEqual(store.replaySucceeded("session-1", replay, replayResponse(10)), {
    kind: "refresh",
    nextCursor: 10,
  })
  assert.equal(store.stateFor("session-1", 336, true).status, "ready")
  assert.equal(store.stateFor("session-1", 336, true).environment?.event_cursor, 9)

  const refresh = store.beginLoad("session-1", 336, true, { force: true })
  assert.ok(refresh)
  assert.equal(store.stateFor("session-1", 336, true).status, "loading")
  assert.equal(store.stateFor("session-1", 336, true).environment?.event_cursor, 9)
  assert.match(store.stateFor("session-1", 336, true).message, /Refreshing/)
  assert.equal(store.loadSucceeded("session-1", refresh, roomEnvironmentResponse("session-1", 10)), true)
  assert.equal(store.stateFor("session-1", 336, true).environment?.event_cursor, 10)

  const snapshotReplay = store.beginReplay("session-1", 336, true)
  assert.ok(snapshotReplay)
  assert.deepEqual(store.replaySucceeded("session-1", snapshotReplay, {
    RoomEnvironmentEvents: {
      replay: {
        SnapshotRequired: {
          snapshot: (roomEnvironmentResponse("session-1", 11).RoomEnvironmentState as Record<string, unknown>).environment,
        },
      },
    },
  }), { kind: "snapshot" })
  assert.equal(store.stateFor("session-1", 336, true).environment?.event_cursor, 11)
})

test("background Room event replay keeps the existing View and desktop control steady", () => {
  const store = new RoomEnvironmentStore()
  const initial = store.beginLoad("session-1", 336, true)
  assert.ok(initial)
  assert.equal(store.loadSucceeded("session-1", initial, roomEnvironmentResponse("session-1")), true)

  const replay = store.beginReplay("session-1", 336, true)
  assert.ok(replay)
  const duringReplay = store.stateFor("session-1", 336, true)
  assert.equal(duringReplay.status, "ready")
  assert.equal(duringReplay.message, "")
  assert.equal(duringReplay.environment?.environment_id, "environment-1")
  const desktopControl = store.controlFor("session-1", 336, true, "user:user-1")
  assert.equal(desktopControl.status, "not_owner")
  assert.equal(desktopControl.ownerActorId, "agent-1")
  assert.equal(desktopControl.canTakeover, true)

  const takeover = store.beginTakeover("session-1", 336, true, "user:user-1")
  assert.ok(takeover)
  assert.deepEqual(store.replaySucceeded("session-1", replay, replayResponse(10)), { kind: "complete" })
  assert.equal(store.controlFor("session-1", 336, true, "user:user-1").status, "pending")

  const forcedRefresh = store.beginLoad("session-1", 336, true, { force: true })
  assert.equal(forcedRefresh, null)
})

test("Room Environment store fails closed on stale replay generation and guards session responses", () => {
  const store = new RoomEnvironmentStore()
  const load = store.beginLoad("session-1", 336, true)
  assert.ok(load)
  store.loadSucceeded("session-1", load, roomEnvironmentResponse("session-1"))
  const replay = store.beginReplay("session-1", 336, true)
  assert.ok(replay)

  assert.deepEqual(
    store.replaySucceeded("other-session", replay, replayResponse(10)),
    { kind: "complete" },
  )
  assert.throws(
    () => store.replaySucceeded("session-1", replay, replayResponse(10, 3)),
    /runtime generation is stale/,
  )
  assert.equal(store.replayFailed("session-1", replay, new Error("replay mismatch")), true)
  assert.equal(store.stateFor("session-1", 336, true).status, "error")

  const refresh = store.beginLoad("session-1", 336, true, { force: true })
  assert.ok(refresh)
  assert.equal(store.loadSucceeded("session-1", refresh, roomEnvironmentResponse("session-1", 10)), true)
  assert.equal(store.stateFor("session-1", 336, true).status, "ready")
})

test("Room Environment store fences forced loads and takeover/release snapshots to identity and viewport", () => {
  const store = new RoomEnvironmentStore()
  const initial = store.beginLoad("session-1", 336, true)
  assert.ok(initial)
  assert.equal(store.loadSucceeded("session-1", initial, roomEnvironmentResponse("session-1")), true)

  const forced = store.beginLoad("session-1", 336, true, { force: true })
  assert.ok(forced)
  assert.throws(
    () => store.loadSucceeded("session-1", forced, roomEnvironmentResponse("session-1", 10, 4, "agent-1", "environment-old")),
    /selected environment/,
  )

  const viewportStore = new RoomEnvironmentStore()
  const viewportInitial = viewportStore.beginLoad("session-1", 336, true)
  assert.ok(viewportInitial)
  assert.equal(viewportStore.loadSucceeded("session-1", viewportInitial, roomEnvironmentResponse("session-1")), true)
  const staleViewport = viewportStore.beginLoad("session-1", 336, true, { force: true })
  assert.ok(staleViewport)
  assert.throws(
    () => viewportStore.loadSucceeded("session-1", staleViewport, roomEnvironmentResponse("session-1", 10, 4, "agent-1", "environment-1", 1)),
    /older viewport revision/,
  )

  const takeoverStore = new RoomEnvironmentStore()
  const takeoverInitial = takeoverStore.beginLoad("session-1", 336, true)
  assert.ok(takeoverInitial)
  assert.equal(takeoverStore.loadSucceeded("session-1", takeoverInitial, roomEnvironmentResponse("session-1")), true)
  const takeover = takeoverStore.beginTakeover("session-1", 336, true, "user:user-1")
  assert.ok(takeover)
  assert.throws(
    () => takeoverStore.takeoverSucceeded("session-1", takeover, {
      RoomEnvironmentTakeoverUpdated: {
        outcome: { state: "granted" },
        environment: (roomEnvironmentResponse("session-1", 10, 3).RoomEnvironmentState as Record<string, unknown>).environment,
      },
    }),
    /older runtime generation/,
  )

  const releaseStore = new RoomEnvironmentStore()
  const releaseInitial = releaseStore.beginLoad("session-1", 336, true)
  assert.ok(releaseInitial)
  assert.equal(releaseStore.loadSucceeded("session-1", releaseInitial, roomEnvironmentResponse("session-1", 9, 4, "user:user-1")), true)
  const release = releaseStore.beginRelease("session-1", 336, true, "user:user-1")
  assert.ok(release)
  assert.throws(
    () => releaseStore.releaseSucceeded("session-1", release, {
      RoomEnvironmentInputReleased: {
        environment: (roomEnvironmentResponse("session-1", 10, 4, "user:user-1", "environment-1", 1).RoomEnvironmentState as Record<string, unknown>).environment,
      },
    }),
    /older viewport revision/,
  )
})

test("Room Environment control state fails closed for disconnected, unsupported, and non-owner callers", () => {
  const store = new RoomEnvironmentStore()
  const load = store.beginLoad("session-1", 336, true)
  assert.ok(load)
  assert.equal(store.loadSucceeded("session-1", load, roomEnvironmentResponse("session-1", 9, 4, "agent-1")), true)

  assert.equal(store.controlFor("session-1", 336, false, "user:user-1").status, "unavailable")
  assert.equal(store.controlFor("session-1", 268, true, "user:user-1").status, "unsupported")
  const notOwner = store.controlFor("session-1", 336, true, "user:user-1")
  assert.equal(notOwner.status, "not_owner")
  assert.equal(notOwner.canTakeover, true)
  assert.equal(notOwner.canSubmitPointerClick, false)

  const owner = store.controlFor("session-1", 336, true, "agent-1")
  assert.equal(owner.status, "idle")
  assert.equal(owner.owned, true)
  assert.equal(owner.canRelease, true)
  assert.equal(owner.canSubmitPointerClick, true)
  assert.equal(owner.canSubmitPointerDrag, true)
  assert.equal(owner.canSubmitPointerScroll, true)
  assert.equal(owner.canSubmitKeyboardText, true)
  assert.equal(owner.canSubmitKeyboardKey, true)
})

test("Room Environment store admits v302 scroll and ordinary text only for the owned desktop", () => {
  const store = new RoomEnvironmentStore()
  const load = store.beginLoad("session-1", 336, true)
  assert.ok(load)
  assert.equal(store.loadSucceeded("session-1", load, roomEnvironmentResponse("session-1", 9, 4, "user:user-1")), true)

  const scroll = store.beginAction(
    "session-1",
    336,
    true,
    "user:user-1",
    "scroll-1",
    { kind: "pointer_scroll", x: 320, y: 180, horizontal_steps: -2, vertical_steps: 3 },
  )
  assert.ok(scroll)
  assert.equal(store.actionSucceeded("session-1", scroll, {
    RoomEnvironmentActionSubmitted: {
      action_id: "scroll-1",
      environment: (roomEnvironmentResponse("session-1", 10, 4, "user:user-1").RoomEnvironmentState as Record<string, unknown>).environment,
    },
  }), true)

  const text = store.beginAction(
    "session-1",
    336,
    true,
    "user:user-1",
    "text-1",
    { kind: "keyboard_text", text: "ordinary text" },
  )
  assert.ok(text)
  assert.equal(store.actionSucceeded("session-1", text, {
    RoomEnvironmentActionSubmitted: {
      action_id: "text-1",
      environment: (roomEnvironmentResponse("session-1", 11, 4, "user:user-1").RoomEnvironmentState as Record<string, unknown>).environment,
    },
  }), true)
  const drag = store.beginAction(
    "session-1",
    336,
    true,
    "user:user-1",
    "drag-1",
    { kind: "pointer_drag", from_x: 100, from_y: 120, to_x: 600, to_y: 480, button: "left" },
  )
  assert.ok(drag)
  assert.equal(store.actionSucceeded("session-1", drag, {
    RoomEnvironmentActionSubmitted: {
      action_id: "drag-1",
      environment: (roomEnvironmentResponse("session-1", 12, 4, "user:user-1").RoomEnvironmentState as Record<string, unknown>).environment,
    },
  }), true)
  assert.equal(store.beginAction(
    "session-1",
    336,
    true,
    "user:user-1",
    "scroll-bad",
    { kind: "pointer_scroll", x: 320, y: 180, horizontal_steps: 0, vertical_steps: 0 },
  ), null)
  assert.match(store.controlFor("session-1", 336, true, "user:user-1").message, /Desktop action was rejected/)
})

test("Room Environment action failures stay generic and never retain keyboard text", () => {
  const secret = "keyboard-text-secret-canary"
  const store = new RoomEnvironmentStore()
  const load = store.beginLoad("session-1", 336, true)
  assert.ok(load)
  assert.equal(store.loadSucceeded("session-1", load, roomEnvironmentResponse("session-1", 9, 4, "user:user-1")), true)
  const action = store.beginAction(
    "session-1",
    336,
    true,
    "user:user-1",
    "secret-action-1",
    { kind: "keyboard_text", text: secret },
  )
  assert.ok(action)
  assert.equal(store.controlFailed("session-1", action, new Error(`kernel rejected ${secret}`)), true)
  const control = store.controlFor("session-1", 336, true, "user:user-1")
  assert.equal(control.status, "error")
  assert.equal(control.message, "Desktop action failed; input was not applied.")
  assert.doesNotMatch(control.message, /keyboard-text-secret-canary/)
})

test("Room Environment control store guards ownership, captures authoritative revisions, and applies response snapshots", () => {
  const store = new RoomEnvironmentStore()
  const load = store.beginLoad("session-1", 336, true)
  assert.ok(load)
  store.loadSucceeded("session-1", load, roomEnvironmentResponse("session-1", 9, 4))
  assert.equal(store.beginRelease("session-1", 336, true, "user:user-1"), null)

  const takeover = store.beginTakeover("session-1", 336, true, "user:user-1")
  assert.ok(takeover)
  assert.equal(takeover.runtimeGeneration, 4)
  assert.equal(takeover.viewportRevision, 2)
  assert.equal(store.controlFor("session-1", 336, true, "user:user-1").status, "pending")
  assert.equal(store.takeoverSucceeded("session-1", takeover, {
    RoomEnvironmentTakeoverUpdated: {
      outcome: { state: "granted" },
      environment: (roomEnvironmentResponse("session-1", 10, 4, "user:user-1").RoomEnvironmentState as Record<string, unknown>).environment,
    },
  }), true)
  assert.equal(store.controlFor("session-1", 336, true, "user:user-1").owned, true)

  const action = store.beginAction(
    "session-1",
    336,
    true,
    "user:user-1",
    "human-action-1",
    { kind: "pointer_click", x: 320, y: 180, button: "left", click_count: 1 },
  )
  assert.ok(action)
  assert.equal(action.runtimeGeneration, 4)
  assert.equal(action.viewportRevision, 2)
  assert.equal(store.beginAction(
    "session-1",
    336,
    true,
    "user:user-1",
    "human-action-2",
    { kind: "pointer_click", x: 320, y: 180, button: "left", click_count: 1 },
  ), null)
  assert.equal(store.actionSucceeded("session-1", action, {
    RoomEnvironmentActionSubmitted: {
      action_id: "human-action-1",
      environment: (roomEnvironmentResponse("session-1", 11, 4, "user:user-1").RoomEnvironmentState as Record<string, unknown>).environment,
    },
  }), true)
  assert.equal(store.controlFor("session-1", 336, true, "user:user-1").status, "idle")
  assert.equal(store.controlFor("session-1", 336, true, "user:user-1").owned, true)

  const release = store.beginRelease("session-1", 336, true, "user:user-1")
  assert.ok(release)
  assert.equal(store.releaseSucceeded("session-1", release, {
    RoomEnvironmentInputReleased: {
      environment: (roomEnvironmentResponse("session-1", 12, 4).RoomEnvironmentState as Record<string, unknown>).environment,
    },
  }), true)
  assert.equal(store.controlFor("session-1", 336, true, "user:user-1").owned, false)
})

test("Room Environment store applies a change's snapshot only over the same, not newer, environment", () => {
  const store = new RoomEnvironmentStore()
  const snapshot = (cursor: number, environmentId = "environment-1") =>
    parseRoomEnvironmentStateResponse(roomEnvironmentResponse("session-1", cursor, 4, null, environmentId), "session-1")
  assert.equal(store.environmentUpdated("session-1", snapshot(10)), false, "nothing loaded yet")
  const load = store.beginLoad("session-1", 336, true)
  assert.ok(load)
  store.loadSucceeded("session-1", load, roomEnvironmentResponse("session-1", 9, 4, null))

  // A reload in flight is superseded, and its older answer is dropped.
  const reload = store.beginLoad("session-1", 336, true, { force: true })
  assert.ok(reload)
  assert.equal(store.environmentUpdated("session-1", snapshot(10)), true)
  assert.equal(store.stateFor("session-1", 336, true).environment?.event_cursor, 10)
  assert.equal(store.loadSucceeded("session-1", reload, roomEnvironmentResponse("session-1", 9, 4, null)), false)
  assert.equal(store.beginLoad("session-1", 336, true, { force: true }) !== null, true, "not left loading")

  const other = new RoomEnvironmentStore()
  const first = other.beginLoad("session-1", 336, true)
  assert.ok(first)
  other.loadSucceeded("session-1", first, roomEnvironmentResponse("session-1", 9, 4, null))
  assert.equal(other.environmentUpdated("session-1", snapshot(8)), false, "an older snapshot")
  assert.equal(other.environmentUpdated("session-1", snapshot(10, "environment-2")), false, "another environment")
  assert.ok(other.beginTakeover("session-1", 336, true, "user:user-1"))
  assert.equal(other.environmentUpdated("session-1", snapshot(10)), false, "a takeover in flight")
  assert.equal(other.stateFor("session-1", 336, true).environment?.event_cursor, 9)
})

test("c#428 a snapshot read after a failed action recovers the controls, and an ordinary update keeps the error", () => {
  const store = new RoomEnvironmentStore()
  const load = store.beginLoad("session-1", 336, true)
  assert.ok(load)
  store.loadSucceeded("session-1", load, roomEnvironmentResponse("session-1", 9, 4, "user:user-1"))
  const action = store.beginAction("session-1", 336, true, "user:user-1", "action-1", { kind: "keyboard_text", text: "x" } as never)
  assert.ok(action)
  store.controlFailed("session-1", action, new Error("The kernel refused the input"))
  const failure = store.controlErrorOf("session-1")
  assert.ok(failure, "the failed action leaves an error on the controls")
  const snapshot = (cursor: number) => parseRoomEnvironmentStateResponse(roomEnvironmentResponse("session-1", cursor, 4, "user:user-1"), "session-1")
  assert.equal(store.environmentUpdated("session-1", snapshot(10)), true)
  assert.equal(store.controlErrorOf("session-1"), failure, "an ordinary poll leaves the error")
  assert.equal(store.environmentUpdated("session-1", snapshot(11), { recoverControl: true }), true)
  assert.equal(store.controlErrorOf("session-1"), null)
  assert.notEqual(store.controlFor("session-1", 336, true, "user:user-1").status, "error", "the controls are usable again")
})

test("Room Environment control store rejects stale viewport actions and reports explicit errors", () => {
  const store = new RoomEnvironmentStore()
  const load = store.beginLoad("session-1", 336, true)
  assert.ok(load)
  store.loadSucceeded("session-1", load, roomEnvironmentResponse("session-1", 9, 4, "user:user-1"))
  const stale = store.beginAction(
    "session-1",
    301,
    true,
    "user:user-1",
    "human-action-key",
    { kind: "keyboard_key", key: "Enter", repeat: 1 },
  )
  assert.equal(stale, null)
  const outOfBounds = store.beginAction(
    "session-1",
    336,
    true,
    "user:user-1",
    "human-action-pointer",
    { kind: "pointer_click", x: 1280, y: 180, button: "left", click_count: 1 },
  )
  assert.equal(outOfBounds, null)
  assert.match(store.controlFor("session-1", 336, true, "user:user-1").message, /Desktop action was rejected/)
})

function roomEnvironmentResponse(
  sessionId: string,
  eventCursor = 9,
  runtimeGeneration = 4,
  ownerActorId: string | null = "agent-1",
  environmentId = "environment-1",
  viewportRevision = 2,
): Record<string, unknown> {
  return {
    RoomEnvironmentState: {
      environment: {
        session_id: sessionId,
        environment_id: environmentId,
        runtime_generation: runtimeGeneration,
        lifecycle: "ready",
        health: [{ component: "browser", state: "ready", diagnostic_code: null }],
        viewport: {
          css_width: 1280,
          css_height: 800,
          device_scale_factor: 1,
          desktop_pixel_width: 1280,
          desktop_pixel_height: 800,
          revision: viewportRevision,
          last_actor_id: null,
        },
        actors: [{
          actor_id: "agent-1",
          kind: "agent",
          display_label: "Browser agent",
          presence: "present",
          presentation_color: "blue",
        }],
        pointers: [],
        tabs: [{
          tab_id: "tab-1",
          url: "https://example.test/",
          title: "Example",
          document_revision: 3,
          focused: true,
        }],
        focused_tab_id: "tab-1",
        actions: [
          {
            action_id: "action-1",
            sequence: 1,
            idempotency_key: null,
            actor_id: "agent-1",
            runtime_generation: 4,
            mode: "browser",
            kind: "navigate",
            targets: [{ kind: "browser_tab", id: "tab-1" }],
            state: "running",
            cancellation_requested: false,
            submitted_at_ms: 12,
            started_at_ms: 13,
            finished_at_ms: null,
            outcome: null,
          },
          {
            action_id: "action-2",
            sequence: 2,
            idempotency_key: null,
            actor_id: "agent-1",
            runtime_generation: 4,
            mode: "computer",
            kind: "pointer_click",
            targets: [{ kind: "desktop" }],
            state: "queued",
            cancellation_requested: false,
            submitted_at_ms: 14,
            started_at_ms: null,
            finished_at_ms: null,
            outcome: null,
          },
          {
            action_id: "action-3",
            sequence: 3,
            idempotency_key: null,
            actor_id: "agent-1",
            runtime_generation: 4,
            mode: "computer",
            kind: "pointer_click",
            targets: [{ kind: "desktop" }],
            state: "completed",
            cancellation_requested: false,
            submitted_at_ms: 15,
            started_at_ms: 16,
            finished_at_ms: 17,
            outcome: { status: "completed" },
          },
          {
            action_id: "action-4",
            sequence: 4,
            idempotency_key: null,
            actor_id: "agent-1",
            runtime_generation: 4,
            mode: "browser",
            kind: "navigate",
            targets: [{ kind: "browser_tab", id: "tab-2" }],
            state: "failed",
            cancellation_requested: false,
            submitted_at_ms: 18,
            started_at_ms: 19,
            finished_at_ms: 20,
            outcome: { status: "failed", code: "process_lost" },
          },
        ],
        input_ownership: ownerActorId ? [{ target: { kind: "desktop" }, actor_id: ownerActorId }] : [],
        pending_input_takeovers: [],
        event_cursor: eventCursor,
      },
    },
  }
}

function replayResponse(eventId: number, runtimeGeneration = 4): Record<string, unknown> {
  return {
    RoomEnvironmentEvents: {
      replay: {
        Events: {
          events: [{
            event_id: eventId,
            environment_id: "environment-1",
            runtime_generation: runtimeGeneration,
            kind: "PointersChanged",
          }],
          next_cursor: eventId,
        },
      },
    },
  }
}

// MP-08/MP-10/MP-11: cached observation never grants disconnected input.
test("MP-08/MP-10 disconnected Room retains its observation with controls disabled", () => {
  const store = new RoomEnvironmentStore(), load = store.beginLoad("session-1", 336, true)
  assert.ok(load)
  store.loadSucceeded("session-1", load, roomEnvironmentResponse("session-1"))
  const snapshot = store.stateFor("session-1", 336, true).environment
  assert.ok(snapshot)
  assert.equal(store.stateFor("session-1", 336, false).environment, snapshot)
  assert.equal(store.stateFor("session-2", 336, false).environment, null)
  const controls = store.controlFor("session-1", 336, false, "agent-1")
  for (const allowed of [controls.canTakeover, controls.canRelease, controls.canSubmitPointerClick, controls.canSubmitPointerDrag, controls.canSubmitPointerScroll, controls.canSubmitKeyboardText, controls.canSubmitKeyboardKey]) assert.equal(allowed, false)
})
