// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { AgentSummary } from "@chariox/terminal-domain"
import { RoomAgentRows } from "./room-agent-rows.js"

test("row 2674: collapsed Room rail omits empty provider row when provider has no icon", async t => {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(() => {
    act(() => root.unmount())
    host.remove()
  })

  const listed = new Map<string, AgentSummary>([
    ["a-stub", { id: "a-stub", location: { kind: "folder", label: "work" } } as unknown as AgentSummary],
    ["a-claude", { id: "a-claude", location: { kind: "branch", label: "main" } } as unknown as AgentSummary],
  ])

  act(() => {
    root.render(
      <div className="inner-panel-collapsed">
        <RoomAgentRows
          navigator={{} as never}
          kernelId={"k1" as never}
          roomId="r1"
          agents={[
            { id: "a-stub", name: "alpha", provider: "dev-stub", status: "idle", banners: [] } as never,
            { id: "a-claude", name: "bravo", provider: "claude", status: "idle", banners: [] } as never,
          ]}
          listed={listed}
          remote={() => null}
          transcripts={{}}
          selected="a-stub"
          deskActive={true}
          collapsed={true}
          reveal={() => {}}
        />
      </div>,
    )
  })

  const stubRow = host.querySelector<HTMLElement>('[data-room-agent="a-stub"]')
  const claudeRow = host.querySelector<HTMLElement>('[data-room-agent="a-claude"]')
  assert.equal(stubRow !== null, true)
  assert.equal(claudeRow !== null, true)

  assert.equal(
    stubRow!.querySelector(".room-agent-secondary") === null,
    true,
    "collapsed row for an iconless provider must omit .room-agent-secondary so the initial stays vertically centered",
  )
  assert.equal(
    stubRow!.querySelector(".room-agent-provider") === null,
    true,
    "collapsed row for an iconless provider must not render an empty .room-agent-provider box",
  )

  assert.equal(
    claudeRow!.querySelector(".room-agent-secondary") !== null,
    true,
    "collapsed row for a known provider keeps .room-agent-secondary",
  )
  assert.equal(
    claudeRow!.querySelector(".room-agent-provider svg path") !== null,
    true,
    "collapsed row for a known provider renders its icon path",
  )
})

test("row 2674: expanded Room panel keeps worktree line and drops empty provider box or empty secondary row", async t => {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(() => {
    act(() => root.unmount())
    host.remove()
  })

  const listed = new Map<string, AgentSummary>([
    ["a-stub-wt", { id: "a-stub-wt", location: { kind: "folder", label: "work" } } as unknown as AgentSummary],
    ["a-claude-wt", { id: "a-claude-wt", location: { kind: "branch", label: "main" } } as unknown as AgentSummary],
  ])

  act(() => {
    root.render(
      <RoomAgentRows
        navigator={{} as never}
        kernelId={"k1" as never}
        roomId="r1"
        agents={[
          { id: "a-stub-wt", name: "alpha", provider: "dev-stub", status: "idle", banners: [] } as never,
          { id: "a-stub-bare", name: "beta", provider: "dev-stub", status: "idle", banners: [] } as never,
          { id: "a-claude-wt", name: "gamma", provider: "claude", status: "idle", banners: [] } as never,
        ]}
        listed={listed}
        remote={() => null}
        transcripts={{}}
        selected="a-stub-wt"
        deskActive={true}
        collapsed={false}
        reveal={() => {}}
      />,
    )
  })

  const stubWt = host.querySelector<HTMLElement>('[data-room-agent="a-stub-wt"]')
  const stubBare = host.querySelector<HTMLElement>('[data-room-agent="a-stub-bare"]')
  const claudeWt = host.querySelector<HTMLElement>('[data-room-agent="a-claude-wt"]')
  assert.equal(stubWt !== null, true)
  assert.equal(stubBare !== null, true)
  assert.equal(claudeWt !== null, true)

  assert.equal(stubWt!.querySelector(".room-agent-worktree") !== null, true, "worktree remains visible")
  assert.equal(stubWt!.querySelector(".room-agent-provider") === null, true, "iconless provider omits empty provider box")

  assert.equal(stubBare!.querySelector(".room-agent-secondary") === null, true, "iconless provider without worktree omits empty secondary row")

  assert.equal(claudeWt!.querySelector(".room-agent-worktree") !== null, true)
  assert.equal(claudeWt!.querySelector(".room-agent-provider svg path") !== null, true)
})
