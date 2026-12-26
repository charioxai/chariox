// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { OutlineKernel, RoomInteraction } from "@chariox/terminal-domain"
import { renderCenterInteractionCard } from "./center-interaction-card.js"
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
