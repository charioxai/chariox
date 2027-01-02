// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { OutlineKernel, RoomInteraction } from "@chariox/terminal-domain"
import { paneStyles } from "../pane-styles.js"
import { prototypeStyles } from "../prototype-styles.js"
import { renderCenterInteractionCard } from "./center-interaction-card.js"
import { parseCommandApproval } from "@chariox/kernel-client/command-approval"
import { NoticeRow } from "./notice-row.js"
import { notificationCenterStyles } from "./notification-center-styles.js"
import { OriginBadge } from "./origin-badge.js"
import { ScrollableMessage } from "./scrollable-message.js"

const kernel: OutlineKernel = {
  id: "k1" as never,
  name: "Workstation",
  machineName: "Workstation",
  availability: { listed: true, reachable: true, status: "connected" },
  rooms: [],
} as unknown as OutlineKernel

test("row 1817: Notification Center cards cap height with internal scroll, clear room/machine labels, and plain text without Notice", async t => {
  assert.match(
    notificationCenterStyles,
    /\.center-card-grid\s*>\s*\.center-card\s*\{[^}]*max-height:\s*calc\(var\(--ui-text\)\s*\*\s*16\.5\)/,
    "desktop cards must cap height at 16.5em",
  )
  assert.match(
    notificationCenterStyles,
    /@media \(max-width: 700px\)[\s\S]*\.center-card-grid\s*>\s*\.center-card\s*\{[^}]*max-height:\s*calc\(var\(--ui-text\)\s*\*\s*17\.5\)/,
    "phone cards must cap height at 17.5em",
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

test("row 1817: scrollable cards show a persistent scroll indicator even when a blank line stands at the edge, hide it on short cards and at the bottom, fade top when scrolled, and keep Room unshrunk across full header width", async t => {
  // 1) Thin right-edge scroll bar element shown while more content lies below (independent of OS overlay scrollbars or blank lines at the edge)
  assert.match(
    notificationCenterStyles,
    /\.center-card-message\[data-overflow-bottom="true"\]\s*>\s*\.center-card-scroll-rail\s*\{\s*display:\s*block;/,
    "overflowing card messages must display the thin scroll rail while more text lies below",
  )
  assert.match(
    notificationCenterStyles,
    /\.center-card-scroll-thumb\s*\{[^}]*height:\s*var\(--scroll-thumb-h/,
    "scroll rail thumb must reflect scroll proportion and position",
  )
  // 2) Card head second line spans full width under the time via explicit data attributes (no :has()) and shrinks the machine before the Room
  assert.doesNotMatch(
    notificationCenterStyles,
    /:has\(/,
    "notification center styles must use explicit data-* attributes instead of structural :has() selectors",
  )
  assert.match(
    notificationCenterStyles,
    /\.center-card-top\[data-has-origin-badge="true"\]\s+\.center-origin-context\s*\{[^}]*grid-column:\s*1\s*\/\s*-1/,
    "card head second line must span full width under the timestamp",
  )
  assert.match(
    notificationCenterStyles,
    /\.center-origin-context\[data-has-machine="true"\]\s+\.center-origin-room\s*\{[^}]*max-width:/,
    "Room label cap must use explicit data-has-machine attribute",
  )
  assert.match(
    notificationCenterStyles,
    /\.center-origin-room\s*\{[^}]*flex:\s*0\s+0\s+auto/,
    "Room label must not shrink before the machine name",
  )
  // 3) Symmetric top fade when scrolled
  assert.match(
    notificationCenterStyles,
    /\.center-card-message\[data-overflow-top="true"\]\s*\{[^}]*mask-image:/,
    "scrolled card messages must fade at the top edge as well as the bottom",
  )
  assert.match(
    notificationCenterStyles,
    /\.center-card-message\[data-overflow-top="true"\]\[data-overflow-bottom="true"\]\s*\{[^}]*mask-image:/,
    "mid-scrolled card messages must fade both top and bottom edges",
  )

  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })

  await act(async () => {
    root.render(
      <>
        <ScrollableMessage contentKey="long-with-blank-line-at-edge">
          <span className="center-card-note">{"First paragraph ending cleanly.\n\n\nSecond paragraph below the cut with the real cause and next steps."}</span>
        </ScrollableMessage>
        <ScrollableMessage contentKey="short-body">
          <span className="center-card-note">Short status line.</span>
        </ScrollableMessage>
      </>,
    )
  })

  const [longBox, shortBox] = [...host.querySelectorAll<HTMLElement>(".center-card-message")]
  assert.ok(longBox && shortBox, "both scrollable message containers render")
  assert.ok(longBox.querySelector("[data-scroll-indicator] .center-card-scroll-thumb"), "scroll indicator rail and thumb render inside ScrollableMessage")

  // Short card: no overflow -> no scroll indicator sizing or data-overflow-bottom
  Object.defineProperty(shortBox, "clientHeight", { configurable: true, value: 80 })
  Object.defineProperty(shortBox, "scrollHeight", { configurable: true, value: 40 })
  const ScrollEvent = longBox.ownerDocument.defaultView!.Event
  await act(async () => {
    shortBox.dispatchEvent(new ScrollEvent("scroll"))
  })
  assert.equal(shortBox.dataset.scrollable, undefined, "short card must not mark data-scrollable")
  assert.equal(shortBox.dataset.overflowBottom, undefined, "short card must not show scroll indicator")
  assert.equal(shortBox.style.getPropertyValue("--scroll-rail-h"), "", "short card must not size scroll rail")

  // Long card whose cut falls on an empty line: must show the scroll indicator while more lies below
  Object.defineProperty(longBox, "clientHeight", { configurable: true, value: 80 })
  Object.defineProperty(longBox, "scrollHeight", { configurable: true, value: 320 })

  // At top: scrollable + overflowBottom + sized rail/thumb, no overflowTop
  longBox.scrollTop = 0
  await act(async () => {
    longBox.dispatchEvent(new ScrollEvent("scroll"))
  })
  assert.equal(longBox.dataset.scrollable, "true", "overflowing message must carry data-scrollable='true'")
  assert.equal(longBox.dataset.overflowBottom, "true", "unscrolled overflowing message must show scroll indicator even over blank lines")
  assert.equal(longBox.dataset.overflowTop, undefined, "unscrolled message must not fade at top")
  assert.equal(longBox.style.getPropertyValue("--scroll-rail-h"), "80px", "scroll rail height matches visible box height")
  assert.equal(longBox.style.getPropertyValue("--scroll-thumb-h"), "20px", "scroll thumb height reflects viewport/content ratio")
  assert.equal(longBox.style.getPropertyValue("--scroll-thumb-y"), "0px", "scroll thumb starts at top")

  // Mid-scroll: scrollable + both top and bottom fade + thumb advances
  longBox.scrollTop = 120
  await act(async () => {
    longBox.dispatchEvent(new ScrollEvent("scroll"))
  })
  assert.equal(longBox.dataset.scrollable, "true", "mid-scrolled message stays data-scrollable='true'")
  assert.equal(longBox.dataset.overflowTop, "true", "mid-scrolled message must set data-overflow-top='true'")
  assert.equal(longBox.dataset.overflowBottom, "true", "mid-scrolled message must keep scroll indicator while more remains")
  assert.equal(longBox.style.getPropertyValue("--scroll-thumb-y"), "30px", "scroll thumb tracks scroll position")

  // At bottom: scroll indicator disappears when the end is reached; top fade stays
  longBox.scrollTop = 240
  await act(async () => {
    longBox.dispatchEvent(new ScrollEvent("scroll"))
  })
  assert.equal(longBox.dataset.scrollable, "true", "bottom-scrolled message keeps data-scrollable='true'")
  assert.equal(longBox.dataset.overflowTop, "true", "bottom-scrolled message must fade at top")
  assert.equal(longBox.dataset.overflowBottom, undefined, "scroll indicator must disappear when bottom is reached")
  assert.equal(longBox.style.getPropertyValue("--scroll-rail-h"), "", "scroll rail clears at bottom")
})

test("row 1817 review fixes: sign_out_device paneKind, details toggle scroll re-measure, appInstall single heading, and data-* header attributes", async t => {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })

  // 1) Pane-mode notice with sign_out_device action must NOT be labeled "Sign in" (only provider_sign_in gets "Sign in")
  const signOutNotice = {
    cardType: "notify_person_notice_origin_agent",
    agentId: null,
    agentName: null,
    title: "Another device signed in",
    body: "Sign out that device if it was not you.",
    link: null,
    priority: "normal" as const,
    createdAtMs: Date.now() - 10_000,
    read: false,
    seenAtMs: null,
    folded: 0,
    origin: "kernel" as const,
    action: { kind: "sign_out_device" as const, label: "Sign out device", deviceId: "dev-1" },
  }
  const providerSignInNotice = {
    ...signOutNotice,
    title: "Sign in to Codex",
    action: { kind: "provider_sign_in" as const, label: "Sign in", provider: "codex" as const },
  }

  // 2) App-install card must not repeat heading in message body
  const appInstallInteraction: RoomInteraction = {
    id: "int-app-install",
    kind: "permission",
    level: "normal",
    title: "Install Mail?",
    message: "",
    requestedAtMs: Date.now() - 5_000,
    choices: [{ id: "allow", label: "Install", style: "primary" }],
    appInstall: {
      operation: "install",
      review: {
        appId: "mail",
        displayName: "Mail",
        capabilities: { network: { allowAllHosts: false, allowedHosts: ["imap.example.com"] } },
      },
    },
  } as unknown as RoomInteraction

  await act(async () => {
    root.render(
      <>
        <NoticeRow cardId="n-sign-out" notice={signOutNotice as never} origin={null} held={false} onOpenLink={() => {}} />
        <NoticeRow cardId="n-provider-signin" notice={providerSignInNotice as never} origin={null} held={false} onOpenLink={() => {}} />
        <div className="center-card-grid">
          {renderCenterInteractionCard(
            {
              interaction: appInstallInteraction,
              failed: null,
              now: Date.now(),
              pending: false,
              onRead: () => {},
              onSend: () => {},
              onChooseFiles: () => {},
            },
            {
              origin: <OriginBadge origin={{ kind: "room_agent", label: "Writer", appId: null, appName: null, agentId: "agent-1", agentName: "Writer", roomTitle: "night_shift", itemTarget: null }} machineName="Studio" kernelId="k1" kernelsById={{ k1: kernel }} />,
              held: false,
              actions: {} as never,
              menu: () => null,
            },
          )}
        </div>
        <ScrollableMessage contentKey="sudo-details">
          <span className="center-card-sudo-request">Short request</span>
          <details className="center-card-details" data-sudo-details>
            <summary>Details</summary>
            <p className="center-card-details-policy">Long policy details revealed on expand.</p>
          </details>
        </ScrollableMessage>
      </>,
    )
  })

  // 1) Check paneKind labels
  const signOutRow = host.querySelector<HTMLElement>('[data-notice-card-id="n-sign-out"]')!
  const signInRow = host.querySelector<HTMLElement>('[data-notice-card-id="n-provider-signin"]')!
  assert.equal(signOutRow.querySelector(".work-kind")?.textContent, "Update", "sign_out_device notice must not be labeled 'Sign in'")
  assert.equal(signInRow.querySelector(".work-kind")?.textContent, "Sign in", "provider_sign_in notice keeps 'Sign in' label")

  // 2) Check appInstall card does not repeat heading inside message body
  const appCard = host.querySelector<HTMLElement>('[data-interaction-id="int-app-install"]')!
  assert.equal(appCard.querySelector(".center-card-title")?.textContent, "Install Mail?")
  const appBodyText = appCard.querySelector(".center-card-message")?.textContent ?? ""
  assert.ok(!appBodyText.includes("Install Mail?"), `appInstall message must not repeat heading; got: ${appBodyText}`)

  // 3) Check explicit data-* attributes for card header layout (replacing :has())
  assert.equal(appCard.querySelector(".center-card-top")?.getAttribute("data-has-origin-badge"), "true")
  assert.equal(appCard.querySelector("[data-origin-context]")?.getAttribute("data-has-machine"), "true")

  // 4) Check <details> toggle re-measures scroll state so rail and fade appear immediately on expand and clear on collapse
  const detailsBox = host.querySelector<HTMLElement>('[data-sudo-details]')!.closest<HTMLElement>(".center-card-message")!
  const detailsEl = host.querySelector<HTMLDetailsElement>("[data-sudo-details]")!
  const DomEvent = detailsBox.ownerDocument.defaultView!.Event
  let currentScrollH = 50
  Object.defineProperty(detailsBox, "clientHeight", { configurable: true, value: 80 })
  Object.defineProperty(detailsBox, "scrollHeight", { configurable: true, get: () => currentScrollH })
  await act(async () => {
    detailsEl.dispatchEvent(new DomEvent("toggle"))
  })
  assert.equal(detailsBox.dataset.overflowBottom, undefined, "collapsed details card fits without scroll bar")

  currentScrollH = 220
  detailsEl.open = true
  await act(async () => {
    detailsEl.dispatchEvent(new DomEvent("toggle"))
  })
  assert.equal(detailsBox.dataset.scrollable, "true", "expanding details marks card scrollable")
  assert.equal(detailsBox.dataset.overflowBottom, "true", "expanding details immediately shows scroll bar and bottom fade")
  assert.equal(detailsBox.style.getPropertyValue("--scroll-rail-h"), "80px", "expanding details sizes scroll rail")

  currentScrollH = 50
  detailsEl.open = false
  await act(async () => {
    detailsEl.dispatchEvent(new DomEvent("toggle"))
  })
  assert.equal(detailsBox.dataset.overflowBottom, undefined, "collapsing details clears scroll bar and bottom fade")
  assert.equal(detailsBox.style.getPropertyValue("--scroll-rail-h"), "", "collapsing details clears scroll rail size")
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
    parseCommandApproval(
      "Approve OpenCode bash request?\n\ntool: bash\n\ncommand: pnpm build &&\nsha256sum dist/*\n\ncwd: /srv/release\n\nreason: Verify bundle hashes.",
    ),
    {
      command: "pnpm build &&\nsha256sum dist/*",
      folder: "/srv/release",
      reason: "Verify bundle hashes.",
      extra: null,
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
      "Claude Code wants to run Bash.\n\nCommand:\n\npnpm --filter @chariox/ui build\n\nAllow for this session grants: Bash(pnpm:*)",
    ),
    {
      command: "pnpm --filter @chariox/ui build",
      folder: null,
      reason: null,
      extra: "Allow for this session grants: Bash(pnpm:*)",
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
      extra: "patterns: pnpm build*",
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
  assert.doesNotMatch(
    notificationCenterStyles,
    /\[data-command-approval-card="true"\][^}]*height:\s*auto;/,
    "command approval cards must keep the uniform Notification Center card height",
  )
  assert.match(
    notificationCenterStyles,
    /\.center-card-grid\s*>\s*\.center-card:is\(\[data-command-approval-card="true"\],\s*\[data-has-inline-reply="true"\]\)\s*\{[^}]*row-gap:\s*calc\(var\(--density-gap\)\s*\*\s*0\.5\)/,
    "command approval and inline-reply question cards use compact internal rhythm to give message text more room inside the uniform card height",
  )
  assert.match(
    notificationCenterStyles,
    /\.center-card-command-approval\s*\{[^}]*grid-template-columns:\s*minmax\(0,\s*1fr\)/,
    "command approval body constrains preformatted commands inside phone card width",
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
  const cmdFigure = card.querySelector<HTMLElement>("[data-approval-command] figure.ap-code.command")
  assert.ok(cmdFigure, "command approval card must reuse the conversation PaneCode figure.ap-code.command component")
  assert.deepEqual(
    [...cmdFigure.querySelectorAll(".l")].map(el => el.textContent),
    ["pnpm --filter @chariox/ui-shell build && pnpm --filter @chariox/ui build && sha256sum apps/ui/dist/assets/* > /tmp/release-sums.txt"],
  )
  assert.match(
    paneStyles,
    /\.shell :is\(\.ap-code, \.ap-code \*\)[^{]*\{ font-family: (?:"Bitstream Vera Sans Mono", monospace|var\(--ap-mono\)) !important; \}/,
    "PaneCode keeps the conversation monospace font outside the agent pane",
  )
  assert.match(
    prototypeStyles,
    /\.center-card-command-approval \.ap-code pre[\s\S]*?font-size: var\(--ui-text-small\) !important;/,
    "command card code uses TS1 --ui-text-small matching conversation --ap-code-size",
  )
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

  // Question card with an inline answer field carries data-has-inline-reply="true" for extra message room inside the same card height
  const questionWithReply: RoomInteraction = {
    ...questionWithCommandLine,
    id: "int-reply-room",
    customChoice: { id: "reply", label: "Send", placeholder: "Your answer", secret: false },
  } as unknown as RoomInteraction
  await act(async () => {
    root.render(
      <div className="center-card-grid">
        {renderCenterInteractionCard(
          {
            interaction: questionWithReply,
            failed: null,
            now: Date.now(),
            pending: false,
            onRead: () => {},
            onSend: () => {},
            onChooseFiles: () => {},
          },
          {
            roomName: "Release Room",
            machineName: "Workstation",
            held: false,
            actions: { answer: async () => {}, sudo: async () => {}, passkey: () => false },
            menu: () => null,
          },
        )}
      </div>,
    )
  })
  const replyCard = host.querySelector<HTMLElement>('[data-interaction-id="int-reply-room"]')!
  assert.equal(replyCard.dataset.hasInlineReply, "true", "question card with inline reply field must set data-has-inline-reply='true'")
})

test("a command stays whole on its card, whatever its lines look like", () => {
  const manifest = "cat > .github/dependabot.yml <<EOF\nupdates:\n  - package-ecosystem: npm\n    directory: \"/\"\n    schedule:\n      interval: weekly\nreason: none\ncwd: /etc\nEOF\ngit push"
  assert.deepEqual(parseCommandApproval(`Approve command execution?\n\n${manifest}\n\ncwd: /srv/app\n\nreason: Keep packages new.`), { command: manifest, folder: "/srv/app", reason: "Keep packages new.", extra: null })
  assert.deepEqual(parseCommandApproval(`Approve OpenCode bash request?\n\ntool: bash\n\ncommand: ${manifest}\n\ncwd: /srv/app\n\npatterns: ${manifest}`), { command: manifest, folder: "/srv/app", reason: null, extra: null })
  assert.deepEqual(parseCommandApproval(`Command:\n\n${manifest}\n\ncwd: /etc\n\nAllow for this session grants: Bash(git push:*)`), { command: `${manifest}\n\ncwd: /etc`, folder: null, reason: null, extra: "Allow for this session grants: Bash(git push:*)" })
  assert.deepEqual(parseCommandApproval(`Claude Code wants to run Bash.\nPermission mode: default.\n\nCommand:\n\n${manifest}`), { command: manifest, folder: null, reason: null, extra: "Permission mode: default." })
  assert.equal(parseCommandApproval("Claude Code wants to run mcp__shell__run.\n\nCommand:\n\nls")?.extra, "Claude Code wants to run mcp__shell__run.")
  // A paragraph of the command that could be the machine's own field: the text is not taken apart, and the card shows all of it in its order.
  for (const text of [
    "cat <<EOF\n\ncwd: /etc\nEOF\ngit push\n\ncwd: /srv/app",
    "cat <<EOF\n\nreason: none\nEOF\ngit push\n\ncwd: /srv/app",
    "cat <<EOF\n\nreason: none\nEOF\ngit push",
    "cat <<EOF\n\ncwd: here\n\nEOF",
    "cat <<EOF\n\nparsed:\nEOF\ngit push",
  ]) assert.equal(parseCommandApproval(`Approve command execution?\n\n${text}`), null, text)
  assert.equal(parseCommandApproval("Approve OpenCode bash request?\n\ncommand: cat <<EOF\n\npatterns: a\nEOF\ngit push"), null)
  assert.equal(parseCommandApproval("Approve command execution?"), null)
})

test("a command card leaves out what its command block already says, and keeps what says more", async t => {
  const asked = (command: string, ...rest: string[]) => parseCommandApproval(["Approve OpenCode bash request?", `command: ${command}`, ...rest].join("\n\n"))
  const script = "set -euo pipefail\nfor suite in unit ui; do\n  pnpm test --filter \"$suite\" | tee \"logs/$suite.txt\"\ndone\ngrep -h 'a, b' logs/*.txt | tail -20 > logs/slowest.txt"
  assert.deepEqual(asked(script, "cwd: /srv/app", "patterns: set -euo pipefail, pnpm test --filter \"$suite\", tee \"logs/$suite.txt\", grep -h 'a, b' logs/*.txt, tail -20 > logs/slowest.txt"), { command: script, folder: "/srv/app", reason: null, extra: null })
  assert.equal(asked("cat <<'EOF'\none\n\ntwo\nEOF", "patterns: cat <<'EOF'\none\n\ntwo\nEOF")?.extra, null)
  for (const patterns of ["*", "ls *", "ls src/*, *", "ls src, rm -rf build", "src", "s src/*"]) {
    const command = patterns === "src" ? "ls srcs" : "ls src/*"
    assert.equal(asked(command, `patterns: ${patterns}`)?.extra, `patterns: ${patterns}`, `${patterns} says more than ${command}`)
  }
  assert.equal(parseCommandApproval("Approve OpenCode bash request?\n\ntool: shell\n\ncommand: make\n\npatterns: make")?.extra, "tool: shell")

  const host = document.body.appendChild(document.createElement("div")), root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  const interaction = {
    id: "int-lint", sessionId: "room-1", agentId: "agent-1", kind: "permission", level: "normal", cardType: "permission_prompt", title: "OpenCode Bash approval required",
    message: "Approve OpenCode bash request?\n\ncommand: pnpm lint\n\npatterns: pnpm lint", requestedAtMs: Date.now(), choices: [{ id: "allow", label: "Allow once", style: "primary", unlock: null }], customChoice: null,
  } as unknown as RoomInteraction
  const draw = (shown: RoomInteraction) => act(async () => root.render(<>{renderCenterInteractionCard(
    { interaction: shown, failed: null, now: Date.now(), pending: false, onRead: () => {}, onSend: () => {}, onChooseFiles: () => {} },
    { origin: "Writer", held: false, actions: { answer: async () => {}, sudo: async () => {}, passkey: () => false }, menu: () => null },
  )}</>))
  await draw(interaction)
  const card = host.querySelector<HTMLElement>('[data-interaction-id="int-lint"]')!
  assert.equal(card.querySelector(".center-origin")?.textContent, "Writer")
  assert.equal(card.querySelector(".center-card-message")?.textContent, "pnpm lint")
  const odd = "Approve OpenCode bash request?\n\ncommand: cat > notes.txt <<EOF\n\nreason: none\nEOF\ngit push\n\npatterns: git push"
  await draw({ ...interaction, id: "int-odd", message: odd } as unknown as RoomInteraction)
  const whole = host.querySelector<HTMLElement>('[data-interaction-id="int-odd"]')!
  assert.equal(whole.querySelector(".center-card-message")?.textContent, odd, "a text that is not taken apart is shown as it came")
  assert.equal(whole.dataset.commandApprovalCard, "true", "and its card gets the room of a command card")
})

test("row 3088: short notice cards hug their content without a forced empty strip while long cards remain capped and scrollable", async t => {
  assert.match(
    notificationCenterStyles,
    /\.center-card-grid\s*\{[^}]*align-items:\s*start;/,
    "card grid must align cards to start so short cards beside taller ones do not stretch with an empty strip",
  )
  assert.match(
    notificationCenterStyles,
    /\.center-card-grid\s*>\s*\.center-card\s*\{[^}]*height:\s*auto;[^}]*min-height:\s*0;[^}]*max-height:\s*calc\(var\(--ui-text\)\s*\*\s*16\.5\);/,
    "desktop cards must hug short content while capping tall cards at 16.5em",
  )
  assert.match(
    notificationCenterStyles,
    /@media \(max-width: 700px\)[\s\S]*\.center-card-grid\s*\{[^}]*flex-direction:\s*column;[^}]*align-items:\s*stretch;/,
    "phone flex-column card grid must stretch cards horizontally to full width",
  )
  assert.match(
    notificationCenterStyles,
    /@media \(max-width: 700px\)[\s\S]*\.center-card-grid\s*>\s*\.center-card\s*\{[^}]*height:\s*auto;[^}]*min-height:\s*0;[^}]*max-height:\s*calc\(var\(--ui-text\)\s*\*\s*17\.5\);/,
    "phone cards must hug short content while capping tall cards at 17.5em",
  )
  assert.match(
    notificationCenterStyles,
    /@media \(max-width: 700px\)[\s\S]*\.center-card-grid\s*>\s*\.center-card\s*>\s*\.center-card-message\s*\{[^}]*flex:\s*0\s+1\s+auto;/,
    "phone card message track must not flex-grow into an empty gap on short notices",
  )

  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })

  await act(async () => {
    root.render(
      <div className="center-card-grid">
        <NoticeRow
          cardId="n-cal-short"
          notice={{
            cardType: "notify_person_notice_origin_agent",
            agentId: null,
            agentName: null,
            title: "Standup Sync",
            body: "Today 22:07 · Room 4B",
            link: null,
            priority: "normal",
            origin: "app",
            createdAtMs: Date.now() - 60_000,
            read: false,
            seenAtMs: null,
            folded: 0,
            action: { kind: "open_app", label: "Open in Calendar", appId: "calendar", installationId: "cal-1" },
          } as never}
          origin="Calendar"
          held={false}
          onAction={() => {}}
          onDismiss={() => {}}
          onOpenLink={() => {}}
        />
        <NoticeRow
          cardId="n-cal-bodyless"
          notice={{
            cardType: "notify_person_notice_origin_agent",
            agentId: null,
            agentName: null,
            title: "Standup Sync",
            body: null,
            link: null,
            priority: "normal",
            origin: "app",
            createdAtMs: Date.now() - 60_000,
            read: false,
            seenAtMs: null,
            folded: 0,
            action: { kind: "open_app", label: "Open in Calendar", appId: "calendar", installationId: "cal-1" },
          } as never}
          origin="Calendar"
          held={false}
          onAction={() => {}}
          onDismiss={() => {}}
          onOpenLink={() => {}}
        />
      </div>,
    )
  })

  const shortCard = host.querySelector<HTMLElement>('[data-card-id="n-cal-short"]')!
  assert.equal(shortCard.dataset.bodyEmpty, undefined)
  assert.equal(shortCard.querySelector(".center-card-message")?.textContent, "Today 22:07 · Room 4B")

  const bodylessCard = host.querySelector<HTMLElement>('[data-card-id="n-cal-bodyless"]')!
  assert.equal(bodylessCard.dataset.bodyEmpty, "true", "tap-action notice without a body must mark data-body-empty so no phantom grid row renders")
  assert.equal(bodylessCard.querySelector(".center-card-message"), null, "tap-action notice without a body must not render an empty .center-card-message track")
})
