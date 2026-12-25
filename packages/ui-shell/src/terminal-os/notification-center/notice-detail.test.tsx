// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act, cleanup, fireEvent, render } from "@testing-library/react"
import { createDataStore, type Navigator, type OutlineKernel, type PersonInboxNotice } from "@chariox/terminal-domain"
import { DataProvider } from "../data/data-context.js"
import type { InboxEntry } from "../data/use-person-inbox.js"
import { NoticeRow } from "./notice-row.js"
import { notificationCenterStyles } from "./notification-center-styles.js"
import { NotificationCenterWindow } from "./notification-center-window.js"

test.afterEach(cleanup)

const notice = {
  cardType: "notify_person_notice_origin_agent",
  title: "Watcher notified you: The nightly check is done",
  body: "Nothing to do.",
  origin: "agent",
  agentId: "a1",
  agentName: "Watcher",
  read: true,
  folded: 0,
  createdAtMs: Date.now() - 60_000,
  seenAtMs: null,
  link: null,
  action: null,
} as unknown as PersonInboxNotice

const detail = () => document.querySelector<HTMLElement>("[data-notice-detail]")

test("an opened notice names its sender, its time and its title, and closes with a button", async () => {
  const view = render(<NoticeRow cardId="c1" notice={notice} origin="" originBadge={<span>Watcher · builder</span>} held={false} onOpenLink={() => {}} />)
  await act(async () => { fireEvent.click(view.container.querySelector("[data-action='read-notice-action']")!) })
  assert.equal(detail()!.querySelector(".notice-detail-source")!.textContent, "Watcher · builder")
  assert.equal(detail()!.querySelector("time")!.textContent, view.container.querySelector("time")!.textContent)
  assert.equal(detail()!.querySelector("h2")!.textContent, "The nightly check is done", "the source stands above, so the title does not say it again")
  assert.equal(detail()!.querySelector(".interaction-message")!.textContent, "Nothing to do.")
  await act(async () => { fireEvent.click(detail()!.querySelector("[data-action='close-notice']")!) })
  assert.equal(detail(), null)
})

test("a notice opened in its agent's pane names the agent", async () => {
  const view = render(<NoticeRow cardId="c1" notice={{ ...notice, title: "The nightly check is done" }} origin={null} held={false} onOpenLink={() => {}} />)
  await act(async () => { fireEvent.click(view.container.querySelector("[data-action='read-notice']")!) })
  assert.equal(detail()!.querySelector(".notice-detail-source")!.textContent, "Watcher")
  assert.equal(detail()!.querySelector("h2")!.textContent, "The nightly check is done")
})

test("row 2069: in Notification Center grouped by machine, an opened notice still names its machine while the grouped card omits it", async () => {
  const kernel = { id: "k1", name: "builder-box", machineName: "builder-box", shared: false, availability: { listed: true, state: "ready" }, connectivity: { state: "connected", protocol: 1053 }, projects: [] } as unknown as OutlineKernel
  const navigator = {
    data: { subscribe: () => () => {}, view: () => undefined, invalidate() {}, command: async () => ({ ok: true }) },
    forKernel: () => undefined,
    requestKernel: async () => ({}),
  } as unknown as Navigator
  const entry: InboxEntry = {
    key: "k1:c1",
    kernel,
    card: {
      cardId: "c1",
      roomId: "r1",
      kind: "notice",
      snoozedUntilMs: null,
      delivery: "banner_and_sound",
      origin: { kind: "room_agent", label: "Watcher", agentId: "a1", agentName: "Watcher", roomId: "r1", roomTitle: "release", appId: null, appName: null, itemTarget: null },
      notice,
    } as unknown as InboxEntry["card"],
    roomTitle: "release",
    reconnecting: false,
    answerable: true,
    muted: false,
  }
  const view = render(
    <DataProvider store={createDataStore({ principal: "person-1", persistence: null })}>
      <NotificationCenterWindow navigator={navigator} kernels={[kernel]} machines={undefined} entries={[entry]} openRoom={() => {}} openPage={() => {}} openTurn={() => {}} roomBrowser={undefined} notify={() => {}} active />
    </DataProvider>,
  )
  await act(async () => { fireEvent.click(view.container.querySelector("[data-action='group']")!) })
  const cardOrigin = view.container.querySelector("[data-card-id='c1'] .center-origin")?.textContent ?? ""
  assert.doesNotMatch(cardOrigin, /builder-box/, "the grouped card leaves the machine name to the group heading")
  await act(async () => { fireEvent.click(view.container.querySelector("[data-action='read-notice-action']")!) })
  const detailSource = detail()!.querySelector(".notice-detail-source")?.textContent ?? ""
  assert.match(detailSource, /Watcher/, "the opened notice names the sender")
  assert.match(detailSource, /release/, "the opened notice names the Room")
  assert.match(detailSource, /builder-box/, "the opened notice names the machine even when grouped by machine")
  assert.match(
    notificationCenterStyles,
    /\.center-origin-label:has\(\+ \.center-origin-machine-wrap\)\s*\{[^}]*margin-inline-end:/,
    "machine status dot keeps a full density-gap separation from the preceding source label",
  )
})
