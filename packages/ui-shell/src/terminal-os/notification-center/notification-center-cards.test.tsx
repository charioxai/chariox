// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { OutlineKernel, RoomInteraction } from "@chariox/terminal-domain"
import { parseCommandApproval, renderCenterInteractionCard } from "./center-interaction-card.js"
import { NoticeRow } from "./notice-row.js"
import { notificationCenterStyles } from "./notification-center-styles.js"
import { OriginBadge } from "./origin-badge.js"

const kernel: OutlineKernel = {
  id: "k1" as never,
  name: "Workstation",
  machineName: "Workstation",
  availability: { listed: true, reachable: true, status: "connected" },
  rooms: [],
} as unknown as OutlineKernel

test("row 1817: Notification Center cards have uniform height, internal scroll, clear room/machine labels, and plain text without Notice", async t => {
  assert.match(
    notificationCenterStyles,
    /\.center-card-grid\s*>\s*\.center-card\s*\{[^}]*height:\s*calc\(var\(--ui-text\)\s*\*\s*16\.5\)/,
    "desktop cards must have a uniform fixed height",
  )
  assert.match(
    notificationCenterStyles,
    /@media \(max-width: 700px\)[\s\S]*\.center-card-grid\s*>\s*\.center-card\s*\{[^}]*height:\s*calc\(var\(--ui-text\)\s*\*\s*17\.5\)/,
    "phone cards must have a uniform fixed height",
  )
  assert.match(
    notificationCenterStyles,
    /\.center-card-message\s*\{[^}]*overflow-y:\s*auto;/,
    "card message track must scroll internally",
  )

  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })

  const interaction: RoomInteraction = {
    id: "int-1",
    sessionId: "room-1",
    agentId: "agent-1",
    kind: "permission",
    level: "normal",
    cardType: "permission_prompt",
    title: "Run release check",
    message: "This command inspects the build directory and verifies artifacts before upload. ".repeat(6).trim(),
    requestedAtMs: Date.now() - 60_000,
    choices: [
      { id: "allow", label: "Allow", style: "primary", unlock: null },
      { id: "deny", label: "Deny", style: "danger", unlock: null },
    ],
    customChoice: null,
  } as unknown as RoomInteraction

  await act(async () => {
    root.render(
      <div className="center-card-grid">
        <NoticeRow
          cardId="n-1"
          notice={{
            cardType: "notify_person_notice_origin_agent",
            agentId: "agent-1",
            agentName: "Reviewer",
            title: "Notice: Build finished cleanly",
            body: "All checks completed with zero errors.",
            link: null,
            priority: "normal",
            origin: "agent",
            createdAtMs: Date.now() - 120_000,
            read: false,
            seenAtMs: null,
            folded: 0,
            action: null,
          }}
          origin={null}
          originBadge={
            <OriginBadge
              origin={{
                kind: "room_agent",
                label: "Reviewer",
                appId: null,
                appName: null,
                agentId: "agent-1",
                agentName: "Reviewer",
                roomTitle: "Release Room",
                itemTarget: null,
              }}
              machineName="Workstation"
              kernelId={kernel.id}
              kernelsById={{ [kernel.id]: kernel }}
              roomTitle="Release Room"
            />
          }
          held={false}
          onOpenLink={() => {}}
          onDismiss={() => {}}
        />
        <NoticeRow
          cardId="n-pane"
          notice={{
            cardType: "notify_person_notice_origin_agent",
            agentId: "agent-1",
            agentName: "Reviewer",
            title: "Tests finished",
            body: null,
            link: null,
            priority: "normal",
            origin: "agent",
            createdAtMs: Date.now() - 120_000,
            read: false,
            seenAtMs: null,
            folded: 0,
            action: null,
          }}
          origin={null}
          held={false}
          onOpenLink={() => {}}
        />
        {renderCenterInteractionCard(
          {
            interaction,
            failed: null,
            now: Date.now(),
            pending: false,
            onRead: () => {},
            onSend: () => {},
            onChooseFiles: () => {},
          },
          {
            origin: (
              <OriginBadge
                origin={{
                  kind: "room_agent",
                  label: "Builder",
                  appId: null,
                  appName: null,
                  agentId: "agent-2",
                  agentName: "Builder",
                  roomTitle: "Deploy Room",
                  itemTarget: null,
                }}
                machineName="Workstation"
                kernelId={kernel.id}
                kernelsById={{ [kernel.id]: kernel }}
                roomTitle="Deploy Room"
              />
            ),
            roomName: "Deploy Room",
            machineName: "Workstation",
            held: false,
            actions: { answer: async () => {}, sudo: async () => {}, passkey: () => false },
            menu: () => null,
          },
        )}
      </div>,
    )
  })

  const noticeCard = host.querySelector<HTMLElement>('[data-card-id="n-1"]')!
  assert.ok(noticeCard, "notice card renders")
  assert.equal(noticeCard.querySelector(".center-origin-label")?.textContent, "Reviewer")
  assert.equal(noticeCard.querySelector("[data-origin-room]")?.textContent, "Release Room")
  assert.equal(noticeCard.querySelector("[data-origin-machine]")?.textContent?.trim(), "Workstation")
  assert.equal(noticeCard.querySelector(".center-card-title")?.textContent, "Build finished cleanly")
  assert.doesNotMatch(noticeCard.textContent ?? "", /\bNotice\b/, "Notification Center card must not expose internal Notice type label")

  const paneRow = host.querySelector<HTMLElement>('[data-notice-card-id="n-pane"]')!
  assert.notEqual(paneRow.querySelector(".work-kind")?.textContent, "Notice", "pane notice row must use plain human label instead of Notice")

  const interactionCard = host.querySelector<HTMLElement>('[data-interaction-id="int-1"]')!
  assert.ok(interactionCard, "interaction card renders")
  assert.equal(interactionCard.querySelector(".center-card-title")?.textContent, "Run release check")
  assert.match(
    interactionCard.querySelector(".center-card-message")?.textContent ?? "",
    /inspects the build directory/,
    "interaction card message must live inside the scrollable .center-card-message track for consistent alignment",
  )
  assert.equal(interactionCard.querySelector("[data-origin-room]")?.textContent, "Deploy Room")
  assert.equal(interactionCard.querySelector("[data-origin-machine]")?.textContent?.trim(), "Workstation")
})

test("command approval card renders full multi-line command, folder, and reason before scrolling", async t => {
  const parsed = parseCommandApproval(
    "Approve command execution?\n\npnpm --filter @chariox/ui build &&\nsha256sum apps/ui/dist/assets/*\n\ncwd: /srv/chariox/release\n\nreason: Verify bundle hashes before publishing.",
  )
  assert.deepEqual(parsed, {
    command: "pnpm --filter @chariox/ui build &&\nsha256sum apps/ui/dist/assets/*",
    folder: "/srv/chariox/release",
    reason: "Verify bundle hashes before publishing.",
    extra: null,
  })
  assert.deepEqual(
    parseCommandApproval("Command:\ncargo test -p chariox-kernel --lib\ncwd: /tmp/work\nreason: Confirm unit tests pass."),
    {
      command: "cargo test -p chariox-kernel --lib",
      folder: "/tmp/work",
      reason: "Confirm unit tests pass.",
      extra: null,
    },
  )
  assert.deepEqual(
    parseCommandApproval(
      "Approve OpenCode bash request?\n\ntool: bash\n\ncommand: pnpm build &&\nsha256sum dist/*\n\ncwd: /srv/release\n\nreason: Verify bundle hashes.",
    ),
    {
      command: "pnpm build &&\nsha256sum dist/*",
      folder: "/srv/release",
      reason: "Verify bundle hashes.",
      extra: "Approve OpenCode bash request?\n\ntool: bash",
    },
  )
  assert.deepEqual(
    parseCommandApproval(
      "Approve command execution?\n\ncat <<'EOF'\nline 1\n\nline 2\nEOF\n\ncwd: /tmp/work\n\nreason: Write config.",
    ),
    {
      command: "cat <<'EOF'\nline 1\n\nline 2\nEOF",
      folder: "/tmp/work",
      reason: "Write config.",
      extra: null,
    },
  )
  assert.deepEqual(
    parseCommandApproval(
      "Allow Claude to run Bash?\n\nCommand:\n\npnpm --filter @chariox/ui build\n\nAllow for this session grants: Bash(pnpm:*)",
    ),
    {
      command: "pnpm --filter @chariox/ui build",
      folder: null,
      reason: null,
      extra: "Allow Claude to run Bash?\n\nAllow for this session grants: Bash(pnpm:*)",
    },
  )
  assert.deepEqual(
    parseCommandApproval(
      'Command: ["pnpm","test"]\nDirectory: /srv/app\nThe kernel runs this command with its own process policy. Approval permits this command once.',
    ),
    {
      command: '["pnpm","test"]',
      folder: "/srv/app",
      reason: null,
      extra: "The kernel runs this command with its own process policy. Approval permits this command once.",
    },
  )
  assert.deepEqual(
    parseCommandApproval(
      "Approve OpenCode bash request?\n\ntool: bash\n\ncommand: pnpm build &&\nsha256sum dist/*\n\npatterns: pnpm build*",
    ),
    {
      command: "pnpm build &&\nsha256sum dist/*",
      folder: null,
      reason: null,
      extra: "Approve OpenCode bash request?\n\ntool: bash\n\npatterns: pnpm build*",
    },
  )
  assert.deepEqual(
    parseCommandApproval(
      'Approve command execution?\n\npnpm build\n\nparsed:\n{"cmd":"pnpm"}',
    ),
    {
      command: "pnpm build",
      folder: null,
      reason: null,
      extra: 'parsed:\n{"cmd":"pnpm"}',
    },
  )
  assert.match(
    notificationCenterStyles,
    /\[data-command-approval-card="true"\][^}]*align-self:\s*stretch;/,
    "phone command approval card stretches across the full column width",
  )
  assert.match(
    notificationCenterStyles,
    /\[data-command-approval-card="true"\][^}]*height:\s*auto;[^}]*max-height:\s*calc\(var\(--ui-text\)\s*\*\s*26\)/,
    "desktop command approval card expands cleanly before scrolling",
  )
  assert.match(
    notificationCenterStyles,
    /\.center-card-command-approval\s*\{[^}]*grid-template-columns:\s*minmax\(0,\s*1fr\)/,
    "command approval body constrains preformatted commands inside phone card width",
  )
  assert.match(
    notificationCenterStyles,
    /\[data-command-approval-card="true"\]\s*>\s*\.center-card-message\s*\{\s*flex:\s*0 1 auto;/,
    "phone command approval card sizes its message before scrolling instead of clipping at flex-basis 0",
  )

  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })

  const approval: RoomInteraction = {
    id: "int-cmd",
    sessionId: "room-1",
    agentId: "agent-1",
    kind: "permission",
    level: "normal",
    cardType: "permission_prompt",
    title: "Command approval required",
    message:
      "Approve command execution?\n\npnpm --filter @chariox/ui-shell build && pnpm --filter @chariox/ui build && sha256sum apps/ui/dist/assets/* > /tmp/release-sums.txt\n\ncwd: /srv/chariox/release\n\nreason: Inspect packaged binaries and verify checksums before publishing.",
    requestedAtMs: Date.now() - 10_000,
    choices: [
      { id: "allow", label: "Allow once", style: "primary", unlock: null },
      { id: "deny", label: "Deny", style: "danger", unlock: null },
    ],
    customChoice: null,
  } as unknown as RoomInteraction

  await act(async () => {
    root.render(
      <div className="center-card-grid">
        {renderCenterInteractionCard(
          {
            interaction: approval,
            failed: null,
            now: Date.now(),
            pending: false,
            onRead: () => {},
            onSend: () => {},
            onChooseFiles: () => {},
          },
          {
            roomName: "Deploy Room",
            machineName: "Workstation",
            held: false,
            actions: { answer: async () => {}, sudo: async () => {}, passkey: () => false },
            menu: () => null,
          },
        )}
      </div>,
    )
  })

  const card = host.querySelector<HTMLElement>('[data-interaction-id="int-cmd"]')!
  assert.equal(card.dataset.commandApprovalCard, "true")
  assert.match(card.querySelector("[data-approval-command]")?.textContent ?? "", /sha256sum apps\/ui\/dist\/assets/)
  assert.equal(card.querySelector("[data-approval-folder] .center-card-approval-value")?.textContent, "/srv/chariox/release")
  assert.equal(
    card.querySelector("[data-approval-reason] .center-card-approval-value")?.textContent,
    "Inspect packaged binaries and verify checksums before publishing.",
  )

  const questionWithCommandLine: RoomInteraction = {
    ...approval,
    id: "int-choice-cmd",
    kind: "choice",
    cardType: "question",
    title: "Confirm deployment step",
    message: "Please confirm which step to run:\n\ncommand: deploy-prod",
  } as unknown as RoomInteraction
  await act(async () => {
    root.render(
      <div className="center-card-grid">
        {renderCenterInteractionCard(
          {
            interaction: questionWithCommandLine,
            failed: null,
            now: Date.now(),
            pending: false,
            onRead: () => {},
            onSend: () => {},
            onChooseFiles: () => {},
          },
          {
            roomName: "Deploy Room",
            machineName: "Workstation",
            held: false,
            actions: { answer: async () => {}, sudo: async () => {}, passkey: () => false },
            menu: () => null,
          },
        )}
      </div>,
    )
  })
  const choiceCard = host.querySelector<HTMLElement>('[data-interaction-id="int-choice-cmd"]')!
  assert.equal(choiceCard.dataset.commandApprovalCard, undefined)
  assert.equal(choiceCard.querySelector("[data-approval-command]"), null)
})
