// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../../test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { KernelRequest } from "@chariox/terminal-domain"
import { ActionNoticeProvider } from "../../data/data-context.js"
import { readLiveVoice, type LiveVoiceChoice, type LiveVoiceStatus } from "../../data/live-voice.js"
import { id } from "../../shell-test-support.js"
import { CallVoiceRow } from "./call-voice-row.js"
import { TalkVoiceRow } from "../../talk-voice-row.js"

const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 25)) })
const noCredit = "Live voice was unavailable: Your OpenAI account has no API credit. Add credit at platform.openai.com, or remove the key in Settings → Voice. The phone's voice was used."
const agentCall = (started_at_ms: number, voice_fallback?: string) => ({
  call_id: `call-${started_at_ms}`, direction: "incoming", number: "+12025550123", state: "ended", handler: { kind: "agent", instruction: "Answer" },
  started_at_ms, answered_at_ms: started_at_ms + 1, audit: { voice_mode: voice_fallback ? "cascade" : "duplex", voice_fallback: voice_fallback ?? null },
})

/** A machine that keeps the choice, and the row on it; `show` mounts the row anew, as a reload does. */
function machine(t: TestContext) {
  const state = { live: { mode: "auto", provider: "openai", voice: "marin" } as LiveVoiceChoice | null, talk: { mode: "auto", provider: "openai", voice: "marin" } as LiveVoiceChoice | null, keyed: ["openai"], unlocked: true, path: "/vault", awaiting_passphrase: false, old: false, refuses: false, calls: [] as unknown[], sent: [] as LiveVoiceChoice[], sentTalk: [] as LiveVoiceChoice[], said: [] as string[], vaultOpened: 0 }
  const status = () => ({ Voice: { result: { event: "status", status: { configured: true, ...(state.live ? { live_voice: state.live } : {}), ...(state.talk ? { talk_live_voice: state.talk } : {}) } } } })
  const answer = (command: { readonly op: string; readonly live_voice?: LiveVoiceChoice }) => {
    if (state.old) throw new Error("unknown variant `Voice`")
    if (command.op === "status") return status()
    if (command.op === "capabilities") return { Voice: { result: { event: "capabilities", providers: [
      { id: "openai", display_name: "OpenAI", capabilities: ["listen", "speak", "duplex"], configured: state.keyed.includes("openai") },
      { id: "elevenlabs", display_name: "ElevenLabs", capabilities: ["listen", "speak"], configured: true },
      { id: "gemini", display_name: "Gemini", capabilities: ["duplex"], configured: state.keyed.includes("gemini") },
    ] } } }
    if (command.op === "set_talk_live_voice") {
      state.sentTalk.push(command.live_voice!)
      if (state.refuses) throw new Error("The choice could not be saved.")
      state.talk = command.live_voice!
      return status()
    }
    assert.equal(command.op, "set_live_voice")
    state.sent.push(command.live_voice!)
    if (state.refuses) throw new Error("The choice could not be saved.")
    state.live = command.live_voice!
    return status()
  }
  const navigator = { requestKernel: async (_: unknown, request: KernelRequest) => {
    if ("Voice" in request) return answer((request.Voice as { command: { op: string } }).command)
    if ("GetCredentialVaultStatus" in request) return { CredentialVaultStatus: { status: { unlocked: state.unlocked, path: state.path, awaiting_passphrase: state.awaiting_passphrase } } }
    assert.equal((request.Call as { command: { op: string } }).command.op, "history")
    return { Call: { result: { event: "history", calls: state.calls } } }
  } } as unknown as Parameters<typeof readLiveVoice>[0]
  const show = async () => {
    const host = document.body.appendChild(document.createElement("div")), root = createRoot(host)
    const close = async () => { await act(async () => { root.unmount() }); host.remove() }
    t.after(close)
    await act(async () => root.render(
      <ActionNoticeProvider notify={text => { state.said.push(text) }}>
        <CallVoiceRow navigator={navigator} kernelId={id("phone-k1")} machineName="Phone" openVault={() => { state.vaultOpened++ }} openCalls={0} />
      </ActionNoticeProvider>,
    ))
    await settle()
    const row = () => host.querySelector<HTMLButtonElement>("[data-call-agent-voice]")
    return {
      host, close, row,
      shown: () => row()?.querySelector(".nav-row-count")?.textContent,
      note: () => host.querySelector("[data-call-agent-voice-note]")?.textContent ?? null,
      choose: async (mode: string) => {
        await act(async () => row()!.click())
        await act(async () => document.querySelector<HTMLButtonElement>(`[aria-label="Agent voice in calls choices"] [data-choice=${mode}]`)!.click())
      },
    }
  }
  return { state, show, navigator }
}

test("the agent's voice in calls is sent, shown and still there after a reload, with service and voice as they were", async t => {
  const { state, show } = machine(t)
  const page = await show()
  assert.equal(page.shown(), "Live")
  assert.equal(page.note(), null)
  assert.equal(page.host.querySelector("[data-call-agent-voice-scope]"), null, "calls and Talk have separate settings rows")
  await page.choose("off")
  assert.equal(page.shown(), "Standard", "shown at once")
  await settle()
  assert.deepEqual(state.sent, [{ mode: "off", provider: "openai", voice: "marin" }])
  await page.choose("off")
  assert.equal(state.sent.length, 1, "the same choice again changes nothing")
  await page.close()
  const again = await show()
  assert.equal(again.shown(), "Standard")
  await again.choose("auto")
  await settle()
  assert.deepEqual(state.sent.at(-1), { mode: "auto", provider: "openai", voice: "marin" })
  assert.equal(again.shown(), "Live")
})

test("a refused choice goes back to the voice that still counts and says so", async t => {
  const { state, show } = machine(t)
  state.refuses = true
  const page = await show()
  await page.choose("off")
  await settle()
  assert.equal(page.shown(), "Live")
  assert.equal(state.said.length, 1)
  assert.match(state.said[0]!, /^Couldn’t change the agent’s voice in calls: .*It’s back to Live\.$/)
})

test("Live without a key, or with a locked Vault, says that Standard is used", async t => {
  const { state, show } = machine(t)
  state.keyed = []
  const page = await show()
  assert.equal(page.shown(), "Live (no API key)")
  assert.equal(page.note(), "Standard is used until your OpenAI API key is saved.")
  await page.choose("off")
  await settle()
  assert.equal(page.shown(), "Standard")
  assert.equal(page.note(), null, "Standard needs no key")
  await page.close()
  state.live = { ...state.live!, mode: "auto" }
  state.unlocked = false
  const locked = await show()
  assert.equal(locked.shown(), "Live (Vault locked)")
  await act(async () => locked.host.querySelector<HTMLButtonElement>("[data-action=unlock-call-voice-vault]")!.click())
  assert.equal(state.vaultOpened, 1)
})

test("only the last call of the agent says that the account has no credit", async t => {
  const { state, show } = machine(t)
  state.calls = [agentCall(2000, noCredit), agentCall(1000)]
  const page = await show()
  assert.equal(page.shown(), "Live (no credit)")
  assert.equal(page.note(), `Last call: ${noCredit}`)
  await page.close()
  // A later call with the live voice, and an old call without a key that is saved by now, leave nothing to say.
  for (const calls of [[agentCall(3000), agentCall(2000, noCredit)], [agentCall(4000, "Unlock this phone's Vault to use live voice on calls.")]]) {
    state.calls = calls
    const later = await show()
    assert.equal(later.shown(), "Live")
    assert.equal(later.note(), null)
    await later.close()
  }
})

test("a machine that does not report the choice has no row", async t => {
  const { state, show } = machine(t)
  state.live = null
  const page = await show()
  assert.equal(page.row(), null)
  await page.close()
  state.old = true
  assert.equal((await show()).row(), null, "nor one that does not know the request")
})

test("the row looks for the key that the machine would use", async t => {
  const { state, navigator } = machine(t)
  const found = async (provider: string | null, keyed: readonly string[], vault: { readonly unlocked: boolean; readonly path: string; readonly awaiting_passphrase?: boolean }) => {
    Object.assign(state, { live: { mode: "auto", provider, voice: null }, keyed, ...vault })
    const { key, service } = await readLiveVoice(navigator, id("phone-k1"))
    return [key, service]
  }
  const open = { unlocked: true, path: "/vault" }, locked = { unlocked: false, path: "/vault" }
  assert.deepEqual(await found(null, ["openai"], open), ["saved", "OpenAI"])
  assert.deepEqual(await found(null, ["gemini"], open), ["saved", "Gemini"])
  assert.deepEqual(await found("openai", ["gemini"], open), ["missing", "OpenAI"], "another service's key does not help the chosen one")
  assert.deepEqual(await found(null, [], open), ["missing", "OpenAI"], "a key that only speaks is none")
  assert.deepEqual(await found(null, [], locked), ["locked", "OpenAI"])
  assert.deepEqual(await found(null, [], { ...locked, awaiting_passphrase: true }), ["missing", "OpenAI"], "a Vault that is not set up yet holds no key")
  state.awaiting_passphrase = false
  assert.deepEqual(await found(null, [], { unlocked: false, path: "" }), ["missing", "OpenAI"], "a Vault without a file has no lock")
})

test("Row 2518: Voice in Talk reads and saves talk_live_voice independently of Agent voice in calls", async t => {
  const { state, navigator } = machine(t)
  const host = document.body.appendChild(document.createElement("div")), root = createRoot(host)
  const close = async () => { await act(async () => { root.unmount() }); host.remove() }
  t.after(close)
  await act(async () => root.render(
    <ActionNoticeProvider notify={text => { state.said.push(text) }}>
      <TalkVoiceRow navigator={navigator} kernelId={id("phone-k1")} machineName="Phone" openVault={() => { state.vaultOpened++ }} />
      <CallVoiceRow navigator={navigator} kernelId={id("phone-k1")} machineName="Phone" openVault={() => { state.vaultOpened++ }} openCalls={0} />
    </ActionNoticeProvider>,
  ))
  await settle()
  const talkRow = () => host.querySelector<HTMLButtonElement>("[data-talk-voice]")
  const callRow = () => host.querySelector<HTMLButtonElement>("[data-call-agent-voice]")
  assert.equal(talkRow()?.querySelector(".nav-row-count")?.textContent, "Live")
  assert.equal(callRow()?.querySelector(".nav-row-count")?.textContent, "Live")

  await act(async () => talkRow()!.click())
  await act(async () => document.querySelector<HTMLButtonElement>(`[aria-label="Voice in Talk choices"] [data-choice=off]`)!.click())
  await settle()
  assert.deepEqual(state.sentTalk, [{ mode: "off", provider: "openai", voice: "marin" }])
  assert.deepEqual(state.sent, [], "changing Voice in Talk must not touch calls live_voice")
  assert.equal(talkRow()?.querySelector(".nav-row-count")?.textContent, "Standard")
  assert.equal(callRow()?.querySelector(".nav-row-count")?.textContent, "Live")
  assert.equal(state.live?.mode, "auto")
  assert.equal(state.talk?.mode, "off")
})
