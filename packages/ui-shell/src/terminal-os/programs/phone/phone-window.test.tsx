// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act, type ReactNode } from "react"
import { createRoot } from "react-dom/client"
import {
  createDataStore,
  decodeWindowResources,
  deviceAreasResource,
  deviceMobileResource,
  phoneHistoryResource,
  phoneStatusResource,
  type CallHandlerChoice,
  type CallSnapshot,
  type CallTranscriptLine,
  type KernelEventRecord,
  type KernelId,
  type KernelLink,
  type KernelLinkStatus,
  type KernelPhoneClient,
  type OutlineKernel,
  type PhoneActionOutcome,
  type PhoneEvent,
  type PhoneStatus,
} from "@chariox/terminal-domain"
import { DataProvider } from "../../data/data-context.js"
import { OpenCallAgentRemedyContext } from "../../pane-turn-info.js"
import { SelectedMachineContext } from "../../selected-machine.js"
import type { Contact } from "@chariox/terminal-domain/contacts"
import { contactsReply, FakeContacts, madeUpContact } from "../contacts/fake-contacts.testing.js"
import { PhoneInCall } from "./phone-in-call.js"
import { PhoneWindow } from "./phone-window.js"
import { phoneProgramStyles } from "./phone-styles.js"

// Phone is drawn here without its chunk, which loads the window resources' decoders before the first read.
await decodeWindowResources()

const phoneKernel = {
  id: "phone-1" as KernelId,
  name: "Personal phone",
  machineName: "oneplus6",
  connectivity: { state: "connected", protocol: 1052 },
  projects: [],
} as unknown as OutlineKernel

const sampleContacts: readonly Contact[] = [
  madeUpContact("c1", "Anna Becker", { phones: [{ number: "+49 170 555 0101", label: "mobile" }] }),
  madeUpContact("c2", "Dr. Weber", { phones: [{ number: "030 555 0199", label: "work" }] }),
]

const sampleHistory: readonly CallSnapshot[] = [
  {
    call_id: "h-1",
    direction: "inbound",
    number: "+491705550101",
    contact_name: "Anna Becker",
    state: "ended",
    handler: { kind: "none" },
    voice_mode: "none",
    muted: false,
    speaker: false,
    started_at_ms: Date.UTC(2026, 11, 11, 9, 15),
    ended_at_ms: Date.UTC(2026, 11, 11, 9, 15, 25),
    missed: true,
  },
  {
    call_id: "h-2",
    direction: "outbound",
    number: "0305550199",
    contact_name: "Dr. Weber",
    state: "ended",
    handler: { kind: "person" },
    voice_mode: "none",
    muted: false,
    speaker: false,
    started_at_ms: Date.UTC(2026, 11, 11, 8, 30),
    answered_at_ms: Date.UTC(2026, 11, 11, 8, 30, 5),
    ended_at_ms: Date.UTC(2026, 11, 11, 8, 32, 20),
    missed: false,
  },
]

class FakePhoneClient implements KernelPhoneClient {
  readonly kernelId = "phone-1" as KernelId
  voiceCapable = true
  policy: PhoneStatus["policy"] = undefined
  callAgent: PhoneStatus["call_agent"] = undefined
  openCalls: CallSnapshot[] = []
  transcriptLines: CallTranscriptLine[] = []
  historyTranscripts = new Map<string, readonly CallTranscriptLine[]>()
  readCallError: Error | null = null
  handToAgentError: Error | null = null
  setAudioRouteError: Error | null = null
  historyCalls: CallSnapshot[] = [...sampleHistory]
  contactList: readonly Contact[] = sampleContacts
  initialPlaceState: CallSnapshot["state"] = "active"
  readonly log: string[] = []
  private readonly listeners = new Set<(event: PhoneEvent) => void>()

  onEvent(listener: (event: PhoneEvent) => void): () => void {
    this.listeners.add(listener)
    return () => { this.listeners.delete(listener) }
  }

  emit(event: PhoneEvent): void {
    for (const listener of [...this.listeners]) listener(event)
  }

  async status(): Promise<PhoneStatus> {
    this.log.push("status")
    return {
      voice_capable: this.voiceCapable,
      modem_name: "OnePlus 6",
      open_calls: this.openCalls,
      missed_count: this.historyCalls.filter(c => c.missed).length,
      ...(this.deletedCalls ? { deleted_calls: this.deletedCalls } : {}),
      ...(this.textsLocked ? { texts_locked: true } : {}),
      ...(this.policy ? { policy: this.policy } : {}),
      ...(this.callAgent !== undefined ? { call_agent: this.callAgent } : {}),
    }
  }
  async history(): Promise<readonly CallSnapshot[]> {
    this.log.push("history")
    return this.historyCalls
  }
  async place(number: string, handler: CallHandlerChoice = { kind: "person" }): Promise<PhoneActionOutcome> {
    this.log.push(`place:${number}`)
    const call: CallSnapshot = {
      call_id: "live-1",
      direction: "outbound",
      number,
      state: this.initialPlaceState,
      handler,
      voice_mode: "none",
      muted: false,
      speaker: false,
      started_at_ms: 10_000,
      ...(this.initialPlaceState === "active" ? { answered_at_ms: 10_000 } : {}),
      missed: false,
    }
    this.openCalls = [call]
    return { kind: "call", detail: { call, lines: this.transcriptLines, next_seq: this.transcriptLines.length } }
  }
  async answer(callId: string): Promise<PhoneActionOutcome> {
    this.log.push(`answer:${callId}`)
    const current = this.openCalls[0]!
    const next: CallSnapshot = { ...current, state: "active", handler: { kind: "person" }, answered_at_ms: 20_000 }
    this.openCalls = [next]
    return { kind: "call", detail: { call: next, lines: this.transcriptLines, next_seq: this.transcriptLines.length } }
  }
  async decline(callId: string): Promise<PhoneActionOutcome> {
    this.log.push(`decline:${callId}`)
    const current = this.openCalls[0]!
    const ended: CallSnapshot = { ...current, state: "ended", ended_at_ms: 20_000 }
    this.openCalls = []
    return { kind: "call", detail: { call: ended, lines: [], next_seq: 0 } }
  }
  async hangup(callId: string): Promise<PhoneActionOutcome> {
    this.log.push(`hangup:${callId}`)
    const current = this.openCalls[0]!
    const ended: CallSnapshot = { ...current, state: "ended", ended_at_ms: 52_000 }
    this.openCalls = []
    return { kind: "call", detail: { call: ended, lines: [], next_seq: 0 } }
  }
  async takeOver(callId: string): Promise<PhoneActionOutcome> {
    this.log.push(`take_over:${callId}`)
    const current = this.openCalls[0]!
    const next: CallSnapshot = { ...current, handler: { kind: "person" }, audio_owner: { kind: "phone" }, voice_mode: "none" }
    this.openCalls = [next]
    return { kind: "call", detail: { call: next, lines: this.transcriptLines, next_seq: this.transcriptLines.length } }
  }
  async handToAgent(callId: string, instruction?: string): Promise<PhoneActionOutcome> {
    this.log.push(instruction ? `hand_to_agent:${callId}:${instruction}` : `hand_to_agent:${callId}`)
    if (this.handToAgentError) throw this.handToAgentError
    const current = this.openCalls[0]!
    const next: CallSnapshot = {
      ...current,
      handler: { kind: "agent", instruction: instruction ?? "Take over this call." },
      audio_owner: { kind: "agent" },
      voice_mode: "duplex",
    }
    this.openCalls = [next]
    return { kind: "call", detail: { call: next, lines: this.transcriptLines, next_seq: this.transcriptLines.length } }
  }
  async sendDtmf(callId: string, tones: string): Promise<PhoneActionOutcome> {
    this.log.push(`dtmf:${callId}:${tones}`)
    return { kind: "call", detail: { call: this.openCalls[0]!, lines: this.transcriptLines, next_seq: this.transcriptLines.length } }
  }
  async setAudioRoute(callId: string, muted: boolean, speaker: boolean): Promise<PhoneActionOutcome> {
    this.log.push(`route:${callId}:m=${muted}:s=${speaker}`)
    if (this.setAudioRouteError) throw this.setAudioRouteError
    const next: CallSnapshot = { ...this.openCalls[0]!, muted, speaker }
    this.openCalls = [next]
    return { kind: "call", detail: { call: next, lines: this.transcriptLines, next_seq: this.transcriptLines.length } }
  }
  async readCall(callId: string): Promise<PhoneActionOutcome> {
    this.log.push(`read:${callId}`)
    if (this.readCallError) throw this.readCallError
    const call = this.openCalls.find(c => c.call_id === callId) ?? this.historyCalls.find(c => c.call_id === callId) ?? this.openCalls[0]!
    const lines = this.historyTranscripts.get(callId) ?? this.transcriptLines
    return { kind: "call", detail: { call, lines, next_seq: lines.length } }
  }
  deletedCalls = 0
  textsLocked = false
  deleteCallError: Error | null = null
  async deleteCall(callId: string): Promise<void> {
    this.log.push(`delete:${callId}`)
    if (this.deleteCallError) throw this.deleteCallError
    this.historyCalls = this.historyCalls.filter(call => call.call_id !== callId)
    this.deletedCalls++
  }
  async markMissedSeen(): Promise<PhoneStatus> {
    this.log.push("mark_missed_seen")
    return this.status()
  }
}

const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 10)) })

async function mountPhone(t: test.TestContext, client: FakePhoneClient, nowMs = 52_000, store?: ReturnType<typeof createDataStore>, handset = false, wrap: (phone: ReactNode) => ReactNode = phone => phone) {
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  const contactsClient = new FakeContacts([...client.contactList])
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })
  await act(async () => {
    const phone = <PhoneWindow client={client} contactsClient={contactsClient} initial={phoneKernel.id} kernels={[phoneKernel]} now={() => nowMs} />
    const view = handset
      ? <SelectedMachineContext.Provider value={{ kernel: phoneKernel, handset: phoneKernel.id, select: () => {} }}>{phone}</SelectedMachineContext.Provider>
      : phone
    root.render(wrap(store ? <DataProvider store={store}>{view}</DataProvider> : view))
  })
  await settle()
  return {
    host,
    click: async (selector: string) => {
      const el = host.querySelector<HTMLElement>(selector)
      assert.ok(el, `missing element ${selector}`)
      await act(async () => { el.click() })
      await settle()
    },
  }
}

test("PhoneWindow shows the caller heading and elapsed time after answering", async t => {
  const client = new FakePhoneClient()
  const store = createDataStore({ principal: "person", persistence: null })
  const { host } = await mountPhone(t, client, 52_000, store)
  const call: CallSnapshot = {
    call_id: "answered", direction: "inbound", number: "+12025550123", state: "active",
    handler: { kind: "person" }, voice_mode: "none", muted: false, speaker: false,
    started_at_ms: 1_000, answered_at_ms: 10_000, missed: false,
  }
  const show = async (snapshot: CallSnapshot, ...expected: string[]) => {
    await act(async () => {
      client.openCalls = [snapshot]
      store.put(phoneStatusResource, phoneKernel.id, undefined, { voice_capable: true, open_calls: [snapshot], missed_count: 0 })
    })
    const head = host.querySelector(".phone-incall-head")!
    assert.deepEqual([...head.children].map(element => element.textContent), [...expected, "0:42"])
    assert.ok(head.firstElementChild?.matches("h2.incoming-call-screen-caller"))
    assert.ok(head.lastElementChild?.matches("[data-call-status-line]"))
  }
  await show(call, "+1 202 555 0123")
  const known = { ...call, number: sampleHistory[0]!.number }
  await show(known, "Anna Becker", "+49 170 5550101")
  await show({ ...known, contact_name: "Alex Morgan" }, "Alex Morgan", "+49 170 5550101")
  await show({ ...call, number: "" }, "Unknown caller")
})

test("row 1038 dial a number on the keypad, toggle mute/speaker, send DTMF, and hang up", async t => {
  const client = new FakePhoneClient()
  const { host, click } = await mountPhone(t, client)

  assert.equal(host.querySelector("[data-missed-badge]")?.textContent, "1")
  await click("[data-dial-key='1']")
  await click("[data-dial-key='1']")
  await click("[data-dial-key='2']")
  await click("[data-action='phone-place-call']")

  assert.ok(host.querySelector("[data-phone-incall='live-1']"), "active call screen opens")
  assert.equal(host.querySelector("[data-call-status-line]")?.textContent, "0:42")

  await click("[data-action='phone-mute']")
  assert.equal(host.querySelector("[data-action='phone-mute']")?.getAttribute("aria-pressed"), "true")
  await click("[data-action='phone-speaker']")
  assert.equal(host.querySelector("[data-action='phone-speaker']")?.getAttribute("aria-pressed"), "true")

  await click("[data-action='phone-keypad']")
  await click("[data-dtmf-key='5']")
  await click("[data-dtmf-key='#']")
  assert.equal(host.querySelector("[data-dtmf-sent]")?.textContent, "5#")

  await click("[data-action='phone-hangup']")
  assert.ok(host.querySelector("[data-phone-incall]") === null, "returns to dialer after hang up")
  assert.equal(host.querySelector<HTMLInputElement>("input[type=tel]")?.value, "", "local hangup clears the connected number")
  assert.equal(host.querySelector<HTMLButtonElement>("[data-action='phone-place-call']")?.disabled, true)
  assert.ok(client.log.includes("place:112"))
  assert.ok(client.log.includes("route:live-1:m=true:s=false"))
  assert.ok(client.log.includes("route:live-1:m=true:s=true"))
  assert.ok(client.log.includes("dtmf:live-1:5"))
  assert.ok(client.log.includes("dtmf:live-1:#"))
  assert.ok(client.log.includes("hangup:live-1"))
})

test("Recents info opens call detail without dialing, links to contact details, and the row redials once", async t => {
  const client = new FakePhoneClient()
  const { host, click } = await mountPhone(t, client)
  await click("[data-phone-tab=recents]")
  await click("[data-recents-filter=missed]")
  await click("[data-call-log-entry=h-1] [data-action=phone-recent-info]")
  assert.ok(host.querySelector("[data-recent-number-info]"), "tapping (i) on a known contact opens call detail first")
  assert.ok(host.querySelector("[data-action=phone-recent-view-contact]"), "known contact call detail offers View contact")
  assert.ok(!client.log.some(entry => entry.startsWith("place:")))
  await click("[data-action=phone-recent-view-contact]")
  assert.ok(host.querySelector("[data-contacts-detail=c1]"))
  await click("[data-action=contacts-detail-back]")
  assert.ok(host.querySelector("[data-recent-number-info]"), "backing out of View contact returns to call detail")
  await click("[data-phone-page-back]")
  assert.equal(host.querySelectorAll("[data-call-log-entry]").length, 1)
  await click("[data-call-log-entry=h-1] .phone-row-title")
  assert.deepEqual(client.log.filter(entry => entry.startsWith("place:")), ["place:" + sampleHistory[0]!.number])
  assert.equal(host.querySelector(".phone-incall .contacts-avatar")?.textContent, "AB")
})

test("row 1802: the person deletes a call from its page after a question, and a refusal stays readable", async t => {
  const client = new FakePhoneClient()
  const store = createDataStore({ principal: "person", persistence: null })
  const { host, click } = await mountPhone(t, client, 52_000, store)
  await click("[data-phone-tab=recents]")
  await click("[data-call-log-entry=h-1] [data-action=phone-recent-info]")
  assert.ok(host.querySelector("[data-call-delete-confirm]") === null)
  await click("[data-action=phone-delete-call]")
  assert.match(
    host.querySelector("[data-call-delete-confirm]")!.textContent!,
    /Deletes this call and its text\. What an agent has already read stays in its conversation and with its service\./,
  )
  await click("[data-action=phone-delete-cancel]")
  assert.ok(host.querySelector("[data-call-delete-confirm]") === null)
  assert.ok(!client.log.some(entry => entry.startsWith("delete:")), "Cancel deletes nothing")

  await click("[data-action=phone-delete-call]")
  client.deleteCallError = new Error("Update this phone to delete a call.")
  await click("[data-action=phone-delete-confirm]")
  assert.equal(host.querySelector("[data-call-delete-confirm] [role=alert]")?.textContent, "Update this phone to delete a call.")
  assert.ok(host.querySelector("[data-recent-number-info]"), "the call's page stays open")

  client.deleteCallError = null
  await click("[data-action=phone-delete-confirm]")
  assert.ok(host.querySelector("[data-recent-number-info]") === null, "back in the list")
  assert.deepEqual([...host.querySelectorAll<HTMLElement>("[data-call-log-entry]")].map(row => row.dataset.callLogEntry), ["h-2"])
  assert.deepEqual(client.log.filter(entry => entry.startsWith("delete:")), ["delete:h-1", "delete:h-1"])
})

test("row 1802: a call deleted on another machine leaves the open list and its open page", async t => {
  const client = new FakePhoneClient()
  const store = createDataStore({ principal: "person", persistence: null })
  const { host, click } = await mountPhone(t, client, 52_000, store)
  await click("[data-phone-tab=recents]")
  await click("[data-call-log-entry=h-1] [data-action=phone-recent-info]")
  assert.ok(host.querySelector("[data-recent-number-info]"))

  client.historyCalls = client.historyCalls.filter(call => call.call_id !== "h-1")
  client.readCallError = Object.assign(new Error("There is no such call."), { code: "call_not_found" })
  await act(async () => {
    store.put(phoneStatusResource, phoneKernel.id, undefined, { voice_capable: true, open_calls: [], missed_count: 0, deleted_calls: 1 })
  })
  await settle()
  assert.ok(host.querySelector("[data-recent-number-info]") === null, "its page closes")
  assert.deepEqual([...host.querySelectorAll<HTMLElement>("[data-call-log-entry]")].map(row => row.dataset.callLogEntry), ["h-2"])
})

test("row 1802: a call's page says that its text is locked, and shows it once the Vault is open", async t => {
  const client = new FakePhoneClient()
  const [first, ...others] = client.historyCalls
  const { summary: _summary, instruction: _instruction, ...bare } = first!
  client.historyCalls = [{ ...bare, text_locked: "vault" }, ...others]
  client.textsLocked = true
  const store = createDataStore({ principal: "person", persistence: null })
  const { host, click } = await mountPhone(t, client, 52_000, store)
  await click("[data-phone-tab=recents]")
  await click("[data-call-log-entry=h-1] [data-action=phone-recent-info]")
  const page = () => host.querySelector("[data-recent-number-info]")!.textContent!
  assert.match(page(), /Unlock the Vault to read what was said\./)
  assert.ok(!page().includes("No text was kept"))

  client.historyCalls = [{ ...bare, summary: "She comes on Friday." }, ...others]
  await act(async () => {
    store.put(phoneStatusResource, phoneKernel.id, undefined, { voice_capable: true, open_calls: [], missed_count: 0 })
  })
  await settle()
  assert.match(page(), /She comes on Friday\./)
  assert.ok(host.querySelector("[data-call-detail-locked]") === null)

  client.historyCalls = [{ ...bare, text_locked: "other_vault" }, ...others]
  await act(async () => {
    store.put(phoneStatusResource, phoneKernel.id, undefined, { voice_capable: true, open_calls: [], missed_count: 0, texts_locked: true })
  })
  await settle()
  assert.match(page(), /It cannot be read\./)
  assert.ok(!page().includes("Friday"), "the words go with the lock")
})

test("row 1967: a link opens exactly its call in Recents, and says when that call was deleted", async t => {
  const client = new FakePhoneClient()
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => { root.unmount() }); host.remove() })
  const open = async (nonce: number, callId?: string) => {
    await act(async () => {
      root.render(<PhoneWindow client={client} initial={phoneKernel.id} kernels={[phoneKernel]} initialTab="recents" tabRequest={{ tab: "recents", nonce, ...callId ? { callId } : {} }} now={() => 52_000} />)
    })
    await settle()
  }
  const opened = () => host.querySelector("[data-recent-number-info]")?.textContent ?? null

  // The call is older than the list: only its id is known.
  const old: CallSnapshot = { ...client.historyCalls[1]!, call_id: "h-old", number: "+12025550199", summary: "She comes on Friday." }
  client.readCall = async callId => {
    client.log.push(`read:${callId}`)
    if (callId !== "h-old") throw Object.assign(new Error("There is no such call."), { code: "call_not_found" })
    return { kind: "call", detail: { call: old, lines: [], next_seq: 0 } }
  }
  await open(1, "h-old")
  assert.match(opened() ?? "", /She comes on Friday\./)
  assert.ok(client.log.includes("read:h-old"))

  await open(2)
  assert.equal(opened(), null, "Recents alone shows the list")
  assert.equal(host.querySelectorAll("[data-call-log-entry]").length, 2)

  await open(3, "h-gone")
  assert.equal(opened(), null)
  assert.equal(host.querySelector("[data-phone-error] .phone-error-text")?.textContent, "This call was deleted.")
})

test("Recents keeps unsaved numbers out of the address book and does not dial on Info", async t => {
  const client = new FakePhoneClient()
  client.contactList = []
  const { host, click } = await mountPhone(t, client)
  await click("[data-phone-tab=recents]")
  await click("[data-call-log-entry=h-1] [data-action=phone-recent-info]")
  assert.match(host.querySelector("[data-recent-number-info]")!.textContent!, /5550101/)
  assert.ok(!host.querySelector("[data-action=contacts-detail-edit]"))
  await click("[data-phone-page-back]")
  assert.equal(host.querySelectorAll("[data-call-log-entry]").length, 2)
  assert.ok(!client.log.some(entry => entry.startsWith("place:")))
})

for (const [reason, message] of [
  ["dropped", "The call did not go through. Check mobile service or the number and try again."],
  ["remote_ended", "The call ended before it connected. Check the number and try again."],
] as const) {
  test(`Phone explains an outgoing attempt that ended before answer (${reason}) and allows retry`, async t => {
    const client = new FakePhoneClient()
    client.initialPlaceState = "dialing"
    const store = createDataStore({ principal: "person", persistence: null })
    const { host, click } = await mountPhone(t, client, 52_000, store)
    const notice = () => host.querySelector("[data-phone-error] .phone-error-text")?.textContent
    assert.equal(notice(), undefined)
    await click("[data-dial-key='7']")
    await click("[data-action='phone-place-call']")
    const attempt = client.openCalls[0]!
    client.historyCalls.unshift({ ...attempt, state: "ended", end_reason: reason, ended_at_ms: 11_000 })
    client.openCalls = []
    await act(async () => { store.put(phoneStatusResource, phoneKernel.id, undefined, await client.status()) })
    await settle()
    assert.equal(notice(), message, `missing failure notice for ${reason}`)
    assert.equal(host.querySelector<HTMLInputElement>("input[type=tel]")?.value, "7")
    if (reason === "remote_ended") {
      await click("[data-action='dismiss-phone-error']")
      await act(async () => { client.emit({ kind: "resync" }) })
      assert.equal(notice(), undefined)
    }
    client.initialPlaceState = "active"
    await click("[data-action='phone-place-call']")
    assert.ok(host.querySelector("[data-phone-incall]"))
    assert.equal(notice(), undefined)
    await click("[data-action='phone-hangup']")
    assert.equal(notice(), undefined)
  })
}

test("Keypad keeps the retry number after an unanswered attempt and an unrelated incoming conversation", async t => {
  const client = new FakePhoneClient()
  client.initialPlaceState = "dialing"
  const { host, click } = await mountPhone(t, client)
  await click("[data-dial-key='7']")
  await click("[data-action='phone-place-call']")
  const outgoing = client.openCalls[0]!
  await click("[data-action='phone-hangup']")
  const value = () => host.querySelector<HTMLInputElement>("input[type=tel]")?.value
  assert.equal(value(), "7")
  assert.ok(!host.querySelector("[data-phone-error]"))

  client.openCalls = [{ ...outgoing, direction: "inbound", state: "active", call_id: "incoming", answered_at_ms: 20_000 }]
  await act(async () => { client.emit({ kind: "resync" }) })
  await click("[data-action='phone-hangup']")
  assert.equal(value(), "7")
  assert.ok(!host.querySelector("[data-phone-error]"))
})

test("row 1038 contacts tab dials a contact and recents tab filters missed calls and clears badge", async t => {
  const client = new FakePhoneClient()
  const { host, click } = await mountPhone(t, client)

  await click("[data-dial-key='8']")
  // Recents tab shows all calls, filters Missed, and clears the unseen missed badge once viewed.
  await click("[data-phone-tab='recents']")
  assert.ok(host.querySelector("[data-missed-badge]") === null, "missed badge clears after opening Recents")
  assert.equal(host.querySelectorAll("[data-call-log-entry]").length, 2)
  assert.ok(host.querySelector("[data-call-log-entry=h-1]")?.textContent?.includes("+49 170 5550101"))
  await click("[data-recents-filter='missed']")
  assert.equal(host.querySelectorAll("[data-call-log-entry]").length, 1)
  assert.equal(host.querySelector("[data-call-log-entry='h-1']")?.getAttribute("data-missed"), "true")

  // Contacts tab shows the shared iOS Contacts view; tapping a contact opens Detail and dials via Call.
  await click("[data-phone-tab='contacts']")
  assert.equal(host.querySelectorAll("[data-phone-contact]").length, 2)
  assert.ok(host.querySelector("[data-contacts-index-rail]"), "A-Z index rail renders in Phone Contacts tab")
  assert.ok(host.querySelector("[data-action='phone-search-contacts']"), "detached Search button renders in Phone bottom bar")
  await click("[data-phone-contact='c1']")
  await click("[data-action='contact-detail-call']")
  assert.ok(host.querySelector("[data-phone-incall='live-1']"))
  assert.ok(client.log.includes("place:+49 170 555 0101"))
  await click("[data-action='phone-hangup']")
  await click("[data-phone-tab='keypad']")
  assert.equal(host.querySelector<HTMLInputElement>("input[type=tel]")?.value, "8", "contact preserves the keypad draft")
})

test("row 1038 hardware-gated state when machine has no voice-capable modem", async t => {
  const client = new FakePhoneClient()
  client.voiceCapable = false
  const { host } = await mountPhone(t, client)
  assert.ok(host.querySelector("[data-phone-unavailable]"), "shows no voice-capable modem message")
  assert.ok(host.querySelector("[data-phone-dialpad]") === null)
})

test("row 1038 incoming call after mount, outbound dialing->active transition, live transcript, and remote hangup update live from the calls feed", async t => {
  const client = new FakePhoneClient()
  client.initialPlaceState = "dialing"
  const store = createDataStore({ principal: "person", persistence: null })
  const { host, click } = await mountPhone(t, client, 52_000, store)
  // The shell's calls feed (useActiveAgentCalls -> watchKernelResource) writes the kernel's status into the store.
  const feed = (openCalls: readonly CallSnapshot[]) => act(async () => {
    client.openCalls = [...openCalls]
    store.put(phoneStatusResource, phoneKernel.id, undefined, { voice_capable: true, modem_name: "OnePlus 6", open_calls: openCalls, missed_count: 1 })
    await new Promise(resolve => setTimeout(resolve, 10))
  })

  // 1. Incoming call arrives after initial mount -> Answer / Decline appear live.
  const incoming: CallSnapshot = {
    call_id: "in-77",
    direction: "inbound",
    number: "+491705550101",
    state: "ringing_in",
    handler: { kind: "none" },
    voice_mode: "none",
    muted: false,
    speaker: false,
    started_at_ms: 50_000,
    missed: false,
  }
  await feed([incoming])
  assert.ok(host.querySelector("[data-phone-incall='in-77']"), "incoming call screen opens on the calls feed")
  assert.equal(host.querySelector("[data-call-status-line]")?.textContent, "Incoming call…")
  assert.ok(host.querySelector("[data-action='phone-answer']"))
  assert.ok(host.querySelector("[data-action='phone-decline']"))

  // Remote caller hangs up before answer -> clears active screen; the call log is read again and shows the missed call.
  const missedCall: CallSnapshot = { ...incoming, state: "ended", ended_at_ms: 51_000, missed: true }
  client.historyCalls = [missedCall, ...client.historyCalls]
  await feed([])
  assert.ok(host.querySelector("[data-phone-incall]") === null, "remote hangup clears in-call screen")
  assert.equal(host.querySelector("[data-missed-badge]")?.textContent, "2", "missed badge counts the missed incoming call")

  // 2. Place outbound call (starts in dialing) -> remote answer transitions to active -> transcript arrives -> remote hangup ends call.
  await click("[data-dial-key='1']")
  await click("[data-dial-key='2']")
  await click("[data-dial-key='3']")
  await click("[data-action='phone-place-call']")
  assert.equal(host.querySelector("[data-call-status-line]")?.textContent, "Calling…")

  const ringingOut: CallSnapshot = { ...client.openCalls[0]!, state: "ringing_out" }
  await feed([ringingOut])
  assert.equal(host.querySelector("[data-call-status-line]")?.textContent, "Ringing…")

  const answeredOut: CallSnapshot = { ...ringingOut, state: "active", answered_at_ms: 40_000 }
  await feed([answeredOut])
  assert.equal(host.querySelector("[data-call-status-line]")?.textContent, "0:12")

  await act(async () => {
    client.emit({
      kind: "call_transcript",
      call_id: "live-1",
      line: { seq: 1, speaker: "caller", text: "Hello from remote", at_ms: 45_000, final: true },
    })
  })
  assert.match(host.querySelector("[data-call-transcript]")?.textContent ?? "", /Hello from remote/)

  const remoteEnded: CallSnapshot = { ...answeredOut, state: "ended", ended_at_ms: 52_000, end_reason: "remote_ended" }
  client.historyCalls = [remoteEnded, ...client.historyCalls]
  await feed([])
  assert.ok(host.querySelector("[data-phone-incall]") === null, "remote hangup closes active outbound call")
  assert.ok(!host.querySelector("[data-phone-error]"))
  assert.equal(host.querySelector<HTMLInputElement>("input[type=tel]")?.value, "", "remote hangup clears the connected number")
  await click("[data-dial-key='4']")
  assert.equal(host.querySelector<HTMLInputElement>("input[type=tel]")?.value, "4")
  await click("[data-phone-tab='recents']")
  assert.ok(host.querySelector("[data-call-log-entry='live-1']"), "ended call appears in Recents")
})

test("row 1038 PhoneWindow opens watchRoomList through view link and populates DataStore resources", async t => {
  const eventHandlers = new Set<(event: KernelEventRecord) => void>()
  const statusHandlers = new Set<(status: KernelLinkStatus) => void>()
  let watchCalls = 0
  let subscribed = false
  const store = createDataStore({ principal: "person", persistence: null })

  const openViewLink = (kernelId: KernelId): KernelLink => ({
    kernelId,
    send: async request => {
      if ("PersonContacts" in request) return contactsReply(sampleContacts) as never
      const cmd = (request as { Call: { command: { op: string } } }).Call.command
      if (cmd.op === "status") {
        return { Call: { result: { event: "status", status: { voice_capable: true, modem_name: "OnePlus 6", open_calls: [], missed_count: 1 } } } } as never
      }
      if (cmd.op === "history") {
        return { Call: { result: { event: "history", calls: sampleHistory } } } as never
      }
      throw new Error(`unexpected op ${cmd.op}`)
    },
    onEvent: handler => { eventHandlers.add(handler); return () => { eventHandlers.delete(handler) } },
    onStatus: handler => { statusHandlers.add(handler); return () => { statusHandlers.delete(handler) } },
    status: () => ({ state: "ready", protocol: 1038 }),
    watchRoomList: async () => { watchCalls++; subscribed = true },
    watchResources: async () => [],
    watchSession: async () => {},
    unwatchSession: async () => {},
    close: async () => { subscribed = false },
  })

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })

  await act(async () => {
    root.render(
      <DataProvider store={store}>
        <PhoneWindow
          navigator={{ openViewLink }}
          initial={phoneKernel.id}
          kernels={[phoneKernel]}
          now={() => 52_000}
        />
      </DataProvider>,
    )
  })
  await act(async () => { await Promise.resolve() })

  assert.equal(watchCalls, 1, "PhoneWindow opens the owner event subscription via watchRoomList")
  assert.equal(subscribed, true)
  const statusRes = store.view(phoneStatusResource, phoneKernel.id, undefined)
  const historyRes = store.view(phoneHistoryResource, phoneKernel.id, undefined)
  assert.equal(statusRes.state, "data", "phoneStatusResource populated in DataStore")
  assert.equal(historyRes.state, "data", "phoneHistoryResource populated in DataStore")

  // The calls feed brings an incoming call into the store -> live Answer/Decline screen appears.
  const statusNow = store.view(phoneStatusResource, phoneKernel.id, undefined)
  assert.equal(statusNow.state, "data")
  await act(async () => {
    store.put(phoneStatusResource, phoneKernel.id, undefined, {
      ...statusNow.data,
      open_calls: [{
        call_id: "prod-in-1",
        direction: "inbound",
        number: "+491705550101",
        state: "ringing_in",
        handler: { kind: "none" },
        voice_mode: "none",
        muted: false,
        speaker: false,
        started_at_ms: 51_000,
        missed: false,
      }],
    })
  })
  assert.ok(host.querySelector("[data-phone-incall='prod-in-1']"), "incoming call renders from the calls feed")

  // Transcript lines arrive on the view link subscription only once it is open.
  await act(async () => {
    if (!subscribed) return
    for (const handler of eventHandlers) {
      handler({
        event: "call_transcript",
        call_id: "prod-in-1",
        line: { seq: 1, speaker: "caller", text: "Is anyone there?", at_ms: 51_500, final: true },
      } as KernelEventRecord)
    }
  })
  assert.match(host.querySelector("[data-call-transcript]")?.textContent ?? "", /Is anyone there\?/, "transcript arrives via view link subscription")
})

// What the web receives for a kernel call refusal (calls `RelayTransport` -> `local_transport_error`, code suffix added by the browser link).
const callRefusal = (code: string, message: string, retryable = false) =>
  new Error(`relay transport \`calls\` failed with code \`${code}\` (retryable=${retryable}): ${message} (code=local_transport_error retryable=${retryable})`)

test("row 1038 answered from the card: the window follows the calls feed, waits out a busy call, and closes moved-on and ended calls without a sticky error", async t => {
  const store = createDataStore({ principal: "person", persistence: null })
  const ringing = {
    call_id: "call-f28fcb92b53a4fe0",
    direction: "inbound",
    number: "+491705550101",
    state: "ringing_in",
    handler: { kind: "none" },
    muted: false,
    speaker: false,
    started_at_ms: 51_000,
  } as const
  const active = { ...ringing, state: "active", handler: { kind: "person" }, answered_at_ms: 52_000 } as const
  let kernelCalls: readonly object[] = [ringing]
  const replies: Record<string, Array<Error | object>> = {}
  const sent: string[] = []
  const openViewLink = (kernelId: KernelId): KernelLink => ({
    kernelId,
    send: async request => {
      if ("PersonContacts" in request) return contactsReply([]) as never
      const cmd = (request as { Call: { command: { op: string } } }).Call.command
      sent.push(cmd.op)
      if (cmd.op === "status") return { Call: { result: { event: "status", status: { voice_capable: true, open_calls: kernelCalls, missed_count: 0 } } } } as never
      if (cmd.op === "history") return { Call: { result: { event: "history", calls: [] } } } as never
      const next = replies[cmd.op]?.shift()
      if (next instanceof Error) throw next
      return { Call: { result: { event: "call", call: next ?? kernelCalls[0], lines: [], next_seq: 0 } } } as never
    },
    onEvent: () => () => {},
    onStatus: () => () => {},
    status: () => ({ state: "ready", protocol: 1038 }),
    watchRoomList: async () => {},
    watchResources: async () => [],
    watchSession: async () => {},
    unwatchSession: async () => {},
    close: async () => {},
  })
  // The shell's calls feed (useActiveAgentCalls -> watchKernelResource) writes the kernel's status into the store.
  const feed = (openCalls: readonly object[]) => act(async () => {
    kernelCalls = openCalls
    store.put(phoneStatusResource, phoneKernel.id, undefined, { voice_capable: true, open_calls: openCalls, missed_count: 0 } as unknown as PhoneStatus)
  })

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })
  await act(async () => {
    root.render(<DataProvider store={store}><PhoneWindow navigator={{ openViewLink }} initial={phoneKernel.id} kernels={[phoneKernel]} now={() => 60_000} /></DataProvider>)
  })
  await settle()
  const click = async (selector: string, waitMs = 10) => {
    const el = host.querySelector<HTMLElement>(selector)
    assert.ok(el, `missing element ${selector}`)
    await act(async () => { el.click() })
    await act(async () => { await new Promise(resolve => setTimeout(resolve, waitMs)) })
  }
  const errorText = () => host.querySelector("[data-phone-error]")?.textContent ?? null
  assert.equal(host.querySelector("[data-phone-incall]")?.getAttribute("data-call-state"), "ringing_in", "the window opens while the card's answer is still on its way")

  // Answer in the window while the card's answer holds the call: the busy refusal is waited out quietly; the retry finds the
  // call answered (not ringing), which is the call's state: the window resyncs to the answered call and shows no failure.
  replies.answer = [callRefusal("call_busy", "Another action on this call is still running.", true), callRefusal("call_not_ringing", "The call is not ringing.")]
  kernelCalls = [active]
  await click("[data-action='phone-answer']", 900)
  assert.deepEqual(sent.filter(op => op === "answer"), ["answer", "answer"])
  assert.equal(errorText(), null, "no failure for a busy call or a call answered elsewhere")
  assert.equal(host.querySelector("[data-phone-incall]")?.getAttribute("data-call-state"), "active")

  // The kernel's calls feed is the authority: an answered call shows active without any action of this window.
  await feed([ringing])
  assert.equal(host.querySelector("[data-phone-incall]")?.getAttribute("data-call-state"), "ringing_in")
  await feed([active])
  assert.equal(host.querySelector("[data-phone-incall]")?.getAttribute("data-call-state"), "active", "the feed's answered call replaces the ringing one")

  // A refusal that is not the call's state shows one short inline line inside the call screen, and clears on the next press or after 5 s.
  replies.set_audio_route = [callRefusal("call_audio_failed", "The speaker could not be switched on."), callRefusal("call_audio_failed", "The speaker could not be switched on.")]
  await click("[data-action='phone-speaker']")
  assert.ok(host.querySelector(".phone-window > .phone-error") === null, "active call shows no top red error box")
  assert.equal(errorText()?.includes("The speaker could not be switched on."), true)
  assert.equal(host.querySelector("[data-action='phone-speaker']")?.getAttribute("aria-pressed"), "false")
  assert.doesNotMatch(errorText() ?? "", /kernel|code|call_|request failed/i)
  await click("[data-action='phone-speaker']")
  assert.ok(errorText(), "a new failure shows again")

  // The call ends (the feed drops it): the screen returns to the keypad and the error goes with the call.
  await feed([])
  assert.ok(host.querySelector("[data-phone-incall]") === null, "the in-call screen closes when the call ends")
  assert.equal(errorText(), null, "the error is cleared when the call ends")
  assert.ok(host.querySelector("[data-phone-tab='keypad']"))

  // A stale in-call screen (the end was missed) acting on a call the kernel no longer has closes it instead of failing.
  await feed([active])
  kernelCalls = []
  replies.hangup = [callRefusal("call_not_found", "There is no open call `call-f28fcb92b53a4fe0`.")]
  await click("[data-action='phone-hangup']")
  assert.ok(host.querySelector("[data-phone-incall]") === null, "an ended call closes on its not-found refusal")
  assert.equal(errorText(), null)
})

test("PhoneWindow loads existing lines once when an agent call appears and follows live speech", async t => {
  const client = new FakePhoneClient()
  const store = createDataStore({ principal: "person", persistence: null })
  const { host } = await mountPhone(t, client, 52_000, store)
  const call: CallSnapshot = {
    call_id: "sim-agent", number: "+12025550123", direction: "inbound", state: "active",
    handler: { kind: "agent", instruction: "" }, voice_mode: "duplex", muted: false, speaker: false, started_at_ms: 1000, missed: false,
  }
  client.openCalls = [call]
  client.transcriptLines = [{ seq: 1, at_ms: 1100, speaker: "agent", text: "Hello", final: true }]
  await act(async () => { store.put(phoneStatusResource, phoneKernel.id, undefined, await client.status()) })
  const lines = () => [...host.querySelectorAll("[data-call-transcript] > *")].map(el => el.textContent)
  assert.deepEqual(lines(), ["AgentHello"])
  await act(async () => {
    client.emit({ kind: "call_transcript", call_id: call.call_id, line: { seq: 2, at_ms: 1200, speaker: "caller", text: "Hi", final: true } })
  })
  assert.deepEqual(lines(), ["AgentHello", "CallerHi"])
  assert.equal(client.log.filter(op => op === "read:sim-agent").length, 1)
})

test("a modem that stopped for good asks for a restart in place of the keypad", async t => {
  const store = createDataStore({ principal: "person", persistence: null })
  store.put(deviceAreasResource, phoneKernel.id, undefined, [{ area: "modem", availability: { state: "absent", reason: "Calls and Wi-Fi stopped. Restart your phone." } }])
  store.put(phoneStatusResource, phoneKernel.id, undefined, { voice_capable: false, open_calls: [], missed_count: 0 })
  const { host } = await mountPhone(t, new FakePhoneClient(), 52_000, store, true)
  assert.ok(host.querySelector("[data-phone-dialpad]") === null)
  assert.equal(host.querySelector("[data-phone-unavailable] p")?.textContent, "Calls and Wi-Fi stopped. Restart your phone.")
})

test("1235 the handset stays on SIM changing across empty modem probes until PIN and registration", async t => {
  const store = createDataStore({ principal: "person", persistence: null })
  const client = new FakePhoneClient()
  const id = phoneKernel.id
  function modem(present: boolean) {
    store.put(deviceAreasResource, id, undefined, [{ area: "modem", availability: present
      ? { state: "available", service: "test" } : { state: "absent", reason: "No modem" } }])
    store.put(phoneStatusResource, id, undefined, { voice_capable: present, open_calls: [], missed_count: 0 })
  }
  function mobile(state: "ready" | "missing" | "pin_required", registration: "home" | "roaming" | "searching" | "none") {
    store.put(deviceMobileResource, id, undefined, {
      sim: { state }, registration, signal_percent: 0, data_enabled: false, data_connected: false, data_roaming_allowed: false,
    })
  }
  modem(true)
  mobile("ready", "home")
  const { host } = await mountPhone(t, client, 52_000, store, true)
  const keypad = () => host.querySelector("[data-phone-dialpad]")
  const changing = () => {
    assert.equal(!!keypad(), false)
    assert.match(host.querySelector("[data-phone-unavailable] p")?.textContent ?? "", /SIM changing/)
    assert.doesNotMatch(host.querySelector("[data-phone-unavailable] p")?.textContent ?? "", /no voice-capable modem/i)
  }
  assert.ok(keypad())
  // The hardware can disappear while the modem service itself stays up.
  await act(async () => store.put(phoneStatusResource, id, undefined, { voice_capable: false, open_calls: [], missed_count: 0 }))
  changing()
  await act(async () => modem(true))
  changing()
  await act(async () => mobile("missing", "none"))
  changing()
  for (let probe = 0; probe < 2; probe++) {
    await act(async () => modem(false))
    changing()
    await act(async () => modem(true))
    changing() // the last registered reading may still be cached
    await act(async () => mobile("missing", "none"))
    changing()
  }
  await act(async () => modem(false))
  changing()
  await act(async () => { modem(true); mobile("pin_required", "none") })
  assert.equal(!!keypad(), false)
  assert.match(host.querySelector("[data-phone-unavailable] p")?.textContent ?? "", /PIN/)
  await act(async () => mobile("ready", "searching"))
  assert.equal(!!keypad(), false)
  await act(async () => mobile("ready", "roaming"))
  assert.ok(keypad())

  t.mock.timers.enable({ apis: ["setTimeout"] })
  await act(async () => modem(false))
  await act(async () => { modem(true); mobile("missing", "none") })
  changing()
  await act(async () => { t.mock.timers.tick(60_000) })
  assert.match(host.querySelector("[data-phone-unavailable] p")?.textContent ?? "", /No SIM card/)
  assert.equal(!!keypad(), false)
})

test("1235 a handset booting with an empty SIM tray never offers a normal keypad", async t => {
  const store = createDataStore({ principal: "person", persistence: null })
  store.put(deviceAreasResource, phoneKernel.id, undefined, [{ area: "modem", availability: { state: "available", service: "test" } }])
  store.put(deviceMobileResource, phoneKernel.id, undefined, {
    sim: { state: "missing" }, registration: "none", signal_percent: 0,
    data_enabled: false, data_connected: false, data_roaming_allowed: false,
  })
  const { host } = await mountPhone(t, new FakePhoneClient(), 52_000, store, true)
  assert.equal(!!host.querySelector("[data-phone-dialpad]"), false)
  assert.match(host.querySelector("[data-phone-unavailable] p")?.textContent ?? "", /No SIM card/)
})

test("row 1241 & 1240: Recents keeps newly arrived calls at the top in All and Missed and shows iOS-style date with time", async t => {
  // Deterministic local clock: Wednesday, Dec 16, 2026 at 15:00 local time.
  const nowDate = new Date(2026, 11, 16, 15, 0, 0)
  const nowMs = nowDate.getTime()
  const localTs = (y: number, m0: number, d: number, hh: number, mm: number) => new Date(y, m0, d, hh, mm, 0).getTime()

  const olderCalls: CallSnapshot[] = [
    {
      call_id: "c-yesterday",
      direction: "inbound",
      number: "+491705550101",
      contact_name: "Elena",
      state: "ended",
      handler: { kind: "none" },
      voice_mode: "none",
      muted: false,
      speaker: false,
      started_at_ms: localTs(2026, 11, 15, 9, 15),
      ended_at_ms: localTs(2026, 11, 15, 9, 15) + 20_000,
      missed: true,
    },
    {
      call_id: "c-weekday",
      direction: "outbound",
      number: "+491705550102",
      contact_name: "Marco",
      state: "ended",
      handler: { kind: "person" },
      voice_mode: "none",
      muted: false,
      speaker: false,
      started_at_ms: localTs(2026, 11, 13, 18, 5), // Sunday (3 days before Wed Dec 16)
      answered_at_ms: localTs(2026, 11, 13, 18, 5) + 5_000,
      ended_at_ms: localTs(2026, 11, 13, 18, 8) + 5_000,
      missed: false,
    },
    {
      call_id: "c-older-same-year",
      direction: "inbound",
      number: "+491705550103",
      contact_name: "Sora",
      state: "ended",
      handler: { kind: "person" },
      voice_mode: "none",
      muted: false,
      speaker: false,
      started_at_ms: localTs(2026, 10, 26, 14, 20), // Nov 26, 2026 (> 7 days ago)
      answered_at_ms: localTs(2026, 10, 26, 14, 20) + 5_000,
      ended_at_ms: localTs(2026, 10, 26, 14, 21) + 5_000,
      missed: false,
    },
    {
      call_id: "c-prior-year",
      direction: "outbound",
      number: "+491705550104",
      state: "ended",
      handler: { kind: "person" },
      voice_mode: "none",
      muted: false,
      speaker: false,
      started_at_ms: localTs(2025, 11, 2, 8, 5), // Dec 2, 2025
      answered_at_ms: localTs(2025, 11, 2, 8, 5) + 5_000,
      ended_at_ms: localTs(2025, 11, 2, 8, 6) + 5_000,
      missed: false,
    },
  ]

  const client = new FakePhoneClient()
  client.historyCalls = [...olderCalls]
  const store = createDataStore({ principal: "person", persistence: null })
  const { host, click } = await mountPhone(t, client, nowMs, store)
  await click("[data-phone-tab='recents']")

  // Simulate a brand-new missed call arriving Today via a live history update (newest first from kernel).
  const newestToday: CallSnapshot = {
    call_id: "c-today-new",
    direction: "inbound",
    number: "+491705550199",
    contact_name: "Liam",
    state: "ended",
    handler: { kind: "none" },
    voice_mode: "none",
    muted: false,
    speaker: false,
    started_at_ms: localTs(2026, 11, 16, 11, 42),
    ended_at_ms: localTs(2026, 11, 16, 11, 42) + 15_000,
    missed: true,
  }
  client.historyCalls = [newestToday, ...olderCalls]
  await act(async () => {
    store.put(phoneHistoryResource, phoneKernel.id, undefined, client.historyCalls)
  })

  const ids = () => [...host.querySelectorAll("[data-call-log-entry]")].map(el => el.getAttribute("data-call-log-entry"))
  assert.deepEqual(ids(), ["c-today-new", "c-yesterday", "c-weekday", "c-older-same-year", "c-prior-year"], "newest call must sit at the top of All after live update")

  const metaOf = (callId: string) => host.querySelector(`[data-call-log-entry='${callId}'] .phone-row-meta`)?.textContent ?? ""
  assert.equal(metaOf("c-today-new"), "Today, 11:42")
  assert.equal(metaOf("c-yesterday"), "Yesterday, 09:15")
  assert.match(metaOf("c-weekday"), /^Sunday,\s*18:05$/)
  assert.match(metaOf("c-older-same-year"), /Nov\s+26,\s*14:20|26\s+Nov,\s*14:20/)
  assert.match(metaOf("c-prior-year"), /2025.*08:05|08:05.*2025/)

  await click("[data-recents-filter='missed']")
  assert.deepEqual(ids(), ["c-today-new", "c-yesterday"], "newest missed call must sit at the top of Missed after live update")
})

test("Row 1225: repeated missed-call notification taps reopen Recents and clear missed count after switching to Keypad", async t => {
  const client = new FakePhoneClient()
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })

  // First missed-call notification tap opens Recents and marks missed calls seen.
  await act(async () => {
    root.render(<PhoneWindow client={client} initial={phoneKernel.id} kernels={[phoneKernel]} initialTab="recents" tabRequest={{ tab: "recents", nonce: 1 }} now={() => 52_000} />)
  })
  await settle()
  assert.equal(host.querySelector("[data-phone-tab='recents']")?.getAttribute("aria-selected"), "true")
  const seenAfterFirst = client.log.filter(op => op === "mark_missed_seen").length
  assert.ok(seenAfterFirst >= 1, "first missed-call tap must mark missed calls seen")

  // User switches locally to Keypad.
  const keypadTab = host.querySelector<HTMLElement>("[data-phone-tab='keypad']")
  assert.ok(keypadTab)
  await act(async () => { keypadTab.click() })
  await settle()
  assert.equal(host.querySelector("[data-phone-tab='keypad']")?.getAttribute("aria-selected"), "true")

  // Second missed-call notification tap increments nonce, re-selects Recents, and clears missed calls again.
  await act(async () => {
    root.render(<PhoneWindow client={client} initial={phoneKernel.id} kernels={[phoneKernel]} initialTab="recents" tabRequest={{ tab: "recents", nonce: 2 }} now={() => 52_000} />)
  })
  await settle()
  assert.equal(host.querySelector("[data-phone-tab='recents']")?.getAttribute("aria-selected"), "true")
  assert.ok(
    client.log.filter(op => op === "mark_missed_seen").length > seenAfterFirst,
    "second missed-call tap must reapply Recents and mark missed calls seen again",
  )
})

test("Demo P1 (A): PhoneWindow warns 'Microphone is muted' with one-tap Unmute on active unmuted call when system input is muted", async t => {
  const client = new FakePhoneClient()
  const store = createDataStore({ principal: "person", persistence: null })
  let sourceMuted = true
  const deviceOps: unknown[] = []
  const navigator = {
    openViewLink: (kernelId: KernelId): KernelLink => ({
      kernelId,
      send: async () => contactsReply([]) as never,
      onEvent: () => () => {},
      onStatus: () => () => {},
      status: () => ({ state: "ready", protocol: 1041 }),
      watchRoomList: async () => {},
      watchResources: async () => [],
      watchSession: async () => {},
      unwatchSession: async () => {},
      close: async () => {},
    }),
    async requestKernel(_id: KernelId, request: Record<string, unknown>) {
      const cmd = (request.Device as { command?: { op?: string; action?: string; target?: string; muted?: boolean } } | undefined)?.command
      deviceOps.push(cmd)
      if (cmd?.op === "sound" && cmd.action === "set_muted" && cmd.target === "input") {
        sourceMuted = Boolean(cmd.muted)
      }
      return { Device: { result: { op: "sound", sound: { outputs: [], inputs: [{ id: 52, name: "Mic2", default: true, volume_percent: 100, muted: sourceMuted }] } } } }
    },
  }
  const activeCall: CallSnapshot = {
    call_id: "c-muted-mic", direction: "outbound", number: "+12025550123", state: "active",
    handler: { kind: "person" }, voice_mode: "none", muted: false, speaker: false,
    started_at_ms: 1_000, answered_at_ms: 2_000, missed: false,
  }
  client.openCalls = [activeCall]
  store.put(phoneStatusResource, phoneKernel.id, undefined, { voice_capable: true, open_calls: [activeCall], missed_count: 0 })

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })
  await act(async () => {
    root.render(
      <DataProvider store={store}>
        <PhoneWindow navigator={navigator} client={client} initial={phoneKernel.id} kernels={[phoneKernel]} now={() => 52_000} />
      </DataProvider>,
    )
  })
  await settle()

  const banner = host.querySelector("[data-phone-mic-muted]")
  assert.ok(banner, "renders muted-microphone banner during active unmuted call")
  assert.match(banner.textContent ?? "", /Microphone is muted/)
  const unmuteBtn = banner.querySelector<HTMLButtonElement>("[data-action='unmute-microphone']")
  assert.ok(unmuteBtn, "renders one-tap Unmute button")

  await act(async () => { unmuteBtn.click() })
  await settle()
  assert.equal(sourceMuted, false)
  assert.ok(!host.querySelector("[data-phone-mic-muted]"), "banner clears once system microphone is unmuted")
  assert.deepEqual(deviceOps.at(-1), { op: "sound", action: "set_muted", target: "input", muted: false })
})

test("row 1371: Recents call detail displays handler, summary, instructions, and persisted transcript via readCall", async t => {
  const client = new FakePhoneClient()
  const agentCall: CallSnapshot = {
    call_id: "h-agent-1371",
    direction: "outbound",
    number: "+18705872294",
    state: "ended",
    handler: { kind: "agent", instruction: "Confirm Tuesday at 3 PM" },
    voice_mode: "duplex",
    instruction: "Confirm Tuesday at 3 PM",
    summary: "Caller confirmed Tuesday at 3 PM for the walkthrough.",
    muted: false,
    speaker: false,
    started_at_ms: Date.UTC(2026, 11, 18, 18, 31),
    answered_at_ms: Date.UTC(2026, 11, 18, 18, 31, 4),
    ended_at_ms: Date.UTC(2026, 11, 18, 18, 31, 56),
    missed: false,
  }
  client.historyCalls = [agentCall, ...sampleHistory]
  client.historyTranscripts.set("h-agent-1371", [
    { seq: 1, speaker: "agent", text: "Hello, this is Alex's automated assistant.", at_ms: 1000, final: true },
    { seq: 2, speaker: "person_instruction", text: "Ask about Tuesday.", at_ms: 1500, final: true },
    { seq: 3, speaker: "caller", text: "Tuesday at 3 PM works great.", at_ms: 2000, final: true },
  ])
  const { host, click } = await mountPhone(t, client)
  await click("[data-phone-tab=recents]")
  await click("[data-call-log-entry=h-agent-1371] [data-action=phone-recent-info]")
  await settle()

  const detail = host.querySelector("[data-recent-number-info]")!
  assert.ok(detail, "renders call detail view")
  assert.ok(client.log.includes("read:h-agent-1371"), "reads persisted call detail from kernel")
  assert.match(detail.querySelector("[data-call-detail-handler]")?.textContent ?? "", /^Your agent made this call$/)
  assert.match(detail.querySelector("[data-call-detail-summary]")?.textContent ?? "", /Tuesday at 3 PM for the walkthrough/)
  assert.match(detail.querySelector("[data-call-detail-instruction]")?.textContent ?? "", /Confirm Tuesday at 3 PM/)
  const transcript = detail.querySelector("[data-call-transcript]")
  assert.ok(transcript, "renders persisted spoken transcript inside CallTranscript")
  assert.match(transcript.textContent ?? "", /Alex's automated assistant/)
  assert.match(transcript.textContent ?? "", /Tuesday at 3 PM works great/)
  assert.match(transcript.textContent ?? "", /To agentAsk about Tuesday/, "row 1802: what the person told the agent is part of the text, marked as not said on the call")
  assert.match(detail.textContent ?? "", /Text of the call/)
  assert.ok(!detail.querySelector("[data-call-detail-empty]"))
  assert.ok(!detail.querySelector("[data-action=phone-recent-view-contact]"), "omits View contact for unsaved numbers")
})

test("row 1371: Recents call detail shows plain-words empty note once read confirms no saved summary or transcript", async t => {
  const client = new FakePhoneClient()
  const { host, click } = await mountPhone(t, client)
  await click("[data-phone-tab=recents]")
  await click("[data-call-log-entry=h-2] [data-action=phone-recent-info]")
  await settle()

  const detail = host.querySelector("[data-recent-number-info]")!
  assert.ok(detail, "renders call detail view for known contact manual call")
  assert.ok(detail.querySelector("[data-action=phone-recent-view-contact]"), "shows View contact button for saved contact")
  assert.match(detail.querySelector("[data-call-detail-handler]")?.textContent ?? "", /You/)
  assert.match(detail.querySelector("[data-call-detail-empty]")?.textContent ?? "", /^No text was kept of this call\.$/)
})

test("row 1371: failed call detail read stays silent without empty claim and recovers on client resync without navigating away", async t => {
  const client = new FakePhoneClient()
  const agentCall: CallSnapshot = {
    call_id: "h-recover-1371",
    direction: "inbound",
    number: "+18705872294",
    state: "ended",
    handler: { kind: "message_taker" },
    voice_mode: "message_taker",
    muted: false,
    speaker: false,
    started_at_ms: Date.UTC(2026, 11, 18, 18, 31),
    answered_at_ms: Date.UTC(2026, 11, 18, 18, 31, 4),
    ended_at_ms: Date.UTC(2026, 11, 18, 18, 31, 56),
    missed: false,
  }
  client.historyCalls = [agentCall, ...sampleHistory]
  client.historyTranscripts.set("h-recover-1371", [
    { seq: 1, speaker: "caller", text: "Recovered after reconnect.", at_ms: 2000, final: true },
  ])
  client.readCallError = new Error("kernel request timed out")
  const { host, click } = await mountPhone(t, client)
  await click("[data-phone-tab=recents]")
  await click("[data-call-log-entry=h-recover-1371] [data-action=phone-recent-info]")
  await settle()

  const detail = host.querySelector("[data-recent-number-info]")!
  assert.ok(detail, "renders call detail metadata even when readCall fails")
  assert.match(detail.querySelector("[data-call-detail-handler]")?.textContent ?? "", /The message taker took this call/)
  assert.ok(!detail.querySelector("[data-call-detail-empty]"), "must not claim no transcript/summary was saved after a failed read")
  assert.doesNotMatch(host.textContent ?? "", /timed out/, "never surfaces internal read error wording")

  // Connection recovers on the same client without navigating away.
  client.readCallError = null
  client.historyCalls = [{ ...agentCall, summary: "Recovered summary." }, ...sampleHistory]
  await act(async () => { client.emit({ kind: "resync" }) })
  await settle()

  assert.equal(client.log.filter(entry => entry === "read:h-recover-1371").length, 2, "retries readCall on resync")
  assert.match(detail.querySelector("[data-call-detail-summary]")?.textContent ?? "", /Recovered summary/)
  assert.match(detail.querySelector("[data-call-transcript]")?.textContent ?? "", /Recovered after reconnect/)
})

test("Recents call detail hides raw agent-<hex> IDs in Instructions and docks bottom nav below scrollable detail content", async t => {
  const client = new FakePhoneClient()
  const agentCall: CallSnapshot = {
    call_id: "h-agent-raw-id",
    direction: "outbound",
    number: "+491705550101",
    state: "ended",
    handler: { kind: "agent", instruction: "Agent agent-795369cf1a41f30bb546c64d8a7e90e9 asks you to call +491705550101: Listen carefully." },
    voice_mode: "duplex",
    instruction: "Agent agent-795369cf1a41f30bb546c64d8a7e90e9 asks you to call +491705550101: Listen carefully.",
    summary: "Caller asked for a callback this afternoon.",
    muted: false,
    speaker: false,
    started_at_ms: Date.UTC(2026, 11, 18, 21, 54),
    answered_at_ms: Date.UTC(2026, 11, 18, 21, 54, 4),
    ended_at_ms: Date.UTC(2026, 11, 18, 21, 55),
    missed: false,
  }
  client.historyCalls = [agentCall, ...sampleHistory]
  client.historyTranscripts.set("h-agent-raw-id", [
    { seq: 1, speaker: "caller", text: "Please call me back this afternoon.", at_ms: 2000, final: true },
  ])
  const { host, click } = await mountPhone(t, client)
  await click("[data-phone-tab=recents]")
  await click("[data-call-log-entry=h-agent-raw-id] [data-action=phone-recent-info]")
  await settle()

  const detail = host.querySelector("[data-recent-number-info]")!
  const instructionText = detail.querySelector("[data-call-detail-instruction]")?.textContent ?? ""
  assert.doesNotMatch(instructionText, /agent-795369cf/i, "raw kernel agent-<hex> ID is hidden from call detail Instructions")
  assert.match(instructionText, /^An agent asks you to call \+491705550101: Listen carefully\./, "raw Agent agent-<hex> prefix reads naturally")
  assert.equal(
    host.querySelector(".phone-body")?.getAttribute("data-phone-view"),
    "recent-detail",
    "phone-body marks recent-detail view with data-phone-view",
  )
  assert.match(
    phoneProgramStyles,
    /\.phone-body\[data-phone-view="recent-detail"\] \+ \.phone-bottom-dock\s*\{[^}]*position:\s*static;/,
    "bottom nav dock flows statically below Recents call detail instead of floating over transcript/instructions",
  )
  assert.match(
    phoneProgramStyles,
    /\.phone-body\[data-phone-view="recent-detail"\]\s*\{[^}]*scroll-padding-bottom:/,
    "Recents call detail body keeps explicit bottom scroll padding",
  )
})

test("Outgoing person call enables Speaker during dialing and ringing_out and updates aria-pressed immediately", async t => {
  const client = new FakePhoneClient()
  client.initialPlaceState = "dialing"
  const store = createDataStore({ principal: "person", persistence: null })
  const { host, click } = await mountPhone(t, client, 52_000, store)

  await click("[data-dial-key='5']")
  await click("[data-dial-key='5']")
  await click("[data-dial-key='5']")
  await click("[data-action='phone-place-call']")

  const speaker = () => host.querySelector<HTMLButtonElement>("[data-action='phone-speaker']")
  assert.equal(host.querySelector("[data-phone-incall]")?.getAttribute("data-call-state"), "dialing")
  assert.equal(speaker()?.disabled, false, "Speaker is enabled during dialing")
  assert.equal(speaker()?.getAttribute("aria-pressed"), "false")

  await click("[data-action='phone-speaker']")
  assert.equal(speaker()?.getAttribute("aria-pressed"), "true", "Speaker reflects confirmed speaker: true while dialing")
  assert.equal(client.log.at(-1), "route:live-1:m=false:s=true")

  const ringingOut: CallSnapshot = { ...client.openCalls[0]!, state: "ringing_out" }
  client.openCalls = [ringingOut]
  await act(async () => {
    store.put(phoneStatusResource, phoneKernel.id, undefined, {
      voice_capable: true,
      policy: { inbound: "ring", voicemail_greeting: null, call_agent: null },
      call_agent: null,
      open_calls: [ringingOut],
      missed_count: 0,
    })
  })
  assert.equal(host.querySelector("[data-phone-incall]")?.getAttribute("data-call-state"), "ringing_out")
  assert.equal(speaker()?.disabled, false, "Speaker stays enabled during ringing_out")
  assert.equal(speaker()?.getAttribute("aria-pressed"), "true")

  await click("[data-action='phone-speaker']")
  assert.equal(speaker()?.getAttribute("aria-pressed"), "false", "Speaker toggles off cleanly during ringing_out")
  assert.equal(client.log.at(-1), "route:live-1:m=false:s=false")
})

test("row 1425: active person call offers Let agent take over when Call Agent is configured and round-trips with Take over", async t => {
  const client = new FakePhoneClient()
  client.policy = {
    mode: "ask_first",
    call_agent: { provider: "openai", model: "demo-model", account_id: null },
    allowlist: [],
    blocklist: [],
    quiet_hours: null,
  }
  const { host, click } = await mountPhone(t, client)

  // Dialing state must NOT offer Let agent take over until active.
  client.initialPlaceState = "dialing"
  await click("[data-dial-key='1']")
  await click("[data-dial-key='2']")
  await click("[data-action='phone-place-call']")
  assert.ok(!host.querySelector("[data-action='phone-hand-to-agent']"), "hidden while dialing")

  // Active person call with configured Call Agent shows Let agent take over.
  await click("[data-action='phone-hangup']")
  client.initialPlaceState = "active"
  await click("[data-dial-key='1']")
  await click("[data-dial-key='2']")
  await click("[data-action='phone-place-call']")

  const handBtn = host.querySelector<HTMLButtonElement>("[data-action='phone-hand-to-agent']")
  assert.ok(handBtn, "active person call with Call Agent shows Let agent take over")
  assert.equal(handBtn.textContent, "Let agent take over")

  // Hand to agent -> view switches to agent-handled with Take over.
  await click("[data-action='phone-hand-to-agent']")
  assert.ok(client.log.includes("hand_to_agent:live-1"))
  assert.ok(!host.querySelector("[data-action='phone-hand-to-agent']"), "hidden once agent handles call")
  assert.ok(host.querySelector("[data-action='phone-take-over']"), "agent-handled call offers Take over")

  // Take over -> returns to person with Let agent take over available again.
  await click("[data-action='phone-take-over']")
  assert.ok(client.log.includes("take_over:live-1"))
  assert.ok(host.querySelector("[data-action='phone-hand-to-agent']"), "returning to person restores Let agent take over")
})

test("row 1845: the mute button names whom it silences and stays the same button", async t => {
  const client = new FakePhoneClient()
  client.policy = {
    mode: "ask_first",
    call_agent: { provider: "openai", model: "demo-model", account_id: null },
    allowlist: [],
    blocklist: [],
    quiet_hours: null,
  }
  const { host, click } = await mountPhone(t, client)
  await click("[data-dial-key='1']")
  await click("[data-action='phone-place-call']")
  const button = host.querySelector<HTMLButtonElement>("[data-action='phone-mute']")!
  const shown = () => [button.textContent, button.getAttribute("aria-pressed")]
  assert.deepEqual(shown(), ["Mute", "false"])

  await click("[data-action='phone-hand-to-agent']")
  assert.deepEqual(shown(), ["Mute agent", "false"])
  await click("[data-action='phone-mute']")
  assert.deepEqual(shown(), ["Agent muted", "true"])

  // The kernel answers a take-over with the person's own microphone state.
  client.openCalls = [{ ...client.openCalls[0]!, muted: false }]
  await click("[data-action='phone-take-over']")
  assert.deepEqual(shown(), ["Mute", "false"])
  await click("[data-action='phone-mute']")
  assert.deepEqual(shown(), ["Muted", "true"])
  assert.ok(host.querySelector("[data-action='phone-mute']") === button)
})

test("row 1425: Let agent take over is hidden without a configured Call Agent and surfaces plain inline errors on refusal", async t => {
  const client = new FakePhoneClient()
  const { host, click } = await mountPhone(t, client)
  await click("[data-dial-key='5']")
  await click("[data-action='phone-place-call']")
  assert.ok(!host.querySelector("[data-action='phone-hand-to-agent']"), "hidden when no Call Agent is configured")

  // Configure Call Agent, fail handToAgent -> shows plain inline error while staying on active person call.
  await click("[data-action='phone-hangup']")
  client.policy = {
    mode: "ask_first",
    call_agent: { provider: "openai", model: "demo-model", account_id: null },
    allowlist: [],
    blocklist: [],
    quiet_hours: null,
  }
  client.handToAgentError = new Error("Call Agent is already on another call.")
  const { host: host2, click: click2 } = await mountPhone(t, client)
  await click2("[data-dial-key='5']")
  await click2("[data-action='phone-place-call']")
  await click2("[data-action='phone-hand-to-agent']")
  assert.match(host2.querySelector("[data-phone-error] .phone-error-text")?.textContent ?? "", /already on another call/)
  assert.ok(host2.querySelector("[data-action='phone-hand-to-agent']"), "stays on active person call after refusal")
})

test("row 1801 & row 2241: a call the agent cannot take over stays quiet until pressed, sends nothing, and leads to the settings page", async t => {
  const client = new FakePhoneClient()
  const opened: string[] = []
  const wrap = (children: ReactNode) =>
    <OpenCallAgentRemedyContext.Provider value={(kernelId, remedy) => { opened.push(`${kernelId}:${remedy}`) }}>{children}</OpenCallAgentRemedyContext.Provider>
  const reason = "Your agent can’t take over: this call cuts the phone’s internet. On Wi-Fi it can."
  const shortReason = "On Wi-Fi your agent can take over."
  const agent = { provider: "openai", model: "demo-model", account_id: null }
  const cases: readonly (readonly [PhoneStatus["policy"], PhoneStatus["call_agent"], string, string | null])[] = [
    [{ call_agent: null }, null, "Choose a call agent in Phone settings.", "call_agent"],
    [{ call_agent: agent }, { ...agent, availability: { state: "unavailable", reason, remedy: "wifi" } }, shortReason, "wifi"],
    [{ call_agent: agent }, { ...agent, availability: { state: "busy" } }, "Your agent is working on something else.", null],
  ]
  for (const [policy, callAgent, words, remedy] of cases) {
    client.policy = policy
    client.callAgent = callAgent
    client.openCalls = []
    const { host, click } = await mountPhone(t, client, 52_000, undefined, false, wrap)
    await click("[data-dial-key='5']")
    await click("[data-action='phone-place-call']")
    assert.equal(host.querySelector<HTMLButtonElement>("[data-action='phone-hand-to-agent']")?.disabled, false, `the button stays enabled: ${words}`)
    assert.ok(!host.querySelector("[data-hand-over-instruction]"), "nothing to tell an agent that cannot take over")
    assert.ok(host.querySelector("[data-call-agent-why]") === null, `call screen stays quiet before press: ${words}`)

    await click("[data-action='phone-hand-to-agent']")
    const why = host.querySelector<HTMLElement>("[data-call-agent-why]")
    assert.equal(why?.textContent, words)
    if (remedy) {
      await click("[data-call-agent-why]")
      assert.equal(opened.at(-1), `phone-1:${remedy}`)
    } else assert.equal(why?.tagName, "P", "no page helps, so the sentence is no button")
    assert.ok(host.querySelector("[data-action='phone-hangup']"))
  }
  assert.ok(!client.log.some(entry => entry.startsWith("hand_to_agent")), "pressing while unavailable must not send anything to the call")
})

test("row 1801: the optional line goes to the agent with the hand-over, and the button works without it", async t => {
  const client = new FakePhoneClient()
  client.policy = { call_agent: { provider: "openai", model: "demo-model", account_id: null } }
  const { host, click } = await mountPhone(t, client)
  await click("[data-dial-key='5']")
  await click("[data-action='phone-place-call']")
  const line = host.querySelector<HTMLInputElement>("[data-hand-over-instruction]")!
  assert.equal(line.maxLength, 500)
  const setValue = Object.getOwnPropertyDescriptor(line.ownerDocument.defaultView!.HTMLInputElement.prototype, "value")!.set!
  await act(async () => {
    setValue.call(line, "  Ask for a callback number ")
    line.dispatchEvent(new line.ownerDocument.defaultView!.Event("input", { bubbles: true }))
  })
  client.handToAgentError = new Error("Your agent is already on another call.")
  await click("[data-action='phone-hand-to-agent']")
  assert.equal(line.value, "  Ask for a callback number ", "a refusal keeps the words for the next press")
  client.handToAgentError = null
  await click("[data-action='phone-hand-to-agent']")
  assert.equal(client.log.at(-1), "hand_to_agent:live-1:Ask for a callback number")
  assert.ok(!host.querySelector("[data-hand-over-instruction]"), "the line leaves with the hand-over")
  await click("[data-action='phone-take-over']")
  assert.equal(host.querySelector<HTMLInputElement>("[data-hand-over-instruction]")?.value, "", "the next hand-over starts empty")
  await click("[data-action='phone-hand-to-agent']")
  assert.equal(client.log.at(-1), "hand_to_agent:live-1")
})

async function lockedCall(t: test.TestContext, client: FakePhoneClient) {
  client.openCalls = [{ call_id: "live-1", direction: "inbound", number: "0305550199", state: "active", handler: { kind: "person" }, voice_mode: "none", muted: false, speaker: false, started_at_ms: 1_000, missed: false }]
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => { root.unmount() }); host.remove() })
  await act(async () => { root.render(<PhoneWindow client={client} initial={phoneKernel.id} kernels={[phoneKernel]} liveCallId="live-1" locked now={() => 52_000} />) })
  // A running call's page is fed by the shell; the resync stands in for that feed.
  await act(async () => { client.emit({ kind: "resync" }) })
  await settle()
  return host
}

test("row 1802: the locked phone hands the call over with the button alone", async t => {
  const client = new FakePhoneClient()
  client.callAgent = { provider: "hidden", model: "hidden", account_id: null, availability: { state: "ready" } }
  const host = await lockedCall(t, client)
  assert.ok(!host.querySelector("[data-hand-over-instruction]"), "nothing to type on a locked phone")
  assert.ok(!host.querySelector("[data-call-agent-why]"))
  const button = host.querySelector<HTMLButtonElement>("[data-action='phone-hand-to-agent']")
  assert.equal(button?.disabled, false)
  await act(async () => { button!.click() })
  await settle()
  assert.deepEqual(client.log.filter(entry => entry.startsWith("hand_to_agent")), ["hand_to_agent:live-1"])
})

test("row 1802 & row 2241: the locked phone stays quiet until pressed, shows the short reason itself, and opens no page", async t => {
  const client = new FakePhoneClient()
  const reason = "Your agent can’t take over: this call cuts the phone’s internet. On Wi-Fi it can."
  client.callAgent = { provider: "hidden", model: "hidden", account_id: null, availability: { state: "unavailable", reason, remedy: "wifi" } }
  const host = await lockedCall(t, client)
  assert.ok(host.querySelector("[data-call-agent-why]") === null, "locked call screen starts quiet")
  const button = host.querySelector<HTMLButtonElement>("[data-action='phone-hand-to-agent']")
  assert.equal(button?.disabled, false, "Let agent take over stays pressable on locked phone")
  await act(async () => { button!.click() })
  await settle()
  const why = host.querySelector("[data-call-agent-why]")
  assert.equal(why?.textContent, "On Wi-Fi your agent can take over.")
  assert.equal(why?.tagName, "P")
  assert.ok(!client.log.some(entry => entry.startsWith("hand_to_agent")), "pressing on locked phone while unavailable sends nothing")
})

test("row 2241: when Wi-Fi returns mid-call the revealed reason clears and the same press hands over", async t => {
  const client = new FakePhoneClient()
  const agent = { provider: "openai", model: "demo-model", account_id: null }
  const reason = "Your agent can’t take over: this call cuts the phone’s internet. On Wi-Fi it can."
  client.policy = { call_agent: agent }
  client.callAgent = { ...agent, availability: { state: "unavailable", reason, remedy: "wifi" } }
  const store = createDataStore({ principal: "person", persistence: null })
  const { host, click } = await mountPhone(t, client, 52_000, store)
  await click("[data-dial-key='5']")
  await click("[data-action='phone-place-call']")
  await click("[data-action='phone-hand-to-agent']")
  assert.equal(host.querySelector("[data-call-agent-why]")?.textContent, "On Wi-Fi your agent can take over.")
  assert.deepEqual(client.log.filter(e => e.startsWith("hand_to_agent")), [])

  // Wi-Fi comes back mid-call: reason clears and pressing the same button now works.
  client.callAgent = { ...agent, availability: { state: "ready" } }
  await act(async () => {
    store.put(phoneStatusResource, phoneKernel.id, undefined, {
      voice_capable: true,
      policy: client.policy,
      call_agent: client.callAgent,
      open_calls: client.openCalls,
      missed_count: 0,
    })
  })
  await settle()
  assert.ok(host.querySelector("[data-call-agent-why]") === null, "reason disappears when Wi-Fi returns")
  await click("[data-action='phone-hand-to-agent']")
  assert.deepEqual(client.log.filter(e => e.startsWith("hand_to_agent")), ["hand_to_agent:live-1"])
})

test("row 2241: loudspeaker failure shows one short inline line, keeps true button state, and disappears after 5 s", async t => {
  const client = new FakePhoneClient()
  const agent = { provider: "openai", model: "demo-model", account_id: null }
  client.policy = { call_agent: agent }
  client.callAgent = { ...agent, availability: { state: "unavailable", reason: "Your agent can’t take over: this call cuts the phone’s internet. On Wi-Fi it can.", remedy: "wifi" } }
  client.openCalls = [{ call_id: "live-1", direction: "inbound", number: "0305550199", state: "active", handler: { kind: "person" }, voice_mode: "none", muted: false, speaker: false, started_at_ms: 1_000, missed: false }]
  client.setAudioRouteError = new Error("The phone could not confirm the microphone or speaker change. Try again.")
  const host = await lockedCall(t, client)

  t.mock.timers.enable({ apis: ["setTimeout"] })
  try {
    const speaker = () => host.querySelector<HTMLButtonElement>("[data-action='phone-speaker']")!
    assert.equal(speaker().getAttribute("aria-pressed"), "false")
    await act(async () => { speaker().click() })
    await act(async () => { await Promise.resolve(); await Promise.resolve(); await Promise.resolve() })
    assert.ok(host.querySelector(".phone-window > .phone-error") === null, "no top red error box during call")
    assert.equal(host.querySelector("[data-phone-incall] [data-phone-error] .phone-error-text")?.textContent, "Speaker didn’t switch. Still off.")
    assert.equal(speaker().getAttribute("aria-pressed"), "false", "button shows true off state after refusal")

    // Still visible at 4.9 s, gone at 5 s.
    await act(async () => { t.mock.timers.tick(4_900) })
    assert.ok(host.querySelector("[data-phone-error]"), "error still shown just before 5 s")
    await act(async () => { t.mock.timers.tick(100) })
    assert.ok(host.querySelector("[data-phone-error]") === null, "error gone after 5 s")
    assert.equal(speaker().getAttribute("aria-pressed"), "false", "button still shows true state after error clears")
  } finally {
    t.mock.timers.reset()
  }
})

test("row 2241: PhoneInCall hides voice fallback banner and uses plain Call ended for ended calls", async t => {
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => { root.unmount() }); host.remove() })
  const endedWithFallback: CallSnapshot = {
    call_id: "ended-1", direction: "outbound", number: "+15550101", state: "ended", end_reason: "remote_ended",
    handler: { kind: "person" }, voice_mode: "cascade", voice_fallback: "Using Standard because Live failed.",
    muted: false, speaker: false, started_at_ms: 1_000, ended_at_ms: 5_000, missed: false,
  }
  await act(async () => {
    root.render(
      <PhoneInCall
        call={endedWithFallback}
        contactName="Ada"
        photo={null}
        lines={[]}
        nowMs={6_000}
        busy={false}
        onToggleMute={() => {}}
        onToggleSpeaker={() => {}}
        onSendDtmf={() => {}}
        onAnswer={() => {}}
        onDecline={() => {}}
        onHangup={() => {}}
        onTakeOver={() => {}}
      />,
    )
  })
  assert.ok(host.querySelector("[data-call-voice-fallback]") === null, "no Using Standard box on running/ended PhoneInCall")
  assert.equal(host.querySelector("[data-call-status-line]")?.textContent, "Call ended", "never shows raw end_reason")
})

test("row 2241: calls_audio_not_restored stays visible past 5 s so the person knows the other side may not hear them", async t => {
  const client = new FakePhoneClient()
  client.openCalls = [{
    call_id: "live-audio-warn", direction: "inbound", number: "+358405550101", state: "active",
    handler: { kind: "person" }, voice_mode: "none", muted: false, speaker: false,
    started_at_ms: 1_000, answered_at_ms: 2_000, missed: false,
  }]
  const warning = "The phone could not restore the previous audio settings. Check the speaker and microphone, then try again."
  client.setAudioRoute = async () => { throw new Error(warning) }
  const { host } = await mountPhone(t, client)
  t.mock.timers.enable({ apis: ["setTimeout"] })
  try {
    const speaker = host.querySelector<HTMLButtonElement>("[data-action='phone-speaker']")!
    await act(async () => { speaker.click() })
    await act(async () => { await Promise.resolve(); await Promise.resolve(); await Promise.resolve() })
    assert.equal(host.querySelector("[data-phone-error] .phone-error-text")?.textContent, warning)
    await act(async () => { t.mock.timers.tick(6_000) })
    assert.equal(
      host.querySelector("[data-phone-error] .phone-error-text")?.textContent,
      warning,
      "calls_audio_not_restored stays visible past the 5 s transient dismiss window",
    )
  } finally {
    t.mock.timers.reset()
  }
})

test("row 2241: PhoneWindow renders Answer and Decline failures visibly on ringing_in calls", async t => {
  const client = new FakePhoneClient()
  client.openCalls = [{
    call_id: "ring-fail-1", direction: "inbound", number: "+358405550101", state: "ringing_in",
    handler: { kind: "person" }, voice_mode: "none", muted: false, speaker: false,
    started_at_ms: 1_000, missed: false,
  }]
  client.answer = async () => { throw new Error("Could not answer the call. Try again.") }
  const { host, click } = await mountPhone(t, client)
  await click("[data-action='phone-answer']")
  assert.equal(
    host.querySelector("[data-phone-error] .phone-error-text")?.textContent,
    "Could not answer the call. Try again.",
    "ringing_in Answer failure renders inline in PhoneInCall",
  )
})

test("row 2241: PhoneInCall keeps notice slot mounted across locked handover and mid-call Wi-Fi recovery", async t => {
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => { root.unmount() }); host.remove() })
  const active: CallSnapshot = {
    call_id: "stable-slot-1", direction: "inbound", number: "+358405550101", state: "active",
    handler: { kind: "person" }, voice_mode: "none", muted: false, speaker: false,
    started_at_ms: 1_000, answered_at_ms: 2_000, missed: false,
  }
  const baseProps = {
    call: active, contactName: "Ada", photo: null, lines: [] as const, nowMs: 5_000, busy: false,
    onToggleMute: () => {}, onToggleSpeaker: () => {}, onSendDtmf: () => {},
    onAnswer: () => {}, onDecline: () => {}, onHangup: () => {}, onTakeOver: () => {},
    onHandToAgent: async () => true, kernelId: "phone-slot" as KernelId,
  }
  // Locked phone: toggling handingOver keeps exactly one .phone-call-notice-slot mounted.
  await act(async () => { root.render(<PhoneInCall {...baseProps} locked handOverUnavailable={null} handingOver={false} />) })
  assert.equal(host.querySelectorAll(".phone-call-notice-slot").length, 1)
  await act(async () => { root.render(<PhoneInCall {...baseProps} locked handOverUnavailable={null} handingOver={true} />) })
  assert.equal(host.querySelectorAll(".phone-call-notice-slot").length, 1)
  // Unlocked phone: mid-call Wi-Fi recovery (handOverUnavailable -> null) keeps exactly one .phone-call-notice-slot mounted.
  await act(async () => {
    root.render(<PhoneInCall {...baseProps} locked={false} handOverUnavailable={{ reason: "On Wi-Fi your agent can take over.", remedy: "wifi" }} />)
  })
  assert.equal(host.querySelectorAll(".phone-call-notice-slot").length, 1)
  await act(async () => { root.render(<PhoneInCall {...baseProps} locked={false} handOverUnavailable={null} />) })
  assert.equal(host.querySelectorAll(".phone-call-notice-slot").length, 1)
})

test("row 1802: while the agent connects the person talks on, and a start that fails gives the button back with the words", async t => {
  const client = new FakePhoneClient()
  client.policy = { call_agent: { provider: "openai", model: "demo-model", account_id: null } }
  const { host, click } = await mountPhone(t, client)
  await click("[data-dial-key='5']")
  await click("[data-action='phone-place-call']")
  const line = host.querySelector<HTMLInputElement>("[data-hand-over-instruction]")!
  const setValue = Object.getOwnPropertyDescriptor(line.ownerDocument.defaultView!.HTMLInputElement.prototype, "value")!.set!
  await act(async () => {
    setValue.call(line, "Agree on Tuesday")
    line.dispatchEvent(new line.ownerDocument.defaultView!.Event("input", { bubbles: true }))
  })
  assert.deepEqual(
    [...host.querySelectorAll<HTMLElement>("[data-phone-incall] :is([data-action='phone-mute'], [data-action='phone-speaker'], [data-hand-over-instruction], [data-action='phone-hand-to-agent'], [data-action='phone-hangup'])")].map(part => part.dataset.action ?? "line"),
    ["phone-mute", "phone-speaker", "line", "phone-hand-to-agent", "phone-hangup"],
    "the person's part has the buttons in the order of the agent's part",
  )
  let fail: (error: Error) => void = () => {}
  const handToAgent = client.handToAgent.bind(client)
  client.handToAgent = () => new Promise((_, reject) => { fail = reject })
  await click("[data-action='phone-hand-to-agent']")
  const button = () => host.querySelector<HTMLButtonElement>("[data-action='phone-hand-to-agent']")
  assert.equal(host.querySelector("[data-call-agent-connecting]")?.textContent, "Connecting your agent. You are still talking.")
  assert.equal(button()?.disabled, true)
  for (const action of ["phone-hangup", "phone-mute", "phone-speaker"]) {
    assert.equal(host.querySelector<HTMLButtonElement>(`[data-action='${action}']`)?.disabled, false, `${action} works meanwhile`)
  }
  await act(async () => { fail(new Error("Your agent could not start. You are still on the call.")) })
  await settle()
  assert.equal(host.querySelector("[data-phone-error] .phone-error-text")?.textContent, "Your agent could not start. You are still on the call.")
  assert.ok(!host.querySelector("[data-call-agent-connecting]"))
  assert.equal(button()?.disabled, false, "the button works again at once")
  assert.equal(host.querySelector<HTMLInputElement>("[data-hand-over-instruction]")?.value, "Agree on Tuesday")
  client.handToAgent = handToAgent
  await click("[data-action='phone-hand-to-agent']")
  assert.equal(client.log.at(-1), "hand_to_agent:live-1:Agree on Tuesday")
})

test("row 1802: a call that ends while the agent connects leaves nothing of it on the next call", async t => {
  const client = new FakePhoneClient()
  client.policy = { call_agent: { provider: "openai", model: "demo-model", account_id: null } }
  const store = createDataStore({ principal: "person", persistence: null })
  const { host, click } = await mountPhone(t, client, 52_000, store)
  const show = async (...calls: CallSnapshot[]) => {
    await act(async () => {
      client.openCalls = calls
      store.put(phoneStatusResource, phoneKernel.id, undefined, { voice_capable: true, open_calls: calls, missed_count: 0, policy: client.policy })
    })
    await settle()
  }
  const talking = (call_id: string, number: string): CallSnapshot => ({
    call_id, direction: "inbound", number, state: "active",
    handler: { kind: "person" }, voice_mode: "none", muted: false, speaker: false,
    started_at_ms: 1_000, answered_at_ms: 10_000, missed: false,
  })
  const connecting = () => host.querySelector("[data-call-agent-connecting]")
  const line = () => host.querySelector<HTMLInputElement>("[data-hand-over-instruction]")
  const ends: ((error: Error) => void)[] = []
  const asked: string[] = []
  client.handToAgent = callId => new Promise((_, reject) => { asked.push(callId); ends.push(reject) })

  await show(talking("first", "+12025550123"))
  const setValue = Object.getOwnPropertyDescriptor(line()!.ownerDocument.defaultView!.HTMLInputElement.prototype, "value")!.set!
  await act(async () => {
    setValue.call(line(), "Agree on Tuesday")
    line()!.dispatchEvent(new (line()!.ownerDocument.defaultView!.Event)("input", { bubbles: true }))
  })
  await click("[data-action='phone-hand-to-agent']")
  assert.ok(connecting())

  await show(talking("second", "+12025550177"))
  assert.ok(!connecting(), "the second call's agent is not connecting")
  assert.equal(line()?.value, "", "the words were for the first caller")
  assert.equal(host.querySelector<HTMLButtonElement>("[data-action='phone-hand-to-agent']")?.disabled, false)

  // The first one's agent gives up only now: not a word about it on the second call, whose own agent connects.
  await click("[data-action='phone-hand-to-agent']")
  assert.deepEqual(asked, ["first", "second"])
  await act(async () => { ends[0]!(new Error("Your agent could not start. You are still on the call.")) })
  await settle()
  assert.ok(!host.querySelector("[data-phone-error]"))
  assert.ok(connecting(), "the second call's own agent still connects")
  await act(async () => { ends[1]!(new Error("Your agent could not start. You are still on the call.")) })
  await settle()
  assert.equal(host.querySelector("[data-phone-error] .phone-error-text")?.textContent, "Your agent could not start. You are still on the call.")
})

function statusLink(kernelId: KernelId, voiceCapable: boolean | "fails", asked: KernelId[], closed: KernelId[]): KernelLink {
  return {
    kernelId,
    send: async request => {
      const cmd = (request as { Call?: { command: { op: string } } }).Call?.command
      if (cmd?.op !== "status") throw new Error("this machine only answers Call status here")
      asked.push(kernelId)
      if (voiceCapable === "fails") throw new Error("kernel unreachable")
      return { Call: { result: { event: "status", status: { voice_capable: voiceCapable, open_calls: [], missed_count: 0 } } } } as never
    },
    onEvent: () => () => {},
    onStatus: () => () => {},
    status: () => ({ state: "ready", protocol: 1041 }),
    watchRoomList: async () => {},
    watchResources: async () => [],
    watchSession: async () => {},
    unwatchSession: async () => {},
    close: async () => { closed.push(kernelId) },
  }
}

const desk = { id: "phone-1" as KernelId, name: "Desk", machineName: "desk", connectivity: { state: "connected", protocol: 1041 }, availability: { listed: true }, projects: [] } as unknown as OutlineKernel
const pocket = { id: "pocket-1" as KernelId, name: "Pocket", machineName: "pocket", connectivity: { state: "connected", protocol: 1041 }, availability: { listed: true }, projects: [] } as unknown as OutlineKernel
const server = { id: "server-1" as KernelId, name: "Server", machineName: "server", connectivity: { state: "connected", protocol: 1041 }, availability: { listed: true }, projects: [] } as unknown as OutlineKernel
const offline = { id: "offline-1" as KernelId, name: "Old phone", machineName: "old", connectivity: { state: "offline", protocol: 1041 }, availability: { listed: true }, projects: [] } as unknown as OutlineKernel

async function mountDeskPhone(t: test.TestContext, others: readonly OutlineKernel[], capable: Record<string, boolean | "fails">) {
  const client = new FakePhoneClient()
  client.voiceCapable = false
  const opened: KernelId[] = []
  const closed: KernelId[] = []
  const selected: KernelId[] = []
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })
  const kernels = [desk, ...others]
  await act(async () => {
    root.render(
      <SelectedMachineContext.Provider value={{ kernel: desk, handset: null, select: (id: KernelId) => { selected.push(id) } } as never}>
        <PhoneWindow
          client={client}
          navigator={{ openViewLink: (id: KernelId) => statusLink(id, capable[id] ?? false, opened, closed) }}
          initial={desk.id}
          kernels={kernels}
          now={() => 52_000}
        />
      </SelectedMachineContext.Provider>,
    )
  })
  await settle()
  await settle()
  return { host, opened, closed, selected }
}

test("Row 1238: a machine with no modem offers the connected machine that can call as the next step", async t => {
  const { host, opened: asked, closed, selected } = await mountDeskPhone(t, [pocket, server, offline], { "pocket-1": true, "server-1": false })
  const unavailable = host.querySelector("[data-phone-unavailable]")
  assert.ok(unavailable, "the no-modem state is shown")
  assert.equal(unavailable.querySelector("p")?.textContent, "This machine has no voice-capable modem.")
  const uses = [...unavailable.querySelectorAll<HTMLButtonElement>("button[data-phone-use-machine]")]
  assert.deepEqual(uses.map(button => button.textContent), ["Use Pocket"], "only the machine with a modem is offered")
  assert.deepEqual([...asked].sort(), ["pocket-1", "server-1"], "only connected other machines are asked, never this one or an offline one")
  assert.deepEqual(closed.filter(id => id !== desk.id).sort(), ["pocket-1", "server-1"], "each probe link is closed after its answer")
  await act(async () => { uses[0]!.click() })
  assert.deepEqual(selected, ["pocket-1"], "Use Pocket selects that machine for Phone")
})

test("Row 1238: with no machine that can call, the no-modem state says what to connect", async t => {
  const { host } = await mountDeskPhone(t, [server, pocket], { "server-1": false, "pocket-1": "fails" })
  const unavailable = host.querySelector("[data-phone-unavailable]")
  assert.ok(unavailable)
  assert.equal(unavailable.querySelector("p")?.textContent, "This machine has no voice-capable modem. Connect a machine with a cellular modem to make calls.")
  assert.equal(unavailable.querySelectorAll("button[data-phone-use-machine]").length, 0)
})

test("Row 2259: Phone window Hang up works at once, once, when speaker, mute, handover, or status hangs", async t => {
  type HangCase = "speaker" | "mute" | "handover" | "status"
  for (const hangCase of ["speaker", "mute", "handover", "status"] as const satisfies readonly HangCase[]) {
    const store = createDataStore({ principal: "person", persistence: null })
    const call: CallSnapshot = {
      call_id: `call-2259-${hangCase}`,
      direction: "inbound",
      number: "+15550101",
      contact_name: "Ada Example",
      state: "active",
      handler: { kind: "person" },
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
    store.put(phoneStatusResource, phoneKernel.id, undefined, readyStatus)

    const client = new FakePhoneClient()
    client.openCalls = [call]
    client.callAgent = readyStatus.call_agent

    let resolveSlow: ((value: PhoneActionOutcome) => void) | null = null
    let resolveStatus: ((value: PhoneStatus) => void) | null = null
    let resolveHangup: ((value: PhoneActionOutcome) => void) | null = null
    let hangupCount = 0

    if (hangCase === "speaker" || hangCase === "mute") {
      client.setAudioRoute = async (callId, muted, speaker) => {
        client.log.push(`route:${callId}:m=${muted}:s=${speaker}`)
        return await new Promise<PhoneActionOutcome>(resolve => { resolveSlow = resolve })
      }
    } else if (hangCase === "handover") {
      client.handToAgent = async (callId, instruction) => {
        client.log.push(`hand_to_agent:${callId}:${instruction ?? ""}`)
        return await new Promise<PhoneActionOutcome>(resolve => { resolveSlow = resolve })
      }
    } else if (hangCase === "status") {
      client.status = async () => {
        client.log.push("status")
        return await new Promise<PhoneStatus>(resolve => { resolveStatus = resolve })
      }
    }

    client.hangup = async callId => {
      hangupCount++
      client.log.push(`hangup:${callId}`)
      return await new Promise<PhoneActionOutcome>(resolve => { resolveHangup = resolve })
    }

    const { host } = await mountPhone(t, client, 52_000, store)
    assert.ok(host.querySelector(`[data-phone-incall="${call.call_id}"]`), `${hangCase}: active call shown`)

    if (hangCase === "speaker") {
      await act(async () => { host.querySelector<HTMLButtonElement>("[data-action='phone-speaker']")!.click() })
      assert.equal(host.querySelector<HTMLButtonElement>("[data-action='phone-speaker']")?.getAttribute("aria-busy"), "true", "speaker shows waiting")
    } else if (hangCase === "mute") {
      await act(async () => { host.querySelector<HTMLButtonElement>("[data-action='phone-mute']")!.click() })
      assert.equal(host.querySelector<HTMLButtonElement>("[data-action='phone-mute']")?.getAttribute("aria-busy"), "true", "mute shows waiting")
    } else if (hangCase === "handover") {
      await act(async () => { host.querySelector<HTMLButtonElement>("[data-action='phone-hand-to-agent']")!.click() })
    } else if (hangCase === "status") {
      assert.ok(resolveStatus, "status request is hanging")
    }

    const hangupBtn = host.querySelector<HTMLButtonElement>("[data-action='phone-hangup']")!
    assert.equal(hangupBtn.disabled, false, `${hangCase}: Hang up must stay enabled while ${hangCase} hangs`)

    await act(async () => { hangupBtn.click() })
    assert.equal(hangupCount, 1, `${hangCase}: Hang up goes to the kernel at once`)
    assert.equal(hangupBtn.disabled, true, `${hangCase}: Hang up shows waiting while its own request runs`)
    assert.equal(hangupBtn.getAttribute("aria-busy"), "true", `${hangCase}: Hang up exposes aria-busy while running`)

    // A second press on Hang up while the first runs is ignored.
    await act(async () => { hangupBtn.click() })
    assert.equal(hangupCount, 1, `${hangCase}: second Hang up press while first runs is ignored`)

    const ended: CallSnapshot = { ...call, state: "ended", ended_at_ms: 52_000 }
    await act(async () => { resolveHangup!({ kind: "call", detail: { call: ended, lines: [], next_seq: 0 } }) })
    await settle()
    assert.equal(Boolean(host.querySelector(`[data-phone-incall="${call.call_id}"]`)), false, `${hangCase}: screen leaves call when hangup finishes`)

    // Late resolution of the hanging request must not resurrect the ended call.
    if (resolveSlow) {
      await act(async () => { resolveSlow!({ kind: "call", detail: { call, lines: [], next_seq: 0 } }) })
      await settle()
      assert.equal(Boolean(host.querySelector(`[data-phone-incall="${call.call_id}"]`)), false, `${hangCase}: late slow reply must not resurrect ended call`)
    }
    if (resolveStatus) {
      await act(async () => { resolveStatus!(readyStatus) })
      await settle()
      assert.equal(Boolean(host.querySelector(`[data-phone-incall="${call.call_id}"]`)), false, `${hangCase}: late status reply must not resurrect ended call`)
    }
  }
})

test("Row 2259: hanging Mute/Speaker does not wedge keypad or next call after Hang up, and late Take over cannot resurrect ended call", async t => {
  const store = createDataStore({ principal: "person", persistence: null })
  const call1: CallSnapshot = {
    call_id: "call-2259-next-1",
    direction: "inbound",
    number: "+15550101",
    contact_name: "Ada Example",
    state: "active",
    handler: { kind: "person" },
    voice_mode: "none",
    muted: false,
    speaker: false,
    started_at_ms: 10_000,
    answered_at_ms: 12_000,
    missed: false,
  }
  store.put(phoneStatusResource, phoneKernel.id, undefined, { voice_capable: true, open_calls: [call1], missed_count: 0 })
  const client = new FakePhoneClient()
  client.openCalls = [call1]
  let resolveSpeaker1: ((v: PhoneActionOutcome) => void) | null = null
  client.setAudioRoute = async (_callId, _m, _s) => await new Promise<PhoneActionOutcome>(resolve => { resolveSpeaker1 = resolve })

  const { host } = await mountPhone(t, client, 52_000, store)
  // Hang speaker on call-1, then hang up call-1.
  await act(async () => { host.querySelector<HTMLButtonElement>("[data-action='phone-speaker']")!.click() })
  assert.equal(host.querySelector<HTMLButtonElement>("[data-action='phone-speaker']")?.getAttribute("aria-busy"), "true")
  await act(async () => { host.querySelector<HTMLButtonElement>("[data-action='phone-hangup']")!.click() })
  await settle()
  assert.equal(Boolean(host.querySelector("[data-phone-incall]")), false, "call-1 ended")

  // Keypad must be immediately usable (not stuck busy / 'Calling…') while call-1's speaker request still hangs.
  await act(async () => { host.querySelector<HTMLButtonElement>("[data-dial-key='5']")!.click() })
  const dialBtn = host.querySelector<HTMLButtonElement>("[data-action='phone-place-call']")!
  assert.equal(dialBtn.disabled, false, "keypad Call button is enabled after Hang up even while prior call's speaker still hangs")

  // A subsequent call-2 must not inherit busy or aria-busy from call-1.
  const call2: CallSnapshot = { ...call1, call_id: "call-2259-next-2", handler: { kind: "agent", instruction: "Take message" } }
  client.openCalls = [call2]
  await act(async () => {
    store.put(phoneStatusResource, phoneKernel.id, undefined, { voice_capable: true, open_calls: [call2], missed_count: 0 })
  })
  await settle()
  assert.equal(host.querySelector<HTMLButtonElement>("[data-action='phone-speaker']")?.disabled, false, "call-2 speaker is enabled")
  assert.equal(host.querySelector<HTMLButtonElement>("[data-action='phone-speaker']")?.getAttribute("aria-busy"), null, "call-2 speaker does not inherit aria-busy from call-1")

  // Click Take over while takeOver hangs, then Hang up -> late takeOver resolution must not resurrect call-2.
  let resolveTakeOver: ((v: PhoneActionOutcome) => void) | null = null
  client.takeOver = async () => await new Promise<PhoneActionOutcome>(resolve => { resolveTakeOver = resolve })
  await act(async () => { host.querySelector<HTMLButtonElement>("[data-action='phone-take-over']")!.click() })
  assert.ok(resolveTakeOver, "takeOver is in flight")
  await act(async () => { host.querySelector<HTMLButtonElement>("[data-action='phone-hangup']")!.click() })
  await settle()
  assert.equal(Boolean(host.querySelector("[data-phone-incall='call-2259-next-2']")), false, "call-2 ended while takeOver hung")
  await act(async () => {
    resolveTakeOver!({ kind: "call", detail: { call: { ...call2, handler: { kind: "person" }, audio_owner: { kind: "remote", stream_id: "s-stale" } }, lines: [], next_seq: 0 } })
  })
  await settle()
  assert.equal(Boolean(host.querySelector("[data-phone-incall='call-2259-next-2']")), false, "late takeOver reply must not resurrect ended call-2")
  assert.ok(resolveSpeaker1 !== null)
})

test("row 2542: outgoing agent call ended by operator before answer shows PhoneWindow banner, PhoneInCall cause, and Recents label", async t => {
  const client = new FakePhoneClient()
  const store = createDataStore({ principal: "person", persistence: null })
  const agentCall: CallSnapshot = {
    call_id: "call-2542-agent-out",
    direction: "outbound",
    number: "+358401234567",
    state: "dialing",
    handler: { kind: "agent", instruction: "Book a table" },
    voice_mode: "cascade",
    muted: false,
    speaker: false,
    started_at_ms: 10_000,
    missed: false,
  }
  client.openCalls = [agentCall]
  store.put(phoneStatusResource, phoneKernel.id, undefined, { voice_capable: true, open_calls: [agentCall], missed_count: 0 })

  const { host, click } = await mountPhone(t, client, 52_000, store)
  assert.ok(host.querySelector("[data-phone-incall='call-2542-agent-out']"), "agent outgoing call is visible while dialing")

  const endedByOperator: CallSnapshot = {
    ...agentCall,
    state: "ended",
    end_reason: "dropped",
    end_cause: "credit_or_barred",
    ended_at_ms: 12_000,
  }
  client.openCalls = []
  client.historyCalls.unshift(endedByOperator)
  await act(async () => {
    store.put(phoneStatusResource, phoneKernel.id, undefined, await client.status())
  })
  await settle()

  const banner = host.querySelector("[data-phone-error] .phone-error-text")?.textContent
  assert.equal(
    banner,
    "The call did not go through. The operator ended it. Check the SIM's credit or try again.",
    "PhoneWindow must show the operator-ended failure banner for outgoing agent calls",
  )

  await click("[data-action='dismiss-phone-error']")
  await settle()
  assert.ok(host.querySelector("[data-phone-error]") === null, "Dismiss clears the banner")

  await click("[data-phone-tab='recents']")
  await settle()
  const recentSub = host.querySelector("[data-call-log-entry='call-2542-agent-out'] .phone-row-sub")?.textContent ?? ""
  assert.ok(recentSub.includes("Outgoing · Ended by operator"), `Recents must distinguish operator end, got: ${recentSub}`)

  await click("[data-call-log-entry='call-2542-agent-out'] [data-action='phone-recent-info']")
  await settle()
  const detailReason = host.querySelector("[data-call-detail-end-reason]")?.textContent ?? ""
  assert.ok(
    detailReason.includes("The call did not go through. The operator ended it. Check the SIM's credit or try again."),
    `Recent detail must show operator-ended cause, got: ${detailReason}`,
  )

  // PhoneInCall shows operator cause when rendering an ended unanswered outbound dropped call.
  const inCallHost = document.createElement("div")
  document.body.appendChild(inCallHost)
  const inCallRoot = createRoot(inCallHost)
  t.after(async () => { await act(async () => { inCallRoot.unmount() }); inCallHost.remove() })
  await act(async () => {
    inCallRoot.render(
      <PhoneInCall
        call={endedByOperator}
        contactName="Restaurant"
        photo={null}
        lines={[]}
        nowMs={13_000}
        busy={false}
        onToggleMute={() => {}}
        onToggleSpeaker={() => {}}
        onSendDtmf={() => {}}
        onAnswer={() => {}}
        onDecline={() => {}}
        onHangup={() => {}}
        onTakeOver={() => {}}
      />,
    )
  })
  assert.equal(
    inCallHost.querySelector("[data-call-status-line]")?.textContent,
    "The call did not go through. The operator ended it. Check the SIM's credit or try again.",
    "PhoneInCall must distinguish operator termination from generic Call ended",
  )
})

test("row 2542: busy, declined, busy_or_refused, and network causes render their own plain words without claiming credit", async t => {
  for (const spec of [
    {
      cause: "busy" as const,
      end_reason: "remote_ended",
      listLabel: "Outgoing · Line busy",
      sentence: "The line is busy.",
    },
    {
      cause: "declined" as const,
      end_reason: "declined",
      listLabel: "Outgoing · Declined",
      sentence: "The call was declined.",
    },
    {
      cause: "busy_or_refused" as const,
      end_reason: "remote_ended",
      listLabel: "Outgoing · Busy or refused",
      sentence: "The call did not go through. The line was busy or the call was refused.",
    },
    {
      cause: "network" as const,
      end_reason: "dropped",
      listLabel: "Outgoing · Call failed",
      sentence: "The call did not go through. Check mobile service or the number and try again.",
    },
  ]) {
    const client = new FakePhoneClient()
    const store = createDataStore({ principal: "person", persistence: null })
    const outCall: CallSnapshot = {
      call_id: `call-2542-${spec.cause}`,
      direction: "outbound",
      number: "+14155550130",
      state: "ringing_out",
      handler: { kind: "person" },
      voice_mode: "none",
      muted: false,
      speaker: false,
      started_at_ms: 10_000,
      missed: false,
    }
    client.openCalls = [outCall]
    client.historyCalls = []
    const { host, click } = await mountPhone(t, client, 52_000, store)
    const ended: CallSnapshot = {
      ...outCall,
      state: "ended",
      end_reason: spec.end_reason,
      end_cause: spec.cause,
      ended_at_ms: 12_000,
    }
    client.openCalls = []
    client.historyCalls.unshift(ended)
    await act(async () => {
      store.put(phoneStatusResource, phoneKernel.id, undefined, await client.status())
    })
    await settle()

    const banner = host.querySelector("[data-phone-error] .phone-error-text")?.textContent ?? ""
    assert.equal(banner, spec.sentence, `${spec.cause} banner`)
    assert.ok(!banner.toLowerCase().includes("credit"), `${spec.cause} banner must not mention credit`)
    assert.ok(!banner.toLowerCase().includes("operator"), `${spec.cause} banner must not mention operator`)

    await click("[data-phone-tab='recents']")
    await settle()
    assert.ok(host.querySelector("[data-phone-error]") === null, `${spec.cause} banner clears on Calls`)
    const rowSub = host.querySelector(`[data-call-log-entry='call-2542-${spec.cause}'] .phone-row-sub`)?.textContent ?? ""
    assert.ok(rowSub.includes(spec.listLabel), `${spec.cause} list label got: ${rowSub}`)

    await click(`[data-call-log-entry='call-2542-${spec.cause}'] [data-action='phone-recent-info']`)
    await settle()
    assert.ok(host.querySelector("[data-phone-error]") === null, `${spec.cause} detail must not duplicate banner`)
    assert.equal(host.querySelector("[data-call-detail-end-reason]")?.textContent, spec.sentence)
  }
})

test("row 2542: operator-ended banner stays only where dialled and clears when opening Calls or detail", async t => {
  const client = new FakePhoneClient()
  const store = createDataStore({ principal: "person", persistence: null })
  const outCall: CallSnapshot = {
    call_id: "call-2542-clear-on-tab",
    direction: "outbound",
    number: "+14155550119",
    state: "ringing_out",
    handler: { kind: "person" },
    voice_mode: "none",
    muted: false,
    speaker: false,
    started_at_ms: 10_000,
    missed: false,
  }
  client.openCalls = [outCall]
  client.historyCalls = []

  const { host, click } = await mountPhone(t, client, 52_000, store)
  const endedByOperator: CallSnapshot = {
    ...outCall,
    state: "ended",
    end_reason: "dropped",
    end_cause: "credit_or_barred",
    ended_at_ms: 12_000,
  }
  client.openCalls = []
  client.historyCalls.unshift(endedByOperator)
  await act(async () => {
    store.put(phoneStatusResource, phoneKernel.id, undefined, await client.status())
  })
  await settle()

  assert.equal(
    host.querySelector("[data-phone-error] .phone-error-text")?.textContent,
    "The call did not go through. The operator ended it. Check the SIM's credit or try again.",
    "banner shows on Keypad where the person dialled",
  )

  // Opening Calls clears the top banner without needing Dismiss; list already shows the cause.
  await click("[data-phone-tab='recents']")
  await settle()
  assert.ok(host.querySelector("[data-phone-error]") === null, "banner clears when opening Calls")
  const rowSub = host.querySelector("[data-call-log-entry='call-2542-clear-on-tab'] .phone-row-sub")?.textContent ?? ""
  assert.ok(rowSub.includes("Outgoing · Ended by operator"), `Calls list shows operator end, got: ${rowSub}`)

  // Opening Call detail keeps the top banner absent so the sentence appears only once in the detail box.
  await click("[data-call-log-entry='call-2542-clear-on-tab'] [data-action='phone-recent-info']")
  await settle()
  assert.ok(host.querySelector("[data-phone-error]") === null, "detail view must not duplicate the banner on top")
  assert.equal(
    host.querySelector("[data-call-detail-end-reason]")?.textContent,
    "The call did not go through. The operator ended it. Check the SIM's credit or try again.",
  )

  // Returning to Keypad keeps the banner cleared.
  await click("[data-phone-tab='keypad']")
  await settle()
  assert.ok(host.querySelector("[data-phone-error]") === null, "banner stays cleared on return to Keypad")
})
test("Row 2259: waiting Mute/Speaker/Hang up buttons render visible waiting indicator styles across call surfaces", async () => {
  const { batteryModeStyles } = await import("../../battery-mode.js")
  const convStyle = document.head.querySelector<HTMLStyleElement>('style[data-chariox-sheet="phone-conversation"]')?.textContent ?? ""
  assert.match(convStyle, /@keyframes\s+phone-control-spin\b/, "phone-conversation defines phone-control-spin keyframes")
  assert.match(convStyle, /\.phone-control-btn\[aria-busy="true"\]::after\s*\{[^}]*animation:\s*phone-control-spin\b/, "waiting phone control button renders spinning ring via ::after")
  assert.match(convStyle, /\.phone-control-btn:disabled:not\(\[aria-busy="true"\]\)\s*\{[^}]*opacity:/, "disabled non-waiting sibling control dims visibly")
  assert.match(convStyle, /button\.button-danger\[data-solid=true\]\[aria-busy="true"\]\s*\{[^}]*opacity:\s*1;/, "waiting Hang up keeps opacity: 1 so button and ring stay crisp")
  assert.match(convStyle, /button\.button-danger\[data-solid=true\]\[aria-busy="true"\]::after\s*\{[^}]*animation:\s*phone-control-spin\b/, "waiting Hang up button renders spinning ring via ::after")
  assert.match(convStyle, /@media\s*\(prefers-reduced-motion:\s*reduce\)/, "reduced-motion fallback keeps waiting ring static")
  assert.match(
    batteryModeStyles,
    /:root\[data-battery-mode="saving"\] \.terminal-os :is\(\.shell, \.call-layer\) \.phone-conversation-actions > button\.button-danger\[data-solid=true\]\[data-action="phone-hangup"\]\[aria-busy="true"\]::after/,
    "battery-saving selector for full-screen Hang up strictly beats lazy phone-conversation specificity",
  )
})

test("row 2212: placing a call when the machine connection drops shows plain guidance instead of raw Failed to fetch", async t => {
  const client = new FakePhoneClient()
  client.place = async () => { throw new TypeError("Failed to fetch") }
  const store = createDataStore({ principal: "person", persistence: null })
  const { host, click } = await mountPhone(t, client, 52_000, store)

  await click("[data-dial-key='5']")
  await click("[data-dial-key='5']")
  await click("[data-dial-key='5']")
  await click("[data-action='phone-place-call']")
  await settle()

  const notice = host.querySelector("[data-phone-error] .phone-error-text")?.textContent
  assert.equal(notice, "Couldn’t start the call. Try again.")
  assert.doesNotMatch(notice ?? "", /Failed to fetch/i)

  // Real machine/modem messages remain intact.
  client.place = async () => { throw new Error("No SIM card inserted.") }
  await click("[data-action='phone-place-call']")
  await settle()
  assert.equal(host.querySelector("[data-phone-error] .phone-error-text")?.textContent, "No SIM card inserted.")
})

test("PhoneWindow Recents shows LoadingMark while initial history() is unanswered and never flashes 'No recent calls.'", async t => {
  const client = new FakePhoneClient()
  let resolveHistory!: (calls: readonly CallSnapshot[]) => void
  client.history = () => new Promise<readonly CallSnapshot[]>(resolve => { resolveHistory = resolve })
  const store = createDataStore({ principal: "person", persistence: null })
  const { host, click } = await mountPhone(t, client, 52_000, store)
  await click("[data-phone-tab='recents']")

  assert.ok(
    host.querySelector("[data-phone-recents-empty]") === null,
    "Recents must not flash 'No recent calls.' before initial history() resolves",
  )
  assert.ok(
    host.querySelector("[data-phone-recents] [data-loading-mark]") !== null,
    "Recents must draw LoadingMark while initial history() has not answered",
  )

  await act(async () => {
    resolveHistory([])
    await new Promise(resolve => setTimeout(resolve, 20))
  })
  assert.equal(
    host.querySelector("[data-phone-recents-empty]")?.textContent,
    "No recent calls.",
    "Once history() resolves empty, 'No recent calls.' appears normally",
  )
  assert.ok(
    host.querySelector("[data-phone-recents] [data-loading-mark]") === null,
    "LoadingMark clears once history() resolves",
  )
})

test("LoadingMark keeps var(--panel) globally while Phone > Calls scopes its waiting mark straight onto Calls' own pane ground", async () => {
  const { prototypeStyles } = await import("../../prototype-styles.js")
  const markRule = prototypeStyles.match(/\.terminal-os \.loading-mark\s*\{([^}]*)\}/)
  assert.ok(markRule, "prototypeStyles defines .terminal-os .loading-mark")
  assert.match(markRule[1]!, /background:\s*var\(--panel\)/, ".loading-mark keeps background: var(--panel) globally so translucent desktop panes never bleed wallpaper")

  const { phoneProgramStyles } = await import("./phone-styles.js")
  const callsMarkRule = phoneProgramStyles.match(/\.terminal-os \[data-phone-recents\] > \.loading-mark\s*\{([^}]*)\}/)
  assert.ok(callsMarkRule, "phoneProgramStyles scopes .loading-mark inside [data-phone-recents]")
  assert.match(callsMarkRule[1]!, /background:\s*transparent/, "Calls' waiting mark stays transparent so it uses Calls' own ground without a solid pale box")
})

test("PhoneWindow Recents on rejected history() shows one plain retryable error without duplicate CallHistory banner and ignores stale Try again replies", async t => {
  const client = new FakePhoneClient()
  let mode: "fail" | "fail-status" | "defer" = "fail"
  const pending: Array<(calls: readonly CallSnapshot[]) => void> = []
  const baseStatus = client.status.bind(client)
  client.status = () => {
    if (mode === "fail-status") return Promise.reject(new Error("Request timed out (CallStatus)."))
    return baseStatus()
  }
  client.history = () => {
    if (mode === "fail") return Promise.reject(new Error("Request timed out (CallHistory)."))
    return new Promise<readonly CallSnapshot[]>(resolve => { pending.push(resolve) })
  }
  const store = createDataStore({ principal: "person", persistence: null })
  const { host, click } = await mountPhone(t, client, 52_000, store)
  await click("[data-phone-tab='recents']")
  await settle()

  assert.ok(host.querySelector("[data-phone-recents-empty]") === null, "failed history() must never claim 'No recent calls.'")
  assert.ok(host.querySelector("[data-phone-recents-error]") !== null, "failed history() must explain that recent calls could not be loaded")
  assert.ok(host.querySelector("[data-action='phone-recents-retry']") !== null, "failed history() must offer Try again")
  assert.ok(host.querySelector("[data-phone-error]") === null, "failed history() must not stack a duplicate top red banner above Recents")
  assert.doesNotMatch(host.textContent ?? "", /CallHistory/, "internal CallHistory method name must not be shown to the person")

  // Switching to Keypad and back must not reveal a stale top red CallHistory banner either.
  await click("[data-phone-tab='keypad']")
  await settle()
  assert.ok(host.querySelector("[data-phone-error]") === null, "Keypad must not show a CallHistory top banner")
  await click("[data-phone-tab='recents']")
  await settle()

  // Even if a retry fails during status() while Recents is open with cached voice-capable status, keep one plain error.
  mode = "fail-status"
  await click("[data-action='phone-recents-retry']")
  await settle()
  assert.ok(host.querySelector("[data-phone-recents-error]") !== null, "retry failure keeps Recents error state")
  assert.ok(host.querySelector("[data-phone-error]") === null, "Recents error state must not duplicate readError in the top banner")

  // Clicking Try again starts read #1 (slow); a newer resync starts read #2 which finishes first with a real call;
  // slow read #1 arriving afterwards with [] must NOT overwrite read #2's list.
  mode = "defer"
  await click("[data-action='phone-recents-retry']")
  await settle()
  assert.ok(host.querySelector("[data-phone-recents] [data-loading-mark]") !== null, "retrying returns Recents to LoadingMark while waiting")
  assert.equal(pending.length, 1, "Try again started history read #1")

  await act(async () => {
    client.emit({ kind: "resync" })
    await new Promise(resolve => setTimeout(resolve, 20))
  })
  assert.equal(pending.length, 2, "resync started history read #2")

  await act(async () => {
    pending[1]!([sampleHistory[0]!])
    await new Promise(resolve => setTimeout(resolve, 20))
  })
  assert.ok(host.querySelector("[data-call-log-entry='h-1']") !== null, "newer read #2 renders Anna Becker")

  await act(async () => {
    pending[0]!([])
    await new Promise(resolve => setTimeout(resolve, 20))
  })
  assert.ok(host.querySelector("[data-call-log-entry='h-1']") !== null, "stale slower read #1 must not wipe newer read #2")
  assert.ok(host.querySelector("[data-phone-recents-empty]") === null, "stale empty reply must not show 'No recent calls.'")
})

test("PhoneWindow Recents keeps an older list when refresh() history fails and shows plain 'Couldn’t load recent calls.' with Try again above it", async t => {
  const client = new FakePhoneClient()
  let mode: "initial" | "fail" | "recover" = "initial"
  let historyCallsCount = 0
  client.history = () => {
    historyCallsCount += 1
    if (mode === "initial") return Promise.resolve([sampleHistory[0]!])
    if (mode === "fail") return Promise.reject(new Error("Request timed out (CallHistory)."))
    return Promise.resolve([sampleHistory[0]!, sampleHistory[1]!])
  }
  const store = createDataStore({ principal: "person", persistence: null })
  const { host, click } = await mountPhone(t, client, 52_000, store)
  await click("[data-phone-tab='recents']")
  await settle()

  assert.ok(host.querySelector("[data-call-log-entry='h-1']") !== null, "initial list renders Anna Becker")
  assert.ok(host.querySelector("[data-phone-recents-error]") === null, "healthy initial list has no failure notice")

  // Subsequent refresh fails to read call history while the older list is showing.
  mode = "fail"
  await act(async () => {
    client.emit({ kind: "resync" })
    await new Promise(resolve => setTimeout(resolve, 25))
  })
  await settle()

  const list = host.querySelector(".phone-list")
  const errorBox = host.querySelector("[data-phone-recents-error]")
  const retryBtn = host.querySelector<HTMLButtonElement>("[data-action='phone-recents-retry']")
  assert.ok(host.querySelector("[data-call-log-entry='h-1']") !== null, "older call list stays visible when refresh history fails")
  assert.ok(errorBox !== null, "plain failure notice shows when refresh history fails over an older list")
  assert.equal(errorBox.getAttribute("role"), "alert")
  assert.match(errorBox.textContent ?? "", /Couldn’t load recent calls\./)
  assert.ok(retryBtn !== null && retryBtn.textContent?.trim() === "Try again", "inline failure offers Try again")
  const recentsChildren = [...(host.querySelector("[data-phone-recents]")?.children ?? [])]
  assert.ok(list !== null && recentsChildren.indexOf(errorBox) >= 0 && recentsChildren.indexOf(errorBox) < recentsChildren.indexOf(list), "failure notice renders above the kept call list")
  assert.ok(host.querySelector("[data-phone-error]") === null, "must not stack a duplicate top red banner")
  assert.doesNotMatch(host.textContent ?? "", /CallHistory/)

  // Clicking Try again really requests history again, keeps the list, and clears the notice on recovery.
  const callsBeforeRetry = historyCallsCount
  mode = "recover"
  await click("[data-action='phone-recents-retry']")
  await settle()

  assert.ok(historyCallsCount > callsBeforeRetry, "Try again invokes refresh/history()")
  assert.ok(host.querySelector("[data-phone-recents-error]") === null, "successful Try again clears the inline failure notice")
  assert.ok(host.querySelector("[data-call-log-entry='h-1']") !== null, "existing call stays present after recovery")
  assert.ok(host.querySelector("[data-call-log-entry='h-2']") !== null, "new call appears after recovery")
})
