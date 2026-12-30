// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import test from "node:test"
import { recordedSessionStateReply } from "../kernel-wire/recorded-kernel-wire.fixture.js"
import { formatRuntimeNoticeMessage } from "@chariox/kernel-client"
import { plainFailureText, plainKernelFailure } from "./plain-kernel-failure.js"
import { promptFailureText } from "../prompt/prompt-failure-text.js"
import { readRoomInteraction, readRoomOperationStatus, readRoomSnapshot } from "../room/room-state.js"
import { personInboxResource } from "../notification-center/person-inbox.js"
import { catalogRequest } from "../launch/launch-data.js"
import type { KernelId } from "../platform/kernel-link.js"

// Kernel on UTC + screen on Europe/Madrid (UTC+1 in Dec).
const DEC_28_14_00_UTC = Date.UTC(2026, 11, 28, 14, 0, 0)
// 22:00 UTC = 23:00 in Europe/Madrid (still Dec 28), so 23:30 UTC = Dec 29 00:30 in Europe/Madrid.
const DEC_28_22_00_UTC = Date.UTC(2026, 11, 28, 22, 0, 0)

function withTimeZone<T>(tz: string, fn: () => T): T {
  const prev = process.env.TZ
  process.env.TZ = tz
  try {
    return fn()
  } finally {
    if (prev === undefined) delete process.env.TZ
    else process.env.TZ = prev
  }
}

test("kernel UTC -> screen Europe/Madrid: resumes-at, comma month-day, and midnight day change", () => {
  assert.equal(
    formatRuntimeNoticeMessage("Waiting for usage, resumes at 16:30 UTC", {
      timestampMs: DEC_28_14_00_UTC,
      timeZone: "Europe/Madrid",
    }),
    "Waiting for usage, resumes at 17:30",
  )

  assert.equal(
    formatRuntimeNoticeMessage(
      "provider usage limit, resets Dec 28, 14:21 UTC (exhausted)",
      { timestampMs: DEC_28_14_00_UTC, timeZone: "Europe/Madrid" },
    ),
    "provider usage limit, resets 15:21 (exhausted)",
  )
  assert.equal(
    formatRuntimeNoticeMessage(
      "Queued until Dec 29, 14:21 UTC",
      { timestampMs: DEC_28_14_00_UTC, timeZone: "Europe/Madrid" },
    ),
    "Queued until Dec 29 15:21",
  )

  // Comma month-day crossing midnight into next day (must NOT produce double date)
  const commaRollover = formatRuntimeNoticeMessage(
    "provider usage limit, resets Dec 28, 23:30 UTC (exhausted)",
    { timestampMs: DEC_28_22_00_UTC, timeZone: "Europe/Madrid" },
  )
  assert.doesNotMatch(commaRollover, /Dec 28|\bUTC\b|\b24:30\b/)
  assert.match(commaRollover, /resets Dec 29 00:30/)

  // Midnight day rollover: 23:30 UTC on Dec 28 -> Dec 29 00:30 in Europe/Madrid (never "24:30", never "UTC")
  const rollover = formatRuntimeNoticeMessage("Waiting for usage, resumes at 23:30 UTC", {
    timestampMs: DEC_28_22_00_UTC,
    timeZone: "Europe/Madrid",
  })
  assert.doesNotMatch(rollover, /\bUTC\b|\b24:30\b/)
  assert.match(rollover, /Dec 29 00:30/)
})

test("only kernel-authored cards/failures/notices convert UTC; permission commands, agent questions, SMS, and uncertain text stay letter-for-letter unchanged", () => {
  withTimeZone("Europe/Madrid", () => {
    const commandMsg = "Run `deploy --since 2026-12-28T17:30:00Z --tag release-17:45 UTC`"
    const questionMsg = "Shall I start at 17:45 UTC?"

    // 1. Permission card with a command holding a UTC timestamp -> MUST stay letter-for-letter unchanged
    const permissionCard = readRoomInteraction({
      surface: "card",
      card_type: "codex_command_approval",
      id: "perm-1",
      agent_id: "a1",
      kind: "permission",
      title: "Run command at 2026-12-28T17:30:00Z",
      message: commandMsg,
      requested_at_ms: DEC_28_14_00_UTC,
      choices: [{ id: "allow", label: "Allow once" }],
    })
    assert.equal(permissionCard?.title, "Run command at 2026-12-28T17:30:00Z")
    assert.equal(permissionCard?.message, commandMsg)

    // 2. Agent's own Question card with "17:45 UTC" -> MUST stay letter-for-letter unchanged
    const questionCard = readRoomInteraction({
      surface: "card",
      card_type: "Question",
      id: "q-1",
      agent_id: "a1",
      kind: "choice",
      title: "Start at 17:45 UTC?",
      message: questionMsg,
      requested_at_ms: DEC_28_14_00_UTC,
      choices: [{ id: "yes", label: "Yes, at 17:45 UTC" }],
    })
    assert.equal(questionCard?.title, "Start at 17:45 UTC?")
    assert.equal(questionCard?.message, questionMsg)
    assert.equal(questionCard?.choices[0]?.label, "Yes, at 17:45 UTC")

    // 3. Access card and sudo card carry asker's reason/commands -> MUST stay letter-for-letter unchanged
    const askerReason = 'Reason: "deploy window 17:45 UTC, since 2026-12-28T17:30:00Z"'
    const accessCard = readRoomInteraction({
      surface: "card",
      card_type: "kernel_access_grant",
      kernel_operation_id: "access-grant:g1",
      id: "access-1",
      agent_id: "a1",
      kind: "choice",
      title: "Allow kernel access",
      message: `Agent asks for access. ${askerReason}`,
      requested_at_ms: DEC_28_14_00_UTC,
      choices: [{ id: "allow", label: "Allow" }],
    })
    assert.equal(accessCard?.message, `Agent asks for access. ${askerReason}`)

    const sudoCard = readRoomInteraction({
      surface: "card",
      card_type: "sudo_task_approval",
      kernel_operation_id: "sudo:s1",
      id: "sudo-1",
      agent_id: "a1",
      kind: "choice",
      title: "Approve sudo",
      message: `Run maintenance. ${askerReason}`,
      requested_at_ms: DEC_28_14_00_UTC,
      choices: [{ id: "approve", label: "Approve" }],
    })
    assert.equal(sudoCard?.message, `Run maintenance. ${askerReason}`)

    // 4. Kernel usage-limit card + kernel deadline PaneStatus + queued launchWait -> TURNED to local 24h; task/goal reason stays UNCHANGED
    const deadlineId = `agent-deadline-ended-a1-${DEC_28_14_00_UTC}`
    const snapshot = readRoomSnapshot(recordedSessionStateReply({
      session: {
        id: "room-1",
        owner_user_id: "owner",
        agents: [{ id: "a1", alias: "Worker", provider: "codex", model: "m" }],
        prompt_states: {
          a1: {
            queued_prompts: [
              { id: "q1", prompt: "Check logs", launch_wait: "Waiting until Dec 28, 14:21 UTC" },
            ],
          },
        },
        agent_work: [
          {
            work_id: "w-goal",
            agent_id: "a1",
            state: "blocked",
            reason: "Agent note: deploy at 17:45 UTC",
            goal: { id: "g1", objective: "Ship build", paused: false },
          },
          {
            work_id: "w-cancel",
            agent_id: "a1",
            state: "cancelled",
            reason: "Owner note: stopped at 17:45 UTC",
          },
        ],
        active_interactions: [
          {
            surface: "card",
            card_type: "card_action",
            kernel_operation_id: "usage-limit-a1-1",
            id: "usage-limit-a1-1",
            agent_id: "a1",
            kind: "choice",
            title: "Usage limit reached",
            message: "Worker stopped: Work reached its usage limit, back at 16:30 UTC.",
            requested_at_ms: DEC_28_14_00_UTC,
            choices: [{ id: "wait", label: "Wait" }],
          },
          {
            surface: "pane_status",
            card_type: "card_action",
            kernel_operation_id: deadlineId,
            id: deadlineId,
            agent_id: "a1",
            kind: "choice",
            title: "Agent time limit ended",
            message: "Worker’s time limit ended at 2026-12-28 16:30:00 UTC. Extend it to let the agent take new work.",
            requested_at_ms: DEC_28_14_00_UTC,
            choices: [{ id: "extend_limit", label: "Extend limit by 1 hour" }],
          },
        ],
      },
      agent_activity: { a1: {} },
    }), "room-1")

    const usageCard = snapshot.interactions[0]!
    assert.doesNotMatch(usageCard.message, /\bUTC\b/)
    assert.match(usageCard.message, /back at 17:30\./)

    const limitStatus = snapshot.operationStatuses[0]!
    assert.doesNotMatch(limitStatus.message, /\bUTC\b/)
    assert.match(limitStatus.message, /17:30/)

    const banners = snapshot.agents[0]!.banners
    const queued = banners.find(b => b.id === "queue:q1")!
    assert.doesNotMatch(queued.launchWait ?? "", /\bUTC\b/)
    assert.match(queued.launchWait ?? "", /15:21/)

    // Agent/owner task & goal reasons stay unchanged (uncertain authorship)
    assert.equal(banners.find(b => b.id === "goal:g1")?.need, "Agent note: deploy at 17:45 UTC")
    assert.equal(banners.find(b => b.id === "task:w-cancel")?.text, "Owner note: stopped at 17:45 UTC")

    // 4. plainKernelFailure / plainFailureText / promptFailureText:
    //    - Known kernel clock refusal codes convert UTC -> local
    const deadlineRefusal = plainKernelFailure(
      "kernel transport `submit` failed: This agent’s time limit ended at 2026-12-28 16:30:00 UTC. (code=agent_deadline_reached retryable=false)",
    )
    assert.doesNotMatch(deadlineRefusal, /\bUTC\b/)
    assert.match(deadlineRefusal, /17:30/)

    const usageFailure = plainFailureText(
      new Error("local transport `start` failed: provider usage limit, resets Dec 28, 14:21 UTC (code=provider_profile_usage_exhausted retryable=false)"),
      "Could not start.",
    )
    assert.doesNotMatch(usageFailure, /\bUTC\b/)
    assert.match(usageFailure, /15:21/)

    const promptRefused = promptFailureText({
      agent: { kernelId: "k1" as KernelId, sessionId: "s1", agentId: "a1" },
      action: "send",
      kernelName: "studio",
      cause: {
        kind: "refused",
        reason: "local transport `send` failed: This agent’s time limit ended at 2026-12-28 16:30:00 UTC (code=agent_deadline_reached retryable=false)",
      },
    })
    assert.doesNotMatch(promptRefused.what, /\bUTC\b/)
    assert.match(promptRefused.what, /17:30/)

    //    - Unwrapped or non-clock failure text stays letter-for-letter unchanged (never alters file names or command text)
    assert.equal(
      plainKernelFailure("Could not open backup-2026-12-28T17:30:00Z.tar"),
      "Could not open backup-2026-12-28T17:30:00Z.tar",
    )
    assert.equal(
      plainKernelFailure("local transport `run` failed: command failed at 2026-12-28T17:30:00Z (code=command_failed retryable=false)"),
      "Command failed at 2026-12-28T17:30:00Z.",
    )

    // 5. Notification Center: incoming SMS (external text) and agent notices stay unchanged; kernel sign-in notice converts
    const inbox = personInboxResource.sanitize({
      cards: [
        {
          card_id: "sms1",
          session_id: "",
          body: {
            notice: {
              card_type: "incoming_sms_notice_origin_kernel",
              agent_id: "sms",
              title: "Alice",
              body: "Meet at 17:45 UTC",
              origin: "kernel",
              created_at_ms: DEC_28_14_00_UTC,
              read: false,
            },
          },
        },
        {
          card_id: "n1",
          session_id: "room-1",
          body: {
            notice: {
              card_type: "provider_sign_in_notice_origin_kernel",
              agent_id: "a1",
              title: "Sign-in ends at 16:30 UTC",
              body: "Session expires at 2026-12-28 16:30:00 UTC.",
              origin: "kernel",
              created_at_ms: DEC_28_14_00_UTC,
              read: false,
            },
          },
        },
      ],
      mutes: [],
    })
    const smsCard = inbox?.cards[0]
    assert.equal(smsCard?.kind, "notice")
    if (smsCard?.kind === "notice") {
      assert.equal(smsCard.notice.body, "Meet at 17:45 UTC", "incoming SMS text must never be rewritten")
    }
    const sysCard = inbox?.cards[1]
    assert.equal(sysCard?.kind, "notice")
    if (sysCard?.kind === "notice") {
      assert.doesNotMatch(sysCard.notice.title, /\bUTC\b/)
      assert.doesNotMatch(sysCard.notice.body ?? "", /\bUTC\b/)
      assert.match(sysCard.notice.title, /17:30/)
      assert.match(sysCard.notice.body ?? "", /17:30/)
    }

    // 6. Browser catalogRequest carries the screen's IANA time zone on protocol >= 534
    const req = catalogRequest(1124, null)
    assert.ok("GetClientCatalogSnapshot" in req && req.GetClientCatalogSnapshot)
    assert.equal((req.GetClientCatalogSnapshot as Record<string, unknown>).client_time_zone, "Europe/Madrid")
  })
})

test("row 3111: Calendar reminder cards format event day and hour in the screen timezone and locale", () => {
  const startMs = Date.UTC(2026, 11, 29, 8, 0, 0)
  const createdAtMs = Date.UTC(2026, 11, 29, 7, 50, 0)
  const calendarCard = (
    cardId: string,
    body: string,
    itemData: Record<string, unknown>,
  ) => ({
    card_id: cardId,
    session_id: "",
    origin: {
      kind: "app",
      label: "Calendar",
      app_id: "com.chariox.calendar",
      app_name: "Calendar",
      item_target: {
        kind: "open_app",
        kernel_id: "k1",
        app_id: "com.chariox.calendar",
        item_id: "ev-1",
        item_data: itemData,
      },
    },
    body: {
      notice: {
        card_type: "app_notification_notice_origin_app",
        agent_id: "app:com.chariox.calendar",
        title: "Row 1447 Test Event",
        body,
        origin: "kernel",
        created_at_ms: createdAtMs,
        read: false,
        action: {
          kind: "open_app",
          kernel_id: "k1",
          app_id: "com.chariox.calendar",
          item_id: "ev-1",
          item_data: itemData,
          label: "Open in Calendar",
        },
      },
    },
  })

  withTimeZone("Europe/Madrid", () => {
    const inbox = personInboxResource.sanitize({
      cards: [
        calendarCard("cal-legacy", "2026-12-29T08:00:00.000Z", { eventId: "ev-1", startMs, allDay: false }),
        calendarCard("cal-legacy-loc", "2026-12-29T08:00:00.000Z · Room B", { eventId: "ev-1", startMs, allDay: false }),
        calendarCard("cal-server-utc", "Dec 29, 08:00 · Room B", { eventId: "ev-1", startMs, allDay: false, location: "Room B" }),
        {
          card_id: "mail-iso",
          session_id: "",
          origin: { kind: "app", label: "Mail", app_id: "com.chariox.mail", app_name: "Mail" },
          body: {
            notice: {
              card_type: "app_notification_notice_origin_app",
              agent_id: "app:com.chariox.mail",
              title: "Release notes",
              body: "2026-12-29T08:00:00.000Z",
              origin: "kernel",
              created_at_ms: createdAtMs,
              read: false,
            },
          },
        },
      ],
      mutes: [],
    })
    assert.ok(inbox)
    const [legacy, legacyLoc, serverUtc, mailIso] = inbox.cards
    assert.equal(legacy?.kind === "notice" ? legacy.notice.body : null, "Dec 29, 09:00")
    assert.equal(legacyLoc?.kind === "notice" ? legacyLoc.notice.body : null, "Dec 29, 09:00 · Room B")
    assert.equal(serverUtc?.kind === "notice" ? serverUtc.notice.body : null, "Dec 29, 09:00 · Room B")
    assert.equal(mailIso?.kind === "notice" ? mailIso.notice.body : null, "2026-12-29T08:00:00.000Z")

    // Re-sanitizing persisted Inbox data stays idempotent and keeps location intact.
    const roundTripped = personInboxResource.sanitize(JSON.parse(JSON.stringify(inbox)))
    assert.equal(roundTripped?.cards[1]?.kind === "notice" ? roundTripped.cards[1].notice.body : null, "Dec 29, 09:00 · Room B")
  })

  withTimeZone("America/New_York", () => {
    const inbox = personInboxResource.sanitize({
      cards: [
        calendarCard("cal-ny", "2026-12-29T08:00:00.000Z", { eventId: "ev-1", startMs, allDay: false }),
        calendarCard("cal-allday", "2026-12-29T00:00:00.000Z", { eventId: "ev-2", startMs: Date.UTC(2026, 11, 29), allDay: true }),
      ],
      mutes: [],
    })
    assert.equal(inbox?.cards[0]?.kind === "notice" ? inbox.cards[0].notice.body : null, "Dec 29, 03:00")
    assert.equal(inbox?.cards[1]?.kind === "notice" ? inbox.cards[1].notice.body : null, "Dec 29")
  })

  // Reader's own language and date order in the screen timezone (de_DE & es_ES)
  const inLocale = (locale: string, tz: string) =>
    execFileSync(
      process.execPath,
      [
        "--input-type=module",
        "-e",
        `
          const { personInboxResource } = await import(${JSON.stringify(new URL("../notification-center/person-inbox.js", import.meta.url).href)})
          const inbox = personInboxResource.sanitize({
            cards: [${JSON.stringify(calendarCard("cal-locale", "2026-12-29T08:00:00.000Z · Room B", { eventId: "ev-1", startMs, allDay: false }))}],
            mutes: [],
          })
          const card = inbox?.cards[0]
          process.stdout.write(card?.kind === "notice" ? (card.notice.body ?? "") : "")
        `,
      ],
      { encoding: "utf8", env: { ...process.env, TZ: tz, LC_ALL: locale } },
    )
  assert.match(inLocale("de_DE.UTF-8", "Europe/Madrid"), /^29\. Dez\.?,? 09:00 · Room B$/)
  assert.match(inLocale("es_ES.UTF-8", "Europe/Madrid"), /^29 dic\.?,? 09:00 · Room B$/)
})
