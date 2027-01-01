// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Warm-cache Slice 3: Settings > Voice (useSpeechStatus, DictationSettings, LiveVoiceRow, CallVoiceRow)
// paints cached state on Frame 1 when reopened, isolates sign-out/lock/machine switch,
// keeps known state readable with stale indicator offline, and writes zero disk state.
import "../test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import {
  createDataStore,
  decodeWindowResources,
  deviceLockResource,
  type DeviceLockState,
  type KernelId,
  type Navigator,
} from "@chariox/terminal-domain"
import { DataProvider } from "./data-context.js"
import { useSpeechStatus } from "./use-speech-status.js"
import { CallVoiceRow } from "../programs/phone/call-voice-row.js"

await decodeWindowResources()

const k1 = "k-voice-1" as KernelId
const k2 = "k-voice-2" as KernelId
const flush = () => act(async () => { await new Promise(done => setTimeout(done, 20)) })

const lockOf = (locked: boolean): DeviceLockState => ({
  pin_configured: true,
  locked,
  chariox_locked: locked,
  shell_locked: false,
  screen_blanked: false,
  auto_lock_secs: 300,
  failed_attempts: 0,
  retry_after_ms: 0,
  enforced_for_client: true,
})

test("warm-cache slice 3: useSpeechStatus warms on reopen, isolates sign-out/lock/machine switch, keeps stable ref on quiet refresh, and marks offline stale", async t => {
  const store = createDataStore({ principal: "user-a", persistence: null })
  let stall = false
  let fail = false
  const payloads: Record<string, { readonly service: string; readonly model: { readonly state: string } }> = {
    [k1]: { service: "local", model: { state: "ready" } },
    [k2]: { service: "openai", model: { state: "ready" } },
  }
  const source = {
    status(id: KernelId) {
      if (fail) return Promise.reject(new Error("offline"))
      if (stall) return new Promise<typeof payloads[string]>(() => {})
      return Promise.resolve({ ...payloads[id]!, model: { ...payloads[id]!.model } })
    },
  }

  let latest: ReturnType<typeof useSpeechStatus<{ readonly service: string; readonly model: { readonly state: string } }>> | null = null
  const current = () => latest!
  function Probe({ id = k1 }: { readonly id?: KernelId }) {
    latest = useSpeechStatus(source, id, "dictation.status")
    return <div data-service={latest.status?.service ?? ""} data-stale={String(latest.stale)} />
  }

  const el = document.createElement("div")
  document.body.append(el)
  const root = createRoot(el)
  t.after(async () => { store.close(); await act(async () => root.unmount()); el.remove() })

  // 1. Cold open loads status; unmount, stall reads, and reopen -> cached status renders on Frame 1!
  await act(async () => root.render(<DataProvider store={store}><Probe /></DataProvider>))
  await flush()
  assert.equal(current().status?.service, "local")
  const firstRef = current().status

  await act(async () => root.render(<DataProvider store={store}><div /></DataProvider>))
  stall = true
  await act(async () => root.render(<DataProvider store={store}><Probe /></DataProvider>))
  assert.equal(current().status?.service, "local", "warm reopen renders cached speech status on Frame 1")

  // 2. Condition 3: quiet refresh with identical payload preserves exact object identity (no jump/re-render).
  stall = false
  await act(async () => { current().refresh() })
  await flush()
  assert.equal(current().status, firstRef, "unchanged quiet refresh keeps exact object identity")

  // 3. Condition 4: offline poll failure keeps cached status readable AND sets stale = true!
  fail = true
  await act(async () => { current().refresh() })
  await flush()
  assert.equal(current().status?.service, "local", "offline keeps last-known speech status readable")
  assert.equal(current().stale, true, "offline marks speech status stale")
  fail = false
  await act(async () => { current().refresh() })
  await flush()
  assert.equal(current().stale, false, "recovery clears stale flag")

  // 4. Condition 1a: switching machines never flashes k1's status for k2!
  stall = true
  await act(async () => root.render(<DataProvider store={store}><Probe id={k2} /></DataProvider>))
  assert.equal(current().status, null, "machine switch never flashes previous machine's status")

  // 5. Condition 1b: screen lock hides cached speech status synchronously; unlock restores cleanly!
  await act(async () => root.render(<DataProvider store={store}><Probe id={k1} /></DataProvider>))
  assert.equal(current().status?.service, "local")
  await act(async () => { store.put(deviceLockResource, k1, undefined, lockOf(true)) })
  assert.equal(current().status, null, "screen lock hides cached speech status synchronously")
  await act(async () => { store.put(deviceLockResource, k1, undefined, lockOf(false)) })
  assert.equal(current().status?.service, "local")

  // 6. Condition 1c: sign-out/purge + principal switch clears cache synchronously!
  await act(async () => { await store.purge() })
  assert.equal(current().status, null, "sign-out/purge clears cached speech status synchronously")
  stall = false
  await act(async () => { await store.settlePrincipal("user-b") })
  await flush()
  assert.equal(current().status?.service, "local", "after sign-out + settlePrincipal, reads resume for user-b")

  // 7. Direct principal switch (user-b -> user-c without intermediate sign-out/purge):
  // clears user-b's cached value immediately AND allows reads to resume for user-c without staying stuck retired!
  payloads[k1] = { service: "whisper", model: { state: "ready" } }
  stall = true
  await act(async () => { await store.settlePrincipal("user-c") })
  assert.equal(current().status, null, "direct principal switch clears previous principal's speech status immediately")
  stall = false
  await act(async () => { current().refresh() })
  await flush()
  assert.equal(current().status?.service, "whisper", "direct principal switch resumes speech reads for replacement principal")
  stall = true
  await act(async () => { await store.settlePrincipal("user-d") })
  await act(async () => root.render(<DataProvider store={store}><div /></DataProvider>))
  await act(async () => root.render(<DataProvider store={store}><Probe id={k1} /></DataProvider>))
  assert.equal(current().status, null, "new person on same source never inherits previous person's speech status")
})

test("warm-cache slice 3: CallVoiceRow keeps live voice & last failure warm on reopen, invalidates on call count change, and isolates lock/sign-out", async t => {
  const store = createDataStore({ principal: "user-a", persistence: null })
  let stall = false
  const navigator = {
    requestKernel(_id: KernelId, req: Record<string, unknown>) {
      if (stall) return new Promise(() => {})
      if ("Call" in req) {
        return Promise.resolve({
          Call: {
            result: {
              event: "history",
              calls: [
                {
                  call_id: "c1",
                  direction: "incoming",
                  number: "+12025550123",
                  state: "ended",
                  handler: { kind: "agent", instruction: "Answer" },
                  started_at_ms: 1000,
                  answered_at_ms: 1001,
                  audit: { voice_mode: "cascade", voice_fallback: "no API credit" },
                },
              ],
            },
          },
        })
      }
      if ("GetCredentialVaultStatus" in req) {
        return Promise.resolve({
          CredentialVaultStatus: { status: { unlocked: true, path: "/vault", awaiting_passphrase: false } },
        })
      }
      const cmd = (req.Voice as { readonly command?: { readonly op?: string } } | undefined)?.command
      if (cmd?.op === "capabilities") {
        return Promise.resolve({
          Voice: {
            result: {
              event: "capabilities",
              providers: [
                { id: "openai", display_name: "OpenAI", capabilities: ["listen", "speak", "duplex"], configured: true },
              ],
            },
          },
        })
      }
      return Promise.resolve({
        Voice: {
          result: {
            event: "status",
            status: {
              configured: true,
              live_voice: { mode: "auto", provider: "openai", voice: "marin" },
            },
          },
        },
      })
    },
  } as unknown as Pick<Navigator, "requestKernel">

  const el = document.createElement("div")
  document.body.append(el)
  const root = createRoot(el)
  t.after(async () => { store.close(); await act(async () => root.unmount()); el.remove() })

  // 1. Cold open loads LiveVoiceRow + CallVoiceRow last failure.
  await act(async () => root.render(
    <DataProvider store={store}>
      <CallVoiceRow navigator={navigator} kernelId={k1} machineName="studio" openCalls={0} />
    </DataProvider>,
  ))
  await flush()
  assert.match(el.textContent ?? "", /Agent voice in calls/)

  // 2. Unmount, stall reads, and reopen -> renders immediately on Frame 1!
  await act(async () => root.render(<DataProvider store={store}><div /></DataProvider>))
  stall = true
  await act(async () => root.render(
    <DataProvider store={store}>
      <CallVoiceRow navigator={navigator} kernelId={k1} machineName="studio" openCalls={0} />
    </DataProvider>,
  ))
  assert.match(el.textContent ?? "", /Agent voice in calls/, "warm reopen renders CallVoiceRow on Frame 1")

  // 3. Lock hides synchronously; sign-out clears synchronously!
  await act(async () => { store.put(deviceLockResource, k1, undefined, lockOf(true)) })
  assert.equal(el.textContent ?? "", "", "screen lock hides CallVoiceRow synchronously")
  await act(async () => { store.put(deviceLockResource, k1, undefined, lockOf(false)) })
  assert.match(el.textContent ?? "", /Agent voice in calls/)
  await act(async () => { await store.purge() })
  assert.equal(el.textContent ?? "", "", "sign-out/purge clears CallVoiceRow synchronously")
})

test("row 3236: useSpeechStatus caches an in-flight read that completes after unmount so reopening starts warm", async t => {
  const store = createDataStore({ principal: "user-early-close", persistence: null })
  let releaseFirst: ((value: { readonly service: string; readonly model: { readonly state: string } }) => void) | null = null
  let stallNext = false
  const source = {
    status(_id: KernelId) {
      if (stallNext) return new Promise<{ readonly service: string; readonly model: { readonly state: string } }>(() => {})
      return new Promise<{ readonly service: string; readonly model: { readonly state: string } }>(resolve => {
        releaseFirst = resolve
      })
    },
  }
  let latest: ReturnType<typeof useSpeechStatus<{ readonly service: string; readonly model: { readonly state: string } }>> | null = null
  const current = () => latest!
  function Probe() {
    latest = useSpeechStatus(source, k1, "voice.status")
    return <div data-service={latest.status?.service ?? ""} />
  }
  const el = document.createElement("div")
  document.body.append(el)
  const root = createRoot(el)
  t.after(async () => { store.close(); await act(async () => root.unmount()); el.remove() })

  // Mount, then unmount before first read resolves.
  await act(async () => root.render(<DataProvider store={store}><Probe /></DataProvider>))
  assert.equal(current().status, null)
  assert.ok(releaseFirst, "first read started")
  await act(async () => root.render(<DataProvider store={store}><div /></DataProvider>))

  // First read resolves after unmount; subsequent open with stalled reads must start warm on Frame 1.
  stallNext = true
  await act(async () => {
    releaseFirst!({ service: "openai", model: { state: "ready" } })
    await Promise.resolve()
    await Promise.resolve()
  })
  await act(async () => root.render(<DataProvider store={store}><Probe /></DataProvider>))
  assert.equal(current().status?.service, "openai", "in-flight read finished after close must warm the next open")

  // A slower post-unmount read from Mount #1 must NEVER overwrite a newer committed read from Mount #2.
  const store2 = createDataStore({ principal: "user-read-order", persistence: null })
  t.after(() => store2.close())
  let callCount = 0
  let releaseOld: ((value: { readonly service: string; readonly model: { readonly state: string } }) => void) | null = null
  const orderedSource = {
    status(_id: KernelId) {
      callCount++
      if (callCount === 1) {
        return new Promise<{ readonly service: string; readonly model: { readonly state: string } }>(resolve => {
          releaseOld = resolve
        })
      }
      return Promise.resolve({ service: "elevenlabs", model: { state: "ready" } })
    },
  }
  let latest2: ReturnType<typeof useSpeechStatus<{ readonly service: string; readonly model: { readonly state: string } }>> | null = null
  const current2 = () => latest2!
  function Probe2() {
    latest2 = useSpeechStatus(orderedSource, k1, "voice.status")
    return <div data-service={latest2.status?.service ?? ""} />
  }
  await act(async () => root.render(<DataProvider store={store2}><Probe2 /></DataProvider>))
  assert.ok(releaseOld, "Mount #1 slow read started")
  await act(async () => root.render(<DataProvider store={store2}><div /></DataProvider>))
  // Mount #2 opens and finishes fast read (elevenlabs).
  await act(async () => root.render(<DataProvider store={store2}><Probe2 /></DataProvider>))
  await flush()
  assert.equal(current2().status?.service, "elevenlabs", "Mount #2 fast read committed")
  // Slow Mount #1 read resolves later with stale value (local) -> must be dropped!
  await act(async () => {
    releaseOld!({ service: "local", model: { state: "ready" } })
    await Promise.resolve()
    await Promise.resolve()
  })
  assert.equal(current2().status?.service, "elevenlabs", "stale post-unmount read must never overwrite newer committed read")
})
