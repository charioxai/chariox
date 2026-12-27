// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1600 (Priority 4): Settings > Voice (Dictation + Speech output) and Phone > CallVoiceRow
// render cached status synchronously on Frame 1 when reopened without flashing "Checking…" placeholders.
import "../test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import {
  createDataStore,
  type DictationStatus,
  type KernelDictation,
  type KernelId,
  type KernelRequest,
  type OutlineKernel,
  type ProviderAccountsRegistry,
} from "@chariox/terminal-domain"
import type { KernelVoice, VoiceStatus } from "@chariox/terminal-domain/voice"
import { SelectedMachineContext } from "../selected-machine.js"
import { DictationSettings } from "../dictation-settings.js"
import { CallVoiceRow } from "../programs/phone/call-voice-row.js"
import { DataProvider } from "./data-context.js"
import { readLiveVoice, type LiveVoiceChoice } from "./live-voice.js"

const k1 = "k-voice-1" as KernelId
const flush = () => act(async () => { await new Promise(done => setTimeout(done, 25)) })

const kernel = {
  id: k1,
  name: "Phone",
  availability: { listed: true, state: "ready" },
  projects: [],
} as unknown as OutlineKernel

const vaults = {
  vaultForKernel: () => ({
    state: { subscribe: () => () => {}, get: () => ({ asking: null }) },
    refresh: async () => {},
    release: () => {},
  }),
} as unknown as ProviderAccountsRegistry

test("row 1600: DictationSettings renders cached dictation & speech status on Frame 1 and preserves mid-unmount saves", async t => {
  let stallReads = false
  let currentDictation: DictationStatus = {
    configured: true,
    service: "local",
    model: { state: "ready" },
    modelSizeBytes: 50_000_000,
    languages: ["en", "es"],
    autoDetect: false,
    languagesChosen: true,
    vaultKey: null,
    keyState: "missing",
  } as unknown as DictationStatus
  let currentVoice: VoiceStatus = {
    configured: true,
    service: "local",
    localSupported: true,
    model: { state: "ready" },
    modelSizeBytes: 30_000_000,
    vaultKey: null,
    keyState: "missing",
  } as unknown as VoiceStatus

  let resolveDictationSave!: (next: DictationStatus) => void
  const dictation = {
    status: async () => (stallReads ? new Promise<DictationStatus>(() => {}) : currentDictation),
    setService: async (_id: KernelId, service: DictationStatus["service"]) => {
      currentDictation = { ...currentDictation, configured: service !== null, service }
      return new Promise<DictationStatus>(resolve => { resolveDictationSave = resolve })
    },
    setLanguages: async () => currentDictation,
    downloadModel: async () => currentDictation,
    downloadBetterModel: async () => currentDictation,
    useBetterModel: async () => currentDictation,
    saveKey: async () => currentDictation,
  } as unknown as KernelDictation

  const voice = {
    status: async () => (stallReads ? new Promise<VoiceStatus>(() => {}) : currentVoice),
    setService: async () => currentVoice,
    downloadModel: async () => currentVoice,
    saveKey: async () => currentVoice,
    recordOwnerVoice: async () => currentVoice,
    deleteOwnerVoice: async () => currentVoice,
  } as unknown as KernelVoice

  const el = document.createElement("div")
  document.body.append(el)
  const root = createRoot(el)
  t.after(async () => { await act(async () => root.unmount()); el.remove() })

  const renderWith = (d: KernelDictation, v: KernelVoice) => (
    <SelectedMachineContext.Provider value={{ kernel, select: () => {} }}>
      <DictationSettings dictation={d} voice={v} vaults={vaults} kernels={[kernel]} focus={false} />
    </SelectedMachineContext.Provider>
  )

  // 1. Cold open loads Dictation and Speech output.
  await act(async () => root.render(renderWith(dictation, voice)))
  await flush()
  assert.doesNotMatch(el.textContent ?? "", /Checking dictation|Checking speech output/)
  assert.match(el.textContent ?? "", /On this machine/)
  assert.match(el.textContent ?? "", /Local voice downloaded/)

  // 2. Unmount, stall subsequent reads, and reopen: cached values must appear synchronously on Frame 1.
  await act(async () => root.render(<div />))
  stallReads = true
  await act(async () => root.render(renderWith(dictation, voice)))
  assert.doesNotMatch(el.textContent ?? "", /Checking dictation/, "warm reopen must not flash Checking dictation…")
  assert.doesNotMatch(el.textContent ?? "", /Checking speech output/, "warm reopen must not flash Checking speech output…")
  assert.match(el.textContent ?? "", /On this machine/, "warm reopen must show cached dictation service on Frame 1")
  assert.match(el.textContent ?? "", /Local voice downloaded/, "warm reopen must show cached speech status on Frame 1")

  // 3. Change dictation service, unmount before kernel confirms, then confirm: reopen must show the confirmed choice.
  const dictationBtn = el.querySelector<HTMLButtonElement>("[data-dictation-service]")!
  await act(async () => dictationBtn.click())
  const openaiChoice = document.querySelector<HTMLButtonElement>("[data-choice='openai']")!
  await act(async () => openaiChoice.click())
  await act(async () => root.render(<div />))
  await act(async () => {
    resolveDictationSave({ ...currentDictation, configured: true, service: "openai", vaultKey: "openai_api_key", keyState: "saved" } as unknown as DictationStatus)
    await new Promise(done => setTimeout(done, 15))
  })
  await act(async () => root.render(renderWith(dictation, voice)))
  assert.match(el.textContent ?? "", /OpenAI/, "reopening after mid-unmount save must show confirmed provider on Frame 1")

  // 4. Separate service instances (new session) must NOT inherit the previous session's cached status.
  const freshDictation = { ...dictation, status: () => new Promise<DictationStatus>(() => {}) } as unknown as KernelDictation
  const freshVoice = { ...voice, status: () => new Promise<VoiceStatus>(() => {}) } as unknown as KernelVoice
  await act(async () => root.render(<div />))
  await act(async () => root.render(renderWith(freshDictation, freshVoice)))
  assert.match(el.textContent ?? "", /Checking dictation/, "fresh session must not inherit previous session's dictation cache")
})

test("row 1600: CallVoiceRow renders cached mode and last-call failure on Frame 1 and preserves mid-unmount saves", async t => {
  let stallReads = false
  let live: LiveVoiceChoice = { mode: "auto", provider: "openai", voice: "marin" }
  const noCredit = "Live voice was unavailable: No API credit."
  let resolveSave!: (value: unknown) => void

  const navigator = {
    requestKernel: async (_: unknown, request: KernelRequest) => {
      if ("Voice" in request) {
        const command = (request.Voice as { command: { op: string; live_voice?: LiveVoiceChoice } }).command
        if (command.op === "set_live_voice") {
          live = command.live_voice!
          return new Promise(resolve => { resolveSave = resolve })
        }
        if (stallReads) return new Promise(() => {})
        if (command.op === "status") return { Voice: { result: { event: "status", status: { configured: true, live_voice: live } } } }
        return {
          Voice: {
            result: {
              event: "capabilities",
              providers: [{ id: "openai", display_name: "OpenAI", capabilities: ["listen", "speak", "duplex"], configured: true }],
            },
          },
        }
      }
      if ("GetCredentialVaultStatus" in request) {
        if (stallReads) return new Promise(() => {})
        return { CredentialVaultStatus: { status: { unlocked: true, path: "/vault", awaiting_passphrase: false } } }
      }
      if (stallReads) return new Promise(() => {})
      return {
        Call: {
          result: {
            event: "history",
            calls: [{
              call_id: "call-1",
              direction: "incoming",
              number: "+10000000000",
              state: "ended",
              handler: { kind: "agent", instruction: "Answer" },
              started_at_ms: 2000,
              answered_at_ms: 2001,
              audit: { voice_mode: "cascade", voice_fallback: noCredit },
            }],
          },
        },
      }
    },
  } as unknown as Parameters<typeof readLiveVoice>[0]

  const el = document.createElement("div")
  document.body.append(el)
  const root = createRoot(el)
  t.after(async () => { await act(async () => root.unmount()); el.remove() })

  // 1. Cold open loads Live mode + last-call failure note.
  await act(async () => root.render(<CallVoiceRow navigator={navigator} kernelId={k1} machineName="Phone" openCalls={0} />))
  await flush()
  assert.equal(el.querySelector("[data-call-agent-voice] .nav-row-count")?.textContent, "Live")
  assert.equal(el.querySelector("[data-call-agent-voice-note]")?.textContent, `Last call: ${noCredit}`)

  // 2. Unmount, stall subsequent reads, and reopen: both row and last-call note must render synchronously on Frame 1.
  await act(async () => root.render(<div />))
  stallReads = true
  await act(async () => root.render(<CallVoiceRow navigator={navigator} kernelId={k1} machineName="Phone" openCalls={0} />))
  assert.equal(el.querySelector("[data-call-agent-voice] .nav-row-count")?.textContent, "Live", "warm reopen must render CallVoiceRow on Frame 1")
  assert.equal(el.querySelector("[data-call-agent-voice-note]")?.textContent, `Last call: ${noCredit}`, "warm reopen must render cached last-call note on Frame 1")

  // 3. Switch to Standard, unmount before save resolves, then resolve: reopen must show Standard on Frame 1.
  await act(async () => el.querySelector<HTMLButtonElement>("[data-call-agent-voice]")!.click())
  await act(async () => document.querySelector<HTMLButtonElement>('[aria-label="Agent voice in calls choices"] [data-choice=off]')!.click())
  await act(async () => root.render(<div />))
  await act(async () => {
    resolveSave({ Voice: { result: { event: "status", status: { configured: true, live_voice: live } } } })
    await new Promise(done => setTimeout(done, 15))
  })
  await act(async () => root.render(<CallVoiceRow navigator={navigator} kernelId={k1} machineName="Phone" openCalls={0} />))
  assert.equal(el.querySelector("[data-call-agent-voice] .nav-row-count")?.textContent, "Standard", "reopening after mid-unmount save must show Standard on Frame 1")

  // 4. Separate navigator instance must NOT inherit cached CallVoiceRow state.
  const otherNav = { requestKernel: () => new Promise(() => {}) } as unknown as Parameters<typeof readLiveVoice>[0]
  await act(async () => root.render(<div />))
  await act(async () => root.render(<CallVoiceRow navigator={otherNav} kernelId={k1} machineName="Phone" openCalls={0} />))
  assert.equal(el.querySelector("[data-call-agent-voice]")?.textContent ?? null, null, "separate navigator must not inherit cached CallVoiceRow")
})

test("row 1600: DataStore.purge and settlePrincipal clear speech & CallVoiceRow caches on the same service/navigator and drop late Account A saves", async t => {
  const store = createDataStore({ principal: "user-a", persistence: null })
  let stallReads = false
  let currentDictation: DictationStatus = {
    configured: true,
    service: "local",
    model: { state: "ready" },
    modelSizeBytes: 50_000_000,
    languages: ["en"],
    autoDetect: false,
    languagesChosen: true,
    vaultKey: null,
    keyState: "missing",
  } as unknown as DictationStatus
  let currentVoice: VoiceStatus = {
    configured: true,
    service: "local",
    localSupported: true,
    model: { state: "ready" },
    modelSizeBytes: 30_000_000,
    vaultKey: null,
    keyState: "missing",
  } as unknown as VoiceStatus
  let resolveLateDictationSave!: (next: DictationStatus) => void
  const dictation = {
    status: async () => (stallReads ? new Promise<DictationStatus>(() => {}) : currentDictation),
    setService: async () => new Promise<DictationStatus>(resolve => { resolveLateDictationSave = resolve }),
    setLanguages: async () => currentDictation,
    downloadModel: async () => currentDictation,
    downloadBetterModel: async () => currentDictation,
    useBetterModel: async () => currentDictation,
    saveKey: async () => currentDictation,
  } as unknown as KernelDictation
  const voice = {
    status: async () => (stallReads ? new Promise<VoiceStatus>(() => {}) : currentVoice),
    setService: async () => currentVoice,
    downloadModel: async () => currentVoice,
    saveKey: async () => currentVoice,
    recordOwnerVoice: async () => currentVoice,
    deleteOwnerVoice: async () => currentVoice,
  } as unknown as KernelVoice

  let resolveLateCallHistory!: (v: unknown) => void
  let stallHistory = false
  const noCredit = "Live voice was unavailable: No API credit."
  const navigator = {
    data: store,
    requestKernel: async (_: unknown, request: KernelRequest) => {
      if ("Voice" in request) {
        if (stallReads) return new Promise(() => {})
        const command = (request.Voice as { command: { op: string } }).command
        if (command.op === "status") {
          return { Voice: { result: { event: "status", status: { configured: true, live_voice: { mode: "auto", provider: "openai", voice: "marin" } } } } }
        }
        return { Voice: { result: { event: "capabilities", providers: [{ id: "openai", display_name: "OpenAI", capabilities: ["listen", "speak", "duplex"], configured: true }] } } }
      }
      if ("GetCredentialVaultStatus" in request) {
        if (stallReads) return new Promise(() => {})
        return { CredentialVaultStatus: { status: { unlocked: true, path: "/vault", awaiting_passphrase: false } } }
      }
      if (stallHistory) return new Promise(resolve => { resolveLateCallHistory = resolve })
      return {
        Call: {
          result: {
            event: "history",
            calls: [{
              call_id: "call-a",
              direction: "incoming",
              number: "+10000000000",
              state: "ended",
              handler: { kind: "agent", instruction: "Answer" },
              started_at_ms: 2000,
              answered_at_ms: 2001,
              audit: { voice_mode: "cascade", voice_fallback: noCredit },
            }],
          },
        },
      }
    },
  } as unknown as Parameters<typeof readLiveVoice>[0]

  const el = document.createElement("div")
  document.body.append(el)
  const root = createRoot(el)
  t.after(async () => { await act(async () => root.unmount()); el.remove() })

  const renderBoth = (openCalls = 0) => (
    <DataProvider store={store}>
      <SelectedMachineContext.Provider value={{ kernel, select: () => {} }}>
        <DictationSettings dictation={dictation} voice={voice} vaults={vaults} kernels={[kernel]} focus={false} />
        <CallVoiceRow navigator={navigator} kernelId={k1} machineName="Phone" openCalls={openCalls} />
      </SelectedMachineContext.Provider>
    </DataProvider>
  )

  // 1. Account A populates dictation, voice, and CallVoiceRow (with last-call failure note).
  await act(async () => root.render(renderBoth(0)))
  await flush()
  assert.match(el.textContent ?? "", /On this machine/)
  assert.equal(el.querySelector("[data-call-agent-voice] .nav-row-count")?.textContent, "Live")
  assert.equal(el.querySelector("[data-call-agent-voice-note]")?.textContent, `Last call: ${noCredit}`)

  // 2. Call transition 0 -> 1 -> 0 invalidates the pre-call failure note so it never flashes when the new call ends.
  stallHistory = true
  await act(async () => root.render(renderBoth(1)))
  assert.equal(el.querySelector("[data-call-agent-voice-note]")?.textContent ?? null, null, "moving openCalls 0->1 must clear pre-call failure")
  await act(async () => root.render(renderBoth(0)))
  assert.equal(el.querySelector("[data-call-agent-voice-note]")?.textContent ?? null, null, "returning openCalls 1->0 must not flash old pre-call failure before fresh history settles")

  // 3. Start a dictation save under Account A, unmount, then sign out (store.purge) and switch to Account B (settlePrincipal).
  //    Late Account A save & late callHistoryRequest resolving AFTER retirement must NOT repopulate Account B's cache.
  await act(async () => el.querySelector<HTMLButtonElement>("[data-dictation-service]")!.click())
  await act(async () => document.querySelector<HTMLButtonElement>("[data-choice='openai']")!.click())
  await act(async () => root.render(<DataProvider store={store}><div /></DataProvider>))

  stallReads = true
  await act(async () => { await store.purge() })
  await act(async () => { await store.settlePrincipal("user-b") })

  await act(async () => {
    resolveLateDictationSave({ ...currentDictation, configured: true, service: "openai" } as unknown as DictationStatus)
    resolveLateCallHistory({
      Call: {
        result: {
          event: "history",
          calls: [{
            call_id: "call-a",
            direction: "incoming",
            number: "+10000000000",
            state: "ended",
            handler: { kind: "agent", instruction: "Answer" },
            started_at_ms: 2000,
            answered_at_ms: 2001,
            audit: { voice_mode: "cascade", voice_fallback: noCredit },
          }],
        },
      },
    })
    await new Promise(done => setTimeout(done, 15))
  })

  // Account B opens Settings > Voice + CallVoiceRow on the SAME reused dictation/voice/navigator instances:
  // zero Account A data may appear on Frame 1.
  await act(async () => root.render(renderBoth(0)))
  assert.match(el.textContent ?? "", /Checking dictation/, "Account B must not inherit Account A's dictation cache on same service instance")
  assert.match(el.textContent ?? "", /Checking speech output/, "Account B must not inherit Account A's speech cache on same service instance")
  assert.equal(el.querySelector("[data-call-agent-voice]")?.textContent ?? null, null, "Account B must not inherit Account A's CallVoiceRow on same navigator")
  assert.equal(el.querySelector("[data-call-agent-voice-note]")?.textContent ?? null, null, "Account B must not inherit Account A's last-call failure")
})
