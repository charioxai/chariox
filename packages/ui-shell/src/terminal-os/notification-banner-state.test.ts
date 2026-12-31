// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { bannerContent, emptyBannerQueueState, reconcileBannerQueue } from "./notification-banner-state.js"
import type { InboxEntry } from "./data/use-person-inbox.js"

test("row 1079: machine card on kernel-access board names Chariox and not an external agent", () => {
  const entry = {
    key: "k1:bluetooth-pair-1",
    kernel: { id: "k1", name: "ns3042610" },
    card: {
      kind: "needs_you",
      id: "bluetooth-pair-1",
      roomId: "kernel-access",
      origin: { kind: "chariox", label: "Chariox", appId: null, appName: null, agentId: null, agentName: null, roomTitle: null, itemTarget: null },
      interaction: {
        id: "bluetooth-pair-1",
        kind: "decision",
        cardType: "card_action",
        title: "Pair Drill Phone?",
        message: "Check that Drill Phone shows 004321.",
        askerName: "",
        requestedAtMs: 1_700_000_000_000,
        choices: [],
      },
    },
  } as unknown as InboxEntry

  const content = bannerContent(entry)
  assert.equal(content.senderLabel, "Chariox")
  assert.equal(content.originLabel, "Chariox · ns3042610")
  assert.equal(content.title, "Pair Drill Phone?")
  assert.equal(content.preview, "Check that Drill Phone shows 004321.")
})

test("row 1668: app_install banner and notification card show plain wording for install, update and reinstall without raw JSON", async () => {
  const { personInboxResource } = await import("@chariox/terminal-domain")
  const { cardText } = await import("./interaction-cards.js")
  const rawReview = {
    actions: [],
    appId: "com.chariox.mail",
    capabilities: { tcp: { allowDynamicHosts: true, allowedPorts: [143, 443, 465, 587, 993, 2525] } },
    publisherId: "com.chariox",
    publisherName: "Chariox",
    version: "0.1.1",
  }
  const cases = [
    { operation: "install", title: "Install App", question: "Install this App with the declared capabilities?", expectedHeading: "Install Mail?" },
    { operation: "update", title: "Update App", question: "Replace the installed App with this release and its declared capabilities? Its data is kept.", expectedHeading: "Update Mail?" },
    { operation: "reinstall", title: "Reinstall App", question: "Reinstall this App into its kept data with the declared capabilities?", expectedHeading: "Reinstall Mail?" },
  ] as const

  for (const item of cases) {
    const inbox = personInboxResource.sanitize({
      cards: [{
        card_id: `app_install_${item.operation}`,
        session_id: "room-1",
        snoozed_until_ms: null,
        delivery: "banner_and_sound",
        origin: { kind: "app", label: "Mail", app_id: "com.chariox.mail", app_name: "Mail" },
        body: {
          needs_you: {
            interaction: {
              surface: "card",
              card_type: "app_install",
              id: `app_install_${item.operation}`,
              kernel_operation_id: "install:inst-mail",
              kind: "choice",
              level: "critical",
              title: item.title,
              message: `${item.question}\n\n${JSON.stringify(rawReview, null, 2)}`,
              requested_at_ms: 1_700_000_000_000,
              choices: [
                { id: "approve", label: "Install", style: "primary" },
                { id: "decline", label: "Cancel", style: "secondary" },
              ],
              app_install: {
                request_id: `req-${item.operation}`,
                operation: item.operation,
                review: rawReview,
              },
            },
          },
        },
      }],
      mutes: [],
    })
    const card = inbox?.cards[0]
    assert.ok(card && card.kind === "needs_you", `${item.operation}: personInboxResource must parse app_install card`)
    const entry = {
      key: `k1:${card.cardId}`,
      kernel: { id: "k1", name: "ns3042610" },
      card,
    } as unknown as InboxEntry

    const content = bannerContent(entry)
    assert.equal(content.senderLabel, "Mail")
    assert.equal(content.title, item.expectedHeading)
    assert.equal(content.preview, "Connects to any server (ports 143, 443, 465, 587, 993, 2525).")
    assert.doesNotMatch(content.preview ?? "", /"appId"|"actions"|\{/)

    const listText = cardText(card.interaction)
    assert.equal(listText, `${item.expectedHeading} Connects to any server (ports 143, 443, 465, 587, 993, 2525).`)
    assert.doesNotMatch(listText, /"appId"|"actions"|\{/)
  }
})

test("row 2576: app_install notification uses Store display name (Sheets) instead of fallback package id (Univer)", async () => {
  const { personInboxResource } = await import("@chariox/terminal-domain")
  const rawReview = {
    actions: [],
    appId: "com.chariox.univer",
    capabilities: { filePicker: true },
    publisherId: "com.chariox",
    publisherName: "Chariox",
    version: "1.0.1",
  }
  const inbox = personInboxResource.sanitize({
    cards: [{
      card_id: "app_install_sheets",
      session_id: "room-1",
      snoozed_until_ms: null,
      delivery: "banner_and_sound",
      origin: { kind: "app", label: "Univer", app_id: "com.chariox.univer", app_name: "Univer" },
      body: {
        needs_you: {
          interaction: {
            surface: "card",
            card_type: "app_install",
            id: "app_install_sheets",
            kernel_operation_id: "install:inst-sheets",
            kind: "choice",
            level: "critical",
            title: "Install App",
            message: `Install this App with the declared capabilities?\n\n${JSON.stringify(rawReview, null, 2)}`,
            requested_at_ms: 1_700_000_000_000,
            choices: [
              { id: "approve", label: "Install", style: "primary" },
              { id: "decline", label: "Cancel", style: "secondary" },
            ],
            app_install: {
              request_id: "req-sheets",
              operation: "install",
              review: rawReview,
            },
          },
        },
      },
    }],
    mutes: [],
  })
  const card = inbox?.cards[0]
  assert.ok(card && card.kind === "needs_you")
  const entry = {
    key: `k1:${card.cardId}`,
    kernel: { id: "k1", name: "box-1" },
    card,
  } as unknown as InboxEntry

  const content = bannerContent(entry, { appDisplayName: "Sheets" })
  assert.equal(content.senderLabel, "Sheets")
  assert.equal(content.originLabel, "Sheets · box-1")
  assert.equal(content.title, "Install Sheets?")
  assert.doesNotMatch(`${content.senderLabel} ${content.title}`, /Univer/i)
})

test("row 3113: a question that leaves the Inbox and returns raises one banner", () => {
  const entry = {
    key: "k1:held-question",
    kernel: { id: "k1", name: "Laptop" },
    card: {
      kind: "needs_you",
      id: "held-question",
      roomId: "room-1",
      snoozedUntilMs: null,
      origin: { kind: "room_agent", label: "Helper", appId: null, appName: null, agentId: "a2", agentName: "Helper", roomTitle: "Try", itemTarget: null },
      interaction: { id: "held-question", kind: "decision", title: "Which colour?", message: "Blue or green?", askerName: "Helper", requestedAtMs: 1_700_000_000_000, choices: [] },
    },
  } as unknown as InboxEntry
  const options = { doNotDisturb: false }, loaded = new Set(["k1"])
  let state = reconcileBannerQueue(emptyBannerQueueState(), [], loaded, options)
  const queues = [[entry], [], [entry]].map(entries => (state = reconcileBannerQueue(state, entries, loaded, options)).queue)
  assert.deepEqual(queues, [[entry.key], [], []], "hidden, shown again, hidden again")
})
