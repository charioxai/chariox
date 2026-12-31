// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { RoomInteraction } from "@chariox/terminal-domain"
import { cardText, InteractionCards } from "./interaction-cards.js"
import { bannerContent } from "./notification-banner-state.js"
import { renderCenterInteractionCard } from "./notification-center/center-interaction-card.js"

function makePermission(id: string, cardType: string, title: string, message: string): RoomInteraction {
  return {
    id,
    agentId: "agent-1",
    shownInAgentId: "agent-1",
    askerName: "agent-1",
    kind: "permission",
    cardType,
    level: "warning",
    title,
    message,
    requestedAtMs: Date.now(),
    choices: [
      { id: "allow_once", label: "Allow once", style: "primary", unlock: null, requiresPasskey: false },
      { id: "allow_session", label: "Allow for session", style: "secondary", unlock: null, requiresPasskey: false },
      { id: "deny", label: "Deny", style: "danger", unlock: null, requiresPasskey: false },
    ],
    customChoice: null,
  }
}

function makeEntry(interaction: RoomInteraction): Parameters<typeof bannerContent>[0] {
  return {
    key: `k1:${interaction.id}`,
    kernel: { id: "k1" as never, name: "round-m2", connectivity: { state: "connected", protocol: 1117 } } as never,
    card: { kind: "needs_you", cardId: interaction.id, roomId: "room-1", interaction, snoozedUntilMs: null, origin: { kind: "room_agent", label: "agent-1" } } as never,
    roomTitle: "home-2",
    answerable: true,
    reconnecting: false,
    muted: false,
  }
}

function countOccurrences(haystack: string, needle: string): number {
  return haystack.split(needle).length - 1
}

test("row 2032: OpenCode, Codex, and Claude command approvals show one short question and the command once across Room pane, popup, Notifications, and banner", async t => {
  const cases = [
    {
      name: "OpenCode identical patterns",
      interaction: makePermission(
        "opencode-same",
        "opencode_permission",
        "OpenCode Bash approval required",
        "Approve OpenCode bash request?\n\ncommand: echo hello-row-2032\n\npatterns: echo hello-row-2032",
      ),
      command: "echo hello-row-2032",
      expectedExtra: null as string | null,
      forbidden: ["Approve OpenCode bash request?", "patterns: echo hello-row-2032", "command: echo hello-row-2032"],
    },
    {
      name: "OpenCode differing patterns (kept for Allow for session)",
      interaction: makePermission(
        "opencode-diff",
        "opencode_permission",
        "OpenCode Bash approval required",
        "Approve OpenCode bash request?\n\ncommand: echo hello-row-2032\n\npatterns: echo *",
      ),
      command: "echo hello-row-2032",
      expectedExtra: "patterns: echo *",
      forbidden: ["Approve OpenCode bash request?", "command: echo hello-row-2032"],
    },
    {
      name: "Codex command approval",
      interaction: makePermission(
        "codex-cmd",
        "codex_command_approval",
        "Command approval required",
        "Approve command execution?\n\ngit status --short\n\ncwd: /srv/app\n\nreason: Check workspace",
      ),
      command: "git status --short",
      expectedExtra: null as string | null,
      forbidden: ["Approve command execution?"],
    },
    {
      name: "Claude command approval with session rule",
      interaction: makePermission(
        "claude-cmd",
        "claude_permission_hook",
        "Allow Claude to run a command?",
        "Claude Code wants to run Bash.\n\nCommand:\n\ngit status --short\n\nAllow for this session grants: Bash(git status:*)",
      ),
      command: "git status --short",
      expectedExtra: "Allow for this session grants: Bash(git status:*)",
      forbidden: ["Claude Code wants to run Bash."],
    },
  ]

  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })

  for (const item of cases) {
    // 1. cardText (shared summary)
    const summary = cardText(item.interaction)
    assert.equal(countOccurrences(summary, item.command), 1, `${item.name} cardText command once: ${summary}`)
    for (const bad of item.forbidden) assert.equal(summary.includes(bad), false, `${item.name} cardText must omit ${bad}: ${summary}`)
    if (item.expectedExtra) assert.equal(summary.includes(item.expectedExtra), true, `${item.name} cardText keeps ${item.expectedExtra}: ${summary}`)

    // 2. Notification banner ("call to other clients" / pop-up banner)
    const banner = bannerContent(makeEntry(item.interaction))
    const bannerPreview = banner.preview ?? ""
    assert.equal(countOccurrences(bannerPreview, item.command), 1, `${item.name} banner command once: ${bannerPreview}`)
    for (const bad of item.forbidden) assert.equal(bannerPreview.includes(bad), false, `${item.name} banner must omit ${bad}: ${bannerPreview}`)
    if (item.expectedExtra) assert.equal(bannerPreview.includes(item.expectedExtra), true, `${item.name} banner keeps ${item.expectedExtra}: ${bannerPreview}`)

    // 3. Room pane stripe (InteractionCards) + Read-it popup
    await act(async () => {
      root.render(
        <InteractionCards
          roomId="room-1"
          interactions={[item.interaction]}
          actions={{ answer: async () => {}, sudo: async () => {}, passkey: () => false }}
        />,
      )
    })
    const readButton = host.querySelector<HTMLButtonElement>("[data-action='read-interaction']")
    assert.equal(Boolean(readButton), true, `${item.name} room stripe renders`)
    const stripeText = readButton!.textContent ?? ""
    const stripeAria = readButton!.getAttribute("aria-label") ?? ""
    assert.equal(countOccurrences(stripeText, item.command), 1, `${item.name} room stripe command once: ${stripeText}`)
    assert.equal(countOccurrences(stripeAria, item.command), 1, `${item.name} room stripe aria command once: ${stripeAria}`)
    for (const bad of item.forbidden) {
      assert.equal(stripeText.includes(bad), false, `${item.name} room stripe must omit ${bad}: ${stripeText}`)
      assert.equal(stripeAria.includes(bad), false, `${item.name} room stripe aria must omit ${bad}: ${stripeAria}`)
    }
    if (item.expectedExtra) {
      assert.equal(stripeText.includes(item.expectedExtra), true, `${item.name} room stripe keeps ${item.expectedExtra}: ${stripeText}`)
    }

    // Open Read-it popup from Room pane
    await act(async () => { readButton!.click() })
    const popup = document.querySelector<HTMLElement>(`[data-interaction-detail="${item.interaction.id}"]`)
    assert.equal(Boolean(popup), true, `${item.name} popup opens`)
    const popupText = popup!.textContent ?? ""
    assert.equal(countOccurrences(popupText, item.command), 1, `${item.name} popup command once: ${popupText}`)
    for (const bad of item.forbidden) {
      assert.equal(popupText.includes(bad), false, `${item.name} popup must omit ${bad}: ${popupText}`)
    }
    if (item.expectedExtra) {
      assert.equal(popupText.includes(item.expectedExtra), true, `${item.name} popup keeps ${item.expectedExtra}: ${popupText}`)
    }

    // 4. Notification center card (renderCenterInteractionCard)
    await act(async () => {
      root.render(
        <InteractionCards
          roomId="room-1"
          interactions={[item.interaction]}
          actions={{ answer: async () => {}, sudo: async () => {}, passkey: () => false }}
          renderCard={ctx => renderCenterInteractionCard(ctx, {
            held: false,
            actions: { answer: async () => {}, sudo: async () => {}, passkey: () => false },
            menu: () => null,
          })}
        />,
      )
    })
    const centerCard = host.querySelector<HTMLElement>(`[data-interaction-id="${item.interaction.id}"]`)
    assert.equal(Boolean(centerCard), true, `${item.name} center card renders`)
    const centerText = centerCard!.textContent ?? ""
    assert.equal(countOccurrences(centerText, item.command), 1, `${item.name} center card command once: ${centerText}`)
    for (const bad of item.forbidden) {
      assert.equal(centerText.includes(bad), false, `${item.name} center card must omit ${bad}: ${centerText}`)
    }
    if (item.expectedExtra) {
      assert.equal(centerText.includes(item.expectedExtra), true, `${item.name} center card keeps ${item.expectedExtra}: ${centerText}`)
    }
  }
})
