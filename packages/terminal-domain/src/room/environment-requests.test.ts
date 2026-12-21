// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import {
  getRoomEnvironmentResourceInventoryRequest,
  getRoomEnvironmentSliceRequest,
  getRoomEnvironmentEventsRequest,
  getRoomEnvironmentStateRequest,
  kernelSupportsRoomEnvironmentInputRelease,
  kernelSupportsRoomEnvironmentInputTakeover,
  kernelSupportsRoomEnvironmentKeyboardKey,
  kernelSupportsRoomEnvironmentKeyboardText,
  isValidRoomEnvironmentKeyboardKey,
  kernelSupportsRoomEnvironmentPointerClick,
  kernelSupportsRoomEnvironmentPointerDrag,
  kernelSupportsRoomEnvironmentPointerScroll,
  kernelSupportsRoomEnvironmentEvents,
  kernelSupportsRoomEnvironmentState,
  parseRoomEnvironmentActionSubmittedResponse,
  parseRoomEnvironmentResourceInventoryResponse,
  parseRoomEnvironmentSliceResponse,
  parseRoomEnvironmentEventsResponse,
  parseRoomEnvironmentReleaseResponse,
  parseRoomEnvironmentStateResponse,
  parseRoomEnvironmentTakeoverResponse,
  roomEnvironmentEventsMinimumProtocolVersion,
  roomEnvironmentInputReleaseMinimumProtocolVersion,
  roomEnvironmentInputTakeoverMinimumProtocolVersion,
  roomEnvironmentKeyboardKeyMinimumProtocolVersion,
  roomEnvironmentKeyboardTextMinimumProtocolVersion,
  roomEnvironmentPointerClickMinimumProtocolVersion,
  roomEnvironmentPointerDragMinimumProtocolVersion,
  roomEnvironmentPointerScrollMinimumProtocolVersion,
  roomEnvironmentStateMinimumProtocolVersion,
  roomEnvironmentResourceInventoryMinimumProtocolVersion,
  releaseRoomEnvironmentInputRequest,
  requestRoomEnvironmentInputTakeoverRequest,
  submitRoomEnvironmentActionRequest,
  kernelSupportsRoomBrowserBar,
  parseRoomEnvironmentUpdatedResponse,
  roomBrowserBarMinimumProtocolVersion,
  setRoomBrowserBarRequest,
} from "@chariox/kernel-transport/room-environment-requests"

test("Web reads the kernel-bound Room slice and its resource inventory", () => {
  assert.equal(roomEnvironmentResourceInventoryMinimumProtocolVersion, 330)
  assert.deepEqual(getRoomEnvironmentSliceRequest(" session-1 ", 330), {
    GetRoomEnvironmentSlice: { session_id: "session-1" },
  })
  assert.deepEqual(getRoomEnvironmentResourceInventoryRequest("session-1", "slice-7", 330), {
    GetRoomEnvironmentResourceInventory: { session_id: "session-1", slice_id: "slice-7" },
  })
  const sliceId = parseRoomEnvironmentSliceResponse({
    RoomEnvironmentSlice: { binding: { session_id: "session-1", slice_id: "slice-7" } },
  }, "session-1")
  assert.equal(sliceId, "slice-7")
  const identity = parseRoomEnvironmentResourceInventoryResponse({
    RoomEnvironmentResourceInventory: { inventory: {
      session_id: "session-1",
      environment_id: "environment-1",
      slice_id: "slice-7",
      browser_ids: ["browser-2", "browser-1"],
      profile_ids: ["profile-1"],
    } },
  }, "session-1", "environment-1", 4, "slice-7")
  assert.deepEqual(identity, {
    sessionId: "session-1", environmentId: "environment-1", runtimeGeneration: 4,
    sliceId: "slice-7", browserIds: ["browser-2", "browser-1"], profileIds: ["profile-1"],
  })
  assert.throws(() => parseRoomEnvironmentResourceInventoryResponse({
    RoomEnvironmentResourceInventory: { inventory: {
      session_id: "session-1", environment_id: "other", slice_id: "slice-7",
      browser_ids: ["browser-1"], profile_ids: ["profile-1"],
    } },
  }, "session-1", "environment-1", 4, "slice-7"), /environment/)
})

test("Room Environment state request is gated at protocol 269 and keeps the OSS wire shape", () => {
  assert.equal(roomEnvironmentStateMinimumProtocolVersion, 269)
  assert.equal(kernelSupportsRoomEnvironmentState(268), false)
  assert.equal(kernelSupportsRoomEnvironmentState(269), true)
  assert.equal(kernelSupportsRoomEnvironmentState(undefined), false)
  assert.deepEqual(getRoomEnvironmentStateRequest(" session-1 ", 336), {
    GetRoomEnvironmentState: { session_id: "session-1" },
  })
  assert.throws(
    () => getRoomEnvironmentStateRequest("session-1", 268),
    /requires machine protocol 269 or newer/,
  )
})

test("Room Environment response parser validates the selected session and preserves the snapshot contract", () => {
  const snapshot = parseRoomEnvironmentStateResponse(roomEnvironmentResponse("session-1"), "session-1")

  assert.equal(snapshot.lifecycle, "ready")
  assert.equal(snapshot.focused_tab_id, "tab-1")
  assert.equal(snapshot.tabs[0]?.url, "https://example.test/")
  assert.equal(snapshot.actors[0]?.presence, "present")
  assert.equal(snapshot.actions[0]?.mode, "browser")
  assert.deepEqual(snapshot.input_ownership[0]?.target, { kind: "desktop" })
  assert.equal(snapshot.pending_input_takeovers.length, 0)
  assert.throws(
    () => parseRoomEnvironmentStateResponse(roomEnvironmentResponse("other-session"), "session-1"),
    /expected session-1/,
  )
  assert.equal(parseRoomEnvironmentStateResponse(roomEnvironmentResponse("session-1"), "session-1", {
    expectedEnvironmentId: "environment-1",
    expectedRuntimeGeneration: 4,
    expectedViewportRevision: 2,
  }).viewport.revision, 2)
  assert.throws(
    () => parseRoomEnvironmentStateResponse(roomEnvironmentResponse("session-1"), "session-1", {
      expectedEnvironmentId: "environment-old",
      expectedRuntimeGeneration: 4,
      expectedViewportRevision: 2,
    }),
    /selected environment/,
  )
  assert.throws(
    () => parseRoomEnvironmentStateResponse(roomEnvironmentResponse("session-1", 9, 3), "session-1", {
      expectedEnvironmentId: "environment-1",
      expectedRuntimeGeneration: 4,
      expectedViewportRevision: 2,
    }),
    /older runtime generation/,
  )
})

test("Room Environment response parser rejects incomplete snapshots", () => {
  assert.throws(
    () => parseRoomEnvironmentStateResponse({ RoomEnvironmentState: { environment: { session_id: "session-1" } } }, "session-1"),
    /missing environment_id/,
  )
})

test("a Tab still loading its first document has an empty url, not a broken snapshot", () => {
  const response = roomEnvironmentResponse("session-1")
  const environment = (response.RoomEnvironmentState as { environment: { tabs: { url: string; title: string }[] } }).environment
  environment.tabs[0]!.url = ""
  environment.tabs[0]!.title = ""
  const snapshot = parseRoomEnvironmentStateResponse(response, "session-1")
  assert.deepEqual([snapshot.tabs[0]?.url, snapshot.tabs[0]?.title], ["", ""])
  delete (environment.tabs[0] as { url?: string }).url
  assert.throws(() => parseRoomEnvironmentStateResponse(response, "session-1"), /missing url/)
})

test("Room Environment event replay is gated at protocol 275 and keeps the OSS wire shape", () => {
  assert.equal(roomEnvironmentEventsMinimumProtocolVersion, 275)
  assert.equal(kernelSupportsRoomEnvironmentEvents(274), false)
  assert.equal(kernelSupportsRoomEnvironmentEvents(275), true)
  assert.deepEqual(getRoomEnvironmentEventsRequest(" session-1 ", 9, 336), {
    GetRoomEnvironmentEvents: { session_id: "session-1", cursor: 9 },
  })
  assert.throws(
    () => getRoomEnvironmentEventsRequest("session-1", 9, 274),
    /requires machine protocol 275 or newer/,
  )
})

test("Room Environment event replay validates cursor, environment, and generation, with snapshot fallback", () => {
  const parsed = parseRoomEnvironmentEventsResponse({
    RoomEnvironmentEvents: {
      replay: {
        Events: {
          events: [{
            event_id: 10,
            environment_id: "environment-1",
            runtime_generation: 4,
            kind: { ViewportChanged: { revision: 3 } },
          }],
          next_cursor: 10,
        },
      },
    },
  }, "session-1", {
    expectedEnvironmentId: "environment-1",
    expectedRuntimeGeneration: 4,
    expectedCursor: 9,
  })
  assert.equal(parsed.kind, "events")
  if (parsed.kind === "events") {
    assert.equal(parsed.events[0]?.event_id, 10)
    assert.equal(parsed.nextCursor, 10)
  }
  assert.throws(
    () => parseRoomEnvironmentEventsResponse({
      RoomEnvironmentEvents: {
        replay: {
          Events: {
            events: [{
              event_id: 10,
              environment_id: "environment-1",
              runtime_generation: 3,
              kind: "PointersChanged",
            }],
            next_cursor: 10,
          },
        },
      },
    }, "session-1", {
      expectedEnvironmentId: "environment-1",
      expectedRuntimeGeneration: 4,
      expectedCursor: 9,
    }),
    /runtime generation is stale/,
  )
  assert.throws(
    () => parseRoomEnvironmentEventsResponse({
      RoomEnvironmentEvents: {
        replay: {
          Events: { events: [], next_cursor: 10 },
        },
      },
    }, "session-1", {
      expectedEnvironmentId: "environment-1",
      expectedRuntimeGeneration: 4,
      expectedCursor: 9,
    }),
    /advanced without events/,
  )
  const snapshot = parseRoomEnvironmentEventsResponse({
    RoomEnvironmentEvents: {
      replay: {
        SnapshotRequired: {
          snapshot: (roomEnvironmentResponse("session-1").RoomEnvironmentState as Record<string, unknown>).environment,
        },
      },
    },
  }, "session-1", {
    expectedEnvironmentId: "environment-1",
    expectedRuntimeGeneration: 4,
    expectedCursor: 9,
  })
  assert.equal(snapshot.kind, "snapshot")
})

test("Room Environment human control requests preserve OSS shapes and independent protocol gates", () => {
  assert.equal(roomEnvironmentInputTakeoverMinimumProtocolVersion, 272)
  assert.equal(roomEnvironmentInputReleaseMinimumProtocolVersion, 273)
  assert.equal(roomEnvironmentPointerClickMinimumProtocolVersion, 294)
  assert.equal(roomEnvironmentPointerDragMinimumProtocolVersion, 302)
  assert.equal(roomEnvironmentKeyboardKeyMinimumProtocolVersion, 302)
  assert.equal(roomEnvironmentPointerScrollMinimumProtocolVersion, 302)
  assert.equal(roomEnvironmentKeyboardTextMinimumProtocolVersion, 302)
  assert.equal(kernelSupportsRoomEnvironmentInputTakeover(271), false)
  assert.equal(kernelSupportsRoomEnvironmentInputTakeover(272), true)
  assert.equal(kernelSupportsRoomEnvironmentInputRelease(272), false)
  assert.equal(kernelSupportsRoomEnvironmentInputRelease(273), true)
  assert.equal(kernelSupportsRoomEnvironmentPointerClick(293), false)
  assert.equal(kernelSupportsRoomEnvironmentPointerClick(294), true)
  assert.equal(kernelSupportsRoomEnvironmentPointerDrag(301), false)
  assert.equal(kernelSupportsRoomEnvironmentPointerDrag(302), true)
  assert.equal(kernelSupportsRoomEnvironmentKeyboardKey(301), false)
  assert.equal(kernelSupportsRoomEnvironmentKeyboardKey(302), true)
  assert.equal(kernelSupportsRoomEnvironmentPointerScroll(301), false)
  assert.equal(kernelSupportsRoomEnvironmentPointerScroll(302), true)
  assert.equal(kernelSupportsRoomEnvironmentKeyboardText(301), false)
  assert.equal(kernelSupportsRoomEnvironmentKeyboardText(302), true)
  assert.deepEqual(requestRoomEnvironmentInputTakeoverRequest(" session-1 ", { kind: "desktop" }, 336), {
    RequestRoomEnvironmentInputTakeover: {
      session_id: "session-1",
      target: { kind: "desktop" },
    },
  })
  assert.deepEqual(releaseRoomEnvironmentInputRequest("session-1", { kind: "desktop" }, 336), {
    ReleaseRoomEnvironmentInput: {
      session_id: "session-1",
      target: { kind: "desktop" },
    },
  })
  assert.deepEqual(submitRoomEnvironmentActionRequest(
    "session-1",
    4,
    9,
    "action-key-1",
    { kind: "pointer_click", x: 320, y: 180, button: "left", click_count: 1 },
    294,
  ), {
    SubmitRoomEnvironmentAction: {
      session_id: "session-1",
      runtime_generation: 4,
      viewport_revision: 9,
      idempotency_key: "action-key-1",
      action: { kind: "pointer_click", x: 320, y: 180, button: "left", click_count: 1 },
    },
  })
  assert.deepEqual(submitRoomEnvironmentActionRequest(
    "session-1",
    4,
    9,
    "action-key-2",
    { kind: "keyboard_key", key: "CTRL+L", repeat: 1 },
    302,
  ).SubmitRoomEnvironmentAction.action, { kind: "keyboard_key", key: "CTRL+L", repeat: 1 })
  assert.deepEqual(submitRoomEnvironmentActionRequest(
    "session-1",
    4,
    9,
    "action-key-3",
    { kind: "pointer_scroll", x: 320, y: 180, horizontal_steps: -2, vertical_steps: 3 },
    302,
  ).SubmitRoomEnvironmentAction.action, {
    kind: "pointer_scroll",
    x: 320,
    y: 180,
    horizontal_steps: -2,
    vertical_steps: 3,
  })
  assert.deepEqual(submitRoomEnvironmentActionRequest(
    "session-1",
    4,
    9,
    "action-key-drag",
    { kind: "pointer_drag", from_x: 10, from_y: 20, to_x: 320, to_y: 180, button: "right" },
    302,
  ).SubmitRoomEnvironmentAction.action, {
    kind: "pointer_drag",
    from_x: 10,
    from_y: 20,
    to_x: 320,
    to_y: 180,
    button: "right",
  })
  assert.deepEqual(submitRoomEnvironmentActionRequest(
    "session-1",
    4,
    9,
    "action-key-4",
    { kind: "keyboard_text", text: "ordinary ✓ text" },
    302,
  ).SubmitRoomEnvironmentAction.action, { kind: "keyboard_text", text: "ordinary ✓ text" })
  assert.throws(
    () => submitRoomEnvironmentActionRequest("session-1", 4, 9, "action-key", { kind: "keyboard_key", key: "hello", repeat: 1 }, 301),
    /requires machine protocol 302 or newer/,
  )
  assert.throws(
    () => submitRoomEnvironmentActionRequest("session-1", 4, 9, "action-key", {
      kind: "pointer_drag", from_x: 1, from_y: 1, to_x: 2, to_y: 2, button: "left",
    }, 301),
    /requires machine protocol 302 or newer/,
  )
  assert.throws(
    () => submitRoomEnvironmentActionRequest("session-1", 4, 9, "action-key", {
      kind: "pointer_drag", from_x: -1, from_y: 1, to_x: 2, to_y: 2, button: "left",
    }, 302),
    /valid coordinates/,
  )
  assert.throws(
    () => submitRoomEnvironmentActionRequest("session-1", 4, 9, "action-key", { kind: "keyboard_key", key: "é", repeat: 1 }, 302),
    /ASCII graphic/,
  )
  assert.equal(isValidRoomEnvironmentKeyboardKey("Ctrl+A"), true)
  assert.equal(isValidRoomEnvironmentKeyboardKey("-invalid"), false)
  assert.equal(isValidRoomEnvironmentKeyboardKey("Ctrl A"), false)
  assert.throws(
    () => submitRoomEnvironmentActionRequest("session-1", 4, 9, "action-key", { kind: "keyboard_key", key: "-invalid", repeat: 1 }, 302),
    /may not start/,
  )
  assert.throws(
    () => submitRoomEnvironmentActionRequest("session-1", 4, 9, "action-key", {
      kind: "pointer_scroll", x: 1, y: 1, horizontal_steps: 0, vertical_steps: 0,
    }, 302),
    /nonzero axis/,
  )
  assert.throws(
    () => submitRoomEnvironmentActionRequest("session-1", 4, 9, "action-key", {
      kind: "keyboard_text", text: "",
    }, 302),
    /nonempty UTF-8/,
  )
})

test("Room Environment action snapshots redact keyboard payloads and preserve typed scroll metadata", () => {
  const response = roomEnvironmentResponse("session-1")
  const environment = (response.RoomEnvironmentState as Record<string, unknown>).environment as Record<string, unknown>
  environment.actions = [{
    action_id: "action-text",
    sequence: 2,
    idempotency_key: null,
    actor_id: "agent-1",
    runtime_generation: 4,
    mode: "computer",
    kind: "keyboard_text",
    arguments: {
      kind: "keyboard_text",
      utf8_byte_count: 14,
      character_count: 14,
      text: "SECRET-CANARY",
    },
    targets: [{ kind: "desktop" }],
    state: "completed",
    cancellation_requested: false,
    submitted_at_ms: 12,
    started_at_ms: 13,
    finished_at_ms: 14,
    outcome: { status: "completed" },
  }, {
    action_id: "action-scroll",
    sequence: 3,
    idempotency_key: null,
    actor_id: "agent-1",
    runtime_generation: 4,
    mode: "computer",
    kind: "pointer_scroll",
    arguments: {
      kind: "pointer_scroll",
      x: 10,
      y: 20,
      horizontal_steps: -1,
      vertical_steps: 2,
      viewport_revision: 2,
    },
    targets: [{ kind: "desktop" }],
    state: "completed",
    cancellation_requested: false,
    submitted_at_ms: 12,
    started_at_ms: 13,
    finished_at_ms: 14,
    outcome: { status: "completed" },
  }]
  const parsed = parseRoomEnvironmentStateResponse(response, "session-1")
  assert.deepEqual(parsed.actions[0]?.arguments, {
    kind: "keyboard_text",
    utf8_byte_count: 14,
    character_count: 14,
  })
  assert.doesNotMatch(JSON.stringify(parsed.actions), /SECRET-CANARY/)
  assert.deepEqual(parsed.actions[1]?.arguments, {
    kind: "pointer_scroll",
    x: 10,
    y: 20,
    horizontal_steps: -1,
    vertical_steps: 2,
    viewport_revision: 2,
  })
})

test("Room Environment control response parsers validate session and stale generations", () => {
  const environment = (roomEnvironmentResponse("session-1").RoomEnvironmentState as Record<string, unknown>).environment
  const takeover = parseRoomEnvironmentTakeoverResponse({
    RoomEnvironmentTakeoverUpdated: {
      outcome: { state: "cancellation_required", action_ids: ["action-1"] },
      environment,
    },
  }, "session-1", {
    expectedEnvironmentId: "environment-1",
    expectedRuntimeGeneration: 4,
    expectedViewportRevision: 2,
  })
  assert.deepEqual(takeover.outcome, { state: "cancellation_required", action_ids: ["action-1"] })
  assert.equal(parseRoomEnvironmentReleaseResponse({
    RoomEnvironmentInputReleased: { environment },
  }, "session-1", {
    expectedEnvironmentId: "environment-1",
    expectedRuntimeGeneration: 4,
    expectedViewportRevision: 2,
  }).environment_id, "environment-1")
  const action = parseRoomEnvironmentActionSubmittedResponse({
    RoomEnvironmentActionSubmitted: {
      action_id: "action-human-1",
      environment,
    },
  }, "session-1", 4, 2, "environment-1")
  assert.equal(action.actionId, "action-human-1")
  assert.throws(
    () => parseRoomEnvironmentActionSubmittedResponse({
      RoomEnvironmentActionSubmitted: { action_id: "action-human-1", environment },
    }, "session-1", 5, 2),
    /older runtime generation/,
  )
  assert.throws(
    () => parseRoomEnvironmentReleaseResponse({
      RoomEnvironmentInputReleased: { environment: (roomEnvironmentResponse("other-session").RoomEnvironmentState as Record<string, unknown>).environment },
    }, "session-1"),
    /expected session-1/,
  )
  assert.throws(
    () => parseRoomEnvironmentTakeoverResponse({
      RoomEnvironmentTakeoverUpdated: {
        outcome: { state: "granted" },
        environment: { ...(environment as Record<string, unknown>), environment_id: "environment-old" },
      },
    }, "session-1", { expectedEnvironmentId: "environment-1", expectedRuntimeGeneration: 4, expectedViewportRevision: 2 }),
    /selected environment/,
  )
})

function roomEnvironmentResponse(
  sessionId: string,
  eventCursor = 9,
  runtimeGeneration = 4,
  environmentId = "environment-1",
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
          revision: 2,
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
        actions: [{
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
        }],
        input_ownership: [{ target: { kind: "desktop" }, actor_id: "agent-1" }],
        pending_input_takeovers: [],
        event_cursor: eventCursor,
      },
    },
  }
}

test("Room browser bar requests are gated at protocol 379 and replies carry the flag", () => {
  assert.equal(roomBrowserBarMinimumProtocolVersion, 379)
  assert.equal(kernelSupportsRoomBrowserBar(378), false)
  assert.equal(kernelSupportsRoomBrowserBar(379), true)
  assert.throws(() => setRoomBrowserBarRequest("session-1", true, 378), /Room browser bar/)
  assert.deepEqual(setRoomBrowserBarRequest(" session-1 ", true, 379), {
    SetRoomBrowserBar: { session_id: "session-1", visible: true },
  })
  const snapshot = parseRoomEnvironmentUpdatedResponse({
    RoomEnvironmentUpdated: {
      environment: {
        session_id: "session-1",
        environment_id: "environment-1",
        runtime_generation: 1,
        lifecycle: "ready",
        health: [],
        viewport: {
          css_width: 1280, css_height: 800, device_scale_factor: 1,
          desktop_pixel_width: 1280, desktop_pixel_height: 800, revision: 1, last_actor_id: null,
        },
        actors: [],
        pointers: [],
        tabs: [],
        focused_tab_id: null,
        actions: [],
        input_ownership: [],
        pending_input_takeovers: [],
        browser_bar_visible: true,
        event_cursor: 3,
      },
    },
  }, "session-1")
  assert.equal(snapshot.browser_bar_visible, true)
  assert.throws(() => parseRoomEnvironmentUpdatedResponse({ RoomEnvironmentUpdated: { environment: { ...snapshot, browser_bar_visible: "yes" } } }, "session-1"), /browser_bar_visible is malformed/)
})
