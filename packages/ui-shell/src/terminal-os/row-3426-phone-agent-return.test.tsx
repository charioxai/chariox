// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Rows 3426, 3427 and 2942: phone prompt-bar shortcut to open the exact agent/assistant window,
// small floating window for Room agents when an App opens, two-row unlocked listening bar,
// lock screen target identity (name, Room, remote machine), and one source of truth for talk_to.
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { promptBarStyles } from "./prompt-bar-styles.js"
import { lockScreenStyles } from "./lock-screen-styles.js"
import { FakeKernel, id, mount } from "./shell-test-support.js"

const unlockedBase = {
  pin_configured: true,
  pin_length: 4,
  locked: false,
  chariox_locked: false,
  shell_locked: false,
  screen_blanked: false,
  failed_attempts: 0,
  enforced_for_client: true,
  talk_while_locked: true,
}

const lockedBase = {
  ...unlockedBase,
  locked: true,
  chariox_locked: true,
}

const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 70)) })

test("row 3426: phone prompt bar shows agent-name-only shortcut when hidden, hides it when visible, and desktop never renders it", async t => {
  const shell = await mount(t, { compact: true })
  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1124 }))
  await shell.openRoom()
  await shell.kernel.pushResources()
  await settle()

  // While the Room conversation with this exact agent is already visible on screen, there is no shortcut button.
  assert.equal(
    Boolean(shell.doc.querySelector("[data-action='open-phone-target']")),
    false,
    "shortcut button must be hidden when the exact agent conversation is already visible on screen",
  )

  // Return to the free Desk (Room is now behind/minimized): the shortcut button appears with ONLY the agent name and an AgentDot.
  await shell.click(".phone-window-title")
  await shell.click(".phone-switcher-surface")
  await settle()

  const btn = shell.doc.querySelector<HTMLButtonElement>("[data-action='open-phone-target']")
  assert.ok(btn, "shortcut button must appear when the agent conversation is not visible")
  assert.ok(btn.classList.contains("prompt-setting"), "shortcut button must reuse the existing prompt-setting part")
  assert.ok(btn.querySelector(".agent-dot"), "shortcut button must show the normal AgentDot")
  assert.doesNotMatch(btn.textContent ?? "", /·/, "prompt bar shortcut must show only the agent name, never Room or machine")
  // BAR-1: when empty at rest on Home, the composer placeholder is empty so only the agent name is shown (no "Message").
  const composer = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")
  assert.equal(composer?.placeholder, "", "BAR-1: empty prompt bar with shortcut button must not show 'Message'")

  // Tapping the shortcut button opens the exact Room agent in the small floating window (.phone-assistant) without changing focus.
  await act(async () => { btn.click() })
  await settle()
  const floatingWindow = shell.doc.querySelector(".phone-assistant")
  assert.ok(floatingWindow, "tapping the prompt bar shortcut must open the Room agent in the small floating window")
  assert.equal(
    Boolean(shell.doc.querySelector("[data-action='open-phone-target']")),
    false,
    "shortcut button must hide once the small window for this exact agent is open",
  )
  // BAR-1: when the small window is open (no shortcut button), the empty prompt bar placeholder is ONLY the agent's name (no "Message " or "Ask "), with the same AgentDot before it.
  const shownPlaceholder = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")?.placeholder ?? ""
  assert.doesNotMatch(shownPlaceholder, /^(Message|Ask)\s/, "BAR-1: empty prompt bar placeholder must be only the agent name, without Message/Ask prefix")
  assert.ok(shell.doc.querySelector("[data-phone-target-dot] .agent-dot"), "same AgentDot stays before the name when the small window is open")

  // Closing the small window ends nothing and hides no agent; the shortcut button returns on Home.
  const closeBtn = floatingWindow.querySelector<HTMLButtonElement>("[aria-label='Close assistant']")
  assert.ok(closeBtn, "small window has its standard close button")
  await act(async () => { closeBtn.click() })
  await settle()
  assert.equal(Boolean(shell.doc.querySelector(".phone-assistant")), false)
  const reopenBtn = shell.doc.querySelector<HTMLButtonElement>("[data-action='open-phone-target']")
  assert.ok(reopenBtn, "closing the small window keeps focus and restores the shortcut button")

  // Reopen the small floating window, then delete the agent: the floating window must close automatically (no stale snapshot).
  await act(async () => { reopenBtn.click() })
  await settle()
  assert.ok(shell.doc.querySelector(".phone-assistant"), "small window reopened")
  shell.kernel.removedIds.add("agent-1")
  await act(async () => { shell.kernel.emit({ event: "room_list_rows_changed" }) })
  await settle()
  assert.equal(Boolean(shell.doc.querySelector(".phone-assistant")), false, "deleting the agent must close its floating small window")

  await shell.dispose()

  // Desktop (1440): never renders the phone shortcut button.
  const desktop = await mount(t, { compact: false })
  await act(async () => desktop.kernel.setStatus({ state: "ready", protocol: 1124 }))
  await desktop.openRoom()
  await desktop.kernel.pushResources()
  await settle()
  assert.equal(Boolean(desktop.doc.querySelector("[data-action='open-phone-target']")), false, "desktop must never render the phone target shortcut")
  await desktop.dispose()
})

test("row 3426: unlocked listening bar on phone has two fixed rows, left x cancel, and agent-name-only shortcut", async t => {
  const shell = await mount(t, { compact: true, localKernelId: id("k1"), url: "http://127.0.0.1:44123/terminal?local_ui=1&kiosk=1&top_inset=32" })
  const lockActions: Array<Record<string, unknown>> = []
  const promptSends: unknown[] = []
  const rawSend = shell.kernel.send.bind(shell.kernel)
  shell.kernel.send = async function<T>(request: Parameters<typeof rawSend>[0]): Promise<T> {
    const req = request as { Device?: { command?: Record<string, unknown> }; PromptAgent?: unknown }
    if (req.PromptAgent) promptSends.push(req.PromptAgent)
    const cmd = req.Device?.command
    if (cmd?.op === "lock") {
      lockActions.push(cmd)
      return { Device: { result: { op: "lock", lock: unlockedBase } } } as T
    }
    return rawSend<T>(request)
  }
  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1124 }))
  await shell.openRoom()
  await shell.kernel.pushResources()
  await settle()

  // Type a draft before unlocked listening starts; cancelling listening must keep this draft intact.
  const composerBefore = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")
  assert.ok(composerBefore)
  await act(async () => {
    composerBefore.value = "Keep my draft"
    composerBefore.dispatchEvent(new shell.doc.defaultView!.Event("input", { bubbles: true }))
  })
  await settle()
  assert.equal(composerBefore.value, "Keep my draft")

  // Move to Home so the Room is not visible.
  await shell.click(".phone-window-title")
  await shell.click(".phone-switcher-surface")
  await settle()

  await act(async () => {
    shell.kernel.emit({
      event: "kernel_resource_changed",
      resource: "device_area",
      params: { area: "lock" },
      revision: "talk-1",
      body: { snapshot: { data: { result: { op: "lock", lock: { ...unlockedBase, talk: { state: "listening", agent: "Maya", words: "", levels: [20, 50, 30] } } } } } },
    } as never)
  })
  await settle()

  const top = shell.doc.querySelector("[data-unlocked-talk-top]")
  assert.ok(top, "unified listening bar must render its top row with the listening sentence")
  assert.equal(Boolean(shell.doc.querySelector("[data-unlocked-talk-head]")), false, "BAR-6: no second listening bar component")
  assert.equal(
    top.querySelector("[data-unlocked-talk-hint]")?.textContent,
    "Press the power button or tap when done.",
    "top row shows verbatim 3422 sentence before words arrive",
  )
  // Bottom row (.prompt-controls): left x cancel button (same round button as dictation), agent name shortcut, live sound waves, neutral stop button.
  const controls = shell.doc.querySelector(".prompt-controls")
  const cancelBtn = controls?.querySelector<HTMLButtonElement>("[data-action='cancel-unlocked-talk']")
  assert.ok(cancelBtn, "BAR-6: left x cancel button must render while unlocked talk is listening")
  assert.equal(controls?.firstElementChild, cancelBtn, "BAR-6: cancel x sits at the left of the listening bar where + otherwise stands")
  assert.ok(cancelBtn.classList.contains("prompt-icon-button") && cancelBtn.classList.contains("prompt-plus"), "BAR-6: cancel x reuses the same round button class and touch size as cancel-dictation")
  const bottomBtn = controls?.querySelector<HTMLButtonElement>("[data-action='open-phone-target']")
  assert.ok(bottomBtn, "bottom row includes the target shortcut button when conversation is not visible")
  assert.equal(bottomBtn.querySelector(".prompt-target-name")?.textContent, "Maya")
  assert.ok(bottomBtn.querySelector(".agent-dot"), "listening bar shortcut shows the normal AgentDot")
  assert.ok(controls?.querySelector(".dictation-waveform"), "BAR-6: live sound waves in bottom row")
  const stopBtn = shell.doc.querySelector<HTMLButtonElement>("[data-action='unlocked-talk-stop']")
  assert.ok(stopBtn && stopBtn.classList.contains("prompt-unlocked-talk-stop") && !stopBtn.classList.contains("send-button"), "BAR-6: stop button uses neutral bar styling, not pink send-button")

  // Once spoken words arrive: words replace the sentence in the exact same top row; x cancel stays available.
  await act(async () => {
    shell.kernel.emit({
      event: "kernel_resource_changed",
      resource: "device_area",
      params: { area: "lock" },
      revision: "talk-words",
      body: { snapshot: { data: { result: { op: "lock", lock: { ...unlockedBase, talk: { state: "listening", agent: "Maya", words: "Check my email", levels: [20, 50, 30] } } } } } },
    } as never)
  })
  await settle()
  assert.equal(Boolean(shell.doc.querySelector("[data-unlocked-talk-hint]")), false, "hint gives way to spoken words")
  assert.equal(shell.doc.querySelector("[data-unlocked-talk-words]")?.textContent, "Check my email", "spoken words render in the top row")
  assert.ok(shell.doc.querySelector("[data-action='cancel-unlocked-talk']"), "BAR-6: left x cancel stays visible after spoken words arrive")

  // Tapping the left x sends { action: "cancel_talk" } (never { action: "talk", on: false }), sends no prompt, and preserves the draft.
  lockActions.length = 0
  promptSends.length = 0
  await act(async () => { shell.doc.querySelector<HTMLButtonElement>("[data-action='cancel-unlocked-talk']")?.click() })
  await settle()
  assert.deepEqual(
    lockActions.filter(a => a.action === "cancel_talk" || a.action === "talk"),
    [{ op: "lock", action: "cancel_talk" }],
    "tapping x must send cancel_talk to discard the recording instead of talk(false)",
  )
  assert.equal(promptSends.length, 0, "cancelling listening must not send any prompt")
  await act(async () => {
    shell.kernel.emit({
      event: "kernel_resource_changed",
      resource: "device_area",
      params: { area: "lock" },
      revision: "talk-cancelled",
      body: { snapshot: { data: { result: { op: "lock", lock: unlockedBase } } } },
    } as never)
  })
  await settle()
  assert.equal(shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")?.value, "Keep my draft", "draft text in the field stays after cancelling listening")

  // Answering state does not show the listening cancel x.
  await act(async () => {
    shell.kernel.emit({
      event: "kernel_resource_changed",
      resource: "device_area",
      params: { area: "lock" },
      revision: "talk-answering",
      body: { snapshot: { data: { result: { op: "lock", lock: { ...unlockedBase, talk: { state: "answering", agent: "Maya", words: "Check my email", answer: "On it." } } } } } },
    } as never)
  })
  await settle()
  assert.equal(Boolean(shell.doc.querySelector("[data-action='cancel-unlocked-talk']")), false, "cancel x is only shown while listening")

  // Auto-ending listening ("Hey phone"): hint is omitted.
  await act(async () => {
    shell.kernel.emit({
      event: "kernel_resource_changed",
      resource: "device_area",
      params: { area: "lock" },
      revision: "talk-2",
      body: { snapshot: { data: { result: { op: "lock", lock: { ...unlockedBase, talk: { state: "listening", agent: "Maya", words: "", levels: [20, 50, 30], auto_ends: true } } } } } },
    } as never)
  })
  await settle()
  assert.equal(Boolean(shell.doc.querySelector("[data-unlocked-talk-hint]")), false, "auto_ends listening omits the manual-stop hint")
  assert.match(promptBarStyles, /\.prompt-bar\[data-dictating="true"\] \.prompt-box, \.terminal-os \.prompt-bar\[data-unlocked-talk\] \.prompt-box\s*\{[^}]*flex-direction:\s*column/, "BAR-6: unlocked talk shares the two-row dictation bar layout")
  assert.match(promptBarStyles, /\.prompt-bar\[data-unlocked-talk="listening"\] \[data-action="cancel-unlocked-talk"\]/, "BAR-6: unlocked talk cancel x shares the neutral round dictation cancel style")
  assert.match(promptBarStyles, /\.prompt-bar\[data-phone-expanded="false"\]\s+\.prompt-box\s*>\s*\.prompt-target-open\s*\{[^}]*max-width:\s*none/, "long name takes full width up to the icons at rest")
  assert.match(promptBarStyles, /\.prompt-bar\[data-phone-expanded="false"\]\s+\.prompt-box\s*>\s*\.prompt-composer\s*\{[^}]*min-width:\s*24px/, "collapsed composer stays tappable beside a long name without shrinking to 0px")
  assert.match(promptBarStyles, /\.prompt-target-open\s*>\s*\.agent-dot\.idle[\s\S]*background:\s*var\(--status-idle\)/, "idle agent shows its normal green state dot in the prompt bar")
  await shell.dispose()
})

test("row 3427: lock screen and locked listening screen show agent name, Room name, and remote machine name without the word kernel", async t => {
  const phone = new FakeKernel(id("phone"))
  const desk = new FakeKernel(id("desk"))
  const shell = await mount(t, {
    compact: true,
    localKernelId: id("phone"),
    url: "http://127.0.0.1:44123/terminal?local_ui=1&kiosk=1&top_inset=32",
    kernels: [phone, desk],
    entries: [
      { kernelId: id("phone"), displayName: "Pocket Phone", issuer: "cloud", presence: "online" },
      { kernelId: id("desk"), displayName: "Studio Desk", issuer: "cloud", presence: "online" },
    ],
  })
  desk.renamedTo = "Website and shop redesign"
  phone.renamedTo = "Website and shop redesign"

  await act(async () => desk.setStatus({ state: "ready", protocol: 1124 }))
  await act(async () => phone.setStatus({ state: "ready", protocol: 1124 }))
  await desk.pushResources()
  await settle()

  const emitLock = async (lock: Record<string, unknown>, rev: string) => {
    await act(async () => {
      phone.emit({
        event: "kernel_resource_changed",
        resource: "device_area",
        params: { area: "lock" },
        revision: rev,
        body: { snapshot: { data: { result: { op: "lock", lock } } } },
      } as never)
    })
    await settle()
  }

  // Plain lock screen (nothing listening) with remote Room agent in talk_to: shows agent name, Room name, and remote machine name.
  await emitLock({
    ...lockedBase,
    talk_to: { kernel_id: "desk", session_id: "room-1", agent_id: "agent-1", name: "Release coordination assistant" },
  }, "locked-idle")

  const targetEl = shell.doc.querySelector("[data-lock-talk-target]")
  assert.ok(targetEl, "plain lock screen must show the target agent")
  assert.equal(shell.doc.querySelector("[data-lock-talk-target-name]")?.textContent, "Release coordination assistant")
  assert.equal(shell.doc.querySelector("[data-lock-talk-target-room]")?.textContent, "Website and shop redesign")
  assert.equal(shell.doc.querySelector("[data-lock-talk-target-machine]")?.textContent, "Studio Desk")
  assert.doesNotMatch(targetEl.textContent ?? "", /kernel/i, "the word kernel must never appear on the lock screen")

  // Locked listening screen: shows agent name, Room name, and remote machine name.
  await emitLock({
    ...lockedBase,
    talk_to: { kernel_id: "desk", session_id: "room-1", agent_id: "agent-1", name: "Release coordination assistant" },
    talk: { state: "listening", agent: "Release coordination assistant", words: "", levels: [25, 65, 40] },
  }, "locked-listening")

  assert.equal(shell.doc.querySelector(".device-lock-talk-agent")?.textContent, "Release coordination assistant")
  assert.equal(shell.doc.querySelector("[data-lock-talk-room-name]")?.textContent, "Website and shop redesign")
  assert.equal(shell.doc.querySelector("[data-lock-talk-machine-name]")?.textContent, "Studio Desk")

  // Local on-phone Assistant: shows ONLY its name (no Room, no machine).
  phone.assistants = [{
    id: "asst-local", name: "Nova", is_default: true,
    thread: { session_id: "asst-s1", agent_id: "asst-a1" },
  }] as never
  await phone.pushResources()
  await emitLock({
    ...lockedBase,
    talk_to: { session_id: "asst-s1", agent_id: "asst-a1", name: "Nova" },
  }, "locked-local-assistant")
  assert.equal(shell.doc.querySelector("[data-lock-talk-target-name]")?.textContent, "Nova")
  assert.equal(Boolean(shell.doc.querySelector("[data-lock-talk-target-room]")), false, "local assistant on lock screen has no Room")
  assert.equal(Boolean(shell.doc.querySelector("[data-lock-talk-target-machine]")), false, "local assistant on lock screen has no machine")

  // Local on-phone Room agent with room_title on talk_to (e.g. locked restart while local rooms are withheld): shows name and Room, NO machine.
  await emitLock({
    ...lockedBase,
    talk_to: { session_id: "room-missing-behind-lock", agent_id: "agent-1", name: "Maya", room_title: "Website and shop redesign" },
  }, "locked-local-room-agent-room-title")
  assert.equal(shell.doc.querySelector("[data-lock-talk-target-name]")?.textContent, "Maya")
  assert.equal(shell.doc.querySelector("[data-lock-talk-target-room]")?.textContent, "Website and shop redesign")
  assert.equal(Boolean(shell.doc.querySelector("[data-lock-talk-target-machine]")), false, "local Room agent on lock screen has no machine")

  // Local on-phone Room agent: shows name and Room, NO machine.
  await emitLock({
    ...lockedBase,
    talk_to: { session_id: "room-1", agent_id: "agent-1", name: "Maya" },
  }, "locked-local-room-agent")
  assert.equal(shell.doc.querySelector("[data-lock-talk-target-name]")?.textContent, "Maya")
  assert.equal(shell.doc.querySelector("[data-lock-talk-target-room]")?.textContent, "Website and shop redesign")
  assert.equal(Boolean(shell.doc.querySelector("[data-lock-talk-target-machine]")), false, "local Room agent on lock screen has no machine")

  // Shell-only / PIN lock strip with auto_ends ("Hey phone") must not claim a power press is needed to stop.
  await emitLock({
    ...lockedBase,
    chariox_locked: false,
    shell_locked: true,
    talk_to: { session_id: "asst-s1", agent_id: "asst-a1", name: "Nova" },
    talk: { state: "listening", agent: "Nova", words: "", levels: [20, 40], auto_ends: true },
  }, "locked-strip-auto-ends")
  assert.equal(shell.doc.querySelector("[data-lock-talk-strip]")?.textContent?.trim(), "Listening.", "auto_ends on lock strip must say Listening., never Press the power button to stop.")

  // CSS rules ensure Room cuts first and machine stays readable.
  assert.match(lockScreenStyles, /\.device-lock-talk-target-room\s*\{[^}]*flex:\s*0 10000 auto/)
  assert.match(lockScreenStyles, /\.device-lock-talk-target-machine\s*\{[^}]*flex:\s*0 0 auto/)
  await shell.dispose()
})

test("row 2942: deleting a focused Room agent clears focus and takes talk_to back on the phone kernel", async t => {
  const shell = await mount(t, { compact: true, localKernelId: id("k1"), url: "http://127.0.0.1:44123/terminal?local_ui=1&kiosk=1&top_inset=32" })
  const writes: Array<Record<string, unknown>> = []
  let focus: unknown
  const send = shell.kernel.send.bind(shell.kernel)
  const snapshot = () => ({ ...unlockedBase, talk_to: focus })
  shell.kernel.send = async function<T>(request: Parameters<typeof send>[0]): Promise<T> {
    const cmd = (request as { Device?: { command?: Record<string, unknown> } }).Device?.command
    if (cmd?.op !== "lock") return send<T>(request)
    if (cmd.action === "talk_to") {
      focus = cmd.agent
      writes.push(cmd)
    }
    return { Device: { result: { op: "lock", lock: snapshot() } } } as T
  }
  const emitLock = async (rev: string) => {
    await act(async () => {
      shell.kernel.emit({
        event: "kernel_resource_changed",
        resource: "device_area",
        params: { area: "lock" },
        revision: rev,
        body: { snapshot: { data: { result: { op: "lock", lock: snapshot() } } } },
      } as never)
    })
    await settle()
  }

  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1124 }))
  await shell.openRoom()
  await shell.kernel.pushResources()
  await emitLock("open-1")
  assert.ok(focus && typeof focus === "object", "opening a Room reports its agent via talk_to")

  // Archive the Room: focus clears and talk_to must be taken back (cleared to undefined).
  shell.kernel.ended = true
  await act(async () => { shell.kernel.emit({ event: "room_list_rows_changed" }) })
  await settle()
  await emitLock("closed-1")

  assert.equal(focus, undefined, "archiving the focused Room must clear talk_to back to default")
  assert.ok(writes.some(w => w.action === "talk_to" && !w.agent), "an empty talk_to clear action must be sent when the focused Room is gone")
  await shell.dispose()
})
