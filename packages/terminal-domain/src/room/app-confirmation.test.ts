// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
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

test("row 3111: any App confirmation preview row with time_range formats in screen timezone and ignores value; invalid time_range drops the frame", () => {
  const prevTz = process.env.TZ
  process.env.TZ = "Europe/Madrid"
  try {
    const startMs = Date.UTC(2026, 11, 29, 8, 0, 0)
    const endMs = Date.UTC(2026, 11, 29, 9, 0, 0)
    const readWith = (preview: unknown) =>
      readRoomSnapshot(
        snapshot(card("app-confirm-1", { app_confirmation: { ...frame, preview }, view: undefined })),
        "room-1",
      ).interactions[0]!.appConfirmation

    // General contract: works for ANY App, ignores fallback `value` when `time_range` is present
    const valid = readWith([{
      label: "Window",
      value: "Dec 29, 08:00 – 09:00 UTC",
      time_range: { start_ms: startMs, end_ms: endMs },
    }])
    assert.ok(valid)
    assert.match(appConfirmationRows(valid)[0]?.value ?? "", /Dec 29(?:, 2026)?, 09:00 – 10:00/)

    // Plain rows without time_range keep their value verbatim
    const plain = readWith([{ label: "When", value: "Dec 29, 08:00 – 09:00 UTC" }])
    assert.ok(plain)
    assert.equal(appConfirmationRows(plain)[0]?.value, "Dec 29, 08:00 – 09:00 UTC")

    // Invalid time_range (end <= start, negative, bad all_day, unknown field) drops the frame
    for (const badRange of [
      { start_ms: startMs, end_ms: startMs },
      { start_ms: endMs, end_ms: startMs },
      { start_ms: -1, end_ms: endMs },
      { start_ms: startMs, end_ms: endMs, all_day: true },
      { start_ms: startMs, end_ms: endMs, all_day: "yes" },
      { start_ms: startMs, end_ms: endMs, extra: 1 },
    ]) {
      assert.equal(
        readWith([{ label: "Window", value: "Dec 29, 08:00 – 09:00 UTC", time_range: badRange }]),
        undefined,
        `expected rejection for ${JSON.stringify(badRange)}`,
      )
    }
  } finally {
    if (prevTz === undefined) delete process.env.TZ
    else process.env.TZ = prevTz
  }
})

test("row 3111 P2: real Calendar respond/cancel/update previews from a UTC machine render in Madrid and New York screen time", () => {
  const calendarUrl = new URL("../../../../apps/calendar/runtime/calendar.mjs", import.meta.url).href
  const syncUrl = new URL("../../../../apps/calendar/runtime/sync.mjs", import.meta.url).href
  const runUtcMachine = (start: number, end: number, allDay = false) =>
    JSON.parse(
      execFileSync(
        process.execPath,
        [
          "--input-type=module",
          "-e",
          `
            const { createCalendar } = await import(${JSON.stringify(calendarUrl)});
            const { remoteCalendars } = await import(${JSON.stringify(syncUrl)});
            const start = ${start}, end = ${end}, allDay = ${JSON.stringify(allDay)};
            const account = { host: 'www.googleapis.com', bindingId: 'fixture', account: 'Work' };
            const makeItem = (id, invited) => ({
              id,
              etag: 'e1',
              summary: invited ? 'Design Review' : 'Team Sync',
              start: allDay ? { date: new Date(start).toISOString().slice(0, 10) } : { dateTime: new Date(start).toISOString() },
              end: allDay ? { date: new Date(end).toISOString().slice(0, 10) } : { dateTime: new Date(end).toISOString() },
              ...(invited
                ? {
                    organizer: { email: 'host@example.invalid' },
                    attendees: [
                      { email: 'me@example.invalid', self: true, responseStatus: 'needsAction' },
                      { email: 'guest@example.invalid', responseStatus: 'accepted' },
                    ],
                  }
                : { attendees: [{ email: 'guest@example.invalid', responseStatus: 'accepted' }] }),
            });
            const remote = remoteCalendars(
              async () => [account],
              async (_, url) =>
                url.endsWith('calendarList')
                  ? { text: JSON.stringify({ items: [{ id: 'work', accessRole: 'owner' }] }) }
                  : { text: JSON.stringify({ items: [makeItem('inv1', true), makeItem('own1', false)], nextSyncToken: 'next' }) },
            );
            const app = createCalendar({
              file: ':memory:',
              remote,
              now: () => start - 3600000,
              schedule: { set() {}, cancel() {} },
              notifications: { clear() {}, raise() {} },
            });
            await app.tools.calendar_sync();
            const events = (await app.tools.calendar_events({ startMs: start, endMs: end })).events;
            const inv = events.find((e) => e.invited);
            const own = events.find((e) => !e.invited);
            const respondInput = { id: inv.id, revision: inv.revision, response: 'accepted' };
            const cancelInput = { id: own.id, revision: own.revision };
            const updateNoTimeInput = { id: own.id, revision: own.revision, title: 'Team Sync Renamed' };
            const updateOneTimeInput = allDay
              ? null
              : { id: own.id, revision: own.revision, startMs: start + 1800000 };
            const wire = (rows) => rows.map((r) => r.timeRange
              ? { label: r.label, value: r.value, time_range: { start_ms: r.timeRange.startMs, end_ms: r.timeRange.endMs, ...(r.timeRange.allDay ? { all_day: true } : {}) } }
              : { label: r.label, value: r.value });
            const out = {
              respond: { input: JSON.stringify(respondInput), preview: wire(app.tools.calendar_respond_preview(respondInput).rows) },
              cancel: { input: JSON.stringify(cancelInput), preview: wire(app.tools.calendar_cancel_meeting_preview(cancelInput).rows) },
              updateNoTime: { input: JSON.stringify(updateNoTimeInput), preview: wire(app.tools.calendar_update_meeting_preview(updateNoTimeInput).rows) },
              updateOneTime: updateOneTimeInput ? { input: JSON.stringify(updateOneTimeInput), preview: wire(app.tools.calendar_update_meeting_preview(updateOneTimeInput).rows) } : null,
            };
            await app.lifecycle.shutdown();
            process.stdout.write(JSON.stringify(out));
          `,
        ],
        { encoding: "utf8", env: { ...process.env, TZ: "UTC", LC_ALL: "en_US.UTF-8" } },
      ),
    ) as Record<string, { input: string; preview: { label: string; value: string; time_range?: { start_ms: number; end_ms: number; all_day?: boolean } }[] } | null>

  const readWhenOnScreen = (tz: string, actionName: string, entry: { input: string; preview: unknown[] }) => {
    const prevTz = process.env.TZ
    process.env.TZ = tz
    try {
      const confirmation = readRoomSnapshot(
        snapshot(card("app-confirm-cal", {
          app_confirmation: {
            ...frame,
            installation_id: "calendar",
            app_id: "com.chariox.calendar",
            app_name: "Calendar",
            action_name: actionName,
            group_name: "Invite and answer people",
            labels: ["reaches_people"],
            input: entry.input,
            preview: entry.preview,
          },
        })),
        "room-1",
      ).interactions[0]!.appConfirmation
      assert.ok(confirmation, `expected valid appConfirmation for ${actionName}`)
      return appConfirmationRows(confirmation).find(r => r.label === "When")?.value ?? ""
    } finally {
      if (prevTz === undefined) delete process.env.TZ
      else process.env.TZ = prevTz
    }
  }

  // 1. Timed meeting on UTC machine (08:00-09:00 UTC) -> Madrid screen MUST read 09:00-10:00 on respond, cancel, update(0 times), update(1 time)
  const timedUtc = runUtcMachine(Date.UTC(2026, 11, 29, 8, 0, 0), Date.UTC(2026, 11, 29, 9, 0, 0))
  for (const key of ["respond", "cancel", "updateNoTime"] as const) {
    const entry = timedUtc[key]!
    const wireWhen = entry.preview.find(r => r.label === "When")
    assert.ok(wireWhen?.value && wireWhen.value.includes("UTC"), `${key} fallback value must name UTC so older readers never misread it`)
    assert.deepEqual(wireWhen?.time_range, { start_ms: Date.UTC(2026, 11, 29, 8, 0, 0), end_ms: Date.UTC(2026, 11, 29, 9, 0, 0) })
    const madridWhen = readWhenOnScreen("Europe/Madrid", `calendar_${key}`, entry)
    assert.match(madridWhen, /Dec 29(?:, 2026)?, 09:00 – 10:00/, `${key} in Madrid must show 09:00-10:00, got ${madridWhen}`)
  }
  const oneTimeWhen = readWhenOnScreen("Europe/Madrid", "calendar_update_meeting", timedUtc.updateOneTime!)
  assert.match(oneTimeWhen, /Dec 29(?:, 2026)?, 09:30 – 10:00/, `updateOneTime in Madrid must show 09:30-10:00, got ${oneTimeWhen}`)

  // 2. Cross-midnight meeting on UTC machine (Dec 30 04:00-05:00 UTC) -> New York screen MUST read Dec 29 23:00 – Dec 30 00:00
  const midnightUtc = runUtcMachine(Date.UTC(2026, 11, 30, 4, 0, 0), Date.UTC(2026, 11, 30, 5, 0, 0))
  for (const key of ["respond", "cancel"] as const) {
    const nyWhen = readWhenOnScreen("America/New_York", `calendar_${key}`, midnightUtc[key]!)
    assert.match(nyWhen, /Dec 29(?:, 2026)?, 23:00 – Dec 30(?:, 2026)?, 00:00/, `${key} in New York must cross midnight cleanly, got ${nyWhen}`)
  }

  // 3. All-day meeting (Dec 29) on UTC machine -> New York screen MUST read Dec 29 with no clock hour and no day shift
  const allDayUtc = runUtcMachine(Date.UTC(2026, 11, 29), Date.UTC(2026, 11, 30), true)
  for (const key of ["respond", "cancel"] as const) {
    const wireWhen = allDayUtc[key]!.preview.find(r => r.label === "When")
    assert.deepEqual(wireWhen?.time_range, { start_ms: Date.UTC(2026, 11, 29), end_ms: Date.UTC(2026, 11, 30), all_day: true })
    const nyWhen = readWhenOnScreen("America/New_York", `calendar_${key}`, allDayUtc[key]!)
    assert.match(nyWhen, /^Dec 29(?:, 2026)?$/, `${key} all-day in New York must stay Dec 29 with no hour, got ${nyWhen}`)
  }
})
