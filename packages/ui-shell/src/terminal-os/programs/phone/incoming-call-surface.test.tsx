// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../../test-dom.js"
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { act, useState } from "react"
import { createRoot } from "react-dom/client"

import { stylesheet } from "../../../styles.js"
import { terminalOsStyles } from "../../styles.js"
import { phoneTypeStyles } from "../../phone-type-styles.js"

import { float32ToPcm16LeBase64 } from "@chariox/terminal-domain/phone/call-audio-pcm"
import { createDataStore, phoneStatusResource, type CallSnapshot, type FeedWatcher, type KernelEntry, type KernelRequest, type Navigator, type OutlineKernel, type PhoneStatus } from "@chariox/terminal-domain"
import { remoteCallAudioMinimumProtocolVersion } from "@chariox/terminal-domain/phone"
import { useRequestedIncomingAgentCalls } from "../../data/use-inbox-answer.js"
import { ActionNoticeProvider, DataProvider } from "../../data/data-context.js"
import { FakeKernel, id, mount } from "../../shell-test-support.js"
import { appears } from "../../appears-test-support.js"
import { fakeElementTiming } from "../../fake-element-timing.js"
import {
  IncomingCallSurface,
  incomingCallEntries,
  isRingingOnThisDevice,
} from "./incoming-call-surface.js"
import type { LiveAudioDriver } from "../../data/browser-live-audio.js"
import { useActiveAgentCalls, type ActiveAgentCallEntry, type ActiveRemoteCallEntry } from "../../data/use-active-agent-calls.js"
import type { CallAgentSettingsModel } from "../../data/use-call-agent-settings.js"
import { CallAgentSettingsView } from "./call-agent-settings.js"
import { PhoneDialpad } from "./phone-dialpad.js"

const dialogs = document.defaultView!.HTMLDialogElement.prototype
dialogs.showModal = function () { this.open = true }
dialogs.close = function () { this.open = false }

const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 25)) })

const headingLines = (root: Element) => [...root.querySelectorAll(".incoming-call-screen-head > *, .call-banner-caller > *")].map(e => e.textContent)

const incomingCallInteraction = (callId = "c1", number: string | null = "+491705550101", contactName: string | null = null) => ({
  id: `call-ring-${callId}`,
  card_type: "incoming_call",
  surface: "card",
  kind: "choice",
  level: "info",
  call: { number, contact_name: contactName, machine_id: "oneplus", machine_name: "mobian" },
  title: contactName ?? number ?? "Unknown caller",
  message: "Incoming call",
  requested_at_ms: Date.UTC(2026, 11, 11, 14, 15),
  choices: [
    { id: "answer", label: "Answer", style: "primary" },
    { id: "agent_answers", label: "Let agent answer", style: "secondary" },
    { id: "decline", label: "Decline", style: "danger" },
  ],
})

test("row 1038 isRingingOnThisDevice distinguishes ringing phone from other devices", () => {
  const phoneId = id("phone-k1")
  const laptopId = id("laptop-k2")
  assert.equal(isRingingOnThisDevice({ interactionKernelId: phoneId, localKernelId: phoneId, device: "phone", compact: true }), true)
  assert.equal(isRingingOnThisDevice({ interactionKernelId: phoneId, localKernelId: phoneId, device: "desktop", compact: false }), true)
  assert.equal(isRingingOnThisDevice({ interactionKernelId: phoneId, localKernelId: laptopId, device: "phone", compact: true }), false)
  assert.equal(isRingingOnThisDevice({ interactionKernelId: phoneId, localKernelId: null, device: "phone", compact: true }), true)
  assert.equal(isRingingOnThisDevice({ interactionKernelId: phoneId, localKernelId: null, device: "desktop", compact: false }), false)
})

test("row 1038 keypad formats numbers progressively as typed and uses the standard backspace icon", async t => {
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(() => { act(() => root.unmount()); host.remove() })

  let value = "+491705550101"
  const render = () => root.render(
    <PhoneDialpad value={value} contacts={[]} busy={false} onChange={next => { value = next; render() }} onCall={() => {}} />,
  )
  await act(async () => render())
  const input = host.querySelector<HTMLInputElement>("input.phone-dial-input")!
  assert.equal(input.value, "+49 170 5550101", "formats number as it is typed")
  assert.ok(host.querySelector("[data-action='phone-backspace'] svg.icon-backspace"), "uses standard backspace icon, not return/exit-arrow")
  assert.ok(host.querySelector("[data-action='phone-backspace'] svg.icon-return") === null)

  await act(async () => { host.querySelector<HTMLButtonElement>("[data-action='phone-backspace']")!.click() })
  assert.equal(value, "+49170555010")
  assert.equal(input.value, "+49 170 555010")
})

for (const offered of [true, false]) {
  test(`row 1801 one Enter or Space on a phone that starts to ring declines nothing (${offered ? "agent can answer" : "agent cannot answer"})`, async t => {
    const phoneKernel = new FakeKernel(id("phone-1"))
    const entries: KernelEntry[] = [
      { kernelId: id("phone-1"), displayName: "Personal phone", machineId: "oneplus", machineName: "oneplus-6", issuer: "cloud", presence: "online" },
    ]
    const card = incomingCallInteraction("c1", "+491705550101")
    phoneKernel.kernelAccessInteractions = [offered ? card : {
      ...card,
      call: { ...card.call, agent_unavailable: { reason: "Choose a call agent in Phone settings.", remedy: "call_agent" } },
      choices: card.choices.filter(choice => choice.id !== "agent_answers"),
    }]
    const shell = await mount(t, { kernels: [phoneKernel], entries, compact: true })
    // A browser focuses the first control that works when a modal opens.
    const dialogs = shell.doc.defaultView!.HTMLDialogElement.prototype
    const showModal = dialogs.showModal
    t.after(() => { dialogs.showModal = showModal })
    dialogs.showModal = function () {
      showModal.call(this)
      this.querySelector<HTMLElement>("button:not(:disabled)")?.focus()
    }
    await act(async () => { phoneKernel.setStatus({ state: "ready", protocol: 1066 }) })
    await settle()
    const focused = shell.doc.activeElement as HTMLElement | null
    assert.equal(focused?.dataset.choiceId ?? null, null, "no button has the first focus")
    assert.equal(focused?.dataset.incomingCallFullscreen, "call-ring-c1", "the call itself has it")
  })
}

test("row 1038 on the ringing phone itself an incoming_call renders full-screen with caller at top and Decline/Answer at bottom; answering closes it", async t => {
  const phoneKernel = new FakeKernel(id("phone-1"))
  const entries: KernelEntry[] = [
    { kernelId: id("phone-1"), displayName: "Personal phone", machineId: "oneplus", machineName: "oneplus-6", issuer: "cloud", presence: "online" },
  ]
  phoneKernel.kernelAccessInteractions = [incomingCallInteraction("c1", "+491705550101")]
  const shell = await mount(t, { kernels: [phoneKernel], entries, compact: true })
  await act(async () => { phoneKernel.setStatus({ state: "ready", protocol: 1037 }) })
  await settle()

  const screen = await appears(
    () => shell.doc.querySelector<HTMLElement>("[data-incoming-call-fullscreen='call-ring-c1']"),
    "ringing phone renders full-screen incoming call dialog over whatever is open",
  )
  assert.equal(screen.getAttribute("role"), "dialog")
  assert.ok(shell.doc.querySelector("[data-incoming-call-banner]") === null, "no secondary banner on the ringing phone itself")
  assert.equal(screen.querySelector("[data-incoming-call-kicker]")?.textContent, "Incoming call", "no machine name when ringing on this phone")
  assert.deepEqual(headingLines(screen), ["+49 170 5550101", "Incoming call"])
  assert.doesNotMatch(screen.textContent ?? "", /mobian|Personal phone/)
  assert.doesNotMatch(screen.textContent ?? "", /OnePlus 6/i, "never shows hardware model")
  assert.deepEqual(
    [...screen.querySelectorAll<HTMLButtonElement>("[data-incoming-call-actions] button")].map(button => [button.dataset.choiceId, button.textContent?.trim()]),
    [["agent_answers", "Let agent answer"], ["decline", "Decline"], ["answer", "Answer"]],
  )
  const phoneAnswerBtn = screen.querySelector<HTMLButtonElement>("[data-choice-id='answer']")!
  assert.ok(phoneAnswerBtn.classList.contains("button-success") && phoneAnswerBtn.dataset.solid === "true", "phone Answer uses shared solid green .button-success")
  assert.ok(screen.querySelector("[data-phone-call-prompt] [data-action='toggle-microphone']"), "phone full-screen shows prompt bar with dictation mic")

  await shell.click("[data-incoming-call-fullscreen='call-ring-c1'] [data-choice-id='answer']")
  await settle()
  const responded = phoneKernel.requests.filter((request: KernelRequest) => "RespondToInteraction" in request).map(request => request.RespondToInteraction)
  assert.deepEqual(responded, [{ session_id: "kernel-access", interaction_id: "call-ring-c1", choice_id: "answer", custom_reply: null }])
  assert.ok(shell.doc.querySelector("[data-incoming-call-fullscreen]") === null, "answering closes the incoming-call screen")
})

test("row 1546 the first call on a page shows its screen without React's wait after a Suspense fallback, and a late name changes only the caller", async t => {
  const phoneKernel = new FakeKernel(id("phone-1"))
  const entries: KernelEntry[] = [
    { kernelId: id("phone-1"), displayName: "Personal phone", machineId: "oneplus", machineName: "oneplus-6", issuer: "cloud", presence: "online" },
  ]
  const shell = await mount(t, { kernels: [phoneKernel], entries, compact: true })
  await act(async () => { phoneKernel.setStatus({ state: "ready", protocol: 1037 }) })
  await settle()
  const screen = () => shell.doc.querySelector<HTMLElement>("[data-incoming-call-fullscreen='call-ring-c1']")
  assert.ok(!screen())

  // act() draws at once what the browser would hold back, so the timed part runs as in the browser.
  const environment = globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }
  environment.IS_REACT_ACT_ENVIRONMENT = false
  t.after(() => { environment.IS_REACT_ACT_ENVIRONMENT = true })
  const from = performance.now()
  phoneKernel.kernelAccessInteractions = [incomingCallInteraction("c1", "+491705550101")]
  void phoneKernel.pushResources([{ resource: "person_inbox", params: {}, known_revision: null }])
  while (!screen() && performance.now() - from < 2000) await new Promise(resolve => setTimeout(resolve, 5))
  const waited = performance.now() - from
  environment.IS_REACT_ACT_ENVIRONMENT = true
  assert.ok(screen(), "the call screen is up")
  assert.ok(waited < 250, `the call screen took ${Math.round(waited)} ms`)

  const before = screen()!
  const answer = before.querySelector<HTMLButtonElement>("[data-choice-id='answer']")!
  const buttons = before.querySelector("[data-incoming-call-actions]")!.innerHTML
  answer.focus()
  phoneKernel.kernelAccessInteractions = [incomingCallInteraction("c1", "+491705550101", "Anna")]
  await act(async () => { await phoneKernel.pushResources([{ resource: "person_inbox", params: {}, known_revision: null }]) })
  await settle()
  assert.equal(headingLines(before)[0], "Anna")
  assert.ok(screen() === before, "the same screen, not a new one")
  assert.ok(before.querySelector("[data-choice-id='answer']") === answer)
  assert.equal(before.querySelector("[data-incoming-call-actions]")!.innerHTML, buttons)
  assert.ok(shell.doc.activeElement === answer, "the focus stays")
})

test("row 1546 a card answered just as the caller's name arrives does not come back, and one raised again does", async t => {
  const phoneKernel = new FakeKernel(id("phone-1"))
  const entries: KernelEntry[] = [
    { kernelId: id("phone-1"), displayName: "Personal phone", machineId: "oneplus", machineName: "oneplus-6", issuer: "cloud", presence: "online" },
  ]
  phoneKernel.kernelAccessInteractions = [incomingCallInteraction("c1", "+491705550101")]
  const shell = await mount(t, { kernels: [phoneKernel], entries, compact: true })
  await act(async () => { phoneKernel.setStatus({ state: "ready", protocol: 1037 }) })
  await settle()
  const screen = () => shell.doc.querySelector("[data-incoming-call-fullscreen='call-ring-c1']")
  const push = () => act(async () => { await phoneKernel.pushResources([{ resource: "person_inbox", params: {}, known_revision: null }]) })
  let confirm = () => {}
  const confirmed = new Promise<void>(resolve => { confirm = resolve })
  const send = phoneKernel.send.bind(phoneKernel)
  phoneKernel.send = (async (request: KernelRequest) => {
    if (!("RespondToInteraction" in request)) return send(request)
    await confirmed
    return { KernelAccessDecisionResponded: null }
  }) as typeof phoneKernel.send

  await shell.click("[data-incoming-call-fullscreen='call-ring-c1'] [data-choice-id='decline']")
  assert.ok(!screen(), "the card leaves at the tap")
  phoneKernel.kernelAccessInteractions = [incomingCallInteraction("c1", "+491705550101", "Anna")]
  await push()
  assert.ok(!screen(), "the name does not bring it back before the machine confirms")
  await act(async () => { confirm() })
  await settle()
  assert.ok(!screen(), "nor after")
  phoneKernel.kernelAccessInteractions = [incomingCallInteraction("c1", "+491705550101", "Anna B.")]
  await push()
  assert.ok(!screen(), "nor when a record read before the answer arrives after it")

  phoneKernel.kernelAccessInteractions = []
  await push()
  assert.ok(!screen())
  phoneKernel.kernelAccessInteractions = [{ ...incomingCallInteraction("c1", "+491705550101", "Anna"), message: "Could not decline", requested_at_ms: Date.UTC(2026, 11, 11, 14, 16) }]
  await push()
  assert.ok(screen(), "a call that could not be declined rings on")
})

for (const locked of [false, true]) {
  test(`row 1546 ${locked ? "a locked" : "an open"} phone tells its kernel once for each call that the ringing screen is drawn`, async t => {
    const phoneKernel = new FakeKernel(id("phone-1"))
    const entries: KernelEntry[] = [
      { kernelId: id("phone-1"), displayName: "Personal phone", machineId: "oneplus", machineName: "oneplus-6", issuer: "cloud", presence: "online" },
    ]
    const reports: string[] = []
    const shell = await mount(t, { kernels: [phoneKernel], entries, compact: true, localKernelId: id("phone-1"), callScreenDrawn: (card, agoMs) => {
      assert.ok(shell.doc.querySelector(`[data-incoming-call-fullscreen='${card}'] [data-choice-id='answer']:not(:disabled)`))
      assert.ok(agoMs >= 0 && agoMs < 1000, String(agoMs))
      reports.push(card)
    } })
    const { paint } = fakeElementTiming(t, shell.doc.defaultView!)
    await act(async () => { phoneKernel.setStatus({ state: "ready", protocol: 1041 }) })
    if (locked) {
      const lock = { pin_configured: true, pin_length: 4, locked: true, chariox_locked: true, shell_locked: false, screen_blanked: false, failed_attempts: 0, enforced_for_client: true }
      await act(async () => phoneKernel.emit({
        event: "kernel_resource_changed", resource: "device_area", params: { area: "lock" }, revision: "locked",
        body: { snapshot: { data: { result: { op: "lock", lock } } } },
      }))
    }
    const show = async (...cards: ReturnType<typeof incomingCallInteraction>[]) => {
      phoneKernel.kernelAccessInteractions = cards
      await act(async () => { await phoneKernel.pushResources([{ resource: "person_inbox", params: {}, known_revision: null }]) })
      await act(async () => { await new Promise(resolve => setTimeout(resolve, 100)) })
    }
    await show(incomingCallInteraction("c1"))
    assert.deepEqual(reports, [], "drawn by the page, but not shown yet")
    paint()
    assert.equal(shell.doc.querySelector("[data-incoming-call-fullscreen]")?.getAttribute("data-over-lock") ?? null, locked ? "true" : null)
    assert.deepEqual(reports, ["call-ring-c1"])
    await show(incomingCallInteraction("c1", "+491705550101", "Anna"))
    paint()
    assert.deepEqual(reports, ["call-ring-c1"], "the name is no new screen")
    await show()
    await show(incomingCallInteraction("c2"))
    paint()
    assert.deepEqual(reports, ["call-ring-c1", "call-ring-c2"])
  })
}

test("row 1546 a page that only shows the banner of another machine's call tells nothing", async t => {
  const phoneKernel = new FakeKernel(id("phone-1"))
  const entries: KernelEntry[] = [
    { kernelId: id("phone-1"), displayName: "Personal phone", machineId: "oneplus", machineName: "oneplus-6", issuer: "cloud", presence: "online" },
  ]
  phoneKernel.kernelAccessInteractions = [incomingCallInteraction("c1")]
  const reports: string[] = []
  const shell = await mount(t, { kernels: [phoneKernel], entries, compact: false, callScreenDrawn: card => { reports.push(card) } })
  const { paint } = fakeElementTiming(t, shell.doc.defaultView!)
  await act(async () => { phoneKernel.setStatus({ state: "ready", protocol: 1041 }) })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 100)) })
  paint()
  assert.ok(shell.doc.querySelector("[data-incoming-call-banner='call-ring-c1']"))
  assert.deepEqual(reports, [])
})

for (const [where, compact, surfaceName] of [["on the phone", true, "fullscreen"], ["on another device", false, "banner"]] as const) {
  test(`row 1801 & row 2241 a ringing call stays quiet ${where} until Let agent answer is pressed, sends nothing, and leads to Wi-Fi`, async t => {
    const reason = "Your agent can’t answer: this call cuts the phone’s internet. On Wi-Fi it can."
    const shortReason = "On Wi-Fi your agent can answer."
    const phoneKernel = new FakeKernel(id("phone-1"))
    const entries: KernelEntry[] = [
      { kernelId: id("phone-1"), displayName: "Personal phone", machineId: "oneplus", machineName: "oneplus-6", issuer: "cloud", presence: "online" },
    ]
    const card = incomingCallInteraction("c1", "+491705550101")
    phoneKernel.kernelAccessInteractions = [{
      ...card,
      call: { ...card.call, agent_unavailable: { reason, remedy: "wifi" } },
      choices: card.choices.filter(choice => choice.id !== "agent_answers"),
    }]
    const shell = await mount(t, { kernels: [phoneKernel], entries, compact })
    await act(async () => { phoneKernel.setStatus({ state: "ready", protocol: 1066 }) })
    await settle()
    const surface = () => shell.doc.querySelector<HTMLElement>(`[data-incoming-call-${surfaceName}='call-ring-c1']`)
    assert.equal(surface()?.querySelector("[data-call-agent-why]"), null, "ringing screen stays quiet before press")
    assert.equal(surface()!.querySelector<HTMLButtonElement>("[data-choice-id='agent_answers']")?.disabled, false, "the button stays enabled in its place")
    assert.ok(!surface()!.querySelector("input"), "nothing to tell an agent that cannot answer")

    // Pressing Let agent answer sends nothing to the call and reveals the one-line reason.
    await shell.click(`[data-incoming-call-${surfaceName}='call-ring-c1'] [data-choice-id='agent_answers']`)
    await settle()
    assert.deepEqual(phoneKernel.requests.filter((request: KernelRequest) => "RespondToInteraction" in request), [], "pressing while unavailable must not send anything to the call")
    const why = surface()?.querySelector<HTMLElement>("[data-call-agent-why]")
    assert.equal(why?.textContent, shortReason)
    assert.equal(why?.dataset.remedy, "wifi")

    // The row opens Settings, and the call rings on as a banner that still answers.
    await shell.click(`[data-incoming-call-${surfaceName}='call-ring-c1'] [data-call-agent-why]`)
    await settle()
    assert.ok(shell.doc.querySelector(".settings-view, [data-settings-section]"), "Settings opened")
    assert.ok(!shell.doc.querySelector("[data-incoming-call-fullscreen]"), "the ringing screen does not cover Settings")
    const banner = shell.doc.querySelector<HTMLElement>("[data-incoming-call-banner='call-ring-c1']")
    assert.equal(banner?.querySelector("[data-call-agent-why]")?.textContent, shortReason)
    await shell.click("[data-incoming-call-banner='call-ring-c1'] [data-choice-id='answer']")
    await settle()
    const responded = phoneKernel.requests.filter((request: KernelRequest) => "RespondToInteraction" in request).map(request => request.RespondToInteraction)
    assert.deepEqual(responded, [{ session_id: "kernel-access", interaction_id: "call-ring-c1", choice_id: "answer", custom_reply: null }])
  })
}

test("row 2224: pressing Let agent answer when kernel re-opens card with agent_unavailable reveals reason immediately", async t => {
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => { root.unmount() }); host.remove() })
  const phoneId = id("phone-2224")
  const kernel = { id: phoneId, name: "Phone", shared: false, connectivity: { state: "connected", protocol: 1066 }, availability: { listed: true } } as unknown as OutlineKernel
  const reason = "Live voice was unavailable: Your OpenAI account has no API credit. The phone's own voice is not downloaded."
  const answered: string[] = []
  const makeEntry = (unavailable: boolean) => ({
    key: `${phoneId}:call-ring-2224`,
    kernel,
    answerable: true,
    reconnecting: false,
    card: {
      kind: "needs_you" as const,
      roomId: "kernel-access",
      interaction: {
        id: "call-ring-2224",
        cardType: "incoming_call",
        title: "+1 202 555 2224",
        message: "Incoming call",
        createdAtMs: 1_000,
        choices: unavailable
          ? [{ id: "answer", label: "Answer", style: "primary" as const, requiresPasskey: false, unlock: null }, { id: "decline", label: "Decline", style: "danger" as const, requiresPasskey: false, unlock: null }]
          : [{ id: "agent_answers", label: "Let agent answer", style: null, requiresPasskey: false, unlock: null }, { id: "answer", label: "Answer", style: "primary" as const, requiresPasskey: false, unlock: null }, { id: "decline", label: "Decline", style: "danger" as const, requiresPasskey: false, unlock: null }],
        customChoice: null,
        call: {
          number: "+12025552224",
          contactName: null,
          machineId: "oneplus",
          machineName: "Phone",
          ...(unavailable ? { agentUnavailable: { reason, remedy: "call_agent" as const } } : {}),
        },
      },
    },
  })
  // The shell owns the request across removal and remount of the ringing surface.
  function Shell({ entries }: { entries: ReturnType<typeof makeEntry>[] }) {
    const [answering, setAnswering] = useState<ReadonlySet<string>>(() => new Set())
    const requested = useRequestedIncomingAgentCalls({
      incomingCalls: entries as never, answeringCalls: answering, activeAgentCalls: [], answeredCalls: [], orphanDismissMs: 5000,
    })
    return entries.length ? (
      <IncomingCallSurface
        entries={entries as never}
        device="phone"
        compact
        localKernelId={phoneId}
        pendingKeys={entries[0]?.card.interaction.call.agentUnavailable ? new Set() : answering}
        requestedAgentKeys={requested.keys}
        onAnswer={(entry, choiceId) => {
          answered.push(choiceId)
          if (choiceId === "agent_answers") {
            setAnswering(new Set([entry.key]))
            requested.mark(entry)
          }
        }}
      />
    ) : null
  }
  const renderWith = (entries: ReturnType<typeof makeEntry>[]) => act(async () => {
    root.render(<Shell entries={entries} />)
  })
  await renderWith([makeEntry(false)])
  await act(async () => {
    host.querySelector<HTMLButtonElement>("[data-incoming-call-fullscreen='call-ring-2224'] [data-choice-id='agent_answers']")!.click()
  })
  assert.deepEqual(answered, ["agent_answers"])
  // Card closes briefly (unmounting IncomingCallSurface just like index.tsx) while the kernel
  // probes live voice, then re-opens with agent_unavailable.
  await renderWith([])
  assert.equal(host.childElementCount, 0, "ringing card unmounted during probe")
  await renderWith([makeEntry(true)])
  const why = host.querySelector<HTMLElement>("[data-incoming-call-fullscreen='call-ring-2224'] [data-call-agent-why]")
  assert.ok(why, "reason must appear immediately after kernel re-opens card with agent_unavailable")
  assert.equal(why.textContent, reason)
})

test("row 2241: locked ringing screen stays quiet until pressed, shows short reason itself, and works if Wi-Fi returns", async t => {
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => { root.unmount() }); host.remove() })
  const phoneId = id("phone-lock-2241")
  const kernel = { id: phoneId, name: "Phone", shared: false, connectivity: { state: "connected", protocol: 1066 }, availability: { listed: true } } as unknown as OutlineKernel
  const reason = "Your agent can’t answer: this call cuts the phone’s internet. On Wi-Fi it can."
  const answered: string[] = []
  const makeEntry = (unavailable: boolean) => ({
    key: `${phoneId}:call-ring-lock1`,
    kernel,
    answerable: true,
    reconnecting: false,
    card: {
      kind: "needs_you" as const,
      roomId: "kernel-access",
      interaction: {
        id: "call-ring-lock1",
        cardType: "incoming_call",
        title: "+49 170 5550101",
        message: "Incoming call",
        createdAtMs: 1_000,
        choices: unavailable
          ? [{ id: "answer", label: "Answer", style: "primary" as const, requiresPasskey: false, unlock: null }, { id: "decline", label: "Decline", style: "danger" as const, requiresPasskey: false, unlock: null }]
          : [{ id: "agent_answers", label: "Let agent answer", style: null, requiresPasskey: false, unlock: null }, { id: "answer", label: "Answer", style: "primary" as const, requiresPasskey: false, unlock: null }, { id: "decline", label: "Decline", style: "danger" as const, requiresPasskey: false, unlock: null }],
        customChoice: null,
        call: {
          number: "+491705550101",
          contactName: "Ada",
          machineId: "oneplus",
          machineName: "Phone",
          ...(unavailable ? { agentUnavailable: { reason, remedy: "wifi" as const } } : {}),
        },
      },
    },
  })
  await act(async () => {
    root.render(<IncomingCallSurface entries={[makeEntry(true) as never]} device="phone" compact locked localKernelId={phoneId} pendingKeys={new Set()} onAnswer={(_e, choice) => { answered.push(choice) }} />)
  })
  const screen = () => host.querySelector<HTMLElement>("[data-incoming-call-fullscreen='call-ring-lock1']")!
  assert.equal(screen().querySelector("[data-call-agent-why]"), null, "locked ringing screen starts quiet")
  const btn = () => screen().querySelector<HTMLButtonElement>("[data-choice-id='agent_answers']")!
  assert.equal(btn().disabled, false)
  await act(async () => { btn().click() })
  assert.deepEqual(answered, [] as string[], "pressing while unavailable on locked screen sends nothing")
  const why = screen().querySelector("[data-call-agent-why]")
  assert.equal(why?.textContent, "On Wi-Fi your agent can answer.")
  assert.equal(why?.tagName, "P", "locked phone opens no settings page")

  // Wi-Fi returns while ringing -> reason clears and pressing Let agent answer now answers.
  await act(async () => {
    root.render(<IncomingCallSurface entries={[makeEntry(false) as never]} device="phone" compact locked localKernelId={phoneId} pendingKeys={new Set()} onAnswer={(_e, choice: string) => { answered.push(choice) }} />)
  })
  assert.equal(screen().querySelector("[data-call-agent-why]"), null)
  await act(async () => { btn().click() })
  assert.deepEqual(answered, ["agent_answers"])
})

for (const [where, compact, surfaceName] of [["on the phone", true, "fullscreen"], ["on another device", false, "banner"]] as const) {
  test(`row 1568 asking the agent ${where} after mobile data drops reveals the reason as soon as the kernel refuses`, async t => {
    const reason = "Your agent can’t answer: this call cuts the phone’s internet. On Wi-Fi it can."
    const shortReason = "On Wi-Fi your agent can answer."
    const phoneKernel = new FakeKernel(id("phone-1"))
    const entries: KernelEntry[] = [
      { kernelId: id("phone-1"), displayName: "Personal phone", machineId: "oneplus", machineName: "oneplus-6", issuer: "cloud", presence: "online" },
    ]
    const offeredCard = incomingCallInteraction("c1", "+491705550101")
    const refusedCard = {
      ...offeredCard,
      call: { ...offeredCard.call, agent_unavailable: { reason, remedy: "wifi" } },
      choices: offeredCard.choices.filter(choice => choice.id !== "agent_answers"),
    }
    phoneKernel.kernelAccessInteractions = [offeredCard]
    const shell = await mount(t, { kernels: [phoneKernel], entries, compact })
    await act(async () => { phoneKernel.setStatus({ state: "ready", protocol: 1066 }) })
    await settle()
    const surface = () => shell.doc.querySelector<HTMLElement>(`[data-incoming-call-${surfaceName}='call-ring-c1']`)
    assert.ok(surface()?.querySelector("input"), "guidance input is shown while data is up")

    // Data cuts right before the tap: RespondToInteraction succeeds, then the kernel re-raises the ringing card with agent_unavailable.
    await shell.click(`[data-incoming-call-${surfaceName}='call-ring-c1'] [data-choice-id='agent_answers']`)
    await settle()
    phoneKernel.kernelAccessInteractions = [refusedCard]
    await act(async () => { await phoneKernel.pushResources([{ resource: "person_inbox", params: {}, known_revision: null }]) })
    await settle()

    const why = surface()?.querySelector<HTMLElement>("[data-call-agent-why]")
    assert.equal(why?.textContent, shortReason, "reason is shown on the first tap without needing a second tap")
    assert.equal(why?.dataset.remedy, "wifi")

    // Wi-Fi returns while ringing -> reason clears; if data drops again without another tap, the screen stays quiet.
    phoneKernel.kernelAccessInteractions = [{ ...offeredCard, requested_at_ms: offeredCard.requested_at_ms + 1000 }]
    await act(async () => { await phoneKernel.pushResources([{ resource: "person_inbox", params: {}, known_revision: null }]) })
    await settle()
    assert.equal(surface()?.querySelector("[data-call-agent-why]"), null, "reason clears when Wi-Fi returns")

    phoneKernel.kernelAccessInteractions = [{ ...refusedCard, requested_at_ms: offeredCard.requested_at_ms + 2000 }]
    await act(async () => { await phoneKernel.pushResources([{ resource: "person_inbox", params: {}, known_revision: null }]) })
    await settle()
    assert.equal(surface()?.querySelector("[data-call-agent-why]"), null, "later drop stays quiet until pressed again")
  })
}

test("row 1568 submitting guidance on a ringing call after mobile data drops reveals the reason on the re-raised card", async t => {
  const reason = "Your agent can’t answer: this call cuts the phone’s internet. On Wi-Fi it can."
  const shortReason = "On Wi-Fi your agent can answer."
  const phoneKernel = new FakeKernel(id("phone-1"))
  const entries: KernelEntry[] = [
    { kernelId: id("phone-1"), displayName: "Personal phone", machineId: "oneplus", machineName: "oneplus-6", issuer: "cloud", presence: "online" },
  ]
  const offeredCard = incomingCallInteraction("c1", "+491705550101")
  const refusedCard = {
    ...offeredCard,
    requested_at_ms: offeredCard.requested_at_ms + 50,
    call: { ...offeredCard.call, agent_unavailable: { reason, remedy: "wifi" } },
    choices: offeredCard.choices.filter(choice => choice.id !== "agent_answers"),
  }
  phoneKernel.kernelAccessInteractions = [offeredCard]
  const shell = await mount(t, { kernels: [phoneKernel], entries, compact: true })
  await act(async () => { phoneKernel.setStatus({ state: "ready", protocol: 1066 }) })
  await settle()

  const input = shell.doc.querySelector<HTMLInputElement>("[data-incoming-call-fullscreen='call-ring-c1'] input")!
  const setVal = Object.getOwnPropertyDescriptor(input.ownerDocument.defaultView!.HTMLInputElement.prototype, "value")!.set!
  await act(async () => {
    setVal.call(input, "ask who it is")
    input.dispatchEvent(new input.ownerDocument.defaultView!.Event("input", { bubbles: true }))
  })
  await act(async () => {
    input.closest("form")!.dispatchEvent(new input.ownerDocument.defaultView!.Event("submit", { bubbles: true, cancelable: true }))
  })
  await settle()

  phoneKernel.kernelAccessInteractions = [refusedCard]
  await act(async () => { await phoneKernel.pushResources([{ resource: "person_inbox", params: {}, known_revision: null }]) })
  await settle()

  const why = shell.doc.querySelector<HTMLElement>("[data-incoming-call-fullscreen='call-ring-c1'] [data-call-agent-why]")
  assert.equal(why?.textContent, shortReason, "reason is shown immediately after guidance refusal")
})

test("row 1038 on another device an incoming_call renders the Notification Centre banner with machine name (never model) and closes when declined", async t => {
  const phoneKernel = new FakeKernel(id("phone-1"))
  const entries: KernelEntry[] = [
    { kernelId: id("phone-1"), displayName: "Personal phone", machineId: "oneplus", machineName: "oneplus-6", issuer: "cloud", presence: "online" },
  ]
  phoneKernel.kernelAccessInteractions = [incomingCallInteraction("c2", "+491705550101", "Anna")]
  const desktop = await mount(t, { kernels: [phoneKernel], entries, compact: false })
  await act(async () => { phoneKernel.setStatus({ state: "ready", protocol: 1037 }) })
  await settle()

  const bannerWrap = desktop.doc.querySelector<HTMLElement>("[data-incoming-call-banner='call-ring-c2']")
  assert.ok(bannerWrap, "desktop shows non-intrusive Notification Centre banner for remote ringing phone")
  const card = bannerWrap.querySelector<HTMLElement>("article.center-card")
  assert.ok(card, "renders through Notification Centre renderCenterInteractionCard")
  assert.ok(desktop.doc.querySelector("[data-incoming-call-fullscreen]") === null, "desktop does not cover screen with full-screen dialog")
  assert.deepEqual(headingLines(card), ["Anna", "Incoming call on mobian"])
  assert.ok(card.querySelector(".center-card-head") === null)
  assert.equal(card.querySelector(".call-banner-primary")?.textContent, "Anna")
  assert.doesNotMatch(card.textContent ?? "", /OnePlus|Personal phone|\+49/i)
  assert.deepEqual(
    [...card.querySelectorAll(".center-card-actions button")].map(button => button.textContent?.trim()),
    ["Answer", "Decline", "Let agent answer"],
    "all three choices are visible on the banner",
  )
  assert.ok(card.querySelector("[data-choice-id='answer'].button-success"))
  const declineBtn = card.querySelector<HTMLButtonElement>("[data-choice-id='decline']")!
  assert.ok(declineBtn.classList.contains("button-danger") && declineBtn.dataset.solid === "true", "Decline uses shared solid .button-danger on desktop too")
  assert.ok(card.querySelector("[data-call-banner-guidance] [data-action='toggle-microphone']"), "desktop banner includes prompt line with dictation mic")

  // Typing guidance in the desktop incoming-call prompt line answers with Agent answers + custom_reply.
  const guidanceInput = card.querySelector<HTMLInputElement>("[data-call-banner-guidance] input")!
  const setVal = Object.getOwnPropertyDescriptor(guidanceInput.ownerDocument.defaultView!.HTMLInputElement.prototype, "value")!.set!
  await act(async () => {
    setVal.call(guidanceInput, "say I'm not available")
    guidanceInput.dispatchEvent(new guidanceInput.ownerDocument.defaultView!.Event("input", { bubbles: true }))
  })
  await act(async () => {
    card.querySelector<HTMLButtonElement>("[data-action='send-call-guidance']")!.click()
  })
  await settle()
  const responded = phoneKernel.requests.filter((request: KernelRequest) => "RespondToInteraction" in request).map(request => request.RespondToInteraction)
  assert.deepEqual(responded, [{ session_id: "kernel-access", interaction_id: "call-ring-c2", choice_id: "agent_answers", custom_reply: "say I'm not available" }])
  assert.ok(desktop.doc.querySelector("[data-incoming-call-banner]") === null, "sending guidance closes the incoming-call banner everywhere")
})

test("row 1038 answering on one client closes the incoming call on both the ringing phone and the desktop simultaneously", async t => {
  const hostPhone = document.createElement("div")
  const hostDesktop = document.createElement("div")
  document.body.append(hostPhone, hostDesktop)
  const rootPhone = createRoot(hostPhone)
  const rootDesktop = createRoot(hostDesktop)
  t.after(() => {
    act(() => { rootPhone.unmount(); rootDesktop.unmount() })
    hostPhone.remove()
    hostDesktop.remove()
  })

  const phoneId = id("phone-1")
  const laptopId = id("laptop-1")
  const entry = {
    key: "phone-1\u0000kernel-access\u0000call-ring-c3",
    kernel: { id: phoneId, name: "Personal phone" } as never,
    card: {
      cardId: "call-ring-c3",
      roomId: "kernel-access",
      snoozedUntilMs: null,
      origin: { kind: "app" as const, label: "Phone", appId: "builtin:phone", appName: "Phone", agentId: null, agentName: null, roomTitle: null, itemTarget: null },
      delivery: "banner_and_sound" as const,
      kind: "needs_you" as const,
      interaction: {
        id: "call-ring-c3",
        cardType: "incoming_call",
        agentId: null,
        shownInAgentId: null,
        askerName: null,
        kind: "choice" as const,
        level: "info" as const,
        title: "Anna",
        message: "Incoming call",
        call: { number: "+491705550101", contactName: "Anna", machineId: "oneplus", machineName: null },
        requestedAtMs: 1,
        choices: [
          { id: "answer", label: "Answer", style: "primary" as const, description: undefined, unlock: null, requiresPasskey: false },
          { id: "decline", label: "Decline", style: "danger" as const, description: undefined, unlock: null, requiresPasskey: false },
        ],
        customChoice: null,
      },
    },
    roomTitle: null,
    reconnecting: false,
    answerable: true,
    muted: false,
  }

  let active = incomingCallEntries([entry])
  const answered: { readonly choiceId: string; readonly onThisDevice: boolean }[] = []
  const renderBoth = () => {
    rootPhone.render(
      <IncomingCallSurface
        entries={active}
        device="phone"
        compact
        localKernelId={phoneId}
        pendingKeys={new Set()}
        onAnswer={(_e, choiceId, onThisDevice) => {
          answered.push({ choiceId, onThisDevice })
          active = []
          renderBoth()
        }}
      />,
    )
    rootDesktop.render(
      <IncomingCallSurface
        entries={active}
        device="desktop"
        compact={false}
        localKernelId={laptopId}
        pendingKeys={new Set()}
        onAnswer={(_e, choiceId, onThisDevice) => {
          answered.push({ choiceId, onThisDevice })
          active = []
          renderBoth()
        }}
      />,
    )
  }

  await act(async () => renderBoth())
  assert.deepEqual(headingLines(hostPhone), ["Anna", "Incoming call"])
  assert.deepEqual(headingLines(hostDesktop), ["Anna", "Incoming call on Personal phone"])
  const unnamed = { ...entry.card.interaction, title: "Unknown caller", call: { ...entry.card.interaction.call, contactName: null, number: null } }
  active = incomingCallEntries([{ ...entry, card: { ...entry.card, interaction: unnamed } }])
  await act(async () => renderBoth())
  assert.deepEqual(headingLines(hostPhone), ["Unknown caller", "Incoming call"])
  assert.deepEqual(headingLines(hostDesktop), ["Unknown caller", "Incoming call on Personal phone"])
  assert.ok(hostPhone.querySelector("[data-incoming-call-fullscreen='call-ring-c3']"), "phone shows full-screen")
  assert.ok(hostDesktop.querySelector("[data-incoming-call-banner='call-ring-c3'] article.center-card"), "desktop shows Notification Centre banner")

  await act(async () => {
    hostDesktop.querySelector<HTMLButtonElement>("[data-incoming-call-banner='call-ring-c3'] [data-choice-id='decline']")!.click()
  })
  assert.deepEqual(answered, [{ choiceId: "decline", onThisDevice: false }])
  assert.ok(hostPhone.querySelector("[data-incoming-call-fullscreen]") === null, "phone full-screen closes when declined on desktop")
  assert.ok(hostDesktop.querySelector("[data-incoming-call-banner]") === null, "desktop banner closes when declined")
})

test("An agent call is a live panel with guidance and Hang up, with Take over only on the phone", async t => {
  const hostPhone = document.createElement("div")
  const hostDesktop = document.createElement("div")
  document.body.append(hostPhone, hostDesktop)
  const rootPhone = createRoot(hostPhone)
  const rootDesktop = createRoot(hostDesktop)
  t.after(() => {
    act(() => { rootPhone.unmount(); rootDesktop.unmount() })
    hostPhone.remove()
    hostDesktop.remove()
  })

  const phoneId = id("phone-1")
  const laptopId = id("laptop-1")
  const baseMs = Date.UTC(2026, 11, 11, 16, 15, 0)
  let nowMs = baseMs + 12_000
  const fixedNow = () => nowMs
  const dialingCall: ActiveAgentCallEntry = {
    key: "phone-1\u0000call\u0000call-out-1",
    kernel: { id: phoneId, name: "Personal phone" } as never,
    agentName: "Assistant",
    call: {
      call_id: "call-out-1",
      direction: "outbound",
      number: "+491705550101",
      state: "dialing",
      handler: { kind: "agent", instruction: "Ask about hours" },
      voice_mode: "duplex",
      muted: false,
      speaker: false,
      started_at_ms: baseMs,
      missed: false,
    },
  }
  let activeCalls: readonly ActiveAgentCallEntry[] = [dialingCall]
  const actions: { readonly action: "hangup" | "take_over"; readonly onThisDevice: boolean }[] = []
  const guided: string[] = []
  const renderBoth = () => {
    rootPhone.render(
      <IncomingCallSurface
        entries={[]}
        agentCalls={activeCalls}
        device="phone"
        compact
        localKernelId={phoneId}
        pendingKeys={new Set()}
        now={fixedNow}
        onAnswer={() => {}}
        onAgentCallAction={(_entry, action, onThisDevice) => {
          actions.push({ action, onThisDevice })
          activeCalls = []
          renderBoth()
        }}
        onGuideAgentCall={(_entry, text) => { guided.push(`phone:${text}`) }}
      />,
    )
    rootDesktop.render(
      <IncomingCallSurface
        entries={[]}
        agentCalls={activeCalls}
        device="desktop"
        compact={false}
        localKernelId={laptopId}
        pendingKeys={new Set()}
        now={fixedNow}
        onAnswer={() => {}}
        onAgentCallAction={(_entry, action, onThisDevice) => {
          actions.push({ action, onThisDevice })
          activeCalls = []
          renderBoth()
        }}
        onGuideAgentCall={(_entry, text) => { guided.push(`desktop:${text}`) }}
      />,
    )
  }

  await act(async () => renderBoth())
  const phoneScreen = hostPhone.querySelector<HTMLElement>("[data-agent-call-fullscreen='call-out-1']")
  assert.ok(phoneScreen, "phone shows full-screen overlay when agent places a call")
  assert.deepEqual(headingLines(phoneScreen), ["+49 170 5550101", "Assistant is calling"])
  assert.doesNotMatch(phoneScreen.textContent ?? "", /Personal phone/)
  assert.deepEqual(
    [...phoneScreen.querySelectorAll<HTMLButtonElement>("[data-incoming-call-actions] button")].map(button => [button.dataset.choiceId, button.getAttribute("aria-label") ?? button.textContent?.trim()]),
    [["take_over", "Take over"], ["hangup", "Hang up"]],
  )
  assert.deepEqual(
    [...phoneScreen.querySelectorAll<HTMLElement>("[data-action='phone-mute'], [data-action='phone-speaker'], .call-prompt-input, [data-choice-id]")].map(part => part.dataset.action ?? part.dataset.choiceId ?? "line"),
    ["phone-mute", "phone-speaker", "line", "take_over", "phone-hangup"],
    "the agent's part has the buttons in the order of the person's part (row 1802)",
  )
  assert.ok(phoneScreen.querySelector("[data-phone-call-prompt] [data-action='toggle-microphone']"), "phone agent-call screen includes prompt bar with mic")
  assert.ok(phoneScreen.querySelector(".contacts-avatar"))
  assert.ok(phoneScreen.querySelector(".phone-conversation-actions .icon-phone"))
  const phoneHangup = phoneScreen.querySelector<HTMLButtonElement>("[data-choice-id='hangup']")!
  assert.ok(phoneHangup.classList.contains("button-danger") && phoneHangup.dataset.solid === "true")

  const desktopCard = hostDesktop.querySelector<HTMLElement>("[data-agent-call-banner='call-out-1']")
  assert.ok(desktopCard)
  assert.equal(desktopCard.querySelectorAll("[data-interaction-id], .center-card").length, 0, "no synthetic notification")
  assert.equal(desktopCard.getAttribute("role"), "region")
  assert.deepEqual(headingLines(desktopCard), ["+49 170 5550101", "Assistant is calling", "Take over on Personal phone"])
  assert.deepEqual(
    [...desktopCard.querySelectorAll("[data-call-actions] button")].map(button => button.textContent?.trim()),
    ["Hang up"],
    "desktop banner offers Hang up only (Take over is phone-only)",
  )
  assert.ok(desktopCard.querySelector("[data-call-banner-guidance] [data-action='toggle-microphone']"), "desktop agent-call banner includes prompt line with mic")
  const desktopHangup = desktopCard.querySelector<HTMLButtonElement>("[data-choice-id='hangup']")!
  assert.ok(desktopHangup.classList.contains("button-danger") && desktopHangup.dataset.solid === "true", "desktop Hang up uses shared solid .button-danger")

  // The contact replaces the number and the live timer replaces the dialing line.
  activeCalls = [{
    ...dialingCall,
    call: { ...dialingCall.call, state: "active", answered_at_ms: baseMs, contact_name: "Anna" },
  }]
  await act(async () => renderBoth())
  assert.deepEqual(headingLines(hostPhone), ["Anna", "+49 170 5550101", "Assistant on call · 0:12"])
  assert.deepEqual(headingLines(hostDesktop), ["Anna", "Assistant on call · 0:12", "Take over on Personal phone"])

  // Typing guidance on desktop banner sends live guidance via onGuideAgentCall.
  const deskInput = hostDesktop.querySelector<HTMLInputElement>("[data-call-banner-guidance] input")!
  const setVal = Object.getOwnPropertyDescriptor(deskInput.ownerDocument.defaultView!.HTMLInputElement.prototype, "value")!.set!
  await act(async () => {
    setVal.call(deskInput, "say Thursday is fine")
    deskInput.dispatchEvent(new deskInput.ownerDocument.defaultView!.Event("input", { bubbles: true }))
  })
  await act(async () => {
    hostDesktop.querySelector<HTMLButtonElement>("[data-action='send-call-guidance']")!.click()
  })
  assert.deepEqual(guided, ["desktop:say Thursday is fine"])

  await act(async () => {
    hostDesktop.querySelector<HTMLButtonElement>("[data-agent-call-banner='call-out-1'] [data-choice-id='hangup']")!.click()
  })
  assert.deepEqual(actions, [{ action: "hangup", onThisDevice: false }])
  assert.ok(hostPhone.querySelector("[data-agent-call-fullscreen]") === null, "hanging up from desktop closes phone full-screen too")
  assert.ok(hostDesktop.querySelector("[data-agent-call-banner]") === null)
})

test("row 1038 CallAgentSettingsView configures provider, model, and account only on voice-capable phones with zero machine name", async t => {
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(() => { act(() => root.unmount()); host.remove() })

  const saved: unknown[] = []
  const baseModel: CallAgentSettingsModel = {
    loaded: true,
    voiceCapable: false,
    callAgent: null,
    availability: null,
    providers: [{ id: "claude", label: "Claude" }, { id: "codex", label: "Codex" }],
    modelsFor: provider =>
      provider === "claude"
        ? [{ id: "claude/claude-sonnet-5-5", label: "Claude Sonnet 5.5" }, { id: "claude/claude-opus-5-5", label: "Claude Opus 5.5" }]
        : [{ id: "codex/demo-model", label: "Demo" }],
    accountsFor: provider =>
      provider === "claude"
        ? [{ id: "acct-1", label: "Personal" }, { id: "acct-2", label: "Work" }]
        : [{ id: "acct-codex", label: "Default" }],
    busy: false,
    error: null,
    clearError: () => {},
    save: async next => { saved.push(next); return true },
  }

  // Non-phone machine: hidden.
  await act(async () => { root.render(<CallAgentSettingsView model={baseModel} />) })
  assert.ok(host.querySelector("[data-call-agent-settings]") === null)

  // Voice-capable phone: shows machine name as heading, hint directly under Call agent before controls, and Provider/Model/Account.
  await act(async () => {
    root.render(
      <CallAgentSettingsView
        machineName="Personal phone"
        model={{
          ...baseModel,
          voiceCapable: true,
          callAgent: { provider: "claude", model: "claude/claude-sonnet-5-5", account_id: "acct-1" },
          availability: { state: "unavailable", reason: "Unlock the phone Vault to use this account." },
        }}
      />,
    )
  })
  const section = host.querySelector<HTMLElement>("[data-call-agent-settings]")
  assert.ok(section)
  assert.equal(section.querySelector("[data-call-agent-machine-heading]")?.textContent, "Personal phone")
  assert.equal(section.querySelector("[data-call-agent-heading]")?.textContent, "Call agent")
  const hint = section.querySelector<HTMLElement>("[data-call-agent-hint]")!
  const provider = section.querySelector<HTMLButtonElement>("[data-call-agent-provider]")!
  assert.equal(hint.textContent, "Only this agent answers and places calls on this phone.")
  assert.ok(
    Boolean(hint.compareDocumentPosition(provider) & 4),
    "hint sits directly under Call agent, before the Provider/Model/Account controls",
  )
  assert.equal(section.querySelector("[data-call-agent-availability]")?.textContent, "Unlock the phone Vault to use this account.")
  assert.doesNotMatch(section.textContent ?? "", /OnePlus 6/i, "never shows hardware model")

  // Switching providers clears the previous account and waits for Save.
  await act(async () => provider.click())
  await act(async () => document.querySelector<HTMLButtonElement>('[aria-label="Provider choices"] [data-choice=codex]')!.click())
  assert.deepEqual(saved, [])
  assert.ok(section.querySelector("[data-action=setup-call-agent]") === null)
  await act(async () => section.querySelector<HTMLButtonElement>("[data-action=save-call-agent]")!.click())
  assert.deepEqual(saved, [{ provider: "codex", model: "codex/demo-model", account_id: null }])
})

const phoneCall = (call_id: string, phase: string, reason?: string) => ({
  call_id, direction: "incoming", number: "+491705550101", state: { phase, reason },
  handler: { kind: phase === "active" ? "person" : "none" }, started_at_ms: 1000,
})

function publishCalls(kernel: FakeKernel, calls: ReturnType<typeof phoneCall>[], lines: readonly unknown[] = [], status: Record<string, unknown> = {}) {
  const data = { event: "status", status: { modem: { state: "watching", modem_id: "0" }, ...status, open_calls: calls.map(call => ({ call, lines })) } }
  kernel.emit({ event: "kernel_resource_changed", resource: "calls", params: {}, revision: JSON.stringify(data), body: { snapshot: { data } } } as unknown as import("@chariox/terminal-domain").KernelEventRecord)
}

test("Answer and hang up leave the interrupted Room mounted on the ringing phone", async t => {
  const shell = await mount(t, { compact: true })
  const { kernel, doc } = shell
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1038 }))
  await shell.openRoom()
  const chat = await appears(() => doc.querySelector(".window-frame.focused .agent-pane"), "the Room is open")
  await act(async () => {
    kernel.kernelAccessInteractions = [incomingCallInteraction("live")]
    await kernel.pushResources()
  })
  await appears(() => doc.querySelector("[data-incoming-call-fullscreen] [data-choice-id=answer]"), "the call rings over the Room")
  await shell.click("[data-incoming-call-fullscreen] [data-choice-id=answer]")
  await act(async () => publishCalls(kernel, [phoneCall("live", "active")]))
  await appears(() => doc.querySelector("dialog[open] [data-phone-incall=live] [data-action=phone-hangup]"), "the answered call can be hung up")
  await act(async () => publishCalls(kernel, []))
  assert.ok(doc.querySelector("dialog[open]") === null)
  assert.ok(chat.isConnected && chat.closest(".window-frame.focused"))
})

test("Notification center shows kernel missed-call cards under Apps without polling Call.history and never a second ringing card", async t => {
  const { kernel, doc, click } = await mount(t)
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1041 }))
  await click("[data-dock-item=notifications]")
  await act(async () => {
    kernel.kernelAccessInteractions = [incomingCallInteraction("live")]
    await kernel.pushResources()
    publishCalls(kernel, [phoneCall("live", "ringing_in")])
  })
  await settle()
  assert.ok(doc.querySelector("[data-incoming-call-banner]"))
  assert.equal(doc.querySelectorAll("[data-interaction-id=call-ring-live]").length, 1)
  await act(async () => {
    kernel.kernelAccessInteractions = []
    kernel.notices = [{
      card_id: "phone:local:live",
      session_id: "",
      snoozed_until_ms: null,
      origin: {
        kind: "app",
        label: "Phone",
        app_id: "builtin:phone",
        app_name: "Phone",
        item_target: { kind: "open_phone", kernel_id: "kernel-1", call_id: "live" },
      },
      delivery: "banner_and_sound",
      body: {
        notice: {
          card_type: "missed_call_notice_origin_app",
          agent_id: "phone:live",
          agent_name: null,
          title: "Missed call from +491701234567",
          body: null,
          link: null,
          priority: "high",
          origin: "kernel",
          created_at_ms: 5_000,
          read: false,
          seen_at_ms: null,
          folded: 0,
          action: { kind: "open_phone", kernel_id: "kernel-1", call_id: "live", label: "Open missed call from +491701234567" },
        },
      },
    }]
    await kernel.pushResources()
    publishCalls(kernel, [])
  })
  await settle()
  assert.ok(doc.querySelector("[data-incoming-call-banner]") === null)
  assert.ok(doc.querySelector("[data-notification-center] [data-card-id='phone:local:live']"), "missed call arrives as a kernel PersonInbox App card")
  assert.equal(kernel.requests.filter(r => "Call" in r && (r.Call as { command?: { op?: string } }).command?.op === "history").length, 0, "center does not poll Call.history")
})

for (const compact of [true, false]) {
  test(`Agent call ${compact ? "screen" : "banner"} shows live speech during a delayed read without opening Phone`, async t => {
    const { kernel, doc } = await mount(t, { compact })
    await act(async () => kernel.setStatus({ state: "ready", protocol: 1038 }))
    const call = { ...phoneCall("sim-agent", "active"), number: "+12025550123", handler: { kind: "agent", instruction: "Ask about hours" } }
    const greeting = { seq: 1, speaker: "agent", text: "Hello", at_ms: 1100, final: true }
    const question = { ...greeting, seq: 2, speaker: "caller", text: "Are you open?" }
    const answer = { ...greeting, seq: 3, text: "Until six." }
    let reads = 0
    let finish!: () => void
    const waiting = new Promise<void>(resolve => { finish = resolve })
    const send = kernel.send.bind(kernel)
    kernel.send = async <T,>(request: KernelRequest): Promise<T> => {
      if (!("Call" in request)) return send<T>(request)
      assert.deepEqual(request.Call, { command: { op: "read", call_id: call.call_id, after_seq: 0 } })
      reads++
      await waiting
      return { Call: { result: { event: "call", call, lines: [greeting, question, { ...answer, speaker: "person_instruction", seq: 4, text: "Private guidance" }], next_seq: 4 } } } as T
    }
    const selector = compact ? "[data-agent-call-fullscreen]" : "[data-agent-call-banner]"
    const lines = () => [...doc.querySelectorAll(selector + " [data-call-transcript] > *")].map(el => el.textContent)
    await act(async () => publishCalls(kernel, [call], [question]))
    await settle()
    assert.ok(doc.querySelector(selector))
    assert.deepEqual(lines(), ["CallerAre you open?"])
    const speak = (line: typeof answer, call_id = call.call_id) =>
      kernel.emit({ event: "call_transcript", call_id, line } as import("@chariox/terminal-domain").KernelEventRecord)
    await act(async () => {
      speak({ ...answer, text: "Until", final: false })
      speak({ ...answer, seq: 4, text: "Other call" }, "sim-other")
    })
    assert.deepEqual(lines(), ["CallerAre you open?", "AgentUntil"])
    await act(async () => { speak(answer); finish() })
    await settle()
    assert.deepEqual(lines(), ["AgentHello", "CallerAre you open?", "AgentUntil six."])
    await act(async () => publishCalls(kernel, [call], [greeting, question, answer]))
    assert.equal(reads, 1)
    assert.equal(lines().length, 3)
    await act(async () => publishCalls(kernel, []))
    assert.ok(doc.querySelector(selector) === null)
  })
}

test("The person call banner follows the feed and controls the call without creating an interaction", async t => {
  const { kernel, doc, click } = await mount(t, { compact: false })
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1038 }))
  const call = { ...phoneCall("sim-person", "active"), number: "+12025550123", contact_name: "Alex", audio: { muted: false, speaker: false } }
  const commands: unknown[] = []
  const send = kernel.send.bind(kernel)
  kernel.send = async <T,>(request: KernelRequest): Promise<T> => {
    if (!("Call" in request)) return send<T>(request)
    const { command } = request.Call as { command: { op: string; muted: boolean; speaker: boolean } }
    if (command.op === "status") return { Call: { result: { event: "status", status: {
      modem: { state: "watching", modem_id: "0" }, open_calls: [{ call, lines: [] }],
    } } } } as T
    if (command.op === "history") return { Call: { result: { event: "history", calls: [] } } } as T
    if (command.op !== "read") commands.push(command)
    if (command.op === "set_audio_route") call.audio = { muted: command.muted, speaker: command.speaker }
    return { Call: { result: { event: "call", call, lines: [], next_seq: 0 } } } as T
  }
  await act(async () => publishCalls(kernel, [call]))
  await settle()
  const panel = doc.querySelector("[data-person-call-banner]")
  assert.ok(panel)
  assert.ok(panel.querySelector("[data-interaction-id], .center-card") === null)
  assert.match(panel.textContent ?? "", /Alex/)
  assert.match(panel.querySelector("[data-call-status-line]")?.textContent ?? "", /\d+:\d\d/)
  for (const action of ["mute", "speaker", "hangup"]) await click(`[data-person-call-banner] [data-action=phone-${action}]`)
  assert.deepEqual(commands, [
    { op: "set_audio_route", call_id: call.call_id, muted: true, speaker: false },
    { op: "set_audio_route", call_id: call.call_id, muted: true, speaker: true },
    { op: "hangup", call_id: call.call_id },
  ])
  await act(async () => publishCalls(kernel, []))
  assert.ok(doc.querySelector("[data-person-call-banner]") === null)
})

for (const compact of [true, false]) {
  test(`Only a registered handover adds a choice to a live call on ${compact ? "phone" : "desktop"}`, async t => {
    const { kernel, doc, click } = await mount(t, { compact })
    await act(async () => kernel.setStatus({ state: "ready", protocol: 1038 }))
    const call = { ...phoneCall("sim-handover", "active"), number: "+12025550123", handler: { kind: "agent", instruction: "Ask about hours" } }
    const send = kernel.send.bind(kernel)
    kernel.send = async <T,>(request: KernelRequest): Promise<T> => "Call" in request
      ? { Call: { result: { event: "call", call, lines: [], next_seq: 0 } } } as T : send<T>(request)
    await act(async () => publishCalls(kernel, [call]))
    await settle()
    const live = doc.querySelector(compact ? "[data-agent-call-fullscreen]" : "[data-agent-call-banner]")
    assert.ok(live)
    assert.ok(live.querySelector("[data-interaction-id]") === null)
    const id = "call-hand-over-" + call.call_id
    const message = "Take over the call? They need your confirmation."
    await act(async () => {
      kernel.kernelAccessInteractions = [{
        ...incomingCallInteraction("handover", call.number), id, card_type: "call_hand_over", message,
        choices: [{ id: "take_over", label: "Take over", style: "primary" }, { id: "decline", label: "Decline" }],
      }]
      await kernel.pushResources()
    })
    await settle()
    const card = live.querySelector(`[data-interaction-id="${id}"]`)
    assert.ok(card)
    assert.ok(card.textContent?.includes(message))
    assert.deepEqual([...card.querySelectorAll("button")].map(b => b.textContent), compact ? ["Take over", "Decline"] : ["Decline"])
    assert.equal(live.querySelectorAll("[data-choice-id=take_over]").length, compact ? 1 : 0)
    assert.ok(live.querySelector("[data-choice-id=hangup]"))
    const choice = compact ? "take_over" : "decline"
    await click(`[data-interaction-id="${id}"] [data-choice-id=${choice}]`)
    const answers = kernel.requests.filter(r => "RespondToInteraction" in r).map(r => r.RespondToInteraction)
    assert.deepEqual(answers, [{ session_id: "kernel-access", interaction_id: id, choice_id: choice, custom_reply: null }])
  })
}

test("row 1052 desktop incoming banner shows green Answer, agent-call banner shows Take over, and active remote-audio banner streams both ways", async t => {
  const hostDesktop = document.createElement("div")
  document.body.append(hostDesktop)
  const rootDesktop = createRoot(hostDesktop)
  t.after(() => {
    act(() => { rootDesktop.unmount() })
    hostDesktop.remove()
  })

  const phoneId = id("phone-1")
  const laptopId = id("laptop-1")
  const phoneKernel = {
    id: phoneId,
    name: "Personal phone",
    connectivity: { state: "connected", protocol: remoteCallAudioMinimumProtocolVersion },
  } as never
  const baseMs = Date.UTC(2026, 11, 12, 1, 15, 0)
  const fixedNow = () => baseMs + 14_000

  const incomingEntry = {
    key: "phone-1\u0000kernel-access\u0000call-ring-c52",
    kernel: phoneKernel,
    card: {
      cardId: "call-ring-c52",
      roomId: "kernel-access",
      snoozedUntilMs: null,
      origin: { kind: "app" as const, label: "Phone", appId: "builtin:phone", appName: "Phone", agentId: null, agentName: null, roomTitle: null, itemTarget: null },
      delivery: "banner_and_sound" as const,
      kind: "needs_you" as const,
      interaction: {
        id: "call-ring-c52",
        cardType: "incoming_call",
        agentId: null,
        shownInAgentId: null,
        askerName: null,
        kind: "choice" as const,
        level: "info" as const,
        title: "Anna",
        message: "+491705550101 is calling.",
        requestedAtMs: baseMs,
        choices: [
          { id: "answer", label: "Answer", style: "primary" as const, description: undefined, unlock: null, requiresPasskey: false },
          { id: "agent_answers", label: "Let agent answer", style: "secondary" as const, description: undefined, unlock: null, requiresPasskey: false },
          { id: "decline", label: "Decline", style: "danger" as const, description: undefined, unlock: null, requiresPasskey: false },
        ],
        customChoice: null,
      },
    },
    roomTitle: null,
    reconnecting: false,
    answerable: true,
    muted: false,
  }

  const agentCallEntry: ActiveAgentCallEntry = {
    key: "phone-1\u0000call\u0000call-agent-52",
    kernel: phoneKernel,
    agentName: "Assistant",
    call: {
      call_id: "call-agent-52",
      direction: "inbound",
      number: "+491705550101",
      contact_name: "Anna",
      state: "active",
      handler: { kind: "agent", instruction: "" },
      voice_mode: "duplex",
      muted: false,
      speaker: false,
      audio_owner: { kind: "agent" },
      started_at_ms: baseMs,
      answered_at_ms: baseMs + 2_000,
      missed: false,
    },
  }

  const remoteCallEntry: ActiveRemoteCallEntry = {
    key: "phone-1\u0000remote\u0000call-live-52",
    kernel: phoneKernel,
    streamId: "stream-52",
    call: {
      call_id: "call-live-52",
      direction: "inbound",
      number: "+491705550101",
      contact_name: "Anna",
      state: "active",
      handler: { kind: "person" },
      voice_mode: "none",
      muted: false,
      speaker: false,
      audio_owner: { kind: "remote", stream_id: "stream-52" },
      started_at_ms: baseMs,
      answered_at_ms: baseMs + 2_000,
      missed: false,
    },
  }

  // 1. Desktop incoming banner on 1040+ kernel shows green Answer + red Decline + Agent answers in one row.
  const answered: string[] = []
  await act(async () => {
    rootDesktop.render(
      <IncomingCallSurface
        entries={[incomingEntry]}
        device="desktop"
        compact={false}
        localKernelId={laptopId}
        pendingKeys={new Set()}
        onAnswer={(_e, choiceId) => answered.push(choiceId)}
        now={fixedNow}
      />,
    )
  })
  const answerBtn = hostDesktop.querySelector<HTMLButtonElement>("[data-incoming-call-banner='call-ring-c52'] [data-choice-id='answer']")
  const declineBtn = hostDesktop.querySelector<HTMLButtonElement>("[data-incoming-call-banner='call-ring-c52'] [data-choice-id='decline']")
  const agentBtn = hostDesktop.querySelector<HTMLButtonElement>("[data-incoming-call-banner='call-ring-c52'] [data-choice-id='agent_answers']")
  assert.ok(answerBtn?.classList.contains("button-success"), "desktop Answer uses shared green .button-success")
  assert.ok(declineBtn?.classList.contains("button-danger"), "desktop Decline uses shared red .button-danger")
  assert.ok(agentBtn, "desktop keeps Agent answers")
  await act(async () => { answerBtn!.click() })
  assert.deepEqual(answered, ["answer"])

  // 2. Desktop agent-call banner on 1040+ kernel offers Take over + red Hang up without phone-only hint.
  const agentActions: string[] = []
  await act(async () => {
    rootDesktop.render(
      <IncomingCallSurface
        entries={[]}
        agentCalls={[agentCallEntry]}
        device="desktop"
        compact={false}
        localKernelId={laptopId}
        pendingKeys={new Set()}
        onAnswer={() => {}}
        onAgentCallAction={(_e, action) => agentActions.push(action)}
        now={fixedNow}
      />,
    )
  })
  const takeOverBtn = hostDesktop.querySelector<HTMLButtonElement>("[data-agent-call-banner='call-agent-52'] [data-choice-id='take_over']")
  assert.ok(takeOverBtn, "desktop agent-call banner offers Take over when phone kernel supports Row 1052")
  assert.ok(hostDesktop.querySelector("[data-agent-call-takeover-hint]") === null, "phone-only takeover hint is hidden")
  await act(async () => { takeOverBtn!.click() })
  assert.deepEqual(agentActions, ["take_over"])

  // 3. Active remote-audio banner drives downlink playback, uplink PCM16LE, mute gating, and Switch to phone teardown.
  const sentRequests: KernelRequest[] = []
  let feedWatcher: FeedWatcher | null = null
  let feedStopped = false
  let downlinkStopped = false
  let uplinkStopped = false
  const playedFrames: Float32Array[] = []
  let emitMicChunk: ((samples: Float32Array, rate: number) => void) | null = null

  const driver: LiveAudioDriver = {
    startDownlink() {
      return {
        playFrame(samples) { playedFrames.push(samples) },
        stop() { downlinkStopped = true },
      }
    },
    async startUplink(onChunk) {
      emitMicChunk = onChunk
      return { stop() { uplinkStopped = true } }
    },
  }

  let cleared = false
  await act(async () => {
    rootDesktop.render(
      <IncomingCallSurface
        entries={[]}
        remoteCalls={[remoteCallEntry]}
        claimedRemoteCall={{ kernelId: phoneId, callId: "call-live-52", streamId: "stream-52" }}
        onClearClaimedRemoteCall={() => { cleared = true }}
        audioDriver={driver}
        navigator={{
          requestKernel: async (_k, request) => {
            sentRequests.push(request)
            return { Call: { result: { event: "audio_accepted", seq: 1 } } }
          },
          watchKernelFeed: (_k, feed, _params, watcher) => {
            assert.equal(feed, "call_audio")
            feedWatcher = watcher
            return () => { feedStopped = true }
          },
        }}
        device="desktop"
        compact={false}
        localKernelId={laptopId}
        pendingKeys={new Set()}
        onAnswer={() => {}}
        now={fixedNow}
      />,
    )
  })
  await settle()

  // Simulate exact OSS kernel_call_audio_feed.rs wire bodies: `ready` has IDs; `frame` has NO call_id/stream_id.
  await act(async () => {
    feedWatcher!.snapshot({ kind: "ready", call_id: "call-live-52", stream_id: "stream-52", sample_rate_hz: 16_000, channels: 1 }, "0")
    const pcm = float32ToPcm16LeBase64(new Float32Array(640).fill(0.25))
    feedWatcher!.snapshot({ kind: "frame", seq: 1, sample_rate_hz: 16_000, channels: 1, pcm_base64: pcm }, "1")
  })
  assert.equal(playedFrames.length, 1, "downlink PCM frame without body IDs reached audio output")
  assert.equal(playedFrames[0]!.length, 640)

  const remoteBanner = hostDesktop.querySelector("[data-remote-call-banner='call-live-52']")
  assert.ok(remoteBanner, "active remote-audio banner is rendered")
  assert.equal(remoteBanner.querySelector("[data-remote-call-timer]")?.textContent, "0:12")
  assert.equal(remoteBanner.querySelector("[data-remote-call-audio-note]")?.textContent, "Audio on this device")

  // Emit 40 ms of laptop mic audio -> sent via CallCommand::PushAudio.
  await act(async () => { emitMicChunk!(new Float32Array(640).fill(0.5), 16_000) })
  await settle()
  assert.equal(
    sentRequests.filter(req => "Call" in req && (req.Call as { command: { op: string } }).command.op === "push_audio").length,
    1,
    "unmuted uplink sends 40 ms PCM16LE frame",
  )

  // Mute -> sets route + suppresses uplink frames.
  const muteBtn = remoteBanner.querySelector<HTMLButtonElement>("[data-choice-id='mute']")!
  await act(async () => { muteBtn.click() })
  await settle()
  assert.equal(remoteBanner.querySelector("[data-remote-call-audio-note]")?.textContent, "Muted · audio on this device")
  await act(async () => { emitMicChunk!(new Float32Array(640).fill(0.5), 16_000) })
  await settle()
  assert.equal(
    sentRequests.filter(req => "Call" in req && (req.Call as { command: { op: string } }).command.op === "push_audio").length,
    1,
    "muted uplink sends zero additional PCM frames",
  )

  // Switch to phone -> tears down mic/speaker/feed and sends DetachAudio { hand_to_phone: true }.
  const switchBtn = remoteBanner.querySelector<HTMLButtonElement>("[data-choice-id='switch_to_phone']")!
  await act(async () => { switchBtn.click() })
  await settle()
  assert.equal(uplinkStopped, true, "mic track stopped on Switch to phone")
  assert.equal(downlinkStopped, true, "speaker AudioContext closed on Switch to phone")
  assert.equal(feedStopped, true, "call_audio feed unsubscribed on Switch to phone")
  assert.equal(cleared, true, "claimed remote call cleared on Switch to phone")
  const detachReq = sentRequests.find(req => "Call" in req && (req.Call as { command: { op: string } }).command.op === "detach_audio")
  assert.deepEqual(detachReq, { Call: { command: { op: "detach_audio", call_id: "call-live-52", stream_id: "stream-52", hand_to_phone: true } } })
})

test("Row 1268: deduplicates duplicate call_id entries so one call renders at most once per desktop client", async t => {
  const { kernel, doc } = await mount(t, { compact: false })
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1040 }))
  const call = { ...phoneCall("call-dup-1268", "active"), number: "+15550100199", contact_name: "Jordan", audio: { muted: false, speaker: false } }
  const send = kernel.send.bind(kernel)
  kernel.send = async <T,>(request: KernelRequest): Promise<T> => {
    if (!("Call" in request)) return send<T>(request)
    const { command } = request.Call as { command: { op: string } }
    if (command.op === "status") {
      return { Call: { result: { event: "status", status: { modem: { state: "watching", modem_id: "0" }, open_calls: [{ call, lines: [] }, { call, lines: [] }] } } } } as T
    }
    if (command.op === "history") return { Call: { result: { event: "history", calls: [] } } } as T
    return { Call: { result: { event: "call", call, lines: [], next_seq: 0 } } } as T
  }
  // Publish duplicate call_id entries in open_calls -> must still render strictly ONE banner.
  await act(async () => publishCalls(kernel, [call, { ...call }]))
  await settle()
  const banners = doc.querySelectorAll("[data-person-call-banner='call-dup-1268']")
  assert.equal(banners.length, 1, `expected strictly 1 banner for duplicate call_id, found ${banners.length}`)
})

test("row 1801: the call banner on another device hands over with the optional line, and says why when it cannot", async t => {
  const { kernel, doc, click } = await mount(t, { compact: false })
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1066 }))
  const call = { ...phoneCall("call-1801", "active"), number: "+15550100199", contact_name: "Taylor", audio: { muted: false, speaker: false } }
  const reason = "Your agent can’t take over: this call cuts the phone’s internet. On Wi-Fi it can."
  const agent = { provider: "claude", model: "demo-model", account_id: null }
  let state: unknown = "ready"
  let refuse = false
  const commands: unknown[] = []
  const send = kernel.send.bind(kernel)
  kernel.send = async <T,>(request: KernelRequest): Promise<T> => {
    if (!("Call" in request)) return send<T>(request)
    const { command } = request.Call as { command: { op: string } }
    if (command.op === "status") {
      return { Call: { result: { event: "status", status: { modem: { state: "watching", modem_id: "0" }, policy: { call_agent: agent }, call_agent: { ...agent, name: "Call agent", state }, open_calls: [{ call, lines: [] }] } } } } as T
    }
    if (command.op === "history") return { Call: { result: { event: "history", calls: [] } } } as T
    if (refuse && command.op === "hand_to_agent") throw new Error("Your agent is already on another call.")
    if (command.op !== "read") commands.push(command)
    return { Call: { result: { event: "call", call, lines: [], next_seq: 0 } } } as T
  }
  const publish = () => publishCalls(kernel, [call], [], { policy: { call_agent: agent }, call_agent: { ...agent, name: "Call agent", state } })
  await act(async () => publish())
  await settle()
  const banner = "[data-person-call-banner='call-1801']"
  const line = doc.querySelector<HTMLInputElement>(`${banner} [data-hand-over-instruction]`)!
  assert.ok(line)
  const setValue = Object.getOwnPropertyDescriptor(line.ownerDocument.defaultView!.HTMLInputElement.prototype, "value")!.set!
  await act(async () => {
    setValue.call(line, "Take a message")
    line.dispatchEvent(new line.ownerDocument.defaultView!.Event("input", { bubbles: true }))
  })
  refuse = true
  await click(`${banner} [data-action='phone-hand-to-agent']`)
  assert.equal(line.value, "Take a message", "a refusal keeps the words for the next press")
  refuse = false
  await click(`${banner} [data-action='phone-hand-to-agent']`)
  assert.equal(doc.querySelector<HTMLInputElement>(`${banner} [data-hand-over-instruction]`)?.value ?? "", "")
  assert.deepEqual(commands, [{ op: "hand_to_agent", call_id: "call-1801", instruction: "Take a message" }])

  state = { unavailable: { reason, remedy: "wifi" } }
  await act(async () => publish())
  await click(`${banner} [data-action='expand-call-banner']`)
  await settle()
  assert.equal(doc.querySelector(`${banner} [data-call-agent-why]`), null, "expanded banner starts quiet when unavailable")
  assert.equal(doc.querySelector<HTMLButtonElement>(`${banner} [data-action='phone-hand-to-agent']`)?.disabled, false)
  await click(`${banner} [data-action='phone-hand-to-agent']`)
  assert.equal(doc.querySelector(`${banner} [data-call-agent-why]`)?.textContent, "On Wi-Fi your agent can take over.")
  assert.deepEqual(commands, [{ op: "hand_to_agent", call_id: "call-1801", instruction: "Take a message" }], "pressing while unavailable sends no second hand_to_agent")
})

test("row 2241: compact call banner formats audio-route failure from refreshed status after resyncStatus", async t => {
  const { kernel, doc, click } = await mount(t, { compact: false })
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1040 }))
  const call = { ...phoneCall("call-resync-2241", "active"), number: "+358405550101", contact_name: "Ada", audio: { muted: false, speaker: false } }
  let refreshedAudio = { muted: false, speaker: true }
  const send = kernel.send.bind(kernel)
  kernel.send = async <T,>(request: KernelRequest): Promise<T> => {
    if (!("Call" in request)) return send<T>(request)
    const { command } = request.Call as { command: { op: string } }
    if (command.op === "status") {
      return { Call: { result: { event: "status", status: { modem: { state: "watching", modem_id: "0" }, open_calls: [{ call: { ...call, audio: refreshedAudio }, lines: [] }] } } } } as T
    }
    if (command.op === "history") return { Call: { result: { event: "history", calls: [] } } } as T
    if (command.op === "set_audio_route") {
      throw new Error("The phone could not confirm the microphone or speaker change. Try again.")
    }
    return { Call: { result: { event: "call", call, lines: [], next_seq: 0 } } } as T
  }
  await act(async () => publishCalls(kernel, [call]))
  await settle()
  const banner = "[data-person-call-banner='call-resync-2241']"
  await click(`${banner} [data-action='phone-speaker']`)
  await settle()
  assert.equal(
    doc.querySelector(`${banner} .person-call-banner-error`)?.textContent?.trim(),
    "Speaker didn’t switch. Still on.",
    "compact call banner uses refreshed speaker=true from resyncStatus rather than stale pre-click speaker=false",
  )
  refreshedAudio = { muted: true, speaker: true }
  await click(`${banner} [data-action='phone-mute']`)
  await settle()
  assert.equal(
    doc.querySelector(`${banner} .person-call-banner-error`)?.textContent?.trim(),
    "Microphone didn’t switch. Still muted.",
    "compact call banner uses refreshed muted=true from resyncStatus rather than stale pre-click muted=false",
  )
})

test("Row 1268: desktop active phone call renders compact banner with origin phone and expands to PhoneInCall only on click", async t => {
  const { kernel, doc, click } = await mount(t, { compact: false })
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1040 }))
  const call = { ...phoneCall("call-compact-1268", "active"), number: "+15550100199", contact_name: "Taylor", audio: { muted: false, speaker: false } }
  const commands: unknown[] = []
  const send = kernel.send.bind(kernel)
  kernel.send = async <T,>(request: KernelRequest): Promise<T> => {
    if (!("Call" in request)) return send<T>(request)
    const { command } = request.Call as { command: { op: string; muted?: boolean; speaker?: boolean } }
    if (command.op === "status") {
      return { Call: { result: { event: "status", status: { modem: { state: "watching", modem_id: "0" }, open_calls: [{ call, lines: [] }] } } } } as T
    }
    if (command.op === "history") return { Call: { result: { event: "history", calls: [] } } } as T
    if (command.op !== "read") commands.push(command)
    if (command.op === "set_audio_route") call.audio = { muted: Boolean(command.muted), speaker: Boolean(command.speaker) }
    return { Call: { result: { event: "call", call, lines: [], next_seq: 0 } } } as T
  }
  await act(async () => publishCalls(kernel, [call]))
  await settle()

  const banner = doc.querySelector<HTMLElement>("[data-person-call-banner='call-compact-1268']")
  assert.ok(banner, "desktop must show compact person call banner")
  assert.equal(banner.dataset.callBannerMode, "compact", "desktop call banner must start compact, not full-screen/large panel")
  assert.ok(banner.querySelector("[data-phone-incall]") === null, "full PhoneInCall must stay collapsed until clicked")
  const originEl = banner.querySelector("[data-call-origin]")
  assert.ok(originEl, "compact banner must show origin phone machine name")
  assert.ok((originEl.textContent ?? "").trim().length > 0, "origin label must name the phone kernel")
  assert.match(banner.querySelector("[data-call-status-line]")?.textContent ?? "", /\d+:\d\d/)

  // Compact Mute / Speaker work directly without expanding.
  await click("[data-person-call-banner='call-compact-1268'] [data-action='phone-mute']")
  await click("[data-person-call-banner='call-compact-1268'] [data-action='phone-speaker']")
  assert.deepEqual(commands, [
    { op: "set_audio_route", call_id: call.call_id, muted: true, speaker: false },
    { op: "set_audio_route", call_id: call.call_id, muted: true, speaker: true },
  ])

  // Clicking expand reveals full PhoneWindow/PhoneInCall (reusing keypad/transcript controls), and collapse returns to compact.
  await click("[data-person-call-banner='call-compact-1268'] [data-action='expand-call-banner']")
  const expandedBanner = doc.querySelector<HTMLElement>("[data-person-call-banner='call-compact-1268']")
  assert.ok(expandedBanner)
  assert.equal(expandedBanner.dataset.callBannerMode, "expanded")
  assert.ok(expandedBanner.querySelector("[data-phone-incall]"), "expanded banner must reuse full PhoneInCall")
  assert.ok(expandedBanner.querySelector("[data-action='phone-keypad']"), "expanded banner exposes Keypad from PhoneInCall")
  await click("[data-person-call-banner='call-compact-1268'] [data-action='collapse-call-banner']")
  const collapsedBanner = doc.querySelector<HTMLElement>("[data-person-call-banner='call-compact-1268']")
  assert.ok(collapsedBanner)
  assert.equal(collapsedBanner.dataset.callBannerMode, "compact")
  assert.ok(collapsedBanner.querySelector("[data-phone-incall]") === null)

  // Hang up from compact desktop banner ends the phone call.
  await click("[data-person-call-banner='call-compact-1268'] [data-action='phone-hangup']")
  assert.deepEqual(commands.at(-1), { op: "hangup", call_id: call.call_id })
})

test("Row 1268: on the phone itself active call remains full-screen CallScreen (not desktop compact banner)", async t => {
  const { kernel, doc } = await mount(t, { compact: true })
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1040 }))
  const call = { ...phoneCall("call-phone-1268", "active"), number: "+15550100199", contact_name: "Sam", audio: { muted: false, speaker: false } }
  const send = kernel.send.bind(kernel)
  kernel.send = async <T,>(request: KernelRequest): Promise<T> => {
    if (!("Call" in request)) return send<T>(request)
    const { command } = request.Call as { command: { op: string } }
    if (command.op === "status") {
      return { Call: { result: { event: "status", status: { modem: { state: "watching", modem_id: "0" }, open_calls: [{ call, lines: [] }] } } } } as T
    }
    if (command.op === "history") return { Call: { result: { event: "history", calls: [] } } } as T
    return { Call: { result: { event: "call", call, lines: [], next_seq: 0 } } } as T
  }
  await act(async () => publishCalls(kernel, [call]))
  await settle()
  assert.ok(doc.querySelector("dialog.call-layer [data-phone-incall='call-phone-1268']"), "phone itself must keep full-screen CallScreen")
  assert.equal(doc.querySelectorAll("[data-person-call-banner]").length, 0, "phone itself must not show desktop compact banner")
})

test("Row 1268: retains cached active person and agent calls across connected -> reconnecting -> connected and delivers queued control once", async t => {
  const { kernel, doc } = await mount(t, { compact: false })
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1040 }))
  const personCall = { ...phoneCall("call-reconn-person", "active"), number: "+15550100199", contact_name: "Alex", audio: { muted: false, speaker: false } }
  const agentCall = {
    ...phoneCall("call-reconn-agent", "active"),
    number: "+15550100188",
    contact_name: "Casey",
    handler: { kind: "agent" as const, instruction: "Answer politely" },
    audio: { muted: false, speaker: false },
  }
  const commands: unknown[] = []
  const send = kernel.send.bind(kernel)
  kernel.send = async <T,>(request: KernelRequest): Promise<T> => {
    if (!("Call" in request)) return send<T>(request)
    const { command } = request.Call as { command: { op: string; muted?: boolean; speaker?: boolean } }
    if (command.op === "status") {
      return {
        Call: {
          result: {
            event: "status",
            status: {
              modem: { state: "watching", modem_id: "0" },
              open_calls: [{ call: personCall, lines: [] }, { call: agentCall, lines: [] }],
            },
          },
        },
      } as T
    }
    if (command.op === "history") return { Call: { result: { event: "history", calls: [] } } } as T
    if (command.op === "set_audio_route") {
      commands.push(command)
      personCall.audio = { muted: Boolean(command.muted), speaker: Boolean(command.speaker) }
    }
    return { Call: { result: { event: "call", call: personCall, lines: [], next_seq: 0 } } } as T
  }
  await act(async () => publishCalls(kernel, [personCall, agentCall]))
  await settle()
  assert.equal(doc.querySelectorAll("[data-person-call-banner='call-reconn-person']").length, 1, "person call banner visible while connected")
  assert.equal(doc.querySelectorAll("[data-agent-call-banner='call-reconn-agent']").length, 1, "agent call banner visible while connected")

  // Transient reconnect must keep remembered calls visible AND controls actionable (waits for link).
  await act(async () => kernel.setStatus({ state: "reconnecting", reason: "network drop", networkOffline: true, attemptFailed: true }))
  await settle()
  assert.equal(doc.querySelectorAll("[data-person-call-banner='call-reconn-person']").length, 1, "person call banner must remain visible while reconnecting")
  assert.equal(doc.querySelectorAll("[data-agent-call-banner='call-reconn-agent']").length, 1, "agent call banner must remain visible while reconnecting")
  const muteBtn = doc.querySelector<HTMLButtonElement>("[data-person-call-banner='call-reconn-person'] [data-action='phone-mute']")
  assert.ok(muteBtn, "mute button must remain rendered while reconnecting")
  assert.equal(muteBtn.disabled, false, "mute button must stay enabled while reconnecting so action can queue")

  // Click Mute while reconnecting: must wait for the link (not sent into down link).
  await act(async () => { muteBtn.click() })
  await settle()
  assert.equal(commands.length, 0, "control action must wait for link rather than firing into down link")

  // Reconnecting back to ready delivers the queued control exactly once and keeps one banner per call.
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1040 }))
  await settle()
  assert.equal(doc.querySelectorAll("[data-person-call-banner='call-reconn-person']").length, 1, "person call banner still visible after reconnect")
  assert.equal(doc.querySelectorAll("[data-agent-call-banner='call-reconn-agent']").length, 1, "agent call banner still visible after reconnect")
  assert.deepEqual(commands, [{ op: "set_audio_route", call_id: "call-reconn-person", muted: true, speaker: false }])
})

test("Row 1268: compact banner waits out call_busy refusal and resyncs cleanly on moved-on refusal after reconnect", async t => {
  const { kernel, doc } = await mount(t, { compact: false })
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1040 }))
  const call = { ...phoneCall("call-refusal-1268", "active"), number: "+15550100199", contact_name: "Devon", audio: { muted: false, speaker: false } }
  let openCalls: ReturnType<typeof phoneCall>[] = [call]
  let muteAttempts = 0
  let hangupAttempts = 0
  let statusReadsAfterMove = 0
  const send = kernel.send.bind(kernel)
  kernel.send = async <T,>(request: KernelRequest): Promise<T> => {
    if (!("Call" in request)) return send<T>(request)
    const { command } = request.Call as { command: { op: string; muted?: boolean; speaker?: boolean } }
    if (command.op === "status") {
      if (hangupAttempts > 0) statusReadsAfterMove++
      return {
        Call: {
          result: {
            event: "status",
            status: { modem: { state: "watching", modem_id: "0" }, open_calls: openCalls.map(c => ({ call: c, lines: [] })) },
          },
        },
      } as T
    }
    if (command.op === "history") return { Call: { result: { event: "history", calls: [] } } } as T
    if (command.op === "set_audio_route") {
      muteAttempts++
      if (muteAttempts === 1) {
        throw Object.assign(new Error("The phone is busy with another call action."), { code: "call_busy" })
      }
      call.audio = { muted: Boolean(command.muted), speaker: Boolean(command.speaker) }
      return { Call: { result: { event: "call", call, lines: [], next_seq: 0 } } } as T
    }
    if (command.op === "hangup") {
      hangupAttempts++
      openCalls = []
      throw Object.assign(new Error("This call is no longer active."), { code: "call_not_active" })
    }
    return { Call: { result: { event: "call", call, lines: [], next_seq: 0 } } } as T
  }

  await act(async () => publishCalls(kernel, [call]))
  await settle()

  // 1) Busy refusal followed by success: waits out call_busy and succeeds without error alert.
  const muteBtn = doc.querySelector<HTMLButtonElement>("[data-person-call-banner='call-refusal-1268'] [data-action='phone-mute']")!
  await act(async () => { muteBtn.click() })
  await new Promise(resolve => setTimeout(resolve, 650))
  await settle()
  assert.equal(muteAttempts, 2, "must retry once after call_busy refusal")
  assert.ok(doc.querySelector("[data-person-call-banner='call-refusal-1268'] [role='alert']") === null, "no error alert after call_busy retry succeeds")

  // 2) Moved-on refusal after reconnect: click Hang up while reconnecting, reconnect to call_not_active -> resyncs with no sticky error.
  await act(async () => kernel.setStatus({ state: "reconnecting", reason: "network drop", networkOffline: true, attemptFailed: true }))
  await settle()
  const hangupBtn = doc.querySelector<HTMLButtonElement>("[data-person-call-banner='call-refusal-1268'] [data-action='phone-hangup']")!
  assert.equal(hangupBtn.disabled, false, "hangup must stay enabled while reconnecting")
  await act(async () => { hangupBtn.click() })
  await settle()
  assert.equal(hangupAttempts, 0, "hangup must wait for link while reconnecting")

  await act(async () => kernel.setStatus({ state: "ready", protocol: 1040 }))
  await settle()
  assert.equal(hangupAttempts, 1, "hangup delivered once after reconnect")
  assert.ok(statusReadsAfterMove >= 1, "moved-on refusal after reconnect must trigger status resync")
  assert.ok(doc.querySelector("[data-person-call-banner='call-refusal-1268'] [role='alert']") === null, "moved-on refusal must not show sticky error alert")
})

test("Row 1275: compact desktop call banner reserves shell strip and stays reachable above open dialogs", async t => {
  const { kernel, doc, click } = await mount(t, { compact: false })
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1040 }))
  const call = { ...phoneCall("call-dock-1275", "active"), number: "+15550100199", contact_name: "Riley", audio: { muted: false, speaker: false } }
  const send = kernel.send.bind(kernel)
  kernel.send = async <T,>(request: KernelRequest): Promise<T> => {
    if (!("Call" in request)) return send<T>(request)
    const { command } = request.Call as { command: { op: string } }
    if (command.op === "status") {
      return { Call: { result: { event: "status", status: { modem: { state: "watching", modem_id: "0" }, open_calls: [{ call, lines: [] }] } } } } as T
    }
    if (command.op === "history") return { Call: { result: { event: "history", calls: [] } } } as T
    return { Call: { result: { event: "call", call, lines: [], next_seq: 0 } } } as T
  }
  await act(async () => publishCalls(kernel, [call]))
  await settle()

  // Compact banner must reserve .shell > [data-person-call-dock] AND mount its controls in top-layer [data-person-call-dock-layer] (not [data-incoming-call-banners]).
  assert.ok(doc.querySelector(".shell > [data-person-call-dock]"), "compact call banner must reserve shell strip")
  const dockLayer = doc.querySelector<HTMLElement>("[data-person-call-dock-layer][popover='manual']")
  assert.ok(dockLayer, "compact call controls must live in a top-layer manual popover")
  assert.ok(dockLayer.querySelector("[data-person-call-banner='call-dock-1275'][data-call-banner-mode='compact']"), "compact banner lives inside docked top-layer popover")
  assert.ok(doc.querySelector("[data-incoming-call-banners] [data-person-call-banner='call-dock-1275']") === null, "compact banner must not float in CallBanners overlay")

  // Opening a modal dialog reparents the top-layer dock inside it so controls stay clickable (not inert).
  const modal = doc.createElement("dialog")
  const origMatches = modal.matches.bind(modal)
  modal.matches = (sel: string) => sel === ":modal" ? modal.hasAttribute("open") : origMatches(sel)
  doc.body.append(modal)
  await act(async () => { modal.setAttribute("open", "") })
  await settle()
  assert.ok(modal.contains(dockLayer), "docked top-layer call controls must reparent into an open modal dialog")
  await act(async () => { modal.removeAttribute("open"); modal.remove() })
  await settle()

  // Expanding moves the call panel to CallBanners overlay and releases the reserved strip.
  await click("[data-person-call-banner='call-dock-1275'] [data-action='expand-call-banner']")
  assert.ok(doc.querySelector(".shell > [data-person-call-dock]") === null, "reserved strip hides while call panel is expanded")
  assert.ok(doc.querySelector("[data-person-call-dock-layer]") === null, "docked top-layer unmounts while expanded")
  assert.ok(doc.querySelector("[data-incoming-call-banners] [data-person-call-banner='call-dock-1275'][data-call-banner-mode='expanded']"), "expanded panel overlays in CallBanners")

  // Collapsing returns the compact banner to the reserved strip + top-layer dock.
  await click("[data-person-call-banner='call-dock-1275'] [data-action='collapse-call-banner']")
  assert.ok(doc.querySelector(".shell > [data-person-call-dock]"), "collapsing restores reserved strip")
  assert.ok(doc.querySelector("[data-person-call-dock-layer] [data-person-call-banner='call-dock-1275'][data-call-banner-mode='compact']"), "collapsing restores compact banner in docked top-layer")
  assert.ok(doc.querySelector("[data-incoming-call-banners] [data-person-call-banner='call-dock-1275']") === null, "collapsed banner is no longer in CallBanners overlay")
})

test("Row 1275: docked top-layer call bar resyncs position when a shell notice is inserted and dismissed", async t => {
  const { kernel, doc } = await mount(t, { compact: false })
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1040 }))
  const call = { ...phoneCall("call-toast-1275", "active"), number: "+15550100199", contact_name: "Morgan", audio: { muted: false, speaker: false } }
  const send = kernel.send.bind(kernel)
  kernel.send = async <T,>(request: KernelRequest): Promise<T> => {
    if (!("Call" in request)) return send<T>(request)
    const { command } = request.Call as { command: { op: string } }
    if (command.op === "status") {
      return { Call: { result: { event: "status", status: { modem: { state: "watching", modem_id: "0" }, open_calls: [{ call, lines: [] }] } } } } as T
    }
    if (command.op === "history") return { Call: { result: { event: "history", calls: [] } } } as T
    return { Call: { result: { event: "call", call, lines: [], next_seq: 0 } } } as T
  }
  await act(async () => publishCalls(kernel, [call]))
  await settle()

  const shell = doc.querySelector<HTMLElement>(".shell")!
  const spacer = doc.querySelector<HTMLElement>(".shell > [data-person-call-dock]")!
  const dockLayer = doc.querySelector<HTMLElement>("[data-person-call-dock-layer]")!
  // Simulate unchanged viewport + unchanged spacer dimensions while a .toast row shifts spacer top from 34px -> 74px -> 34px.
  spacer.getBoundingClientRect = () => {
    const top = shell.querySelector(":scope > .toast") ? 74 : 34
    return { x: 64, y: top, top, left: 64, width: 1376, height: 40, right: 1440, bottom: top + 40, toJSON() { return this } }
  }

  const toast = doc.createElement("div")
  toast.className = "toast"
  toast.textContent = "Download saved"
  await act(async () => { shell.append(toast) })
  await settle()
  assert.equal(dockLayer.style.top, "74px", "inserting a .toast notice must shift the top-layer dock down to its reserved strip")

  await act(async () => { toast.remove() })
  await settle()
  assert.equal(dockLayer.style.top, "34px", "dismissing a .toast notice must shift the top-layer dock back up to its reserved strip")
})

test("full-screen call screen and compact call banners clear the kiosk status bar safe area", async t => {
  const host = document.createElement("div")
  host.className = "terminal-os"
  document.body.append(host)
  const root = createRoot(host)
  t.after(() => { root.unmount(); host.remove() })
  const phoneId = id("phone-safe-area")
  const phoneKernel = {
    id: phoneId,
    name: "Personal phone",
    connectivity: { state: "connected", protocol: 1040 },
  } as never
  const entry = {
    key: "phone-safe-area\u0000kernel-access\u0000call-ring-safe",
    kernel: phoneKernel,
    card: {
      cardId: "call-ring-safe",
      roomId: "kernel-access",
      snoozedUntilMs: null,
      origin: { kind: "app" as const, label: "Phone", appId: "builtin:phone", appName: "Phone", agentId: null, agentName: null, roomTitle: null, itemTarget: null },
      delivery: "banner_and_sound" as const,
      kind: "needs_you" as const,
      interaction: {
        id: "call-ring-safe",
        cardType: "incoming_call",
        agentId: null,
        shownInAgentId: null,
        askerName: null,
        kind: "choice" as const,
        level: "info" as const,
        title: "Anna",
        message: "+491705550101 is calling.",
        requestedAtMs: Date.now(),
        choices: [
          { id: "answer", label: "Answer", style: "primary" as const, description: undefined, unlock: null, requiresPasskey: false },
          { id: "decline", label: "Decline", style: "danger" as const, description: undefined, unlock: null, requiresPasskey: false },
        ],
        customChoice: null,
      },
    },
    roomTitle: null,
    reconnecting: false,
    answerable: true,
    muted: false,
  }
  await act(async () => {
    root.render(
      <IncomingCallSurface
        entries={[entry]}
        device="phone"
        compact
        localKernelId={phoneId}
        pendingKeys={new Set()}
        onAnswer={() => {}}
      />,
    )
  })
  const css = [...document.querySelectorAll("style")].map(el => el.textContent ?? "").join("\n")
  const screenRule = css.match(/\.terminal-os dialog\.call-layer\.incoming-call-screen\[open\] \{([^}]*)\}/)?.[1] ?? ""
  const compactBannerRule = css.match(/@media \(max-width: 700px\) \{[^}]*\.terminal-os \.center-view\.incoming-call-banners \{([^}]*)\}/)?.[1] ?? ""
  assert.match(screenRule, /padding: calc\(var\(--density-gap\) \* 2 \+ env\(safe-area-inset-top, 0px\)\)/, "full-screen call screen clears safe-area-inset-top without double-counting --phone-status-height")
  assert.doesNotMatch(screenRule, /--phone-status-height/, "full-screen call screen relies on phone-shell-styles.ts dialog margin-top for kiosk status bar")
  assert.match(compactBannerRule, /top: calc\(max\(var\(--system-row-h, 0px\), env\(safe-area-inset-top, 0px\)\) \+ var\(--density-gap\)\);/, "compact call banners clear top chrome and safe-area-inset-top without double-counting --phone-status-height")
  assert.doesNotMatch(compactBannerRule, /--phone-status-height/, "compact call banners rely on phone-shell-styles.ts popover margin-top for kiosk status bar")
})

test("row 1406 full-screen agent call on phone offers Speaker and Mute over set_audio_route", async t => {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(() => {
    act(() => root.unmount())
    host.remove()
  })

  const phoneId = id("oneplus-1406")
  const phoneKernel = {
    id: phoneId,
    name: "mobian",
    shared: false,
    connectivity: { state: "connected" },
    availability: { listed: true },
  } as unknown as OutlineKernel

  const makeCall = (overrides: Partial<CallSnapshot> = {}): CallSnapshot => ({
    call_id: "call-agent-1406",
    direction: "outbound",
    number: "+491705550101",
    contact_name: "Anna",
    state: "dialing",
    handler: { kind: "agent", instruction: "Confirm appointment" },
    voice_mode: "duplex",
    started_at_ms: Date.UTC(2026, 11, 18, 9, 0),
    muted: false,
    speaker: false,
    missed: false,
    ...overrides,
  })

  const wireCall = (call: CallSnapshot) => ({
    call_id: call.call_id,
    direction: call.direction,
    number: call.number,
    contact_name: call.contact_name,
    state: call.state,
    handler: call.handler,
    voice_mode: call.voice_mode,
    started_at_ms: call.started_at_ms,
    answered_at_ms: call.answered_at_ms,
    audio: { muted: call.muted, speaker: call.speaker },
    missed: call.missed,
  })

  let emitStatus: ((status: PhoneStatus) => void) | null = null
  const sent: KernelRequest[] = []
  let nextReply: ((request: KernelRequest) => Promise<unknown>) | null = null

  const nav = {
    watchKernelResource: (_kernelId: unknown, _resource: unknown, _params: unknown, _opts: unknown, onValue: (value: PhoneStatus) => void) => {
      emitStatus = onValue
      return () => { emitStatus = null }
    },
    requestKernel: async (_kernelId: unknown, request: KernelRequest) => {
      sent.push(request)
      if (nextReply) return nextReply(request)
      throw new Error("unexpected request")
    },
  } as unknown as Navigator

  function Harness() {
    const active = useActiveAgentCalls(nav, [phoneKernel], [])
    return (
      <IncomingCallSurface
        entries={[]}
        agentCalls={active.entries}
        pendingAgentCallKeys={active.pending}
        device="phone"
        compact
        localKernelId={phoneId}
        pendingKeys={new Set()}
        onAnswer={() => {}}
        onAgentCallAction={(entry, action) => { void active.run(entry, action) }}
        onAgentCallAudioRoute={(entry, muted, speaker) => { void active.setAudioRoute(entry, muted, speaker) }}
      />
    )
  }

  // Render without any outer ActionNoticeProvider, matching TerminalOs (which calls useActiveAgentCalls above ActionNoticeProvider).
  await act(async () => {
    root.render(<Harness />)
  })

  const pushStatus = async (openCall: CallSnapshot) => {
    await act(async () => {
      emitStatus?.({
        voice_capable: true,
        policy: { inbound: "ring", voicemail_greeting: null, call_agent: null },
        call_agent: { provider: "openai", model: "demo-model", account_id: null, name: "Assistant", availability: { state: "ready" } },
        open_calls: [openCall],
        missed_count: 0,
      })
    })
  }

  // 1. Dialing & ringing_out agent calls: Mute and Speaker are immediately actionable (matching kernel Dialing | RingingOut | Active audio routing).
  const dialingCall = makeCall({ state: "dialing" })
  await pushStatus(dialingCall)
  const screen = host.querySelector<HTMLElement>("[data-agent-call-fullscreen='call-agent-1406']")
  assert.ok(screen, "phone shows full-screen agent call dialog")
  const muteBtn = screen.querySelector<HTMLButtonElement>("[data-action='phone-mute']")
  const speakerBtn = screen.querySelector<HTMLButtonElement>("[data-action='phone-speaker']")
  const hangupBtn = screen.querySelector<HTMLButtonElement>("[data-choice-id='hangup']")
  assert.ok(muteBtn, "full-screen agent call screen includes Mute button")
  assert.ok(speakerBtn, "full-screen agent call screen includes Speaker button")
  assert.ok(hangupBtn, "full-screen agent call screen includes Hang up button")
  assert.equal(muteBtn.disabled, false, "Mute is enabled while call is dialing")
  assert.equal(speakerBtn.disabled, false, "Speaker is enabled while call is dialing")
  assert.equal(muteBtn.getAttribute("aria-pressed"), "false")
  assert.equal(speakerBtn.getAttribute("aria-pressed"), "false")

  const dialingSpeakerOn = { ...dialingCall, speaker: true }
  nextReply = async () => ({ Call: { result: { event: "call", call: wireCall(dialingSpeakerOn), lines: [], next_seq: 0 } } })
  await act(async () => { speakerBtn.click() })
  assert.deepEqual(sent.shift(), {
    Call: { command: { op: "set_audio_route", call_id: "call-agent-1406", muted: false, speaker: true } },
  })
  assert.equal(speakerBtn.getAttribute("aria-pressed"), "true", "Speaker reflects confirmed speaker: true during dialing")

  const ringingOutCall = makeCall({ state: "ringing_out", speaker: true })
  await pushStatus(ringingOutCall)
  assert.equal(muteBtn.disabled, false, "Mute stays enabled during ringing_out")
  assert.equal(speakerBtn.disabled, false, "Speaker stays enabled during ringing_out")
  assert.equal(speakerBtn.getAttribute("aria-pressed"), "true", "Speaker stays active during ringing_out")

  const ringingOutSpeakerOff = { ...ringingOutCall, speaker: false }
  nextReply = async () => ({ Call: { result: { event: "call", call: wireCall(ringingOutSpeakerOff), lines: [], next_seq: 0 } } })
  await act(async () => { speakerBtn.click() })
  assert.deepEqual(sent.shift(), {
    Call: { command: { op: "set_audio_route", call_id: "call-agent-1406", muted: false, speaker: false } },
  })
  assert.equal(speakerBtn.getAttribute("aria-pressed"), "false", "Speaker toggles cleanly during ringing_out")

  // 2. Active agent call: Speaker sends set_audio_route, disables only audio controls while in flight (Hang up stays enabled), and flips aria-pressed.
  const activeCall = makeCall({ state: "active", answered_at_ms: Date.UTC(2026, 11, 18, 9, 0, 5) })
  await pushStatus(activeCall)
  assert.equal(muteBtn.disabled, false, "Mute stays enabled once agent call is active")
  assert.equal(speakerBtn.disabled, false, "Speaker stays enabled once agent call is active")

  let resolveSpeaker!: (value: unknown) => void
  nextReply = () => new Promise(resolve => { resolveSpeaker = resolve })
  await act(async () => { speakerBtn.click() })
  assert.equal(speakerBtn.disabled, true, "Speaker is disabled while switch is in flight")
  assert.equal(speakerBtn.getAttribute("aria-busy"), "true", "Speaker exposes aria-busy while switch is in flight")
  assert.equal(muteBtn.disabled, true, "Mute is disabled while switch is in flight")
  assert.equal(muteBtn.getAttribute("aria-busy"), null, "Mute does not expose aria-busy while Speaker waits")
  assert.equal(hangupBtn.disabled, false, "Hang up remains actionable while switching audio route")
  assert.deepEqual(sent[0], {
    Call: { command: { op: "set_audio_route", call_id: "call-agent-1406", muted: false, speaker: true } },
  })

  const speakerOn = { ...activeCall, speaker: true }
  await act(async () => {
    resolveSpeaker({ Call: { result: { event: "call", call: wireCall(speakerOn), lines: [], next_seq: 0 } } })
  })
  assert.equal(speakerBtn.disabled, false)
  assert.equal(speakerBtn.getAttribute("aria-busy"), null, "Speaker clears aria-busy after reply")
  assert.equal(speakerBtn.getAttribute("aria-pressed"), "true", "Speaker reflects confirmed speaker: true immediately")
  assert.equal(muteBtn.getAttribute("aria-pressed"), "false")

  // 2b. Take over in flight keeps Hang up enabled and NOT busy; clicking Hang up sends hangup at once and ignores a 2nd press.
  const takeOverBtn = screen.querySelector<HTMLButtonElement>("[data-choice-id='take_over']")!
  let resolveTakeOver!: (value: unknown) => void
  nextReply = () => new Promise(resolve => { resolveTakeOver = resolve })
  await act(async () => { takeOverBtn.click() })
  assert.deepEqual(sent.pop(), { Call: { command: { op: "take_over", call_id: "call-agent-1406" } } })
  assert.equal(hangupBtn.disabled, false, "Hang up stays enabled while Take over is in flight")
  assert.equal(hangupBtn.getAttribute("aria-busy"), null, "Take over in flight must not spin Hang up")

  let resolveHangupAction!: (value: unknown) => void
  nextReply = () => new Promise(resolve => { resolveHangupAction = resolve })
  await act(async () => { hangupBtn.click() })
  assert.deepEqual(sent.pop(), { Call: { command: { op: "hangup", call_id: "call-agent-1406" } } })
  assert.equal(hangupBtn.disabled, true, "Hang up disables while its own request is in flight")
  assert.equal(hangupBtn.getAttribute("aria-busy"), "true", "Hang up sets aria-busy when Hang up itself is in flight")
  await act(async () => { hangupBtn.click() })
  assert.equal(sent.length, 1, "second Hang up press while Hang up runs does nothing")
  await act(async () => {
    resolveHangupAction({ Call: { result: { event: "call", call: wireCall(speakerOn), lines: [], next_seq: 0 } } })
    resolveTakeOver({ Call: { result: { event: "call", call: wireCall(speakerOn), lines: [], next_seq: 0 } } })
  })
  assert.equal(hangupBtn.disabled, false)
  assert.equal(hangupBtn.getAttribute("aria-busy"), null, "Hang up clears aria-busy after reply")

  // 3. Clicking Mute preserves speaker: true and the label says the agent is muted.
  const mutedAndSpeaker = { ...speakerOn, muted: true }
  nextReply = async () => ({ Call: { result: { event: "call", call: wireCall(mutedAndSpeaker), lines: [], next_seq: 0 } } })
  await act(async () => { muteBtn.click() })
  assert.deepEqual(sent[1], {
    Call: { command: { op: "set_audio_route", call_id: "call-agent-1406", muted: true, speaker: true } },
  })
  assert.equal(muteBtn.getAttribute("aria-pressed"), "true")
  assert.equal(muteBtn.textContent?.trim(), "Agent muted")
  assert.equal(speakerBtn.getAttribute("aria-pressed"), "true")

  // 4. Kernel refusal renders inline inside the modal CallScreen (no outer ActionNoticeProvider) and preserves confirmed state.
  nextReply = async () => { throw new Error("The phone could not confirm the microphone or speaker change.") }
  await act(async () => { speakerBtn.click() })
  const audioErrorNote = screen.querySelector<HTMLElement>("[data-call-audio-error]")
  assert.ok(audioErrorNote, "kernel refusal renders inline inside the full-screen agent call dialog")
  assert.equal(audioErrorNote.getAttribute("role"), "status")
  assert.match(audioErrorNote.textContent ?? "", /Couldn’t change call audio/)
  assert.equal(speakerBtn.disabled, false)
  assert.equal(speakerBtn.getAttribute("aria-pressed"), "true", "confirmed state is preserved after refusal")

  // Next successful audio change clears the inline error inside CallScreen.
  const speakerOff = { ...mutedAndSpeaker, speaker: false }
  nextReply = async () => ({ Call: { result: { event: "call", call: wireCall(speakerOff), lines: [], next_seq: 0 } } })
  await act(async () => { speakerBtn.click() })
  assert.ok(!screen.querySelector("[data-call-audio-error]"), "inline error clears after a successful audio change")
  assert.equal(speakerBtn.getAttribute("aria-pressed"), "false")

  // Refusal also clears when switching to another call (e.g. auto-answer / message_taker), and auto-clears after 5 s.
  t.mock.timers.enable({ apis: ["setTimeout"] })
  try {
    nextReply = async () => { throw new Error("The phone could not confirm the microphone or speaker change.") }
    await act(async () => { speakerBtn.click() })
    assert.ok(screen.querySelector("[data-call-audio-error]"), "inline error shown right after refusal")
    await act(async () => { t.mock.timers.tick(4_900) })
    assert.ok(screen.querySelector("[data-call-audio-error]"), "inline error still visible just before 5 s")
    await act(async () => { t.mock.timers.tick(100) })
    assert.equal(screen.querySelector("[data-call-audio-error]"), null, "inline audio error gone after 5 s")
  } finally {
    t.mock.timers.reset()
  }

  // Trigger once more to verify call switch also clears it immediately.
  nextReply = async () => { throw new Error("The phone could not confirm the microphone or speaker change.") }
  await act(async () => { speakerBtn.click() })
  assert.ok(screen.querySelector("[data-call-audio-error]"), "inline error shown before call switch")

  // 5. Auto-answer (message_taker) active calls also allow Speaker toggle with no carried-over error.
  const takerCall = makeCall({
    call_id: "call-taker-1406",
    state: "active",
    handler: { kind: "message_taker" },
    answered_at_ms: Date.UTC(2026, 11, 18, 9, 1),
    muted: false,
    speaker: false,
  })
  await pushStatus(takerCall)
  const takerScreen = host.querySelector<HTMLElement>("[data-agent-call-fullscreen='call-taker-1406']")
  assert.ok(takerScreen, "message_taker full-screen dialog renders")
  assert.ok(!takerScreen.querySelector("[data-call-audio-error]"), "previous call audio error does not leak to new call")
  const takerSpeaker = takerScreen.querySelector<HTMLButtonElement>("[data-action='phone-speaker']")
  assert.ok(takerSpeaker, "message_taker full-screen call also includes Speaker")
  assert.equal(takerSpeaker.disabled, false)
  nextReply = async () => ({ Call: { result: { event: "call", call: wireCall({ ...takerCall, speaker: true }), lines: [], next_seq: 0 } } })
  await act(async () => { takerSpeaker.click() })
  assert.deepEqual(sent.at(-1), {
    Call: { command: { op: "set_audio_route", call_id: "call-taker-1406", muted: false, speaker: true } },
  })
  assert.equal(takerSpeaker.getAttribute("aria-pressed"), "true")
})

test("Row 1248: IncomingCallSurface guidance dictation matches c#1664 r4 (no phone OSK popup, live waveform, X cancel-restore, flush on Send, glass error banner)", async t => {
  const hostPhone = document.createElement("div")
  document.body.appendChild(hostPhone)
  const rootPhone = createRoot(hostPhone)
  t.after(() => { act(() => rootPhone.unmount()); hostPhone.remove() })

  const phoneId = id("k-phone-1248")
  const phoneKernel = {
    id: phoneId,
    name: "Personal phone",
    connectivity: { state: "connected", protocol: remoteCallAudioMinimumProtocolVersion },
  } as never
  const activeCall: ActiveAgentCallEntry = {
    key: "k-phone-1248\u0000call\u0000call-1248",
    kernel: phoneKernel,
    agentName: "Assistant",
    call: {
      call_id: "call-1248",
      direction: "outbound",
      number: "+491705550101",
      contact_name: "Anna",
      state: "active",
      handler: { kind: "agent", instruction: "" },
      voice_mode: "duplex",
      muted: false,
      speaker: false,
      audio_owner: { kind: "agent" },
      started_at_ms: 1_700_000_000_000,
      answered_at_ms: 1_700_000_005_000,
      missed: false,
    },
  }

  let onPcmCb: ((pcm: Uint8Array) => void) | null = null
  let onLevelCb: ((level: number) => void) | null = null
  let listening = false
  let partialText = "ask about Thursday"
  let finalText = "ask about Thursday at four"
  let recorderFail: "denied" | null = null
  const recorder = {
    async begin(onPcm?: (pcm: Uint8Array) => void, onLevel?: (level: number) => void, events?: { onAudioPiece?: () => void }) {
      if (recorderFail) {
        const { DictationRecorderError } = await import("@chariox/terminal-domain")
        throw new DictationRecorderError(recorderFail)
      }
      listening = true
      onPcmCb = onPcm ?? null
      onLevelCb = onLevel ?? null
      events?.onAudioPiece?.()
      return {
        async stop() { listening = false; onPcmCb = null; onLevelCb = null; return new Uint8Array(16_000 * 2).fill(5) },
        abort() { listening = false; onPcmCb = null; onLevelCb = null },
      }
    },
    async beginLive(onPcm: (pcm: Uint8Array) => void, onLevel?: (level: number) => void, events?: { onAudioPiece?: () => void }) {
      if (recorderFail) {
        const { DictationRecorderError } = await import("@chariox/terminal-domain")
        throw new DictationRecorderError(recorderFail)
      }
      listening = true
      onPcmCb = onPcm
      onLevelCb = onLevel ?? null
      events?.onAudioPiece?.()
      return {
        async stop() { listening = false; onPcmCb = null; onLevelCb = null },
        abort() { listening = false; onPcmCb = null; onLevelCb = null },
      }
    },
  }

  const fakeNavigator = {
    dictation: {
      status: async () => ({
        configured: true,
        service: "local" as const,
        localSupported: true,
        model: { state: "ready" as const },
        keyState: "none" as const,
      }),
      transcribe: async () => finalText,
      setService: async () => ({}),
      downloadModel: async () => ({}),
      setKey: async () => ({}),
    },
    openViewLink: () => ({
      status: () => ({ state: "ready" as const }),
      send: async (request: Record<string, unknown>) => {
        const cmd = (request.Dictation as { command?: { op?: string } } | undefined)?.command
        if (cmd?.op === "status") return { Dictation: { result: { event: "status", configured: true, service: "local", model_ready: true } } }
        if (cmd?.op === "append_audio") return { Dictation: { result: { event: "audio_accepted" } } }
        if (cmd?.op === "transcribe_partial") return { Dictation: { result: { event: "partial_transcript", text: partialText } } }
        if (cmd?.op === "transcribe") return { Dictation: { result: { event: "transcript", text: finalText } } }
        return {}
      },
      async close() {},
    }),
  }

  const guided: string[] = []
  await act(async () => {
    rootPhone.render(
      <IncomingCallSurface
        entries={[]}
        agentCalls={[activeCall]}
        device="phone"
        compact
        localKernelId={phoneId}
        pendingKeys={new Set()}
        navigator={fakeNavigator as never}
        dictationRecorder={recorder}
        onAnswer={() => {}}
        onGuideAgentCall={(_e, text) => { guided.push(text) }}
        now={() => 1_700_000_017_000}
      />,
    )
  })

  const guidanceInput = hostPhone.querySelector<HTMLInputElement>("[data-phone-call-prompt] input")!
  assert.ok(guidanceInput.hasAttribute("data-dictation-own"), "call guidance input opts out of duplicate PhoneFieldDictation pill")

  // Seed existing guidance text and focus it; tapping mic on phone MUST blur it (no OSK popup).
  const setVal = Object.getOwnPropertyDescriptor(guidanceInput.ownerDocument.defaultView!.HTMLInputElement.prototype, "value")!.set!
  await act(async () => {
    guidanceInput.focus()
    setVal.call(guidanceInput, "Tell Anna")
    guidanceInput.dispatchEvent(new guidanceInput.ownerDocument.defaultView!.Event("input", { bubbles: true }))
  })
  assert.ok(document.activeElement === guidanceInput)

  await act(async () => {
    hostPhone.querySelector<HTMLButtonElement>("[data-phone-call-prompt] [data-action='toggle-microphone']")!.click()
  })
  await settle()
  await appears(() => hostPhone.querySelector("[data-phone-call-prompt] [data-dictation-waveform='listening']"), "phone call prompt shows neutral waveform while listening")
  assert.ok(document.activeElement !== guidanceInput, "tapping call dictation mic on phone must blur input (no OSK popup)")
  assert.ok(hostPhone.querySelector("[data-phone-call-prompt] [data-action='cancel-call-dictation']"), "phone call prompt shows X cancel button while listening")
  assert.equal(
    hostPhone.querySelector("[data-phone-call-prompt] [data-action='toggle-microphone']")?.getAttribute("data-dictation-phase"),
    "listening",
  )

  // Stream audio frame -> partial appends live; tapping X cancels mic and restores exact pre-dictation text.
  await act(async () => {
    onLevelCb?.(0.6)
    onPcmCb?.(new Uint8Array(16_000).fill(9))
  })
  await appears(() => guidanceInput.value === "Tell Anna" ? null : guidanceInput, "the live text follows what was typed")
  assert.equal(guidanceInput.value, "Tell Anna ask about Thursday")

  await act(async () => {
    hostPhone.querySelector<HTMLButtonElement>("[data-phone-call-prompt] [data-action='cancel-call-dictation']")!.click()
  })
  await settle()
  assert.equal(listening, false, "X cancel stops call dictation mic")
  assert.equal(guidanceInput.value, "Tell Anna", "X cancel restores exact pre-dictation call guidance text")
  assert.ok(!hostPhone.querySelector("[data-phone-call-prompt] [data-dictation-waveform]"))

  // Start dictating again and hit Send while still listening -> flushes final transcript instead of dropping buffered speech.
  await act(async () => {
    hostPhone.querySelector<HTMLButtonElement>("[data-phone-call-prompt] [data-action='toggle-microphone']")!.click()
  })
  await settle()
  await appears(() => hostPhone.querySelector("[data-phone-call-prompt] [data-dictation-waveform='listening']"), "the second dictation listens")
  await act(async () => {
    onPcmCb?.(new Uint8Array(16_000).fill(9))
  })
  await settle()
  await act(async () => {
    hostPhone.querySelector<HTMLButtonElement>("[data-phone-call-prompt] [data-action='send-call-guidance']")!.click()
  })
  await appears(() => guided.length > 0 ? guided : null, "Send while dictating submits the guidance")
  await settle()
  assert.deepEqual(guided, ["Tell Anna ask about Thursday at four"], "Send while dictating flushes buffered trailing speech before submitting")
  assert.equal(listening, false)

  // Permission-denied error renders in shared glass DictationBanner with dismiss button.
  recorderFail = "denied"
  await act(async () => {
    hostPhone.querySelector<HTMLButtonElement>("[data-phone-call-prompt] [data-action='toggle-microphone']")!.click()
  })
  await settle()
  const problem = await appears(() => hostPhone.querySelector("[data-phone-call-prompt] [data-dictation-problem]"), "call dictation error renders inside shared DictationBanner")
  assert.match(problem.textContent ?? "", /microphone.*blocked/i)
  await act(async () => {
    hostPhone.querySelector<HTMLButtonElement>("[data-phone-call-prompt] [data-action='dismiss-dictation-error']")!.click()
  })
  await settle()
  assert.ok(!hostPhone.querySelector("[data-phone-call-prompt] [data-dictation-problem]"), "dismissing call dictation error hides banner")
})

test("Pillar 7 desktop call banners style Take over with button-inverted, clear the call dock, and bound height inside 800px viewports", async t => {
  const host = document.createElement("div")
  host.className = "terminal-os"
  const shell = document.createElement("div")
  shell.className = "shell variant-a"
  host.append(shell)
  document.body.append(host)
  const root = createRoot(shell)
  t.after(() => { root.unmount(); host.remove() })

  const phoneKernel = {
    id: id("phone-p7"),
    name: "OnePlus 6",
    connectivity: { state: "connected", protocol: 1041 },
  } as never

  await act(async () => {
    root.render(
      <IncomingCallSurface
        entries={[]}
        agentCalls={[{
          key: "phone-p7:call-agent-p7",
          kernel: phoneKernel,
          agentName: "Call Agent",
          call: {
            call_id: "call-agent-p7",
            direction: "inbound",
            number: "+14155550142",
            contact_name: "Dr. Rivera Clinic",
            state: "active",
            handler: { kind: "agent", instruction: "Take a message" },
            voice_mode: "duplex",
            muted: false,
            speaker: false,
            started_at_ms: 1_700_000_000_000,
            answered_at_ms: 1_700_000_005_000,
            missed: false,
          },
        }]}
        answered={[]}
        device="desktop"
        compact={false}
        localKernelId={id("mac-p7")}
        pendingKeys={new Set()}
        onAnswer={() => {}}
      />,
    )
  })
  await settle()

  const takeOver = host.querySelector<HTMLButtonElement>("[data-agent-call-banner='call-agent-p7'] [data-choice-id='take_over']")
  assert.ok(takeOver, "desktop agent call banner renders Take over button")
  assert.equal(takeOver.classList.contains("button-inverted"), true, "Take over uses defined button-inverted class")
  assert.equal(takeOver.classList.contains("button-primary"), false, "Take over must not use undefined button-primary class")

  const css = [...document.querySelectorAll("style")].map(style => style.textContent ?? "").join("\n")
  assert.match(css, /\[data-has-call-dock="true"\][\s\S]*\.incoming-call-banners/, "floating call banners offset below docked call bar")
  assert.match(css, /\.incoming-call-banners[^}]*max-height:\s*calc\(100dvh\s*-/, "floating call banners stack is bounded to viewport height")
  assert.match(css, /\.incoming-call-banners[^}]*overflow-y:\s*auto/, "floating call banners stack scrolls vertically instead of clipping")
  assert.match(css, /\[data-call-actions\][^}]*gap:/, "desktop agent call banner actions have explicit flex gap")
  assert.match(css, /\[data-call-actions\][^}]*\.button-inverted/, "desktop agent call banner Take over matches Hang up compact height")
})

test("IncomingCallSurface clears short-call remote audio on feed refusal before remoteCalls match and stops in-flight attach when claim clears", async t => {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  const phoneId = id("phone-short-1")
  const laptopId = id("laptop-short-1")
  const feedWatchers: Array<{
    snapshot: (data: unknown, rev: string) => void
    refused?: (refusal: { readonly code: string; readonly message: string }) => void
  }> = []
  let feedStops = 0
  let downlinkStarts = 0
  let uplinkStarts = 0
  let clearedCount = 0

  const driver: LiveAudioDriver = {
    startDownlink() {
      downlinkStarts += 1
      return { playFrame() {}, stop() {} }
    },
    async startUplink() {
      uplinkStarts += 1
      return { stop() {} }
    },
  }

  // Case 1: Short call claimed without matching remoteCalls entry; call_audio feed refuses -> clears claimed call with zero leaked media.
  await act(async () => {
    root.render(
      <IncomingCallSurface
        entries={[]}
        remoteCalls={[]}
        claimedRemoteCall={{ kernelId: phoneId, callId: "call-short-1", streamId: "stream-short-1" }}
        onClearClaimedRemoteCall={() => { clearedCount += 1 }}
        audioDriver={driver}
        navigator={{
          requestKernel: async () => ({}),
          watchKernelFeed: (_k, _feed, _params, watcher) => {
            feedWatchers.push(watcher)
            return () => { feedStops += 1 }
          },
        }}
        device="desktop"
        compact={false}
        localKernelId={laptopId}
        pendingKeys={new Set()}
        onAnswer={() => {}}
      />,
    )
  })
  await settle()

  await act(async () => {
    feedWatchers.at(-1)?.refused?.({ code: "call_audio_watch_refused", message: "That remote call audio stream is not active." })
  })
  await settle()

  assert.equal(feedStops, 1, "refused short-call feed unsubscribes cleanly")
  assert.equal(downlinkStarts, 0, "short refused call never opens downlink AudioContext")
  assert.equal(uplinkStarts, 0, "short refused call never opens uplink mic")
  assert.equal(clearedCount, 1, "short call ended before matchedClaimedRemote still clears claimedRemoteCall")

  // Case 2: Claimed call clears to null (e.g. enforcedLock) while attach is still connecting (before matchedClaimedRemote arrives).
  await act(async () => {
    root.render(
      <IncomingCallSurface
        entries={[]}
        remoteCalls={[]}
        claimedRemoteCall={{ kernelId: phoneId, callId: "call-lock-2", streamId: "stream-lock-2" }}
        onClearClaimedRemoteCall={() => { clearedCount += 1 }}
        audioDriver={driver}
        navigator={{
          requestKernel: async () => ({}),
          watchKernelFeed: (_k, _feed, _params, watcher) => {
            feedWatchers.push(watcher)
            return () => { feedStops += 1 }
          },
        }}
        device="desktop"
        compact={false}
        localKernelId={laptopId}
        pendingKeys={new Set()}
        onAnswer={() => {}}
      />,
    )
  })
  await settle()

  // Simulate enforcedLock clearing claimedRemoteCall -> null while still connecting.
  await act(async () => {
    root.render(
      <IncomingCallSurface
        entries={[]}
        remoteCalls={[]}
        claimedRemoteCall={null}
        onClearClaimedRemoteCall={() => { clearedCount += 1 }}
        audioDriver={driver}
        navigator={{
          requestKernel: async () => ({}),
          watchKernelFeed: (_k, _feed, _params, watcher) => {
            feedWatchers.push(watcher)
            return () => { feedStops += 1 }
          },
        }}
        device="desktop"
        compact={false}
        localKernelId={laptopId}
        pendingKeys={new Set()}
        onAnswer={() => {}}
      />,
    )
  })
  await settle()

  assert.equal(feedStops, 2, "clearing claimedRemoteCall stops even a connecting remote audio session")
})

test("full-screen phone agent call guidance prompt resets fixed positioning and transform so it never overlaps Hang up or Take over", async t => {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(() => {
    act(() => root.unmount())
    host.remove()
  })

  const phoneId = id("oneplus-overlap")
  const phoneKernel = {
    id: phoneId,
    name: "mobian",
    shared: false,
    connectivity: { state: "connected", protocol: 1041 },
    availability: { listed: true },
  } as unknown as OutlineKernel

  const call: CallSnapshot = {
    call_id: "call-agent-overlap",
    direction: "outbound",
    number: "+491705550101",
    state: "active",
    handler: { kind: "agent", instruction: "Confirm appointment" },
    voice_mode: "duplex",
    started_at_ms: Date.UTC(2026, 11, 18, 21, 50),
    answered_at_ms: Date.UTC(2026, 11, 18, 21, 50, 5),
    muted: false,
    speaker: false,
    missed: false,
  }

  await act(async () => {
    root.render(
      <IncomingCallSurface
        entries={[]}
        agentCalls={[{ key: `${phoneId}:${call.call_id}`, kernel: phoneKernel, call, agentName: "Call agent" }]}
        device="phone"
        compact
        localKernelId={phoneId}
        pendingKeys={new Set()}
        onAnswer={() => {}}
      />,
    )
  })

  const heading = host.querySelector(".incoming-call-screen-head")?.textContent ?? ""
  assert.match(heading, /Your agent on call/, "row 1801: one word for the agent")
  assert.doesNotMatch(heading, /Call agent/)
  const css = [...document.querySelectorAll("style")].map(el => el.textContent ?? "").join("\n")
  assert.match(
    css,
    /\.terminal-os \.shell dialog\.call-layer\.incoming-call-screen \.prompt-bar\.call-phone-prompt,\s*\.terminal-os \.incoming-call-screen \.call-phone-prompt\s*\{[^}]*position:\s*static;[^}]*inset:\s*auto;[^}]*transform:\s*none;/,
    "call-phone-prompt overrides .terminal-os .shell .prompt-bar fixed positioning and upward translate3d transform",
  )
})

test("desktop compact person call banner shows dialing/ringing_out calls with live Speaker and Mute controls", async t => {
  const { kernel, doc, click } = await mount(t, { compact: false })
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1040 }))
  const call = {
    ...phoneCall("call-dial-compact", "dialing"),
    direction: "outgoing" as const,
    handler: { kind: "person" as const },
    number: "+15550100199",
    contact_name: "Taylor",
    audio: { muted: false, speaker: false },
  }
  const commands: unknown[] = []
  const send = kernel.send.bind(kernel)
  kernel.send = async <T,>(request: KernelRequest): Promise<T> => {
    if (!("Call" in request)) return send<T>(request)
    const { command } = request.Call as { command: { op: string; muted?: boolean; speaker?: boolean } }
    if (command.op === "status") {
      return { Call: { result: { event: "status", status: { modem: { state: "watching", modem_id: "0" }, open_calls: [{ call, lines: [] }] } } } } as T
    }
    if (command.op === "history") return { Call: { result: { event: "history", calls: [] } } } as T
    if (command.op !== "read") commands.push(command)
    if (command.op === "set_audio_route") call.audio = { muted: Boolean(command.muted), speaker: Boolean(command.speaker) }
    return { Call: { result: { event: "call", call, lines: [], next_seq: 0 } } } as T
  }

  // 1. Dialing: compact banner appears immediately with "Calling…" and actionable Speaker / Mute controls.
  await act(async () => publishCalls(kernel, [call]))
  await settle()
  const banner = doc.querySelector<HTMLElement>("[data-person-call-banner='call-dial-compact']")
  assert.ok(banner, "desktop shows compact person call banner while dialing")
  assert.equal(banner.dataset.callBannerMode, "compact")
  assert.equal(banner.querySelector("[data-call-status-line]")?.textContent, "Calling…")
  const speakerBtn = banner.querySelector<HTMLButtonElement>("[data-action='phone-speaker']")
  const muteBtn = banner.querySelector<HTMLButtonElement>("[data-action='phone-mute']")
  assert.ok(speakerBtn, "compact banner includes Speaker while dialing")
  assert.ok(muteBtn, "compact banner includes Mute while dialing")
  assert.equal(speakerBtn.disabled, false, "Speaker is enabled while dialing")
  assert.equal(muteBtn.disabled, false, "Mute is enabled while dialing")
  assert.equal(speakerBtn.getAttribute("aria-pressed"), "false")

  await click("[data-person-call-banner='call-dial-compact'] [data-action='phone-speaker']")
  await act(async () => publishCalls(kernel, [{ ...call }]))
  await settle()
  assert.deepEqual(commands, [{ op: "set_audio_route", call_id: call.call_id, muted: false, speaker: true }])
  assert.equal(
    doc.querySelector("[data-person-call-banner='call-dial-compact'] [data-action='phone-speaker']")?.getAttribute("aria-pressed"),
    "true",
    "Speaker reflects active state immediately during dialing",
  )

  // 2. Ringing out: banner updates to "Ringing…", preserves Speaker state, and expands cleanly to PhoneInCall.
  call.state = { phase: "ringing_out", reason: undefined }
  await act(async () => publishCalls(kernel, [{ ...call }]))
  await settle()
  assert.equal(
    doc.querySelector("[data-person-call-banner='call-dial-compact'] [data-call-status-line]")?.textContent,
    "Ringing…",
  )
  await click("[data-person-call-banner='call-dial-compact'] [data-action='expand-call-banner']")
  assert.ok(
    doc.querySelector("[data-person-call-banner='call-dial-compact'][data-call-banner-mode='expanded'] [data-phone-incall='call-dial-compact']"),
    "expanding compact banner during ringing_out shows PhoneInCall",
  )
  await click("[data-person-call-banner='call-dial-compact'] [data-action='collapse-call-banner']")

  // 3. Active: transitions to live elapsed timer.
  call.state = { phase: "active", reason: undefined }
  await act(async () => publishCalls(kernel, [{ ...call }]))
  await settle()
  assert.match(
    doc.querySelector("[data-person-call-banner='call-dial-compact'] [data-call-status-line]")?.textContent ?? "",
    /\d+:\d\d/,
  )
})

test("locked phone keeps ordinary outbound call controls while letting DeviceLockScreen own its emergency call", async t => {
  const { kernel, doc, click } = await mount(t, { compact: true })
  const lockState = {
    pin_configured: true,
    pin_length: 4,
    locked: true,
    chariox_locked: true,
    shell_locked: false,
    screen_blanked: false,
    failed_attempts: 0,
    enforced_for_client: true,
  }
  let openCalls: ReturnType<typeof phoneCall>[] = []
  const emergencyCall = {
    ...phoneCall("call-112", "dialing"),
    direction: "outgoing" as const,
    handler: { kind: "person" as const },
    number: "112",
  }
  const send = kernel.send.bind(kernel)
  kernel.send = async <T,>(request: KernelRequest): Promise<T> => {
    if ("Device" in request) {
      const cmd = (request.Device as { command?: { op?: string; action?: string } }).command
      if (cmd?.op === "lock" && cmd.action === "status") {
        return { Device: { result: { op: "lock", lock: lockState } } } as T
      }
    }
    if ("Call" in request) {
      const { command } = request.Call as { command: { op: string; number?: string } }
      if (command.op === "status") {
        return { Call: { result: { event: "status", status: { modem: { state: "watching", modem_id: "0" }, open_calls: openCalls.map(call => ({ call, lines: [] })) } } } } as T
      }
      if (command.op === "history") return { Call: { result: { event: "history", calls: [] } } } as T
      if (command.op === "place" && command.number === "112") {
        openCalls = [emergencyCall]
        return { Call: { result: { event: "call", call: emergencyCall, lines: [], next_seq: 0 } } } as T
      }
      if (command.op === "hangup") {
        openCalls = []
        return { Call: { result: { event: "call", call: { ...emergencyCall, state: { phase: "ended", reason: "local_hangup" } }, lines: [], next_seq: 0 } } } as T
      }
    }
    return send<T>(request)
  }
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1041 }))
  await kernel.pushResources()
  await act(async () => {
    kernel.emit({
      event: "kernel_resource_changed",
      resource: "device_area",
      params: { area: "lock" },
      revision: JSON.stringify(lockState),
      body: { snapshot: { data: { result: { op: "lock", lock: lockState } } } },
    } as never)
  })
  for (let i = 0; i < 20 && !doc.querySelector("[data-device-lock-screen]"); i++) await settle()
  assert.ok(doc.querySelector("[data-device-lock-screen]"), "device lock screen is active")

  // 1. Ordinary outbound call (placed before locking, active or dialing) keeps full-screen CallScreen controls over lock.
  const ordinaryOutbound = {
    ...phoneCall("call-ordinary-out", "active"),
    direction: "outgoing" as const,
    handler: { kind: "person" as const },
    number: "+491705550199",
  }
  openCalls = [ordinaryOutbound]
  await act(async () => publishCalls(kernel, openCalls))
  await settle()
  assert.ok(
    doc.querySelector("dialog.call-layer[aria-label='Phone call'] [data-phone-incall='call-ordinary-out']"),
    "ordinary active outbound call keeps full-screen call controls when phone locks",
  )

  openCalls = []
  await act(async () => publishCalls(kernel, openCalls))
  await settle()
  assert.ok(!doc.querySelector("dialog.call-layer[aria-label='Phone call']"))

  // 2. Emergency call placed from DeviceLockScreen stays owned by DeviceLockScreen across dialing -> ringing_out -> active.
  await click('[data-action="lock-open-emergency"]')
  await settle()
  await click('[data-action="lock-emergency-quick-112"]')
  await settle()
  await act(async () => publishCalls(kernel, [emergencyCall]))
  await settle()
  assert.ok(doc.querySelector("[data-lock-emergency-active]"), "DeviceLockScreen renders active emergency call")
  assert.ok(!doc.querySelector("dialog.call-layer[aria-label='Phone call']"), "lock-owned emergency call is not covered by CallScreen while dialing")

  const emergencyActive = { ...emergencyCall, state: { phase: "active", reason: undefined } }
  openCalls = [emergencyActive]
  await act(async () => publishCalls(kernel, openCalls))
  await settle()
  assert.ok(!doc.querySelector("dialog.call-layer[aria-label='Phone call']"), "lock-owned emergency call stays in DeviceLockScreen once active")

  await click('[data-action="lock-emergency-hangup"]')
  await settle()
  await act(async () => publishCalls(kernel, []))
  await settle()

  // 3. Answered inbound call still renders over lock screen.
  const answeredInbound = {
    ...phoneCall("call-inbound-active", "active"),
    direction: "incoming" as const,
    handler: { kind: "person" as const },
    number: "+491705550101",
  }
  openCalls = [answeredInbound]
  await act(async () => publishCalls(kernel, openCalls))
  await settle()
  assert.ok(doc.querySelector("dialog.call-layer[aria-label='Phone call']"), "answered inbound call still renders over lock screen")
})

test("agent call Take over and Hang up surface inline errors and rollback notices when offline or refused on phone and desktop", async t => {
  // 1. Phone full-screen agent call: offline failure, kernel refusal, and hangup refusal surface inline + in shell notice.
  {
    const { kernel, doc, click } = await mount(t, { compact: true })
    let nextFailure: Error = new Error("The machine is not connected.")
    const send = kernel.send.bind(kernel)
    kernel.send = async <T,>(request: KernelRequest): Promise<T> => {
      if ("Call" in request) {
        const { command } = request.Call as { command: { op: string } }
        if (command.op === "take_over" || command.op === "hangup") throw nextFailure
      }
      return send<T>(request)
    }
    await act(async () => kernel.setStatus({ state: "ready", protocol: 1041 }))
    await kernel.pushResources()

    const call = {
      ...phoneCall("call-takeover-err", "active"),
      number: "+491705550141",
      handler: { kind: "agent" as const, instruction: "Check cafe hours" },
    }
    await act(async () => publishCalls(kernel, [call]))
    await settle()
    assert.ok(doc.querySelector("[data-agent-call-fullscreen='call-takeover-err']"))

    await click("[data-agent-call-fullscreen='call-takeover-err'] [data-choice-id='take_over']")
    await settle()
    const offlineInline = doc.querySelector("[data-agent-call-fullscreen='call-takeover-err'] [data-call-action-error]")
    assert.ok(offlineInline, "phone full-screen shows inline error when Take over fails offline")
    assert.equal(offlineInline.getAttribute("role"), "alert")
    assert.match(offlineInline.textContent ?? "", /Couldn’t take over the call: .* is offline\./)
    assert.doesNotMatch(offlineInline.textContent ?? "", /\bkernel\b/i)
    assert.match(doc.querySelector(".toast")?.textContent ?? "", /Couldn’t take over the call: .* is offline\./)

    nextFailure = new Error("Only an active call can be taken over.")
    await click("[data-agent-call-fullscreen='call-takeover-err'] [data-choice-id='take_over']")
    await settle()
    assert.equal(
      doc.querySelector("[data-agent-call-fullscreen='call-takeover-err'] [data-call-action-error]")?.textContent,
      "Couldn’t take over the call: Only an active call can be taken over.",
    )

    nextFailure = new Error("The phone couldn’t do that. Check your SIM and mobile service, then try again.")
    await click("[data-agent-call-fullscreen='call-takeover-err'] [data-action='phone-hangup']")
    await settle()
    assert.match(
      doc.querySelector("[data-agent-call-fullscreen='call-takeover-err'] [data-call-action-error]")?.textContent ?? "",
      /Couldn’t hang up: The phone couldn’t do that\./,
    )
  }

  // 2. Desktop agent call banner: failed Take over surfaces inline alert inside the banner.
  {
    const { kernel, doc, click } = await mount(t, { compact: false })
    const send = kernel.send.bind(kernel)
    kernel.send = async <T,>(request: KernelRequest): Promise<T> => {
      if ("Call" in request) {
        const { command } = request.Call as { command: { op: string } }
        if (command.op === "take_over") throw new Error("The machine is not connected.")
      }
      return send<T>(request)
    }
    await act(async () => kernel.setStatus({ state: "ready", protocol: 1041 }))
    await kernel.pushResources()

    const call = {
      ...phoneCall("call-takeover-desk-err", "active"),
      number: "+491705550142",
      handler: { kind: "agent" as const, instruction: "Book a table" },
    }
    await act(async () => publishCalls(kernel, [call]))
    await settle()
    assert.ok(doc.querySelector("[data-agent-call-banner='call-takeover-desk-err'] [data-choice-id='take_over']"))

    await click("[data-agent-call-banner='call-takeover-desk-err'] [data-choice-id='take_over']")
    await settle()
    const bannerError = doc.querySelector("[data-agent-call-banner='call-takeover-desk-err'] [data-call-action-error]")
    assert.ok(bannerError, "desktop agent call banner shows inline error when Take over fails")
    assert.equal(bannerError.getAttribute("role"), "alert")
    assert.match(bannerError.textContent ?? "", /Couldn’t take over the call: .* is offline\./)
  }
})

test("Take over switches immediately from full-screen agent call to PhoneInCall without waiting for a live calls push (dialing and active)", async t => {
  const { kernel, doc, click } = await mount(t, { compact: true })
  const send = kernel.send.bind(kernel)
  let currentCall = {
    ...phoneCall("call-takeover-dialing", "dialing"),
    direction: "outgoing" as "outgoing" | "incoming",
    number: "+491705550143",
    handler: { kind: "agent" as const, instruction: "Call reception" },
  }
  kernel.send = async <T,>(request: KernelRequest): Promise<T> => {
    if ("Call" in request) {
      const { command } = request.Call as { command: { op: string } }
      if (command.op === "take_over") {
        // Deliberately return the kernel's confirmed CallSnapshot WITHOUT pushing a live `calls` feed event.
        return {
          Call: {
            result: {
              event: "call",
              call: { ...currentCall, handler: { kind: "person" } },
              lines: [],
              next_seq: 0,
            },
          },
        } as T
      }
      if (command.op === "history") return { Call: { result: { event: "history", calls: [] } } } as T
    }
    return send<T>(request)
  }
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1041 }))
  await kernel.pushResources()

  // 1. Dialing agent call: Take over immediately mounts PhoneInCall showing "Calling…" without a live feed push.
  await act(async () => publishCalls(kernel, [currentCall]))
  await settle()
  assert.ok(doc.querySelector("[data-agent-call-fullscreen='call-takeover-dialing']"))

  await click("[data-agent-call-fullscreen='call-takeover-dialing'] [data-choice-id='take_over']")
  await settle()
  assert.ok(!doc.querySelector("[data-agent-call-fullscreen='call-takeover-dialing']"), "agent screen closes immediately on confirmed Take over")
  const dialingInCall = doc.querySelector("dialog.call-layer[aria-label='Phone call'] [data-phone-incall='call-takeover-dialing']")
  assert.ok(dialingInCall, "PhoneInCall mounts immediately during dialing without waiting for a live calls push")
  assert.equal(dialingInCall.querySelector("[data-call-status-line]")?.textContent, "Calling…")

  // 2. Active agent call: Take over immediately mounts PhoneInCall without a live feed push.
  currentCall = {
    ...phoneCall("call-takeover-active", "active"),
    direction: "incoming" as const,
    number: "+491705550144",
    handler: { kind: "agent" as const, instruction: "Answer delivery" },
  }
  await act(async () => publishCalls(kernel, [currentCall]))
  await settle()
  assert.ok(doc.querySelector("[data-agent-call-fullscreen='call-takeover-active']"))

  await click("[data-agent-call-fullscreen='call-takeover-active'] [data-choice-id='take_over']")
  await settle()
  assert.ok(!doc.querySelector("[data-agent-call-fullscreen='call-takeover-active']"))
  assert.ok(
    doc.querySelector("dialog.call-layer[aria-label='Phone call'] [data-phone-incall='call-takeover-active']"),
    "PhoneInCall mounts immediately for active Take over without waiting for a live calls push",
  )
})

test("late Take over response never resurrects a call that already ended on the live calls feed", async t => {
  const { kernel, doc, click } = await mount(t, { compact: true })
  const call = {
    ...phoneCall("call-takeover-race", "active"),
    number: "+491705550145",
    handler: { kind: "agent" as const, instruction: "Check order" },
  }
  let resolveTakeOver!: (value: unknown) => void
  const send = kernel.send.bind(kernel)
  kernel.send = async <T,>(request: KernelRequest): Promise<T> => {
    if ("Call" in request) {
      const { command } = request.Call as { command: { op: string } }
      if (command.op === "take_over") {
        return await new Promise<T>(resolve => { resolveTakeOver = value => resolve(value as T) })
      }
      if (command.op === "history") return { Call: { result: { event: "history", calls: [] } } } as T
    }
    return send<T>(request)
  }
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1041 }))
  await kernel.pushResources()

  await act(async () => publishCalls(kernel, [call]))
  await settle()
  assert.ok(doc.querySelector("[data-agent-call-fullscreen='call-takeover-race']"))

  await click("[data-agent-call-fullscreen='call-takeover-race'] [data-choice-id='take_over']")
  // Live feed ends the call before the in-flight take_over response returns.
  await act(async () => publishCalls(kernel, []))
  await settle()
  assert.ok(!doc.querySelector("[data-agent-call-fullscreen='call-takeover-race']"))

  await act(async () => {
    resolveTakeOver({
      Call: { result: { event: "call", call: { ...call, handler: { kind: "person" } }, lines: [], next_seq: 0 } },
    })
  })
  await settle()
  assert.ok(!doc.querySelector("[data-agent-call-fullscreen='call-takeover-race']"))
  assert.ok(!doc.querySelector("dialog.call-layer[aria-label='Phone call']"), "stale Take over reply does not resurrect an ended call")
})

test("row 1425: CompactPersonCallBanner offers Let agent take over on active person calls when Call Agent is configured", async t => {
  const { kernel, doc, click } = await mount(t, { compact: false })
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1042 }))
  let call: ReturnType<typeof phoneCall> & {
    contact_name: string
    audio: { muted: boolean; speaker: boolean }
    audio_owner?: { kind: string }
    voice_mode?: string
  } = {
    ...phoneCall("call-person-1425", "active"),
    number: "+491705550101",
    contact_name: "Anna Becker",
    audio: { muted: false, speaker: false },
  }
  const policy = {
    mode: "ask_first",
    call_agent: { provider: "openai", model: "demo-model", account_id: null },
    allowlist: [],
    blocklist: [],
    quiet_hours: null,
  }
  const commands: Array<{ op: string; call_id?: string }> = []
  const send = kernel.send.bind(kernel)
  kernel.send = async <T,>(request: KernelRequest): Promise<T> => {
    if (!("Call" in request)) return send<T>(request)
    const { command } = request.Call as { command: { op: string; call_id?: string } }
    if (command.op === "status") {
      return {
        Call: {
          result: {
            event: "status",
            status: { modem: { state: "watching", modem_id: "0", model: "OnePlus 6" }, policy, open_calls: [{ call, lines: [] }] },
          },
        },
      } as T
    }
    if (command.op === "history") return { Call: { result: { event: "history", calls: [] } } } as T
    if (command.op === "hand_to_agent") {
      commands.push(command)
      call = {
        ...call,
        handler: { kind: "agent", instruction: "Take over this call." } as unknown as typeof call.handler,
        audio_owner: { kind: "agent" },
        voice_mode: "duplex",
      }
      return { Call: { result: { event: "call", call, lines: [], next_seq: 0 } } } as T
    }
    return { Call: { result: { event: "call", call, lines: [], next_seq: 0 } } } as T
  }
  await act(async () => {
    const data = {
      event: "status",
      status: { modem: { state: "watching", modem_id: "0", model: "OnePlus 6" }, policy, open_calls: [{ call, lines: [] }] },
    }
    kernel.emit({
      event: "kernel_resource_changed",
      resource: "calls",
      params: {},
      revision: JSON.stringify(data),
      body: { snapshot: { data } },
    } as unknown as import("@chariox/terminal-domain").KernelEventRecord)
  })
  await settle()

  const btn = doc.querySelector<HTMLButtonElement>("[data-person-call-banner='call-person-1425'] [data-action='phone-hand-to-agent']")
  assert.ok(btn, "compact person call banner shows Let agent take over when Call Agent is configured")
  assert.equal(btn.textContent, "Let agent take over")

  await click("[data-person-call-banner='call-person-1425'] [data-action='phone-hand-to-agent']")
  await settle()
  assert.ok(
    commands.some(cmd => cmd.op === "hand_to_agent" && cmd.call_id === "call-person-1425"),
    "clicking Let agent take over in CompactPersonCallBanner sends hand_to_agent to the kernel",
  )
})

test("active Agent Call row-2 Take over and Hang up buttons lock to identical 68px height regardless of style order", async t => {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(() => {
    act(() => root.unmount())
    host.remove()
  })

  const phoneId = id("oneplus-symmetry")
  const phoneKernel = {
    id: phoneId,
    name: "mobian",
    shared: false,
    connectivity: { state: "connected", protocol: 1041 },
    availability: { listed: true },
  } as unknown as OutlineKernel

  const call: CallSnapshot = {
    call_id: "call-agent-symmetry",
    direction: "outbound",
    number: "+491705550101",
    state: "active",
    handler: { kind: "agent", instruction: "Confirm appointment" },
    voice_mode: "duplex",
    started_at_ms: Date.UTC(2026, 11, 18, 21, 50),
    answered_at_ms: Date.UTC(2026, 11, 18, 21, 50, 5),
    muted: false,
    speaker: false,
    missed: false,
  }

  await act(async () => {
    root.render(
      <IncomingCallSurface
        entries={[]}
        agentCalls={[{ key: `${phoneId}:${call.call_id}`, kernel: phoneKernel, call, agentName: "Call agent" }]}
        device="phone"
        compact
        localKernelId={phoneId}
        pendingKeys={new Set()}
        onAnswer={() => {}}
      />,
    )
  })

  const css = [...document.querySelectorAll("style")].map(el => el.textContent ?? "").join("\n")
  // conversationMaterial's 56px incoming-choice rule must not match .phone-conversation-actions
  // (otherwise late-mounted IncomingCallSurface/PhoneWindow styles shrink Take over from 68px to 56px).
  assert.match(
    css,
    /:is\(\.phone-incall-primary,\s*\.incoming-call-screen-actions\):not\(\.phone-conversation-actions\)\s*>\s*button\s*\{[^}]*min-height:\s*calc\(56 \* var\(--px\)\);/,
    "conversationMaterial excludes .phone-conversation-actions from its 56px incoming-choice rule",
  )
  // Take over / Let agent take over and red Hang up must lock 68px height + round shapes both inside .shell (unlocked) and directly inside .call-layer (locked).
  assert.match(
    css,
    /\.terminal-os :is\(\.shell \.phone-incall, \.call-layer \.phone-incall, \.shell \[data-agent-call-fullscreen\], \.call-layer\[data-agent-call-fullscreen\]\) \.phone-conversation-actions\s*>\s*button\.button-inverted\s*\{[^}]*height:\s*calc\(68 \* var\(--px\)\);[^}]*min-height:\s*calc\(68 \* var\(--px\)\);/,
    "Take over / Let agent take over sets explicit 68px height + min-height for both unlocked (.shell) and locked (.call-layer) call screens",
  )
  assert.match(
    css,
    /\.terminal-os :is\(\.shell \.phone-incall, \.call-layer \.phone-incall, \.shell \[data-agent-call-fullscreen\], \.call-layer\[data-agent-call-fullscreen\]\) \.phone-conversation-actions\s*>\s*button\.button-danger\[data-solid=true\]\s*\{[^}]*height:\s*calc\(68 \* var\(--px\)\);[^}]*min-height:\s*calc\(68 \* var\(--px\)\);[^}]*border-radius:\s*50%;/,
    "Hang up sets matching 68px round button for both unlocked (.shell) and locked (.call-layer) call screens",
  )
  assert.match(
    css,
    /\.terminal-os :is\(\.shell \.phone-incall, \.call-layer \.phone-incall, \.shell \[data-agent-call-fullscreen\], \.call-layer\[data-agent-call-fullscreen\]\) \.phone-incall-controls \.phone-control-btn\s*\{[^}]*border-radius:\s*50%;/,
    "Mute, Keypad, and Speaker controls stay round on both unlocked (.shell) and locked (.call-layer) call screens",
  )
  // Ringing screen shares the call screen's var(--paper) ground and keeps all-round button corners on both open and locked phones.
  const { materialSurfaces } = await import("../../material-surface-styles.js")
  assert.doesNotMatch(
    materialSurfaces,
    /dialog\.call-layer\.incoming-call-screen\[open\][\s\S]*?background:\s*var\(--lens\)/,
    "materialSurfaces does not override the ringing screen ground to var(--lens)",
  )
  assert.match(
    css,
    /\.terminal-os\[data-look\] :is\(\.shell dialog\.call-layer, dialog\.call-layer\)\[open\]\s*\{[^}]*background:\s*var\(--paper\);/,
    "full-screen call and ringing layers share the var(--paper) ground token",
  )
  assert.match(
    css,
    /:is\(\.phone-incall-primary,\s*\.incoming-call-screen-actions\):not\(\.phone-conversation-actions\)\s*>\s*button\s*\{[^}]*border-radius:\s*calc\(var\(--density-radius\) \* 1\.5\);[^}]*corner-shape:\s*round;/,
    "ringing action buttons stay evenly round on both open (.shell) and locked (.call-layer) phones across looks",
  )
  assert.doesNotMatch(
    materialSurfaces,
    /\.incoming-call-screen-badge/,
    "materialSurfaces does not tint the ringing phone badge with var(--mist)",
  )
  assert.match(
    css,
    /\.terminal-os\[data-look\] :is\(\.shell \.call-layer, \.call-layer\) :is\(\.incoming-call-screen-badge, \.incoming-call-screen-actions > button\.button-secondary:not\(:hover, :focus, \[aria-pressed=true\]\)\)\s*\{[^}]*background:\s*var\(--card-glass\);/,
    "ringing phone badge and secondary action button share the call screen's var(--card-glass) fill on both open and locked phones",
  )
})

test("reconnecting call banners render a quiet Reconnecting badge and disable call actions across full-screen, desktop agent, remote audio, and person call banners", async t => {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(() => {
    act(() => root.unmount())
    host.remove()
  })

  const phoneId = id("phone-reconnecting-ui")
  const laptopId = id("laptop-reconnecting-ui")
  const phoneKernel = {
    id: phoneId,
    name: "OnePlus 6",
    shared: false,
    connectivity: { state: "reconnecting", reason: "lost", since: 1_700_000_000_000 },
    availability: { machineUp: true, shown: true, listed: true },
  } as unknown as OutlineKernel

  const agentCall: CallSnapshot = {
    call_id: "call-reconnecting-agent",
    direction: "outbound",
    number: "+491705550101",
    contact_name: "Anna",
    state: "active",
    handler: { kind: "agent", instruction: "" },
    voice_mode: "duplex",
    started_at_ms: 1_700_000_000_000,
    answered_at_ms: 1_700_000_005_000,
    muted: false,
    speaker: false,
    missed: false,
  }
  const remoteCall: CallSnapshot = {
    ...agentCall,
    call_id: "call-reconnecting-remote",
    handler: { kind: "person" },
    audio_owner: { kind: "remote", stream_id: "stream-rc-1" },
  }
  const personCall: CallSnapshot = {
    ...agentCall,
    call_id: "call-reconnecting-person",
    handler: { kind: "person" },
  }

  // 1. Desktop floating banners (agent call + remote call + docked person call).
  await act(async () => {
    root.render(
      <IncomingCallSurface
        entries={[]}
        agentCalls={[{ key: `${phoneId}:agent`, kernel: phoneKernel, call: agentCall, agentName: "Assistant", reconnecting: true }]}
        remoteCalls={[{ key: `${phoneId}:remote`, kernel: phoneKernel, call: remoteCall, streamId: "stream-rc-1", reconnecting: true }]}
        remoteAudioOverride={{ kernelId: phoneId, callId: remoteCall.call_id, streamId: "stream-rc-1", state: "live", muted: false, micError: null, error: null }}
        answered={[{ kernel: phoneKernel, callId: personCall.call_id, call: personCall, reconnecting: true }]}
        navigator={{
          dictation: {} as Navigator["dictation"],
          openViewLink: (() => ({ status: () => ({ state: "reconnecting" as const }), send: async () => ({}), async close() {} })) as unknown as Navigator["openViewLink"],
        }}
        device="desktop"
        compact={false}
        localKernelId={laptopId}
        pendingKeys={new Set()}
        onAnswer={() => {}}
        now={() => 1_700_000_030_000}
      />,
    )
  })

  const desktopAgentBanner = host.querySelector<HTMLElement>("[data-agent-call-banner='call-reconnecting-agent']")
  assert.ok(desktopAgentBanner !== null, "desktop agent call banner stays visible while reconnecting")
  assert.equal(desktopAgentBanner.getAttribute("data-reconnecting"), "true")
  assert.equal(desktopAgentBanner.querySelector("[data-call-reconnecting]")?.textContent, "Reconnecting")
  assert.equal(desktopAgentBanner.querySelector<HTMLButtonElement>("[data-choice-id='hangup']")?.disabled, false, "Row 2259: Hang up stays enabled while reconnecting")
  assert.equal(desktopAgentBanner.querySelector<HTMLInputElement>("[data-call-banner-guidance] input")?.disabled, true)

  const remoteBanner = host.querySelector<HTMLElement>("[data-remote-call-banner='call-reconnecting-remote']")
  assert.ok(remoteBanner !== null, "desktop remote call banner stays visible while reconnecting")
  assert.equal(remoteBanner.getAttribute("data-reconnecting"), "true")
  assert.equal(remoteBanner.querySelector("[data-call-reconnecting]")?.textContent, "Reconnecting")
  assert.equal(remoteBanner.querySelector<HTMLButtonElement>("[data-choice-id='hangup']")?.disabled, false, "Row 2259: remote Hang up stays enabled while reconnecting")
  assert.equal(remoteBanner.querySelector<HTMLButtonElement>("[data-choice-id='mute']")?.disabled, true)

  const personBanner = host.querySelector<HTMLElement>("[data-person-call-banner='call-reconnecting-person']")
  assert.ok(personBanner !== null, "docked person call banner stays visible while reconnecting")
  assert.equal(personBanner.getAttribute("data-reconnecting"), "true")
  assert.equal(personBanner.querySelector("[data-call-reconnecting]")?.textContent, "Reconnecting")
  // Row 1268: docked person call banner queues Mute/Speaker/Hang up via useCallBannerActions while reconnecting.
  assert.equal(personBanner.querySelector<HTMLButtonElement>("[data-action='phone-hangup']")?.disabled, false)
  assert.equal(personBanner.querySelector<HTMLButtonElement>("[data-action='phone-mute']")?.disabled, false)
  assert.equal(personBanner.querySelector<HTMLButtonElement>("[data-action='phone-speaker']")?.disabled, false)

  // 2. Full-screen phone agent call while reconnecting.
  await act(async () => {
    root.render(
      <IncomingCallSurface
        entries={[]}
        agentCalls={[{ key: `${phoneId}:agent`, kernel: phoneKernel, call: agentCall, agentName: "Assistant", reconnecting: true }]}
        device="phone"
        compact
        localKernelId={phoneId}
        pendingKeys={new Set()}
        onAnswer={() => {}}
        now={() => 1_700_000_030_000}
      />,
    )
  })

  const fullScreen = host.querySelector<HTMLElement>("[data-agent-call-fullscreen='call-reconnecting-agent']")
  assert.ok(fullScreen !== null, "full-screen agent call stays visible while reconnecting")
  assert.equal(fullScreen.getAttribute("data-reconnecting"), "true")
  assert.equal(fullScreen.querySelector("[data-call-reconnecting]")?.textContent, "Reconnecting")
  assert.equal(fullScreen.querySelector<HTMLButtonElement>("[data-action='phone-mute']")?.disabled, true)
  assert.equal(fullScreen.querySelector<HTMLButtonElement>("[data-action='phone-speaker']")?.disabled, true)
  assert.equal(fullScreen.querySelector<HTMLButtonElement>("[data-choice-id='hangup']")?.disabled, false, "Row 2259: full-screen Hang up stays enabled while reconnecting")
  assert.equal(fullScreen.querySelector<HTMLButtonElement>("[data-choice-id='hangup']")?.getAttribute("aria-busy"), null, "reconnecting must not spin Hang up before press")
  assert.equal(fullScreen.querySelector<HTMLButtonElement>("[data-choice-id='take_over']")?.disabled, true)
  assert.equal(fullScreen.querySelector<HTMLInputElement>("[data-phone-call-prompt] input")?.disabled, true)
})

test("Row 2259: Hang up pressed while reconnecting waits, sends once on return for exact call_id, and drops without harming another call if already ended", async t => {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })

  const phoneId = id("phone-2259-reconnect")
  const makeKernel = (state: "connected" | "reconnecting"): OutlineKernel => ({
    id: phoneId,
    name: "Phone",
    shared: false,
    connectivity: state === "connected" ? { state: "connected", protocol: 1066 } : { state: "reconnecting", since: Date.now() },
    availability: { listed: true },
  } as unknown as OutlineKernel)

  const makeAgentCall = (callId: string): CallSnapshot => ({
    call_id: callId,
    direction: "inbound",
    number: "+15550101",
    contact_name: "Ada Example",
    state: "active",
    handler: { kind: "agent", instruction: "Take a message" },
    voice_mode: "duplex",
    muted: false,
    speaker: false,
    started_at_ms: 1_700_000_000_000,
    answered_at_ms: 1_700_000_002_000,
    missed: false,
  })
  const wireCall = (call: CallSnapshot) => ({
    call_id: call.call_id,
    direction: call.direction,
    number: call.number,
    contact_name: call.contact_name,
    state: call.state,
    handler: call.handler,
    voice_mode: call.voice_mode,
    started_at_ms: call.started_at_ms,
    answered_at_ms: call.answered_at_ms,
    ended_at_ms: call.ended_at_ms,
    audio: { muted: call.muted, speaker: call.speaker },
    missed: call.missed,
  })

  let currentKernels: readonly OutlineKernel[] = [makeKernel("connected")]
  let statusListener: ((status: PhoneStatus) => void) | null = null
  let cachedStatus: PhoneStatus | null = null
  let serverOpenCalls: readonly CallSnapshot[] = []
  const hangupsSent: unknown[] = []
  let statusRpcCount = 0
  let resolveStatusRpc: (() => void) | null = null
  let holdStatusRpc = false
  let nextHangupReply: (req: unknown) => Promise<unknown> = async () => ({ Call: { result: { event: "call", call: wireCall({ ...makeAgentCall("call-a"), state: "ended", ended_at_ms: 1_700_000_020_000 }), lines: [], next_seq: 0 } } })
  const nav = {
    dictation: {} as Navigator["dictation"],
    watchKernelResource: (_kid: unknown, _res: unknown, _p: unknown, _o: unknown, onValue: (v: PhoneStatus) => void) => {
      statusListener = onValue
      // Simulate real Navigator.watchKernelResource synchronous cache replay from DataStore before fresh kernel data arrives.
      if (cachedStatus) onValue(cachedStatus)
      return () => { if (statusListener === onValue) statusListener = null }
    },
    requestKernel: async (_kid: unknown, req: unknown) => {
      const op = (req as { Call?: { command?: { op?: string } } })?.Call?.command?.op
      if (op === "status") {
        statusRpcCount++
        if (holdStatusRpc) {
          await new Promise<void>(resolve => { resolveStatusRpc = resolve })
        }
        return {
          Call: {
            result: {
              event: "status",
              status: {
                modem: { state: "watching", modem_id: "0" },
                voice_capable: true,
                open_calls: serverOpenCalls.map(call => ({ call: wireCall(call), lines: [] })),
                missed_count: 0,
              },
            },
          },
        }
      }
      hangupsSent.push(req)
      return await nextHangupReply(req)
    },
  } as unknown as Navigator

  function Harness({ kernels }: { readonly kernels: readonly OutlineKernel[] }) {
    const active = useActiveAgentCalls(nav, kernels, [])
    return (
      <IncomingCallSurface
        entries={[]}
        agentCalls={active.entries}
        pendingAgentCallKeys={active.pending}
        device="phone"
        compact
        localKernelId={phoneId}
        pendingKeys={new Set()}
        navigator={nav}
        onAnswer={() => {}}
        onAgentCallAction={(entry, action) => { void active.run(entry, action) }}
        onAgentCallAudioRoute={(entry, muted, speaker) => { void active.setAudioRoute(entry, muted, speaker) }}
        now={() => 1_700_000_010_000}
      />
    )
  }

  const setConnectivity = async (state: "connected" | "reconnecting") => {
    currentKernels = [makeKernel(state)]
    await act(async () => { root.render(<Harness kernels={currentKernels} />) })
  }
  const pushStatus = async (open_calls: readonly CallSnapshot[]) => {
    cachedStatus = { voice_capable: true, open_calls: [...open_calls], missed_count: 0 }
    await act(async () => {
      statusListener?.(cachedStatus!)
    })
  }

  await act(async () => { root.render(<Harness kernels={currentKernels} />) })

  // Case A: call-a active -> disconnect -> press Hang up (waits, 0 RPCs offline, 2nd press ignored) -> reconnect:
  // synchronous cache replay must NOT fire hangup before fresh status arrives; once fresh status confirms call-a is open, sends hangup ONCE.
  const callA = makeAgentCall("call-a")
  serverOpenCalls = [callA]
  await pushStatus([callA])
  await setConnectivity("reconnecting")
  const hangA = host.querySelector<HTMLButtonElement>("[data-agent-call-fullscreen='call-a'] [data-choice-id='hangup']")!
  assert.ok(hangA, "call-a visible while reconnecting")
  assert.equal(hangA.disabled, false, "Hang up stays enabled while reconnecting")
  assert.equal(hangA.getAttribute("aria-busy"), null)

  await act(async () => { hangA.click() })
  assert.equal(hangupsSent.length, 0, "no hangup RPC sent while offline")
  assert.equal(hangA.disabled, true, "second press of Hang up itself is ignored while waiting for reconnect")
  assert.equal(hangA.getAttribute("aria-busy"), "true", "queued Hang up shows waiting ring while offline")
  await act(async () => { hangA.click() })
  assert.equal(hangupsSent.length, 0)

  let resolveHangA!: (v: unknown) => void
  nextHangupReply = () => new Promise(resolve => { resolveHangA = resolve })
  holdStatusRpc = true
  await setConnectivity("connected")
  assert.equal(hangupsSent.length, 0, "synchronous stale cache replay on subscribe must NOT fire hangup before fresh status confirms")
  assert.equal(statusRpcCount, 1, "reconnect with queued hangup requests fresh Call.status")
  holdStatusRpc = false
  await act(async () => { resolveStatusRpc?.() })
  await settle()
  assert.equal(hangupsSent.length, 1, "queued Hang up sent once after fresh post-reconnect status confirms call-a is still open")
  assert.deepEqual(hangupsSent[0], { Call: { command: { op: "hangup", call_id: "call-a" } } })
  // Subsequent feed delivery must NOT send a duplicate hangup.
  await pushStatus([callA])
  assert.equal(hangupsSent.length, 1)
  await act(async () => {
    resolveHangA({ Call: { result: { event: "call", call: wireCall({ ...callA, state: "ended", ended_at_ms: 1_700_000_020_000 }), lines: [], next_seq: 0 } } })
  })
  assert.equal(host.querySelector("[data-agent-call-fullscreen='call-a']"), null, "call-a cleared after queued hangup finished")

  // Case B: call-b active -> disconnect -> press Hang up -> call-b ends while offline and call-c starts -> reconnect:
  // synchronous cache replay still has stale call-b, MUST NOT send hangup; fresh status returns [call-c] -> queued hangup for call-b is DROPPED (0 hangup RPCs, no alert) and call-c is untouched!
  hangupsSent.length = 0
  const callB = makeAgentCall("call-b")
  serverOpenCalls = [callB]
  await pushStatus([callB])
  await setConnectivity("reconnecting")
  const hangB = host.querySelector<HTMLButtonElement>("[data-agent-call-fullscreen='call-b'] [data-choice-id='hangup']")!
  assert.equal(hangB.disabled, false)
  await act(async () => { hangB.click() })
  assert.equal(hangB.getAttribute("aria-busy"), "true")

  const callC = makeAgentCall("call-c")
  serverOpenCalls = [callC]
  holdStatusRpc = true
  await setConnectivity("connected")
  assert.equal(hangupsSent.length, 0, "stale synchronous cache containing ended call-b must NOT trigger hangup on reconnect")
  holdStatusRpc = false
  await act(async () => { resolveStatusRpc?.() })
  await pushStatus([callC])
  await settle()
  assert.equal(hangupsSent.length, 0, "queued hangup for ended call-b must be dropped and never sent")
  assert.equal(host.querySelector("[role='alert']"), null, "no error alert when stale queued hangup is dropped")
  const hangC = host.querySelector<HTMLButtonElement>("[data-agent-call-fullscreen='call-c'] [data-choice-id='hangup']")!
  assert.ok(hangC, "new call-c stays open")
  assert.equal(hangC.disabled, false, "new call-c Hang up is clean and enabled")
  assert.equal(hangC.getAttribute("aria-busy"), null, "new call-c Hang up does not inherit waiting state from call-b")
})

test("Row 2259: remote call banner offline-queued Hang up waits for fresh Call.status, survives audio_owner revert to Phone, drops if ended, and styles waiting banner Hang up", async t => {
  const host = document.createElement("div")
  host.className = "terminal-os"
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })

  const phoneId = id("phone-2259-remote")
  let listeners = new Set<() => void>()
  let kernelState: "connected" | "reconnecting" = "reconnecting"
  const makeKernelsSnapshot = () => ({
    order: [phoneId],
    byId: {
      [phoneId]: {
        id: phoneId,
        name: "Phone",
        shared: false,
        connectivity: kernelState === "connected" ? { state: "connected", protocol: 1066 } : { state: "reconnecting", since: Date.now() },
        link: kernelState === "connected" ? { state: "ready" } : { state: "reconnecting" },
        availability: { listed: true },
      },
    },
  })
  let kernelsSnapshot = makeKernelsSnapshot()
  const kernelsStore = {
    get: () => kernelsSnapshot,
    subscribe: (fn: () => void) => { listeners.add(fn); return () => { listeners.delete(fn) } },
  }
  const setKernelState = async (next: "connected" | "reconnecting") => {
    kernelState = next
    kernelsSnapshot = makeKernelsSnapshot()
    await act(async () => { for (const fn of [...listeners]) fn() })
  }

  let serverOpenCalls: Array<Record<string, unknown>> = []
  const hangupsSent: unknown[] = []
  let failFirstStatusOnce = false
  let resolveStatusRpc: (() => void) | null = null
  let holdStatusRpc = false
  const nav = {
    kernels: kernelsStore,
    watchKernelFeed: () => () => {},
    requestKernel: async (_kid: unknown, req: unknown) => {
      const op = (req as { Call?: { command?: { op?: string } } })?.Call?.command?.op
      if (op === "status") {
        if (holdStatusRpc) await new Promise<void>(resolve => { resolveStatusRpc = resolve })
        if (failFirstStatusOnce) {
          failFirstStatusOnce = false
          throw new TypeError("Failed to fetch")
        }
        return {
          Call: {
            result: {
              event: "status",
              status: {
                modem: { state: "watching", modem_id: "0" },
                voice_capable: true,
                open_calls: serverOpenCalls.map(call => ({ call, lines: [] })),
                missed_count: 0,
              },
            },
          },
        }
      }
      hangupsSent.push(req)
      return { Call: { result: { event: "call", call: { ...serverOpenCalls[0], state: "ended" }, lines: [], next_seq: 0 } } }
    },
  } as unknown as Navigator

  const makeRemoteEntry = (callId: string, reconnecting: boolean) => ({
    key: `${phoneId}:${callId}`,
    kernel: kernelsSnapshot.byId[phoneId] as unknown as OutlineKernel,
    call: {
      call_id: callId,
      direction: "inbound" as const,
      number: "+15550177",
      contact_name: "Sam",
      state: "active" as const,
      handler: { kind: "person" as const },
      voice_mode: "duplex" as const,
      audio_owner: { kind: "remote" as const, stream_id: `stream-${callId}` },
      muted: false,
      speaker: false,
      started_at_ms: 1_700_000_000_000,
      answered_at_ms: 1_700_000_002_000,
      missed: false,
    },
    streamId: `stream-${callId}`,
    reconnecting,
  })

  const renderRemote = async (callId: string, reconnecting: boolean) => {
    const entry = makeRemoteEntry(callId, reconnecting)
    await act(async () => {
      root.render(
        <IncomingCallSurface
          entries={[]}
          remoteCalls={[entry]}
          remoteAudioOverride={{ kernelId: phoneId, callId, streamId: `stream-${callId}`, state: "live", muted: false, micError: null, error: null }}
          device="desktop"
          compact={false}
          localKernelId={id("desktop-2259")}
          pendingKeys={new Set()}
          navigator={nav}
          onAnswer={() => {}}
          now={() => 1_700_000_010_000}
        />,
      )
    })
  }

  // Case 1: Remote call banner Hang up pressed while reconnecting. On reconnect, kernel detached remote audio
  // (audio_owner reverted to "phone") while call-r1 is STILL active on the phone, and remoteAudioController has no live session.
  // Must NOT fire before fresh Call.status; once fresh Call.status confirms call-r1 is open, sends callHangupRequest directly!
  serverOpenCalls = [{
    call_id: "call-r1", direction: "inbound", number: "+15550177", contact_name: "Sam", state: "active",
    handler: { kind: "person" }, audio_owner: { kind: "phone" },
    started_at_ms: 1_700_000_000_000, answered_at_ms: 1_700_000_002_000, audio: { muted: false, speaker: false }, missed: false,
  }]
  await renderRemote("call-r1", true)
  const hang1 = host.querySelector<HTMLButtonElement>("[data-remote-call-banner='call-r1'] [data-choice-id='hangup']")!
  assert.ok(hang1, "remote call banner rendered")
  assert.equal(hang1.disabled, false, "remote Hang up enabled while reconnecting")
  // Verify desktop banner Hang up waiting ring CSS is installed in document head.
  const headCss = [...document.head.querySelectorAll("style")].map(s => s.textContent ?? "").join("\n")
  assert.match(headCss, /\.incoming-call-banners\s+\.center-card-actions\s*>\s*\.button-danger\[aria-busy="true"\]::after/)
  assert.match(headCss, /\.incoming-call-banners\s+\.call-banner-actions\s*>\s*\.button-danger\[aria-busy="true"\]::after/)

  holdStatusRpc = true
  await act(async () => { hang1.click() })
  assert.equal(hang1.getAttribute("aria-busy"), "true", "remote Hang up shows waiting state while queued")
  assert.equal(hang1.disabled, true, "second click ignored while queued")
  assert.equal(hangupsSent.length, 0, "no hangup RPC while offline")

  // Flip connectivity to connected with stale banner still rendered: must still wait for fresh Call.status!
  await setKernelState("connected")
  await renderRemote("call-r1", false)
  assert.equal(hangupsSent.length, 0, "must not fire on stale pre-disconnect banner state before fresh Call.status")

  holdStatusRpc = false
  failFirstStatusOnce = true
  await act(async () => { resolveStatusRpc?.() })
  await new Promise(resolve => setTimeout(resolve, 350))
  await settle()
  assert.equal(hangupsSent.length, 1, "direct callHangupRequest sent once after retrying transient reconnect Failed to fetch and confirming call-r1 is still active")
  assert.deepEqual(hangupsSent[0], { Call: { command: { op: "hangup", call_id: "call-r1" } } })

  // Case 2: Remote call-r2 ended while offline and call-r3 opened -> reconnect drops queued hangup with 0 hangup RPCs.
  hangupsSent.length = 0
  await setKernelState("reconnecting")
  serverOpenCalls = [{
    call_id: "call-r3", direction: "inbound", number: "+15550188", contact_name: "Lee", state: "active",
    handler: { kind: "person" }, audio_owner: { kind: "phone" },
    started_at_ms: 1_700_000_030_000, answered_at_ms: 1_700_000_032_000, audio: { muted: false, speaker: false }, missed: false,
  }]
  await renderRemote("call-r2", true)
  const hang2 = host.querySelector<HTMLButtonElement>("[data-remote-call-banner='call-r2'] [data-choice-id='hangup']")!
  await act(async () => { hang2.click() })
  await setKernelState("connected")
  await settle()
  assert.equal(hangupsSent.length, 0, "queued remote hangup for already-ended call-r2 must be dropped without harming call-r3")
})

test("Row 2241: live agent call surfaces stay quiet without CallAudit.voice_fallback banner", async t => {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(() => {
    act(() => root.unmount())
    host.remove()
  })

  const phoneId = id("oneplus-voice-fallback")
  const phoneKernel = {
    id: phoneId,
    name: "mobian",
    shared: false,
    connectivity: { state: "connected", protocol: 1041 },
    availability: { listed: true },
  } as unknown as OutlineKernel

  const fallbackReason = "Live voice was unavailable: Your OpenAI account has no API credit. The phone's voice was used."
  const fallbackCall: CallSnapshot = {
    call_id: "call-voice-fallback",
    direction: "inbound",
    number: "+15550199",
    state: "active",
    handler: { kind: "agent", instruction: "Answer politely" },
    voice_mode: "cascade",
    voice_fallback: fallbackReason,
    started_at_ms: Date.UTC(2026, 11, 21, 3, 18),
    answered_at_ms: Date.UTC(2026, 11, 21, 3, 18, 2),
    muted: false,
    speaker: false,
    missed: false,
  }

  const openedVoiceSettings: string[] = []
  await act(async () => {
    root.render(
      <IncomingCallSurface
        entries={[]}
        agentCalls={[{ key: `${phoneId}:${fallbackCall.call_id}`, kernel: phoneKernel, call: fallbackCall, agentName: "Call agent" }]}
        device="phone"
        compact
        localKernelId={phoneId}
        pendingKeys={new Set()}
        onOpenDictationSettings={kernelId => openedVoiceSettings.push(kernelId)}
        onAnswer={() => {}}
      />,
    )
  })

  // 1. Row 2241: running agent call screen stays quiet (no "Using Standard" box during the live call; stays in Recents).
  const fullscreen = host.querySelector(`[data-agent-call-fullscreen="${fallbackCall.call_id}"]`)!
  assert.ok(fullscreen, "full-screen phone call mounted")
  assert.equal(fullscreen.querySelector("[data-call-voice-fallback]"), null, "full-screen agent call hides voice fallback banner")

  // 2. Desktop/remote floating agent call banner also stays quiet (no voice fallback banner mid-call).
  await act(async () => {
    root.render(
      <IncomingCallSurface
        entries={[]}
        agentCalls={[{ key: `${phoneId}:${fallbackCall.call_id}`, kernel: phoneKernel, call: fallbackCall, agentName: "Call agent" }]}
        device="desktop"
        compact={false}
        localKernelId={null}
        pendingKeys={new Set()}
        onOpenDictationSettings={kernelId => openedVoiceSettings.push(kernelId)}
        onAnswer={() => {}}
      />,
    )
  })
  const desktopBanner = document.body.querySelector(`[data-agent-call-banner="${fallbackCall.call_id}"]`)!
  assert.equal(desktopBanner?.querySelector("[data-call-voice-fallback]"), null, "desktop call banner hides voice fallback banner")

  // 3. Normal live-voice call without voice_fallback shows no fallback banner.
  const normalCall: CallSnapshot = { ...fallbackCall, call_id: "call-live-ok", voice_mode: "duplex", voice_fallback: undefined }
  await act(async () => {
    root.render(
      <IncomingCallSurface
        entries={[]}
        agentCalls={[{ key: `${phoneId}:${normalCall.call_id}`, kernel: phoneKernel, call: normalCall, agentName: "Call agent" }]}
        device="phone"
        compact
        localKernelId={phoneId}
        pendingKeys={new Set()}
        onOpenDictationSettings={kernelId => openedVoiceSettings.push(kernelId)}
        onAnswer={() => {}}
      />,
    )
  })
  assert.ok(!host.querySelector("[data-call-voice-fallback]"), "no fallback banner when call uses live voice normally")
})

test("Row 2241: taking over a voice-fallback agent call keeps the person-call screen quiet (no Using Standard box)", async t => {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(() => {
    act(() => root.unmount())
    host.remove()
  })

  const phoneId = id("oneplus-takeover-fallback")
  const phoneKernel = {
    id: phoneId,
    name: "mobian",
    shared: false,
    connectivity: { state: "connected", protocol: 1041 },
    availability: { listed: true },
  } as unknown as OutlineKernel

  const fallbackReason = "Live voice was unavailable: Your OpenAI account has no API credit. The phone's voice was used."
  const agentCall: CallSnapshot = {
    call_id: "call-takeover-fallback",
    direction: "inbound",
    number: "+15550177",
    state: "active",
    handler: { kind: "agent", instruction: "Answer politely" },
    voice_mode: "cascade",
    voice_fallback: fallbackReason,
    started_at_ms: Date.UTC(2026, 11, 21, 4, 10),
    answered_at_ms: Date.UTC(2026, 11, 21, 4, 10, 2),
    muted: false,
    speaker: false,
    missed: false,
  }
  const takenOverCall: CallSnapshot = {
    ...agentCall,
    handler: { kind: "person" },
    audio_owner: { kind: "phone" },
  }

  let takenOver = false
  const openedVoiceSettings: string[] = []
  const store = createDataStore({ principal: "person", persistence: null })
  const navigator = {
    dictation: {} as Navigator["dictation"],
    openViewLink: (() => ({
      send: async (request: Record<string, unknown>) => {
        if ("Call" in request) {
          const op = (request.Call as { command: { op: string } }).command.op
          if (op === "status") {
            return { Call: { result: { event: "status", status: { voice_capable: true, open_calls: [{ call: takenOverCall, lines: [] }], missed_count: 0 } } } }
          }
          if (op === "read") {
            return { Call: { result: { event: "call", call: takenOverCall, lines: [], next_seq: 0 } } }
          }
          if (op === "history") {
            return { Call: { result: { event: "history", calls: [] } } }
          }
        }
        return {}
      },
      subscribe: () => () => {},
      status: () => ({ state: "ready", protocol: 1041 }),
      onStatus: () => () => {},
      close: () => {},
    })) as unknown as Navigator["openViewLink"],
  }

  // 1. Start on agent-handled call with voice_fallback and tap Take over.
  await act(async () => {
    root.render(
      <DataProvider store={store}>
        <IncomingCallSurface
          entries={[]}
          agentCalls={[{ key: `${phoneId}:${agentCall.call_id}`, kernel: phoneKernel, call: agentCall, agentName: "Call agent" }]}
          device="phone"
          compact
          localKernelId={phoneId}
          pendingKeys={new Set()}
          navigator={navigator}
          onOpenDictationSettings={kernelId => openedVoiceSettings.push(kernelId)}
          onAgentCallAction={(_entry, action) => { if (action === "take_over") takenOver = true }}
          onAnswer={() => {}}
        />
      </DataProvider>,
    )
  })
  const takeOverBtn = host.querySelector<HTMLButtonElement>('[data-choice-id="take_over"]')!
  assert.ok(takeOverBtn, "agent call exposes Take over button")
  await act(async () => { takeOverBtn.click() })
  assert.equal(takenOver, true, "Take over action dispatched")

  // 2. Kernel transitions handler to person while preserving audit.voice_fallback -> renders PhoneWindow inside CallScreen modal.
  store.put(phoneStatusResource, phoneId, undefined, { voice_capable: true, open_calls: [takenOverCall], missed_count: 0 })
  await act(async () => {
    root.render(
      <DataProvider store={store}>
        <IncomingCallSurface
          entries={[]}
          agentCalls={[]}
          answered={[{ kernel: phoneKernel, callId: takenOverCall.call_id, call: takenOverCall }]}
          device="phone"
          compact
          localKernelId={phoneId}
          pendingKeys={new Set()}
          navigator={navigator}
          onOpenDictationSettings={kernelId => openedVoiceSettings.push(kernelId)}
          onAnswer={() => {}}
        />
      </DataProvider>,
    )
  })
  for (let i = 0; i < 15 && !host.querySelector('[data-phone-incall="call-takeover-fallback"]'); i++) await settle()

  const modalDialog = host.querySelector<HTMLDialogElement>('dialog.call-layer[aria-label="Phone call"]')!
  assert.ok(modalDialog, "taken-over local person call renders inside CallScreen modal")
  assert.equal(modalDialog.querySelector("[data-call-voice-fallback]"), null, "taken-over person call stays quiet with no Using Standard box")
})

test("row 2241: Sent to call agent note disappears after 4 s and agent call audioError clears after 5 s", async t => {
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => { root.unmount() }); host.remove() })
  const phoneId = id("phone-timers-2241")
  const kernel = { id: phoneId, name: "Phone", shared: false, connectivity: { state: "connected", protocol: 1066 }, availability: { listed: true } } as unknown as OutlineKernel
  const activeCall: CallSnapshot = {
    call_id: "call-agent-timer",
    direction: "outbound",
    number: "+15550199",
    state: "active",
    handler: { kind: "agent", instruction: "Ask about hours" },
    voice_mode: "duplex",
    started_at_ms: 1_000,
    answered_at_ms: 2_000,
    muted: false,
    speaker: false,
    missed: false,
  }
  const sent: string[] = []
  t.mock.timers.enable({ apis: ["setTimeout"] })
  try {
    await act(async () => {
      root.render(
        <IncomingCallSurface
          entries={[]}
          agentCalls={[{ key: `${phoneId}:${activeCall.call_id}`, kernel, call: activeCall, agentName: "Call agent" }]}
          device="phone"
          compact
          localKernelId={phoneId}
          pendingKeys={new Set()}
          onGuideAgentCall={async (_entry, text) => { sent.push(text) }}
          onAnswer={() => {}}
        />,
      )
    })
    const input = host.querySelector<HTMLInputElement>("[data-phone-call-prompt] input")!
    const setVal = Object.getOwnPropertyDescriptor(input.ownerDocument.defaultView!.HTMLInputElement.prototype, "value")!.set!
    await act(async () => {
      setVal.call(input, "Ask about Tuesday")
      input.dispatchEvent(new input.ownerDocument.defaultView!.Event("input", { bubbles: true }))
    })
    await act(async () => { host.querySelector<HTMLButtonElement>("[data-action='send-call-guidance']")!.click() })
    await act(async () => { await Promise.resolve(); await Promise.resolve() })
    assert.deepEqual(sent, ["Ask about Tuesday"])
    assert.equal(host.querySelector("[data-call-guidance-note]")?.textContent, "Sent to call agent.")
    await act(async () => { t.mock.timers.tick(3_900) })
    assert.equal(host.querySelector("[data-call-guidance-note]")?.textContent, "Sent to call agent.")
    await act(async () => { t.mock.timers.tick(100) })
    assert.equal(host.querySelector("[data-call-guidance-note]"), null, "Sent to call agent clears after 4 s")
  } finally {
    t.mock.timers.reset()
  }
})

test("Row 2259: small call bar and locked call screen Hang up works at once, once, when speaker, mute, handover, or status hangs", async t => {
  type HangCase = "speaker" | "mute" | "handover" | "status"
  for (const surface of ["small-bar", "locked-screen"] as const) {
    for (const hangCase of ["speaker", "mute", "handover", "status"] as const satisfies readonly HangCase[]) {
      const host = document.createElement("div")
      document.body.append(host)
      const root = createRoot(host)
      t.after(async () => { await act(async () => { root.unmount() }); host.remove() })

      const phoneId = id(`phone-2259-${surface}-${hangCase}`)
      const kernel = {
        id: phoneId,
        name: "Phone",
        shared: false,
        connectivity: { state: "connected", protocol: 1066 },
        availability: { listed: true },
      } as unknown as OutlineKernel

      const call: CallSnapshot = {
        call_id: `call-2259-${surface}-${hangCase}`,
        direction: "inbound",
        number: "+15550101",
        contact_name: "Ada Example",
        state: "active",
        handler: { kind: "person" },
        audio_owner: { kind: "phone" },
        voice_mode: "none",
        muted: false,
        speaker: false,
        started_at_ms: 10_000,
        answered_at_ms: 12_000,
        missed: false,
      }
      const readyStatus: PhoneStatus = {
        voice_capable: true,
        call_agent: { provider: "openai", model: "gpt-4o", account_id: null, name: "Call agent", availability: { state: "ready" } },
        open_calls: [call],
        missed_count: 0,
      }
      const store = createDataStore({ principal: "person", persistence: null })
      store.put(phoneStatusResource, phoneId, undefined, readyStatus)

      let hangupCount = 0
      let resolveSlow: ((value: unknown) => void) | null = null
      let resolveHangup: ((value: unknown) => void) | null = null
      let statusHung = false
      const wireCall = (c: CallSnapshot) => ({
        call_id: c.call_id,
        direction: c.direction,
        number: c.number,
        contact_name: c.contact_name,
        state: c.state,
        handler: c.handler,
        audio_owner: c.audio_owner,
        audio: { muted: c.muted, speaker: c.speaker },
        voice_mode: c.voice_mode,
        started_at_ms: c.started_at_ms,
        answered_at_ms: c.answered_at_ms,
        ended_at_ms: c.ended_at_ms,
        missed: c.missed,
      })

      const sendRequest = async (request: Record<string, unknown>) => {
        if (!("Call" in request)) return {}
        const cmd = (request.Call as { command: { op: string } }).command
        if (cmd.op === "status") {
          if (hangCase === "status") {
            statusHung = true
            return await new Promise(resolve => { resolveSlow = resolve })
          }
          return {
            Call: {
              result: {
                event: "status",
                status: {
                  modem: { state: "watching", modem_id: "0" },
                  call_agent: readyStatus.call_agent,
                  open_calls: [{ call: wireCall(call), lines: [] }],
                  missed_count: 0,
                },
              },
            },
          }
        }
        if (cmd.op === "history") return { Call: { result: { event: "history", calls: [] } } }
        if (cmd.op === "read") return { Call: { result: { event: "call", call: wireCall(call), lines: [], next_seq: 0 } } }
        if (cmd.op === "set_audio_route" && (hangCase === "speaker" || hangCase === "mute")) {
          return await new Promise(resolve => { resolveSlow = resolve })
        }
        if (cmd.op === "hand_to_agent" && hangCase === "handover") {
          return await new Promise(resolve => { resolveSlow = resolve })
        }
        if (cmd.op === "hangup") {
          hangupCount++
          return await new Promise(resolve => { resolveHangup = resolve })
        }
        return { Call: { result: { event: "call", call: wireCall(call), lines: [], next_seq: 0 } } }
      }

      const listeners = new Set<(event: unknown) => void>()
      const nav = {
        dictation: {} as Navigator["dictation"],
        requestKernel: (async (_kernelId: unknown, request: KernelRequest) => sendRequest(request as Record<string, unknown>)) as unknown as Navigator["requestKernel"],
        openViewLink: (() => ({
          send: sendRequest,
          subscribe: (_req: unknown, onEvent: (e: unknown) => void) => {
            listeners.add(onEvent)
            return () => { listeners.delete(onEvent) }
          },
          status: () => ({ state: "ready", protocol: 1066 }),
          onStatus: (cb: (s: unknown) => void) => {
            if (hangCase === "status") setTimeout(() => cb({ state: "ready", protocol: 1066 }), 0)
            return () => {}
          },
          close: () => {},
        })) as unknown as Navigator["openViewLink"],
      }

      await act(async () => {
        root.render(
          <DataProvider store={store}>
            <IncomingCallSurface
              entries={[]}
              answered={[{ kernel, callId: call.call_id, call }]}
              device={surface === "locked-screen" ? "phone" : "desktop"}
              compact={surface === "locked-screen"}
              locked={surface === "locked-screen"}
              localKernelId={surface === "locked-screen" ? phoneId : null}
              pendingKeys={new Set()}
              navigator={nav}
              onAnswer={() => {}}
            />
          </DataProvider>,
        )
      })
      await settle()

      const rootSel = surface === "locked-screen"
        ? `[data-phone-incall="${call.call_id}"]`
        : `[data-person-call-banner="${call.call_id}"]`
      assert.ok(host.querySelector(rootSel), `${surface}/${hangCase}: call UI mounted`)

      if (hangCase === "speaker") {
        await act(async () => { host.querySelector<HTMLButtonElement>(`${rootSel} [data-action='phone-speaker']`)!.click() })
        assert.equal(host.querySelector<HTMLButtonElement>(`${rootSel} [data-action='phone-speaker']`)?.getAttribute("aria-busy"), "true", `${surface}: speaker shows waiting`)
      } else if (hangCase === "mute") {
        await act(async () => { host.querySelector<HTMLButtonElement>(`${rootSel} [data-action='phone-mute']`)!.click() })
        assert.equal(host.querySelector<HTMLButtonElement>(`${rootSel} [data-action='phone-mute']`)?.getAttribute("aria-busy"), "true", `${surface}: mute shows waiting`)
      } else if (hangCase === "handover") {
        await act(async () => { host.querySelector<HTMLButtonElement>(`${rootSel} [data-action='phone-hand-to-agent']`)!.click() })
      } else if (hangCase === "status") {
        assert.equal(statusHung, true, `${surface}: status request is hanging`)
      }

      const hangupBtn = host.querySelector<HTMLButtonElement>(`${rootSel} [data-action='phone-hangup']`)!
      assert.equal(hangupBtn.disabled, false, `${surface}/${hangCase}: Hang up stays enabled while ${hangCase} hangs`)

      await act(async () => { hangupBtn.click() })
      assert.equal(hangupCount, 1, `${surface}/${hangCase}: Hang up goes to kernel at once`)
      assert.equal(hangupBtn.disabled, true, `${surface}/${hangCase}: Hang up shows waiting while its own request runs`)
      assert.equal(hangupBtn.getAttribute("aria-busy"), "true", `${surface}/${hangCase}: Hang up sets aria-busy while running`)

      await act(async () => { hangupBtn.click() })
      assert.equal(hangupCount, 1, `${surface}/${hangCase}: second Hang up press while running is ignored`)

      const ended: CallSnapshot = { ...call, state: "ended", ended_at_ms: 52_000 }
      await act(async () => {
        resolveHangup!({ Call: { result: { event: "call", call: wireCall(ended), lines: [], next_seq: 0 } } })
      })
      await settle()
      assert.equal(Boolean(host.querySelector(rootSel)), false, `${surface}/${hangCase}: screen clears ended call even while ${hangCase} hangs`)

      if (resolveSlow && hangCase !== "status") {
        await act(async () => {
          resolveSlow!({ Call: { result: { event: "call", call: wireCall(call), lines: [], next_seq: 0 } } })
        })
        await settle()
        assert.equal(Boolean(host.querySelector(rootSel)), false, `${surface}/${hangCase}: late slow reply does not resurrect ended call`)
      }
    }
  }
  const bannerStyle = document.head.querySelector<HTMLStyleElement>('style[data-chariox-sheet="incoming-call-surface"]')?.textContent ?? ""
  assert.match(bannerStyle, /\.person-call-control\[aria-busy="true"\]::after(?:\s*,\s*[^{]+)?\s*\{[^}]*animation:\s*phone-control-spin\b/, "small call bar waiting control renders visible spinner via ::after")
  assert.match(bannerStyle, /\.button-danger\[data-action="phone-hangup"\]\[aria-busy="true"\]::after(?:\s*,\s*[^{]+)?\s*\{[^}]*animation:\s*phone-control-spin\b/, "small call bar waiting Hang up renders visible spinner via ::after")
})

test("Row 1811: active call over locked phone screen hides the DTMF keypad and closes it if the screen locks mid-call", async t => {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(() => {
    act(() => root.unmount())
    host.remove()
  })

  const phoneId = id("phone-1811")
  const phoneKernel = {
    id: phoneId,
    name: "mobian",
    shared: false,
    connectivity: { state: "connected", protocol: 1051 },
    availability: { listed: true },
  } as unknown as OutlineKernel
  const activeCall: CallSnapshot = {
    call_id: "call-locked-1811",
    direction: "inbound",
    state: "active",
    number: "+491705550181",
    contact_name: "Ada",
    handler: { kind: "person" },
    audio_owner: { kind: "phone" },
    voice_mode: "cascade",
    muted: false,
    speaker: false,
    missed: false,
    started_at_ms: 1000,
    answered_at_ms: 2000,
  }
  // A phone with a call agent offers it below the controls; over the lock the reason why not stands in the same place.
  const callAgent = { provider: "openai", model: "demo-model", account_id: null, name: "Assistant", availability: { state: "ready" as const } }
  const store = createDataStore({ principal: "person", persistence: null })
  store.put(phoneStatusResource, phoneId, undefined, { voice_capable: true, open_calls: [activeCall], missed_count: 0, call_agent: callAgent })
  const navigator = {
    dictation: {} as Navigator["dictation"],
    openViewLink: (() => ({
      send: async (request: Record<string, unknown>) => {
        if ("Call" in request) {
          const op = (request.Call as { command: { op: string } }).command.op
          if (op === "status") {
            return { Call: { result: { event: "status", status: { voice_capable: true, open_calls: [{ call: activeCall, lines: [] }], missed_count: 0, call_agent: callAgent } } } }
          }
          if (op === "read") {
            return { Call: { result: { event: "call", call: activeCall, lines: [], next_seq: 0 } } }
          }
          if (op === "history") {
            return { Call: { result: { event: "history", calls: [] } } }
          }
        }
        return {}
      },
      subscribe: () => () => {},
      status: () => ({ state: "ready", protocol: 1051 }),
      onStatus: () => () => {},
      close: () => {},
    })) as unknown as Navigator["openViewLink"],
  }
  const renderCall = async (locked: boolean) => {
    await act(async () => {
      root.render(
        <DataProvider store={store}>
          <IncomingCallSurface
            entries={[]}
            agentCalls={[]}
            answered={[{ kernel: phoneKernel, callId: activeCall.call_id, call: activeCall }]}
            device="phone"
            compact
            locked={locked}
            localKernelId={phoneId}
            pendingKeys={new Set()}
            navigator={navigator}
            onAnswer={() => {}}
          />
        </DataProvider>,
      )
    })
    for (let i = 0; i < 15 && !host.querySelector('[data-phone-incall="call-locked-1811"]'); i++) await settle()
  }

  // 1. Locked screen: active call shows Mute, Speaker, and Hang up, but no Keypad button or DTMF pad.
  await renderCall(true)
  const lockedModal = host.querySelector<HTMLDialogElement>('dialog.call-layer[aria-label="Phone call"]')!
  assert.ok(lockedModal, "active call renders full-screen over lock screen")
  assert.equal(lockedModal.getAttribute("data-over-lock"), "true")
  const lockedInCall = lockedModal.querySelector<HTMLElement>('[data-phone-incall="call-locked-1811"]')!
  assert.equal(lockedInCall.getAttribute("data-locked"), "true")
  assert.ok(lockedInCall.querySelector('[data-action="phone-mute"]'), "Mute stays available while locked")
  assert.ok(lockedInCall.querySelector('[data-action="phone-speaker"]'), "Speaker stays available while locked")
  assert.ok(lockedInCall.querySelector('[data-action="phone-hangup"]'), "Hang up stays available while locked")
  assert.equal(lockedInCall.querySelector('[data-action="phone-keypad"]'), null, "DTMF keypad toggle must be hidden while locked")
  assert.equal(lockedInCall.querySelector('[data-incall-keypad]'), null, "DTMF keypad must not render while locked")

  const emptyPlace = lockedInCall.querySelector<HTMLElement>(".phone-hand-over")!
  assert.equal(emptyPlace.childElementCount + emptyPlace.textContent!.length, 0, "the place of the line for the agent stands empty while locked")
  assert.ok(lockedInCall.querySelector('[data-action="phone-hand-to-agent"]'), "the button for the agent stays while locked")

  // 2. Unlocked screen: Keypad button appears and opens the DTMF keypad normally.
  await renderCall(false)
  const unlockedInCall = host.querySelector<HTMLElement>('[data-phone-incall="call-locked-1811"]')!
  assert.equal(unlockedInCall.getAttribute("data-locked"), null)
  const keypadBtn = unlockedInCall.querySelector<HTMLButtonElement>('[data-action="phone-keypad"]')!
  assert.ok(keypadBtn, "Keypad button is available once unlocked")
  await act(async () => { keypadBtn.click() })
  assert.ok(unlockedInCall.querySelector('[data-incall-keypad]'), "DTMF keypad opens when unlocked")

  // 3. Locking mid-call immediately closes and hides the open DTMF keypad, and unlocking later keeps it closed.
  await renderCall(true)
  assert.equal(host.querySelector('[data-action="phone-keypad"]'), null, "Keypad button disappears on lock")
  assert.equal(host.querySelector('[data-incall-keypad]'), null, "Open DTMF keypad closes immediately on lock")

  await renderCall(false)
  assert.ok(host.querySelector('[data-action="phone-keypad"]'), "Keypad button returns on unlock")
  assert.equal(host.querySelector('[data-incall-keypad]'), null, "DTMF keypad stays closed after re-unlocking")

  // 4. Over-lock dialog.call-layer (rendered outside .shell while .shell is inert) keeps identical typography, circular control buttons, and 68px round Hang up.
  const css = [...document.querySelectorAll("style")].map(el => el.textContent ?? "").join("\n")
  assert.match(
    css,
    /\.terminal-os :is\([^)]*\.call-layer \.phone-incall[^)]*\) \.phone-incall-controls \.phone-control-btn\s*\{[^}]*border-radius:\s*50%;/,
    "over-lock dialog.call-layer keeps circular Mute/Speaker buttons outside .shell",
  )
  assert.match(
    css,
    /\.terminal-os :is\([^)]*\.call-layer \.phone-incall[^)]*\) \.phone-conversation-actions\s*>\s*button\.button-danger\[data-solid=true\]\s*\{[^}]*?width:\s*calc\(68 \* var\(--px\)\);[^}]*height:\s*calc\(68 \* var\(--px\)\);[^}]*border-radius:\s*50%;/,
    "over-lock dialog.call-layer keeps circular 68px red Hang up button outside .shell",
  )

  const chromePath = [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome-stable", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((candidate): candidate is string => Boolean(candidate && existsSync(candidate)))
  if (!chromePath) {
    if (process.env.REQUIRE_BROWSER_TESTS === "1" || process.env.CI === "true") {
      assert.fail("Chrome/Chromium binary is required when REQUIRE_BROWSER_TESTS=1 or CI=true")
    }
    return
  }

  // Capture rendered markup for active call (unlocked vs locked) and ringing call (unlocked vs locked)
  await renderCall(false)
  const unlockedCallMarkup = host.innerHTML
  await renderCall(true)
  const lockedCallMarkup = host.innerHTML

  const incomingEntry = {
    key: "k-ring-1811",
    kernel: phoneKernel,
    card: {
      cardId: "call-ring-1811",
      roomId: "kernel-access",
      snoozedUntilMs: null,
      origin: { kind: "app" as const, label: "Phone", appId: "builtin:phone", appName: "Phone", agentId: null, agentName: null, roomTitle: null, itemTarget: null },
      delivery: "banner_and_sound" as const,
      kind: "needs_you" as const,
      interaction: {
        id: "call-ring-1811",
        cardType: "incoming_call",
        agentId: null,
        shownInAgentId: null,
        askerName: null,
        kind: "choice" as const,
        level: "info" as const,
        title: "+44 770 0900050",
        message: "Incoming call",
        call: { number: "+447700900050", contactName: null, machineId: "oneplus", machineName: null },
        requestedAtMs: 1,
        choices: [
          { id: "answer", label: "Answer", style: "primary" as const, description: undefined, unlock: null, requiresPasskey: false },
          { id: "decline", label: "Decline", style: "danger" as const, description: undefined, unlock: null, requiresPasskey: false },
        ],
        customChoice: null,
      },
    },
    roomTitle: null,
    answerable: true,
    reconnecting: false,
    muted: false,
  }
  const renderRinging = async (locked: boolean) => {
    await act(async () => {
      root.render(
        <DataProvider store={store}>
          <IncomingCallSurface
            entries={[incomingEntry]}
            agentCalls={[]}
            answered={[]}
            device="phone"
            compact={true}
            locked={locked}
            localKernelId={phoneId}
            pendingKeys={new Set()}
            navigator={navigator}
            onAnswer={() => {}}
          />
        </DataProvider>,
      )
    })
    await settle()
  }
  await renderRinging(false)
  const unlockedRingMarkup = host.innerHTML
  await renderRinging(true)
  const lockedRingMarkup = host.innerHTML

  const headStyles = [...document.head.querySelectorAll("style")].map(style => style.outerHTML).join("")
  // Page and panel get two colours here, as in a person's look: a screen that takes the other one shows.
  const wrapPage = (markup: string, insideShell: boolean) => `<!doctype html><html data-theme="light"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><style>${stylesheet}\n${terminalOsStyles}\n${phoneTypeStyles}</style>${headStyles}</head><body style="margin:0"><div class="terminal-os" data-look="opal-light" data-density="comfortable" style="--paper: rgb(248, 247, 239); --panel: rgb(255, 249, 233)">${insideShell ? `<div class="shell variant-a">${markup}</div>` : `<div class="shell variant-a" data-shell-locked="true" inert></div>${markup}`}</div></body></html>`

  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  try {
    const measureActive = async (html: string) => {
      const tab = await browser.newPage({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true })
      await tab.setContent(html)
      const out = await tab.evaluate(() => {
        const dialog = document.querySelector<HTMLDialogElement>("dialog.call-layer")!
        if (!dialog.open) dialog.setAttribute("open", "")
        const metrics = (sel: string) => {
          const el = document.querySelector<HTMLElement>(sel)!
          const r = el.getBoundingClientRect()
          const cs = getComputedStyle(el)
          return {
            left: Math.round(r.left),
            top: Math.round(r.top),
            width: Math.round(r.width),
            height: Math.round(r.height),
            fontSize: cs.fontSize,
            lineHeight: cs.lineHeight,
            fontWeight: cs.fontWeight,
            borderRadius: cs.borderRadius,
            bg: cs.backgroundColor,
            color: cs.color,
          }
        }
        return {
          ground: getComputedStyle(dialog).backgroundColor,
          avatar: metrics(".phone-incall > .contacts-avatar"),
          caller: metrics("h2.incoming-call-screen-caller"),
          status: metrics("[data-call-status-line]"),
          mute: metrics('[data-action="phone-mute"]'),
          muteLabel: metrics('[data-action="phone-mute"] > span'),
          speaker: metrics('[data-action="phone-speaker"]'),
          hangup: metrics('[data-action="phone-hangup"]'),
        }
      })
      await tab.close()
      return out
    }
    const unlockedMetrics = await measureActive(wrapPage(unlockedCallMarkup, true))
    const lockedMetrics = await measureActive(wrapPage(lockedCallMarkup, false))
    assert.deepEqual(lockedMetrics.caller, unlockedMetrics.caller, "caller number/name must keep exact computed size and position over lock")
    assert.deepEqual(lockedMetrics.avatar, unlockedMetrics.avatar, "caller avatar must keep exact computed size and position over lock")
    assert.deepEqual(lockedMetrics.status, unlockedMetrics.status, "call status line must keep exact computed size and position over lock")
    assert.deepEqual(lockedMetrics.mute, unlockedMetrics.mute, "Mute button must keep exact round size and vertical position over lock")
    assert.deepEqual(lockedMetrics.muteLabel, unlockedMetrics.muteLabel, "Mute label must keep exact font size over lock")
    assert.deepEqual(lockedMetrics.speaker, unlockedMetrics.speaker, "Speaker button must keep exact round size and vertical position over lock")
    assert.deepEqual(lockedMetrics.hangup, unlockedMetrics.hangup, "Hang up button must keep exact 68px round size, color, and position over lock")

    const measureRinging = async (html: string) => {
      const tab = await browser.newPage({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true })
      await tab.setContent(html)
      const out = await tab.evaluate(() => {
        const dialog = document.querySelector<HTMLDialogElement>("dialog.call-layer")!
        if (!dialog.open) dialog.setAttribute("open", "")
        const metrics = (sel: string) => {
          const el = document.querySelector<HTMLElement>(sel)!
          const r = el.getBoundingClientRect()
          const cs = getComputedStyle(el)
          return {
            height: Math.round(r.height),
            fontSize: cs.fontSize,
            lineHeight: cs.lineHeight,
            borderRadius: cs.borderRadius,
            bg: cs.backgroundColor,
            color: cs.color,
          }
        }
        return {
          ground: getComputedStyle(dialog).backgroundColor,
          caller: metrics("h2.incoming-call-screen-caller"),
          kicker: metrics("[data-incoming-call-kicker]"),
          badge: metrics(".incoming-call-screen-badge"),
          decline: metrics('[data-choice-id="decline"]'),
          answer: metrics('[data-choice-id="answer"]'),
        }
      })
      await tab.close()
      return out
    }
    const unlockedRing = await measureRinging(wrapPage(unlockedRingMarkup, true))
    const lockedRing = await measureRinging(wrapPage(lockedRingMarkup, false))
    assert.equal(unlockedRing.ground, "rgb(248, 247, 239)", "the ringing screen stands on the page's own ground")
    assert.deepEqual(
      [lockedRing.ground, unlockedMetrics.ground, lockedMetrics.ground],
      [unlockedRing.ground, unlockedRing.ground, unlockedRing.ground],
      "ringing and answered, locked and open share one ground: nothing changes colour at unlocking or answering",
    )
    assert.deepEqual(lockedRing.caller, unlockedRing.caller, "ringing caller heading must keep exact computed size over lock")
    assert.deepEqual(lockedRing.kicker, unlockedRing.kicker, "ringing kicker must keep exact computed size over lock")
    assert.deepEqual(lockedRing.badge, unlockedRing.badge, "ringing badge must keep exact styling over lock")
    assert.deepEqual(lockedRing.decline, unlockedRing.decline, "ringing Decline button must keep exact height and colors over lock")
    assert.deepEqual(lockedRing.answer, unlockedRing.answer, "ringing Answer button must keep exact height and colors over lock")
  } finally {
    await browser.close()
  }
})

test("row 2370: a known caller shows their initials while it rings, and a caller without a name the phone sign", async t => {
  const phoneKernel = new FakeKernel(id("phone-1"))
  const entries: KernelEntry[] = [
    { kernelId: id("phone-1"), displayName: "Personal phone", machineId: "oneplus", machineName: "oneplus-6", issuer: "cloud", presence: "online" },
  ]
  phoneKernel.kernelAccessInteractions = [incomingCallInteraction("c-anna", "+491705550101", "Anna Example")]
  const shell = await mount(t, { kernels: [phoneKernel], entries, compact: true })
  await act(async () => { phoneKernel.setStatus({ state: "ready", protocol: 1037 }) })
  await settle()
  const badge = () => shell.doc.querySelector<HTMLElement>("[data-incoming-call-fullscreen] .incoming-call-screen-badge")!
  assert.equal(badge().textContent, "AE")
  assert.equal(badge().querySelector(".icon-phone"), null)
  assert.equal(badge().getAttribute("aria-hidden"), "true", "the name beside it is what is read out")

  const unknown = new FakeKernel(id("phone-1"))
  unknown.kernelAccessInteractions = [incomingCallInteraction("c-number", "+491705550102")]
  const other = await mount(t, { kernels: [unknown], entries, compact: true })
  await act(async () => { unknown.setStatus({ state: "ready", protocol: 1037 }) })
  await settle()
  const sign = other.doc.querySelector<HTMLElement>("[data-incoming-call-fullscreen] .incoming-call-screen-badge")!
  assert.ok(sign.querySelector(".icon-phone"))
  assert.equal(sign.textContent, "")
})

test("row 1553 failed Answer or Decline shows a plain-language alert on the phone call screen and clears on retry", async t => {
  const phoneKernel = new FakeKernel(id("phone-1"))
  const entries: KernelEntry[] = [
    { kernelId: id("phone-1"), displayName: "Personal phone", machineId: "oneplus", machineName: "oneplus-6", issuer: "cloud", presence: "online" },
  ]
  phoneKernel.kernelAccessInteractions = [incomingCallInteraction("c-err-1", "+491705550101", "Anna")]
  let failMessage: string | null = "The modem is busy"
  const send = phoneKernel.send.bind(phoneKernel)
  phoneKernel.send = (async (request: KernelRequest) => {
    if ("RespondToInteraction" in request && failMessage) {
      throw new Error(failMessage)
    }
    return send(request)
  }) as typeof phoneKernel.send

  const shell = await mount(t, { kernels: [phoneKernel], entries, compact: true })
  await act(async () => { phoneKernel.setStatus({ state: "ready", protocol: 1037 }) })
  await settle()

  const screen = () => shell.doc.querySelector<HTMLElement>("[data-incoming-call-fullscreen='call-ring-c-err-1']")
  assert.ok(screen())
  assert.equal(screen()!.querySelector("[data-call-action-error]"), null)

  // Failed Answer keeps the call screen open and shows the reason in plain words.
  await shell.click("[data-incoming-call-fullscreen='call-ring-c-err-1'] [data-choice-id='answer']")
  await settle()
  assert.ok(screen(), "call screen comes back when Answer fails")
  const answerAlert = screen()!.querySelector<HTMLElement>("[data-call-action-error]")
  assert.ok(answerAlert, "failed Answer shows an error alert on the call screen")
  assert.equal(answerAlert.getAttribute("role"), "alert")
  assert.match(answerAlert.textContent ?? "", /Couldn’t answer the call.*modem is busy/i)
  assert.doesNotMatch(answerAlert.textContent ?? "", /\bkernel\b/i)

  // Failed Decline updates the alert on the call screen.
  failMessage = "Call could not be declined"
  await shell.click("[data-incoming-call-fullscreen='call-ring-c-err-1'] [data-choice-id='decline']")
  await settle()
  const declineAlert = screen()!.querySelector<HTMLElement>("[data-call-action-error]")
  assert.ok(declineAlert, "failed Decline shows an error alert on the call screen")
  assert.match(declineAlert.textContent ?? "", /Couldn’t decline the call.*Call could not be declined/i)

  // Succeeding on retry closes the call screen cleanly.
  failMessage = null
  await shell.click("[data-incoming-call-fullscreen='call-ring-c-err-1'] [data-choice-id='answer']")
  await settle()
  assert.equal(screen(), null, "call screen closes once Answer succeeds")
})

test("row 2241: a failed Answer on the ringing screen goes by itself after 5 s and the call keeps ringing", async t => {
  const phoneKernel = new FakeKernel(id("phone-1"))
  const entries: KernelEntry[] = [
    { kernelId: id("phone-1"), displayName: "Personal phone", machineId: "oneplus", machineName: "oneplus-6", issuer: "cloud", presence: "online" },
  ]
  phoneKernel.kernelAccessInteractions = [incomingCallInteraction("c-err-5s", "+491705550101", "Anna")]
  const send = phoneKernel.send.bind(phoneKernel)
  phoneKernel.send = (async (request: KernelRequest) => {
    if ("RespondToInteraction" in request) throw new Error("The modem is busy")
    return send(request)
  }) as typeof phoneKernel.send
  const shell = await mount(t, { kernels: [phoneKernel], entries, compact: true })
  await act(async () => { phoneKernel.setStatus({ state: "ready", protocol: 1037 }) })
  await settle()

  const screen = () => shell.doc.querySelector<HTMLElement>("[data-incoming-call-fullscreen='call-ring-c-err-5s']")
  const errorShown = () => Boolean(screen()?.querySelector("[data-call-action-error]"))
  t.mock.timers.enable({ apis: ["setTimeout"] })
  try {
    await act(async () => { screen()!.querySelector<HTMLButtonElement>("[data-choice-id='answer']")!.click() })
    assert.ok(errorShown(), "the failure shows on the call screen")
    await act(async () => { t.mock.timers.tick(4_900) })
    assert.ok(errorShown(), "it still shows just before 5 s")
    await act(async () => { t.mock.timers.tick(100) })
    assert.equal(errorShown(), false, "it is gone after 5 s")
    assert.equal(screen()?.querySelector<HTMLButtonElement>("[data-choice-id='answer']")?.disabled, false, "the call still rings and can be answered")
  } finally {
    t.mock.timers.reset()
  }
})

test("row 1553 failed Decline over the lock screen shows the error on the locked call screen", async t => {
  const phoneKernel = new FakeKernel(id("phone-1"))
  const entries: KernelEntry[] = [
    { kernelId: id("phone-1"), displayName: "Personal phone", machineId: "oneplus", machineName: "oneplus-6", issuer: "cloud", presence: "online" },
  ]
  phoneKernel.kernelAccessInteractions = [incomingCallInteraction("c-lock-err", "+491705550101", "Anna")]
  const send = phoneKernel.send.bind(phoneKernel)
  phoneKernel.send = (async (request: KernelRequest) => {
    if ("Device" in request) {
      const cmd = (request.Device as { command?: { op?: string; action?: string } }).command
      if (cmd?.op === "lock" && cmd.action === "status") {
        return {
          Device: {
            result: {
              op: "lock",
              lock: {
                pin_configured: true,
                locked: true,
                chariox_locked: true,
                shell_locked: false,
                screen_blanked: false,
                auto_lock_secs: 300,
                failed_attempts: 0,
                enforced_for_client: true,
                do_not_disturb: false,
              },
            },
          },
        } as never
      }
    }
    if ("RespondToInteraction" in request) {
      throw new Error("Permission refused")
    }
    return send(request)
  }) as typeof phoneKernel.send

  const shell = await mount(t, { kernels: [phoneKernel], entries, compact: true, localKernelId: id("phone-1") })
  await act(async () => { phoneKernel.setStatus({ state: "ready", protocol: 1040 }) })
  await settle()

  const screen = () => shell.doc.querySelector<HTMLElement>("[data-incoming-call-fullscreen='call-ring-c-lock-err']")
  assert.ok(screen())
  assert.equal(screen()!.dataset.overLock, "true", "incoming call renders over the lock screen")
  await shell.click("[data-incoming-call-fullscreen='call-ring-c-lock-err'] [data-choice-id='decline']")
  await settle()
  const alert = screen()?.querySelector<HTMLElement>("[data-call-action-error]")
  assert.ok(alert, "failed Decline shows its alert directly on the locked call screen")
  assert.match(alert.textContent ?? "", /Couldn’t decline the call.*Permission refused/i)
})

test("row 1553 failed Decline on another device's incoming call banner shows the alert even without a call agent", async t => {
  const phoneKernel = new FakeKernel(id("phone-1"))
  const entries: KernelEntry[] = [
    { kernelId: id("phone-1"), displayName: "Personal phone", machineId: "oneplus", machineName: "oneplus-6", issuer: "cloud", presence: "online" },
  ]
  const baseCard = incomingCallInteraction("c-banner-err", "+491705550101", "Anna")
  phoneKernel.kernelAccessInteractions = [{ ...baseCard, choices: baseCard.choices.filter(choice => choice.id !== "agent_answers") }]
  const send = phoneKernel.send.bind(phoneKernel)
  phoneKernel.send = (async (request: KernelRequest) => {
    if ("RespondToInteraction" in request) throw new Error("Timed out")
    return send(request)
  }) as typeof phoneKernel.send

  const desktop = await mount(t, { kernels: [phoneKernel], entries, compact: false })
  await act(async () => { phoneKernel.setStatus({ state: "ready", protocol: 1037 }) })
  await settle()

  const banner = () => desktop.doc.querySelector<HTMLElement>("[data-incoming-call-banner='call-ring-c-banner-err']")
  assert.ok(banner())
  await desktop.click("[data-incoming-call-banner='call-ring-c-banner-err'] [data-choice-id='decline']")
  await settle()
  const alert = banner()?.querySelector<HTMLElement>("[data-call-action-error]")
  assert.ok(alert, "failed Decline shows an alert on the incoming-call banner")
  assert.match(alert.textContent ?? "", /Couldn’t decline the call.*didn’t answer in time/i)
})

test("row 1553 failed incoming-call guidance keeps the text and shows the error instead of claiming it was sent", async t => {
  const phoneKernel = new FakeKernel(id("phone-1"))
  const entries: KernelEntry[] = [
    { kernelId: id("phone-1"), displayName: "Personal phone", machineId: "oneplus", machineName: "oneplus-6", issuer: "cloud", presence: "online" },
  ]
  phoneKernel.kernelAccessInteractions = [incomingCallInteraction("c-guide-err", "+491705550101", "Anna")]
  const send = phoneKernel.send.bind(phoneKernel)
  phoneKernel.send = (async (request: KernelRequest) => {
    if ("RespondToInteraction" in request) throw new Error("No call agent set")
    return send(request)
  }) as typeof phoneKernel.send

  const shell = await mount(t, { kernels: [phoneKernel], entries, compact: true })
  await act(async () => { phoneKernel.setStatus({ state: "ready", protocol: 1037 }) })
  await settle()

  const screen = shell.doc.querySelector<HTMLElement>("[data-incoming-call-fullscreen='call-ring-c-guide-err']")!
  const input = screen.querySelector<HTMLInputElement>("[data-phone-call-prompt] input")!
  const setVal = Object.getOwnPropertyDescriptor(input.ownerDocument.defaultView!.HTMLInputElement.prototype, "value")!.set!
  await act(async () => {
    setVal.call(input, "take a message")
    input.dispatchEvent(new input.ownerDocument.defaultView!.Event("input", { bubbles: true }))
  })
  await act(async () => {
    screen.querySelector<HTMLButtonElement>("[data-action='send-call-guidance']")!.click()
  })
  await settle()
  const afterScreen = shell.doc.querySelector<HTMLElement>("[data-incoming-call-fullscreen='call-ring-c-guide-err']")!
  const note = afterScreen.querySelector<HTMLElement>("[data-call-guidance-note], [data-call-action-error]")
  assert.ok(note, "failed guidance shows an error on the call screen")
  assert.doesNotMatch(note.textContent ?? "", /Sent to call agent/i)
  assert.match(note.textContent ?? "", /Couldn’t hand the call to your agent.*No call agent set/i)
})

test("row 1553 failed Decline on raw browser fetch error tells the person to try again instead of leaking Failed to fetch", async t => {
  const phoneKernel = new FakeKernel(id("phone-1"))
  const entries: KernelEntry[] = [
    { kernelId: id("phone-1"), displayName: "Personal phone", machineId: "oneplus", machineName: "oneplus-6", issuer: "cloud", presence: "online" },
  ]
  phoneKernel.kernelAccessInteractions = [incomingCallInteraction("c-fetch-err", "+491705550101", "Anna")]
  const send = phoneKernel.send.bind(phoneKernel)
  phoneKernel.send = (async (request: KernelRequest) => {
    if ("RespondToInteraction" in request) throw new TypeError("Failed to fetch")
    return send(request)
  }) as typeof phoneKernel.send

  const shell = await mount(t, { kernels: [phoneKernel], entries, compact: true })
  await act(async () => { phoneKernel.setStatus({ state: "ready", protocol: 1037 }) })
  await settle()

  const screen = () => shell.doc.querySelector<HTMLElement>("[data-incoming-call-fullscreen='call-ring-c-fetch-err']")
  assert.ok(screen())
  await shell.click("[data-incoming-call-fullscreen='call-ring-c-fetch-err'] [data-choice-id='decline']")
  await settle()
  const alert = screen()?.querySelector<HTMLElement>("[data-call-action-error]")
  assert.ok(alert, "failed Decline shows an actionable alert on the call screen")
  assert.equal(alert.textContent, "Couldn’t decline the call. Try again.")
  assert.doesNotMatch(alert.textContent ?? "", /Failed to fetch/i)
})

test("row 2266: a call the agent has on the locked phone keeps its screen and working buttons until it ends", async t => {
  const phone = new FakeKernel(id("phone-1"))
  const laptop = new FakeKernel(id("laptop-1"))
  const entries: KernelEntry[] = [
    { kernelId: id("phone-1"), displayName: "Personal phone", machineId: "oneplus", machineName: "oneplus-6", issuer: "cloud", presence: "online" },
    { kernelId: id("laptop-1"), displayName: "Laptop", machineId: "laptop", machineName: "laptop", issuer: "cloud", presence: "online" },
  ]
  const lockState = {
    pin_configured: true, pin_length: 4, locked: true, chariox_locked: true, shell_locked: false,
    screen_blanked: false, failed_attempts: 0, enforced_for_client: true,
  }
  const agentCall = (call_id: string, phase: string, more: Record<string, unknown> = {}) => ({
    // As the kernel sends it to a locked screen: without what the agent was told.
    ...phoneCall(call_id, phase), handler: { kind: "agent", instruction: "" }, muted: false, speaker: false, ...more,
  }) as ReturnType<typeof phoneCall>
  let open: ReturnType<typeof phoneCall>[] = []
  const commands: Record<string, unknown>[] = []
  const send = phone.send.bind(phone)
  phone.send = async <T,>(request: KernelRequest): Promise<T> => {
    if ("Device" in request) {
      const command = (request.Device as { command?: { op?: string; action?: string } }).command
      if (command?.op === "lock" && command.action === "status") return { Device: { result: { op: "lock", lock: lockState } } } as T
    }
    if ("Call" in request) {
      const { command } = request.Call as { command: { op: string; muted?: boolean; speaker?: boolean } }
      if (command.op === "status") return { Call: { result: { event: "status", status: { modem: { state: "watching", modem_id: "0" }, open_calls: open.map(call => ({ call, lines: [] })) } } } } as T
      if (command.op === "history") return { Call: { result: { event: "history", calls: [] } } } as T
      commands.push(command)
      // What the kernel answers a locked screen that asks for the words of a call.
      if (command.op === "read") throw new Error("This device is locked. Enter your PIN to unlock.")
      const change = command.op === "take_over" ? { handler: { kind: "person" } }
        : command.op === "set_audio_route" ? { muted: command.muted, speaker: command.speaker }
        : command.op === "hangup" ? { state: { phase: "ended", reason: "local_hangup" } } : {}
      const call = { ...open[0], ...change }
      open = command.op === "hangup" ? [] : [call as ReturnType<typeof phoneCall>]
      return { Call: { result: { event: "call", call, lines: [], next_seq: 0 } } } as T
    }
    return send<T>(request)
  }
  const shell = await mount(t, { kernels: [phone, laptop], entries, compact: true, localKernelId: id("phone-1") })
  const { doc, click } = shell
  for (const kernel of [phone, laptop]) {
    await act(async () => kernel.setStatus({ state: "ready", protocol: 1041 }))
    await kernel.pushResources()
  }
  const lockScreen = () => doc.querySelector("[data-device-lock-screen]")
  for (let i = 0; i < 40 && !lockScreen(); i++) await settle()
  assert.ok(lockScreen(), "the phone is locked")
  const show = async (calls: ReturnType<typeof phoneCall>[]) => {
    open = calls
    await act(async () => publishCalls(phone, calls))
    await settle()
  }
  const agentScreen = (callId: string) => doc.querySelector<HTMLElement>(`dialog[open][data-agent-call-fullscreen='${callId}']`)

  await act(async () => publishCalls(laptop, [agentCall("call-elsewhere", "active")]))
  await settle()
  assert.ok(!doc.querySelector("[data-agent-call-fullscreen], .call-banner"), "another machine's call is not shown on the locked phone")

  await show([agentCall("call-agent", "active")])
  assert.ok(agentScreen("call-agent"), "the agent's call is drawn over the lock screen")
  assert.equal(agentScreen("call-agent")!.dataset.overLock, "true")
  assert.deepEqual(
    [...agentScreen("call-agent")!.querySelectorAll("button")].map(button => button.dataset.action ?? button.dataset.choiceId).sort(),
    ["lock-swipe-unlock", "phone-hangup", "phone-mute", "phone-speaker", "take_over"],
    "the locked call has its four call buttons plus the unlock gesture cue, and nothing that leads elsewhere",
  )
  assert.ok(!agentScreen("call-agent")!.querySelector("textarea, input, a"), "no guidance field on a locked phone")

  // Longer than the lock screen waits before it goes dark.
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 6_500)) })
  assert.ok(agentScreen("call-agent"), "the buttons stay without a touch")
  assert.ok(!doc.querySelector("[data-screen-blanked], [data-lock-blanked]"), "the screen does not go dark during the call")

  await click("[data-agent-call-fullscreen='call-agent'] [data-action='phone-mute']")
  await show(open)
  await click("[data-agent-call-fullscreen='call-agent'] [data-action='phone-speaker']")
  await show(open)
  assert.deepEqual(
    commands.map(({ op, muted, speaker }) => ({ op, muted, speaker })),
    [{ op: "set_audio_route", muted: true, speaker: false }, { op: "set_audio_route", muted: true, speaker: true }],
    "Mute and Speaker reach the kernel, and the words of the call are not asked for",
  )

  await click("[data-agent-call-fullscreen='call-agent'] [data-choice-id='take_over']")
  await settle()
  assert.ok(!agentScreen("call-agent"))
  assert.ok(doc.querySelector("dialog[open][aria-label='Phone call'] [data-phone-incall='call-agent']"), "the person's call follows at once")
  assert.ok(!doc.querySelector("[data-screen-blanked], [data-lock-blanked]"))
  await show([])
  assert.ok(!doc.querySelector("dialog.call-layer[open]"))
  assert.ok(lockScreen(), "after the call the phone is still locked")
  assert.ok(!doc.querySelector("[data-screen-blanked]"), "and shows its lock screen")

  await show([agentCall("call-placed", "dialing", { direction: "outgoing" })])
  assert.ok(agentScreen("call-placed"), "a call the agent places itself has the same screen")
  await click("[data-agent-call-fullscreen='call-placed'] [data-action='phone-hangup']")
  await settle()
  assert.equal(commands.at(-1)?.op, "hangup")
  await show([])
  assert.ok(!agentScreen("call-placed"))
  assert.ok(lockScreen())
})

test("row 2390: a locked phone with an active agent call unlocks with the normal PIN proof while keeping the call alive and docked", async t => {
  const phone = new FakeKernel(id("phone-1"))
  const entries: KernelEntry[] = [
    { kernelId: id("phone-1"), displayName: "Personal phone", machineId: "oneplus", machineName: "oneplus-6", issuer: "cloud", presence: "online" },
  ]
  let lockState: Record<string, unknown> = {
    pin_configured: true,
    pin_length: 4,
    locked: true,
    chariox_locked: true,
    shell_locked: false,
    screen_blanked: false,
    enforced_for_client: true,
    failed_attempts: 0,
  }
  const agentCall = (call_id: string, phase: string) => ({
    ...phoneCall(call_id, phase),
    handler: { kind: "agent", instruction: "" },
    muted: false,
    speaker: false,
  }) as ReturnType<typeof phoneCall>
  const open = [agentCall("call-agent-2390", "active")]
  const send = phone.send.bind(phone)
  phone.send = async <T,>(request: KernelRequest): Promise<T> => {
    if ("Device" in request) {
      const cmd = (request.Device as { command?: { op?: string; action?: string; pin?: string } }).command
      if (cmd?.op === "lock") {
        if (cmd.action === "unlock") {
          if (cmd.pin === "2580") {
            lockState = { ...lockState, locked: false, chariox_locked: false, enforced_for_client: false }
            return { Device: { result: { op: "lock", lock: lockState } } } as T
          }
          throw new Error("Wrong PIN. Try again.")
        }
        return { Device: { result: { op: "lock", lock: lockState } } } as T
      }
    }
    if ("Call" in request) {
      const { command } = request.Call as { command: { op: string } }
      if (command.op === "status") return { Call: { result: { event: "status", status: { modem: { state: "watching", modem_id: "0" }, open_calls: open.map(call => ({ call, lines: [] })) } } } } as T
      if (command.op === "history") return { Call: { result: { event: "history", calls: [] } } } as T
      if (command.op === "read") return { Call: { result: { event: "call", call: open[0], lines: [], next_seq: 0 } } } as T
      if (command.op === "hangup") throw new Error("This phone could not end the call. Try again.")
    }
    return send<T>(request)
  }
  const shell = await mount(t, { kernels: [phone], entries, compact: true, localKernelId: id("phone-1") })
  const { doc, click } = shell
  await act(async () => phone.setStatus({ state: "ready", protocol: 1041 }))
  await phone.pushResources()
  for (let i = 0; i < 40 && !doc.querySelector("[data-device-lock-screen]"); i++) await settle()
  await act(async () => publishCalls(phone, open))
  for (let i = 0; i < 40 && !doc.querySelector("dialog[open][data-agent-call-fullscreen='call-agent-2390']"); i++) await settle()

  const agentScreen = () => doc.querySelector<HTMLElement>("dialog[open][data-agent-call-fullscreen='call-agent-2390']")
  assert.ok(agentScreen(), "locked agent call renders over lock screen")
  assert.equal(agentScreen()!.dataset.overLock, "true")

  // 1. Swipe up on the locked agent call screen opens the PIN keypad (same proof as without a call).
  await act(async () => {
    const dialog = agentScreen()!
    dialog.dispatchEvent(new doc.defaultView!.PointerEvent("pointerdown", { bubbles: true, clientY: 740 }))
    dialog.dispatchEvent(new doc.defaultView!.PointerEvent("pointerup", { bubbles: true, clientY: 540 }))
  })
  await settle()
  assert.ok(!agentScreen(), "locked agent call steps aside for PIN entry")
  assert.ok(doc.querySelector("[data-device-lock-screen][data-lock-stage='pin']"), "PIN pad opens")

  // 2. Canceling PIN entry returns cleanly to the locked agent call screen.
  await click("[data-action='lock-cancel-pin']")
  await settle()
  assert.ok(agentScreen(), "Cancel returns to locked agent call screen")

  // 3. Tapping Swipe up to unlock opens PIN pad; wrong PIN keeps phone locked; right PIN 2580 unlocks.
  await click("[data-agent-call-fullscreen='call-agent-2390'] [data-action='lock-swipe-unlock']")
  await settle()
  for (const d of ["1", "1", "1", "1"]) await click(`[data-lock-key='${d}']`)
  await settle()
  assert.ok(doc.querySelector("[data-device-lock-screen]"), "wrong PIN keeps phone locked")

  for (const d of ["2", "5", "8", "0"]) await click(`[data-lock-key='${d}']`)
  for (let i = 0; i < 40 && doc.querySelector("[data-device-lock-screen]"); i++) await settle()
  assert.ok(!doc.querySelector("[data-device-lock-screen]"), "right PIN unlocks phone")
  assert.ok(!agentScreen(), "full-screen agent call stays tucked away so the open phone is usable")
  const dock = doc.querySelector<HTMLElement>("[data-agent-call-dock='call-agent-2390']")
  assert.ok(dock, "active agent call stays reachable in CallDock on the open phone")

  // 4. Tapping the docked call re-opens full-screen unlocked agent call, and Use phone re-docks it.
  await click("[data-agent-call-dock='call-agent-2390'] [data-action='expand-agent-call']")
  await settle()
  assert.ok(agentScreen(), "tapping docked call re-opens full-screen agent call")
  assert.equal(agentScreen()!.dataset.overLock, undefined)
  await click("[data-agent-call-fullscreen='call-agent-2390'] [data-action='minimize-agent-call']")
  await settle()
  assert.ok(!agentScreen(), "Use phone returns to open phone")
  assert.ok(doc.querySelector("[data-agent-call-dock='call-agent-2390']"), "call stays docked")

  // 5. A rejected Hang up from the docked agent call surfaces entry.actionError inside the dock.
  await click("[data-agent-call-dock='call-agent-2390'] [data-action='dock-agent-hangup']")
  for (let i = 0; i < 20 && !doc.querySelector("[data-agent-call-dock='call-agent-2390'] [data-call-action-error]"); i++) await settle()
  const dockError = doc.querySelector<HTMLElement>("[data-agent-call-dock='call-agent-2390'] [data-call-action-error]")
  assert.ok(dockError, "docked agent call renders actionError when hangup fails")
  assert.equal(dockError!.getAttribute("role"), "alert")
  assert.match(dockError!.textContent ?? "", /could not end the call/i)
  assert.ok(doc.querySelector("[data-agent-call-dock='call-agent-2390']"), "call stays docked after failed hangup")
})

test("Row 2279: locked phone shows the agent's hand-over request without reason and takes over in one press", async t => {
  const phone = new FakeKernel(id("phone-2279"))
  const entries: KernelEntry[] = [
    { kernelId: id("phone-2279"), displayName: "Personal phone", machineId: "oneplus", machineName: "oneplus-6", issuer: "cloud", presence: "online" },
  ]
  const lockState = {
    pin_configured: true, pin_length: 4, locked: true, chariox_locked: true, shell_locked: false,
    screen_blanked: false, failed_attempts: 0, enforced_for_client: true,
  }
  const activeAgent = {
    ...phoneCall("call-2279", "active"),
    handler: { kind: "agent", instruction: "" },
    muted: false,
    speaker: false,
  } as ReturnType<typeof phoneCall>
  let open: ReturnType<typeof phoneCall>[] = [activeAgent]
  const send = phone.send.bind(phone)
  phone.send = async <T,>(request: KernelRequest): Promise<T> => {
    if ("Device" in request) {
      const command = (request.Device as { command?: { op?: string; action?: string } }).command
      if (command?.op === "lock" && command.action === "status") {
        return { Device: { result: { op: "lock", lock: lockState } } } as T
      }
    }
    if ("Call" in request) {
      const { command } = request.Call as { command: { op: string } }
      if (command.op === "status") {
        return { Call: { result: { event: "status", status: { modem: { state: "watching", modem_id: "0" }, open_calls: open.map(call => ({ call, lines: [] })) } } } } as T
      }
      if (command.op === "history") return { Call: { result: { event: "history", calls: [] } } } as T
      if (command.op === "read") throw new Error("This device is locked. Enter your PIN to unlock.")
      return { Call: { result: { event: "call", call: open[0], lines: [], next_seq: 0 } } } as T
    }
    return send<T>(request)
  }
  const shell = await mount(t, { kernels: [phone], entries, compact: true, localKernelId: id("phone-2279") })
  const { doc, click } = shell
  await act(async () => phone.setStatus({ state: "ready", protocol: 1041 }))
  await phone.pushResources()
  for (let i = 0; i < 40 && !doc.querySelector("[data-device-lock-screen]"); i++) await settle()
  assert.ok(doc.querySelector("[data-device-lock-screen]"), "the phone starts locked")

  await act(async () => publishCalls(phone, open))
  await settle()
  const screen = () => doc.querySelector<HTMLElement>("dialog[open][data-agent-call-fullscreen='call-2279']")
  assert.ok(screen(), "active agent call renders over lock screen")
  assert.equal(screen()!.dataset.overLock, "true")

  const cardId = "call-hand-over-call-2279"
  await act(async () => {
    phone.kernelAccessInteractions = [{
      ...incomingCallInteraction("handover", activeAgent.number),
      id: cardId,
      card_type: "call_hand_over",
      message: "Take over the call?",
      choices: [
        { id: "take_over", label: "Take over", style: "primary" },
        { id: "decline", label: "Decline" },
      ],
    }]
    await phone.pushResources()
  })
  await settle()

  const card = screen()!.querySelector<HTMLElement>(`[data-interaction-id="${cardId}"]`)
  assert.ok(card, "locked phone renders the agent's hand-over request")
  assert.ok(card.textContent?.includes("Take over the call?"), "card states the hand-over request")
  assert.deepEqual([...card.querySelectorAll("button")].map(b => b.textContent), ["Take over", "Decline"])
  assert.equal(screen()!.querySelectorAll("[data-choice-id='take_over']").length, 1, "no duplicate Take over button")
  const hangup = screen()!.querySelector<HTMLButtonElement>("[data-action='phone-hangup']")
  assert.ok(hangup && !hangup.disabled, "Hang up remains enabled while hand-over card is shown (#4471)")

  const sheet = document.head.querySelector<HTMLStyleElement>('style[data-chariox-sheet="incoming-call-surface"]')?.textContent ?? ""
  assert.match(sheet, /dialog\.call-layer \.center-card-actions\s*>\s*button\.work-choice\s*\{[^}]*min-height:\s*calc\(var\(--px\)\s*\*\s*48\)/)

  await click(`[data-interaction-id="${cardId}"] [data-choice-id="decline"]`)
  await settle()
  const respondRequests = () => phone.requests
    .filter(r => "RespondToInteraction" in r)
    .map(r => r.RespondToInteraction)
  assert.deepEqual(
    respondRequests(),
    [{ session_id: "kernel-access", interaction_id: cardId, choice_id: "decline", custom_reply: null }],
    "Decline answers the hand-over card directly",
  )

  // Re-raise the hand-over card after Decline cleared it, then confirm Take over answers in one press.
  await act(async () => {
    phone.kernelAccessInteractions = [{
      ...incomingCallInteraction("handover", activeAgent.number),
      id: cardId,
      card_type: "call_hand_over",
      message: "Take over the call?",
      choices: [
        { id: "take_over", label: "Take over", style: "primary" },
        { id: "decline", label: "Decline" },
      ],
    }]
    await phone.pushResources()
  })
  await settle()

  await click(`[data-interaction-id="${cardId}"] [data-choice-id="take_over"]`)
  await settle()
  assert.deepEqual(
    respondRequests().at(-1),
    { session_id: "kernel-access", interaction_id: cardId, choice_id: "take_over", custom_reply: null },
    "Take over answers in one press with no extra confirmation question",
  )
})

test("Row 2259: a refused remote Hang up reports the failure once and releases the button", async t => {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })
  const phoneId = id("phone-remote-refused")
  const entry: ActiveRemoteCallEntry = {
    key: "phone-remote-refused\u0000remote\u0000call-1",
    kernel: { id: phoneId, name: "Phone", connectivity: { state: "connected", protocol: 1066 } } as OutlineKernel,
    streamId: "stream-1",
    call: {
      call_id: "call-1", direction: "inbound", number: "+15550177", contact_name: "Sam",
      state: "active", handler: { kind: "person" }, voice_mode: "duplex",
      audio_owner: { kind: "remote", stream_id: "stream-1" }, muted: false, speaker: false,
      started_at_ms: 1000, answered_at_ms: 1200, missed: false,
    },
  }
  const sent: unknown[] = []
  const notices: string[] = []
  await act(async () => {
    root.render(
      <ActionNoticeProvider notify={text => notices.push(text)}>
        <IncomingCallSurface
          entries={[]} remoteCalls={[entry]} device="desktop" compact={false}
          localKernelId={id("desktop")} pendingKeys={new Set()} onAnswer={() => {}}
          remoteAudioOverride={{ kernelId: phoneId, callId: "call-1", streamId: entry.streamId, state: "live", muted: false, micError: null, error: null }}
          navigator={{ requestKernel: async (_, request) => {
            sent.push(request)
            throw new Error("The phone refused to end the call.")
          } }}
        />
      </ActionNoticeProvider>,
    )
  })
  const button = host.querySelector<HTMLButtonElement>("[data-remote-call-banner='call-1'] [data-choice-id='hangup']")!
  await act(async () => button.click())
  assert.deepEqual(sent, [{ Call: { command: { op: "hangup", call_id: "call-1" } } }])
  assert.equal(notices.length, 1)
  assert.match(notices[0]!, /Couldn’t hang up/)
  assert.equal(button.disabled, false)
})
