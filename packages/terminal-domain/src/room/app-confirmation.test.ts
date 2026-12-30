// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { appConfirmationRows } from "./app-confirmation.js"
import { readRoomSnapshot } from "./room-state.js"

// APP-CONFIRM-01: a person-confirmed App action is one of the asking agent's Room cards; the App and publisher
// it names are the kernel's frame, read only from a well-formed card of that kind.
const choices = [{ id: "confirm", label: "Confirm", reply: "confirm", style: "primary" }, { id: "cancel", label: "Cancel", reply: "cancel", style: "danger" }]
const frame = { installation_id: "campaign", app_id: "com.chariox.campaign", app_name: "Campaign", publisher_id: "com.chariox", publisher_name: "Chariox", action_name: "pay", group_name: "Pay for campaigns", labels: ["spends"], input: "{\n  \"amount\": 1200\n}" }
const view = { browser_region: { tab_id: "tab-1", ref: "backend:42", generation: 1, document_id: "doc", origin: "https://app.campaign.example", rect: { x: 0, y: 0, width: 480, height: 120 }, viewport_width: 1280, viewport_height: 800 } }
const card = (id: string, extra: Record<string, unknown> = {}) => ({ surface: "card", card_type: "app_view_confirmation", id, agent_id: "a1", kind: "choice", level: "warning", title: "Confirm pay", message: "Campaign by Chariox asks you to confirm pay.", requested_at_ms: 5, timeout_sec: 300, choices, app_confirmation: frame, view, ...extra })
const snapshot = (...active_interactions: unknown[]) => ({ SessionState: { session: { id: "room-1", title: "Ads", owner_user_id: "local", agents: [{ id: "a1", name: "Marketer", provider: "codex", model: "m", status: "running" }], active_interactions }, agent_activity: {} } })

test("an App confirmation card carries the kernel's App and publisher frame", () => {
  const { interactions } = readRoomSnapshot(snapshot(card("app-confirm-1")), "room-1")
  assert.deepEqual(interactions[0]!.appConfirmation, { installationId: "campaign", appId: "com.chariox.campaign", appName: "Campaign", publisherId: "com.chariox", publisherName: "Chariox", actionName: "pay", groupName: "Pay for campaigns", labels: ["spends"], input: "{\n  \"amount\": 1200\n}" })
  assert.equal(interactions[0]!.browserRegion?.tab_id, "tab-1")
})

test("a frame on any other card, or a malformed frame, is ignored", () => {
  const { interactions } = readRoomSnapshot(snapshot(
    card("question-2"),
    card("app-confirm-3", { app_confirmation: { ...frame, app_name: "" } }),
    card("app-confirm-5", { app_confirmation: { ...frame, input: "" } }),
    card("app-confirm-6", { app_confirmation: { ...frame, input: undefined } }),
    card("app-confirm-7", { app_confirmation: { ...frame, group_name: undefined } }),
    card("app-confirm-8", { app_confirmation: { ...frame, labels: ["unknown"] } }),
    card("app-confirm-4", { app_confirmation: { ...frame, extra: 1 } }),
  ), "room-1")
  assert.deepEqual(interactions.map(interaction => [interaction.id, interaction.appConfirmation ?? null]), [["app-confirm-3", null], ["app-confirm-4", null], ["app-confirm-5", null], ["app-confirm-6", null], ["app-confirm-7", null], ["app-confirm-8", null], ["question-2", null]])
})

test("a backend's preview rows travel in the frame, and a malformed row drops the whole frame", () => {
  const rows = [{ label: "Repository", value: "o/r" }, { label: "Method", value: "squash" }]
  const read = (preview: unknown) => readRoomSnapshot(snapshot(card("app-confirm-1", { app_confirmation: { ...frame, preview }, view: undefined })), "room-1").interactions[0]!
  assert.deepEqual(read(rows).appConfirmation?.preview, rows)
  assert.equal(read(rows).browserRegion, undefined, "a backend preview has no browser region")
  for (const bad of [[], [{ label: "", value: "x" }], [{ label: "a", value: "b", extra: 1 }], "text", [null]]) assert.equal(read(bad).appConfirmation, undefined, JSON.stringify(bad))
})

test("row 1769: a card shows the call's input when the App has no rows for it", () => {
  const read = (extra: Record<string, unknown>) => readRoomSnapshot(snapshot(card("app-confirm-1", { app_confirmation: { ...frame, ...extra } })), "room-1").interactions[0]!.appConfirmation!
  assert.deepEqual(appConfirmationRows(read({})), [{ label: "Input", value: frame.input }])
  assert.deepEqual(appConfirmationRows(read({ input: "{}" })), [])
  assert.deepEqual(appConfirmationRows(read({ preview: [{ label: "To", value: "sam" }] })), [{ label: "To", value: "sam" }])
})

test("row 3111: Calendar confirmation When rows format in the screen timezone and locale", () => {
  const prevTz = process.env.TZ
  process.env.TZ = "Europe/Madrid"
  try {
    const startMs = Date.UTC(2026, 11, 29, 8, 0, 0)
    const endMs = Date.UTC(2026, 11, 29, 9, 0, 0)
    const calendarFrame = {
      ...frame,
      installation_id: "calendar",
      app_id: "com.chariox.calendar",
      app_name: "Calendar",
      action_name: "calendar_invite",
      group_name: "Invite and answer people",
      labels: ["reaches_people"],
    }
    const readCalendar = (extra: Record<string, unknown>) =>
      readRoomSnapshot(
        snapshot(card("app-confirm-cal", { requested_at_ms: Date.UTC(2026, 11, 29, 7, 0, 0), app_confirmation: { ...calendarFrame, ...extra } })),
        "room-1",
      ).interactions[0]!.appConfirmation!

    // Legacy ISO When row (e.g. from older Calendar or cancel/respond)
    const legacyRows = appConfirmationRows(readCalendar({
      input: JSON.stringify({ id: "ev-1", revision: "r1" }),
      preview: [{ label: "Event", value: "Standup" }, { label: "When", value: "2026-12-29T08:00:00.000Z – 2026-12-29T09:00:00.000Z" }],
    }))
    const legacyWhen = legacyRows.find(r => r.label === "When")?.value ?? ""
    assert.doesNotMatch(legacyWhen, /T\d{2}:\d{2}|Z\b|\bUTC\b/)
    assert.match(legacyWhen, /Dec 29(?:, 2026)?, 09:00 – 10:00/)

    // Input carrying startMs/endMs overrides a UTC-formatted server preview into screen local time
    const serverUtcRows = appConfirmationRows(readCalendar({
      input: JSON.stringify({ calendarId: "work", title: "Standup", startMs, endMs, guests: ["a@example.org"] }),
      preview: [{ label: "Event", value: "Standup" }, { label: "When", value: "Dec 29, 08:00 – 09:00" }],
    }))
    const screenWhen = serverUtcRows.find(r => r.label === "When")?.value ?? ""
    assert.match(screenWhen, /Dec 29(?:, 2026)?, 09:00 – 10:00/)

    // Non-Calendar app's When row stays untouched
    const otherRows = appConfirmationRows(
      readRoomSnapshot(
        snapshot(card("app-confirm-other", { app_confirmation: { ...frame, preview: [{ label: "When", value: "2026-12-29T08:00:00.000Z – 2026-12-29T09:00:00.000Z" }] } })),
        "room-1",
      ).interactions[0]!.appConfirmation!,
    )
    assert.equal(otherRows[0]?.value, "2026-12-29T08:00:00.000Z – 2026-12-29T09:00:00.000Z")
  } finally {
    if (prevTz === undefined) delete process.env.TZ
    else process.env.TZ = prevTz
  }
})
