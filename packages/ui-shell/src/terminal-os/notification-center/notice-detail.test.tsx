// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act, cleanup, fireEvent, render } from "@testing-library/react"
import type { PersonInboxNotice } from "@chariox/terminal-domain"
import { NoticeRow } from "./notice-row.js"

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
