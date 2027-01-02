// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1409: what the locked phone shows after a double press of its power key.
import "./test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import { sendDeviceLockAction } from "./data/use-lock-enforcement.js"
import { glassMarks } from "./glass-mark.js"
import { notifyEmbeddedUserActivity } from "../embedded-user-activity.js"
import { codexConfigured, FakeKernel, id, mount } from "./shell-test-support.js"

const locked = {
  pin_configured: true,
  pin_length: 4,
  locked: true,
  chariox_locked: true,
  shell_locked: false,
  screen_blanked: false,
  failed_attempts: 0,
  enforced_for_client: true,
}

async function lockedPhone(t: TestContext) {
  const shell = await mount(t, { compact: true })
  const asked: unknown[] = []
  let shown: Record<string, unknown> | undefined
  let late: Promise<void> | undefined
  const send = shell.kernel.send.bind(shell.kernel)
  shell.kernel.send = async function<T>(request: Parameters<typeof send>[0]): Promise<T> {
    const command = (request as { Device?: { command?: { op?: string; action?: string } } }).Device?.command
    if (command?.op !== "lock" || command.action !== "talk") return send<T>(request)
    asked.push(command)
    const answer = { Device: { result: { op: "lock", lock: { ...locked, talk: shown } } } } as T
    await late
    return answer
  }
  const says = async (lock: Record<string, unknown>) => {
    await act(async () => {
      shell.kernel.emit({
        event: "kernel_resource_changed",
        resource: "device_area",
        params: { area: "lock" },
        revision: JSON.stringify(lock),
        body: { snapshot: { data: { result: { op: "lock", lock } } } },
      } as never)
    })
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
  }
  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1065 }))
  await shell.openRoom()
  await shell.kernel.pushResources()
  await says(locked)
  for (let i = 0; i < 40 && !shell.doc.querySelector("[data-device-lock-screen]"); i++) await says(locked)
  assert.ok(shell.doc.querySelector("[data-lock-cover]"))
  const text = (selector: string) => shell.doc.querySelector(selector)?.textContent ?? null
  const hears = (state: string, words = "", levels?: readonly number[], answer?: string) => says({ ...locked, talk: shown = { state, words, agent: "Sol", ...(levels ? { levels } : {}), ...(answer ? { answer } : {}) } })
  /** Holds the answers to a tap back until the returned function is called. */
  const holdAnswers = () => {
    let release = () => {}
    late = new Promise<void>(resolve => { release = resolve })
    return () => act(async () => { late = undefined; release(); await new Promise(resolve => setTimeout(resolve, 60)) })
  }
  return { ...shell, says, hears, text, asked, holdAnswers }
}

test("the locked phone says that it listens, shows the words, and nothing else of the phone", async t => {
  const phone = await lockedPhone(t)
  assert.equal(phone.text("[data-lock-talk]"), null)
  await phone.hears("listening")
  assert.equal(phone.text(".device-lock-talk-status"), "Listening")
  assert.equal(phone.text(".device-lock-talk-agent"), "Sol", "the agent's name is on top")
  assert.equal(phone.text(".device-lock-talk-hint"), "Tap the microphone when done.", "this page has no power button")
  assert.equal(phone.doc.querySelector("[data-action='lock-talk-stop']")?.getAttribute("aria-label"), "Done speaking")
  assert.match(phone.text(".device-lock-talk-top [data-lock-clock]") ?? "", /^\d\d:\d\d$/, "the clock stays")
  assert.ok(phone.doc.querySelector(".device-lock-talk-top [aria-label='Locked']"), "the lock sign stays")
  for (const hidden of [".device-lock-hero", "[data-lock-notifications]", "[data-action='lock-screen-talk']", "[data-action='lock-open-camera']"]) {
    assert.equal(phone.doc.querySelector(hidden), null, hidden)
  }
  assert.ok(phone.doc.querySelector("[data-action='lock-open-emergency']"), "emergency calls stay")
  assert.ok(phone.doc.querySelector("[data-action='lock-swipe-unlock']"))

  await phone.hears("listening", "What is the weather")
  assert.equal(phone.text("[data-lock-talk-words]"), "What is the weather")
  await phone.hears("understanding", "What is the weather")
  assert.equal(phone.text(".device-lock-talk-status"), "Understanding…")
  assert.equal(phone.text(".device-lock-talk-hint"), "")
  await phone.hears("heard", "What is the weather today?")
  assert.equal(phone.text(".device-lock-talk-status"), "You said")
  assert.equal(phone.text("[data-lock-talk-words]"), "What is the weather today?")

  await phone.says(locked)
  assert.equal(phone.text("[data-lock-talk]"), null)
  assert.ok(phone.doc.querySelector("[data-lock-clock]"))
})

test("only a phone that records says Listening, and each failure says what to do", async t => {
  const phone = await lockedPhone(t)
  for (const state of ["understanding", "heard", "nothing_heard", "no_microphone", "no_speech_model", "failed", "some_later_state"]) {
    await phone.hears(state)
    const said = phone.text(".device-lock-talk-status") ?? ""
    assert.ok(said.length > 0 && !said.includes("Listening"), `${state}: ${said}`)
    assert.ok(!phone.doc.title.includes(glassMarks.listens), state)
  }
  for (const notice of ["Talk is already open.", "Finish the call to talk."]) {
    await phone.hears("failed", "", undefined, notice)
    assert.equal(phone.text(".device-lock-talk-status"), notice, "locked notice shows only the true line")
    assert.equal(phone.text("[data-lock-talk-answer]"), "", "notice is not duplicated below the status")
    assert.doesNotMatch(phone.doc.body.textContent ?? "", /That did not work\./, "must not contradict the notice with 'That did not work.'")
    assert.equal(phone.doc.querySelector("[data-action='lock-talk-again']"), null, "must not offer 'Talk again' when Talk or a call is already open")
    assert.equal(phone.doc.querySelector("[data-device-talk-notice]"), null, "lock screen shows the notice inline without duplicating the floating pill")
  }
})

test("the level sign follows the voice and rests in silence", async t => {
  const phone = await lockedPhone(t)
  await phone.hears("listening")
  const bars = () => [...phone.doc.querySelectorAll(".device-lock-talk-level .dictation-waveform-bar")].map(bar => bar.getAttribute("data-active"))
  assert.deepEqual(new Set(bars()), new Set(["false"]))
  const resting = bars().length
  await phone.hears("listening", "", [...Array.from({ length: resting - 1 }, () => 0), 60])
  assert.equal(bars().length, resting, "the sign keeps its width")
  assert.equal(bars().at(-1), "true")
  await phone.hears("understanding")
  assert.equal(bars().length, 0, "nothing moves once the microphone is off")
})

test("a tap on the microphone finishes speaking, and Talk again starts, with an answer at once", async t => {
  const phone = await lockedPhone(t)
  await phone.hears("listening")
  await phone.click("[data-action='lock-talk-stop']")
  assert.deepEqual(phone.asked, [{ op: "lock", action: "talk", on: false }])
  assert.equal(phone.text(".device-lock-talk-status"), "Understanding…")
  assert.ok(phone.doc.querySelector("[data-action='lock-talk-stop']:disabled"), "a second tap does it once")
  await phone.says(locked)
  assert.equal(phone.text("[data-lock-talk]"), null)

  for (const state of ["nothing_heard", "no_microphone", "another_voice", "answered", "failed"]) {
    await phone.hears(state)
    if (state === "another_voice") {
      assert.equal(phone.text(".device-lock-talk-status"), "That did not sound like you. Try again, or unlock.")
    }
    const before: number = phone.asked.length
    await phone.click("[data-action='lock-talk-again']")
    assert.deepEqual(phone.asked.slice(before), [{ op: "lock", action: "talk", on: true }], state)
    assert.equal(phone.text(".device-lock-talk-status"), "Starting…")
    await phone.hears("listening")
    assert.equal(phone.text(".device-lock-talk-status"), "Listening")
    assert.equal(phone.doc.querySelector("[data-action='lock-talk-again']"), null)
  }
})

test("the late answer to a tap never hides that the phone listens", async t => {
  const phone = await lockedPhone(t)
  await phone.hears("answered", "What is the weather today?", undefined, "It is sunny.")
  const answers = phone.holdAnswers()
  await phone.click("[data-action='lock-talk-again']")
  await phone.hears("listening")
  await answers()
  assert.equal(phone.text(".device-lock-talk-status"), "Listening")
})

test("the PIN pad opened meanwhile still says that the phone listens, and a new double press closes it", async t => {
  const phone = await lockedPhone(t)
  await phone.hears("listening")
  await phone.click("[data-action='lock-swipe-unlock']")
  assert.ok(phone.doc.querySelector("[data-lock-pin-panel]"))
  assert.match(phone.text("[data-lock-talk-strip]") ?? "", /^Listening\./)
  await phone.hears("nothing_heard")
  assert.equal(phone.doc.querySelector("[data-lock-talk-strip]"), null)
  await phone.hears("listening")
  assert.equal(phone.doc.querySelector("[data-lock-pin-panel]"), null)
  assert.equal(phone.text(".device-lock-talk-status"), "Listening")
})

test("after the words the locked phone says what the agent does, and shows its answer below them", async t => {
  const phone = await lockedPhone(t)
  const words = () => phone.text("[data-lock-talk-words]")
  await phone.hears("thinking", "Add milk to my todos")
  assert.equal(phone.text(".device-lock-talk-status"), "Thinking…")
  assert.equal(words(), "Add milk to my todos", "what was said stays")
  assert.equal(phone.doc.querySelector("[data-action='lock-talk-again']"), null)
  assert.equal(phone.doc.querySelector("[data-action='lock-talk-stop']")?.getAttribute("aria-label"), "Stop")

  await phone.hears("answering", "Add milk to my todos", undefined, "Milk is on your list.")
  assert.equal(phone.text("[data-lock-talk-answer]"), "Milk is on your list.")
  assert.equal(words(), "Add milk to my todos")
  await phone.click("[data-action='lock-talk-stop']")
  assert.deepEqual(phone.asked.at(-1), { op: "lock", action: "talk", on: false }, "a tap makes it quiet")

  await phone.hears("answered", "Add milk to my todos", undefined, "Milk is on your list.")
  assert.ok(phone.doc.querySelector("[data-action='lock-talk-again']"))
})

test("what the person has to do first is said, and talking again is not offered", async t => {
  const phone = await lockedPhone(t)
  for (const [state, says] of [
    ["no_agent", "There is nobody to talk to yet. Unlock, then create an Assistant."],
    ["turned_off", "Unlock, then turn on Talk while locked in Settings → Lock screen."],
    ["voice_not_recorded", "Unlock, then record your voice in Settings\u00a0→\u00a0Voice."],
  ] as const) {
    await phone.hears(state)
    assert.equal(phone.text(".device-lock-talk-status"), says)
    assert.equal(phone.doc.querySelector("[data-action='lock-talk-again']"), null, state)
    assert.ok(phone.doc.querySelector("[data-action='lock-swipe-unlock']"), state)
  }
  await phone.hears("waits_for_unlock")
  assert.ok(phone.doc.querySelector("[data-lock-pin-panel]"), "waits_for_unlock opens the PIN pad directly")
  assert.equal(phone.text(".device-lock-pin-title"), "Enter PIN to continue")
  await phone.click("[data-action='lock-cancel-pin']")
  assert.deepEqual(phone.asked.at(-1), { op: "lock", action: "talk", on: false }, "closing PIN pad cancels the held action")
})

test("an unlocked phone tells which agent is open without asking about talk while locked", async t => {
  const shell = await mount(t, { compact: true, localKernelId: id("k1"), url: "http://127.0.0.1:44123/terminal?local_ui=1&kiosk=1&top_inset=32" })
  const asked: Record<string, unknown>[] = []
  const lock: Record<string, unknown> = { ...locked, locked: false, chariox_locked: false }
  const send = shell.kernel.send.bind(shell.kernel)
  shell.kernel.send = async function<T>(request: Parameters<typeof send>[0]): Promise<T> {
    const command = (request as { Device?: { command?: Record<string, unknown> } }).Device?.command
    if (command?.op !== "lock" || !["talk_to", "set_talk_while_locked"].includes(String(command.action))) return send<T>(request)
    asked.push(command)
    return { Device: { result: { op: "lock", lock } } } as T
  }
  const says = async () => {
    await act(async () => {
      shell.kernel.emit({
        event: "kernel_resource_changed", resource: "device_area", params: { area: "lock" }, revision: JSON.stringify(lock),
        body: { snapshot: { data: { result: { op: "lock", lock } } } },
      } as never)
    })
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
  }
  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1065 }))
  await shell.openRoom()
  await shell.kernel.pushResources()
  for (let i = 0; i < 40 && asked.length === 0; i++) await says()
  assert.equal(asked[0]?.action, "talk_to")
  assert.ok((asked[0]?.agent as { agent_id?: string } | undefined)?.agent_id, "the agent of the open Room")
  // Row 2369: even with talk_while_locked unset and nothing focused, no question or warning appears.
  await says()
  await says()
  assert.equal(shell.doc.querySelector("[data-talk-question]"), null)
  assert.equal(shell.doc.querySelector("[role='dialog']"), null)
  assert.doesNotMatch(shell.doc.body.textContent ?? "", /Talk to your agent while the phone is locked\?|imitates your voice/)
  assert.equal(asked.some(command => command.action === "set_talk_while_locked"), false)
})

test("Lock settings shows compact inline rows, hides record-voice once a print exists, and offers Try again on download error", async t => {
  const shell = await mount(t, { compact: true, localKernelId: id("k1"), url: "http://127.0.0.1:44123/terminal?local_ui=1&kiosk=1&top_inset=28" })
  shell.kernel.ownerVoice = { recorded_at_ms: Date.UTC(2026, 11, 25, 12) }
  const asked: Record<string, unknown>[] = []
  let lock: Record<string, unknown> = {
    ...locked,
    locked: false,
    chariox_locked: false,
    talk_while_locked: true,
    hey_phone_while_locked: true,
    hey_phone_status: "Could not download voice models: connection reset",
  }
  const send = shell.kernel.send.bind(shell.kernel)
  shell.kernel.send = async function<T>(request: Parameters<typeof send>[0]): Promise<T> {
    const command = (request as { Device?: { command?: Record<string, unknown> } }).Device?.command
    if (command?.op === "lock") {
      asked.push(command)
      return { Device: { result: { op: "lock", lock } } } as T
    }
    return send<T>(request)
  }
  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1103 }))
  await shell.openRoom()
  await shell.kernel.pushResources()
  await act(async () => {
    shell.kernel.emit({
      event: "kernel_resource_changed", resource: "device_area", params: { area: "lock" }, revision: JSON.stringify(lock),
      body: { snapshot: { data: { result: { op: "lock", lock } } } },
    } as never)
  })
  const openSettings = shell.doc.querySelector<HTMLButtonElement>("[data-action='open-settings'], [aria-label='Settings'], button[title='Settings']")
  assert.ok(openSettings)
  await act(async () => { openSettings.click() })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 120)) })
  const lockTab = [...shell.doc.querySelectorAll("button")].find(b => (b.textContent ?? "").includes("Lock screen"))
  assert.ok(lockTab)
  await act(async () => { lockTab.click() })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 180)) })

  const talkRow = shell.doc.querySelector("[data-lock-talk-row]")
  const heyRow = shell.doc.querySelector("[data-lock-hey-phone-row]")
  assert.ok(talkRow && heyRow, "both settings render as compact rows")
  assert.doesNotMatch(talkRow.textContent ?? "", /record your voice/i, "must not ask to record voice when a print already exists")
  assert.match(heyRow.textContent ?? "", /listens only on this phone/i, "uses phone, not device")
  assert.doesNotMatch(heyRow.textContent ?? "", /\bdevice\b/i)
  assert.match(heyRow.querySelector("[data-lock-hey-phone-status]")?.textContent ?? "", /Could not download voice models/)

  const retry = heyRow.querySelector<HTMLButtonElement>("[data-action='lock-hey-phone-retry']")
  assert.ok(retry, "download error shows Try again button")
  await act(async () => { retry.click() })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
  assert.deepEqual(asked.at(-1), { op: "lock", action: "set_hey_phone_while_locked", on: true })
})

test("row 2429: unlocked phone keeps focused agent over an open App, stays unlocked during talk, and ignores kiosk Power keydown", async t => {
  const shell = await mount(t, { compact: true, localKernelId: id("k1"), url: "http://127.0.0.1:44123/terminal?local_ui=1&kiosk=1&top_inset=32" })
  const asked: Record<string, unknown>[] = []
  let lock: Record<string, unknown> = { ...locked, locked: false, chariox_locked: false, talk_while_locked: false }
  const send = shell.kernel.send.bind(shell.kernel)
  shell.kernel.send = async function<T>(request: Parameters<typeof send>[0]): Promise<T> {
    const command = (request as { Device?: { command?: Record<string, unknown> } }).Device?.command
    if (command?.op !== "lock") return send<T>(request)
    asked.push(command)
    if (command.action === "talk" && command.on === false) lock = { ...lock, talk: undefined }
    return { Device: { result: { op: "lock", lock } } } as T
  }
  const emitLock = async (next: Record<string, unknown>) => {
    lock = next
    await act(async () => {
      shell.kernel.emit({
        event: "kernel_resource_changed", resource: "device_area", params: { area: "lock" }, revision: JSON.stringify(lock),
        body: { snapshot: { data: { result: { op: "lock", lock } } } },
      } as never)
    })
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
  }

  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1065 }))
  await shell.openRoom()
  await shell.kernel.pushResources()
  for (let i = 0; i < 40 && !asked.some(c => c.action === "talk_to" && (c.agent as { agent_id?: string } | undefined)?.agent_id); i++) {
    await emitLock(lock)
  }
  const talkToCalls = () => asked.filter(c => c.action === "talk_to")
  const focusedAgentId = (talkToCalls().at(-1)?.agent as { agent_id?: string } | undefined)?.agent_id
  assert.ok(focusedAgentId, "focused room agent reported via talk_to")

  // Kiosk page must NOT send lock on Power keydown (kiosk_screen.py + kernel evdev own Power).
  await act(async () => {
    shell.doc.dispatchEvent(new shell.doc.defaultView!.KeyboardEvent("keydown", { key: "Power", bubbles: true }))
  })
  assert.equal(asked.some(c => c.action === "lock"), false, "kiosk Power keydown must not lock immediately")

  // Return to the free Desk first (the Dock is occluded while Room covers it), then open an App and confirm it is in front:
  // talk_to must NOT be cleared to empty/default Assistant.
  const talkToCountBeforeApp = talkToCalls().length
  await shell.click(".phone-window-title")
  await shell.click(".phone-switcher-surface")
  const dockTarget = shell.doc.querySelector<HTMLElement>("[data-dock-item='browser'], [data-dock-item='files'], [data-dock-item='settings']")
  assert.ok(dockTarget, "dock app button must exist on the free Desk to switch away from Room")
  const appFeature = dockTarget.dataset.dockItem
  await shell.click("[data-dock-item='browser'], [data-dock-item='files'], [data-dock-item='settings']")
  assert.equal(
    shell.doc.querySelector(".window-frame[data-window-id]:not([hidden])")?.getAttribute("data-window-feature"),
    appFeature,
    "the tapped App itself must be in the visible window (not the Room)",
  )
  await emitLock(lock)
  assert.equal(
    talkToCalls().slice(talkToCountBeforeApp).some(c => !(c.agent as { agent_id?: string } | undefined)?.agent_id),
    false,
    "switching to an App/Browser must keep the last focused agent instead of resetting to default Assistant",
  )

  // Kernel pushes unlocked talk states: phone stays unlocked (DeviceLockScreen must not mount,
  // and no floating UnlockedTalkPanel card is rendered).
  await emitLock({ ...lock, talk: { state: "listening", agent: "Sol", words: "", levels: [35, 60, 45] } })
  assert.equal(shell.doc.querySelector("[data-device-lock-screen]"), null, "phone stays unlocked")
  const talkSurfaces = shell.doc.querySelectorAll("[data-unlocked-talk]")
  assert.equal(talkSurfaces.length, 1, "only the Prompt bar shows unlocked Talk")
  assert.equal(talkSurfaces[0], shell.doc.querySelector("[data-prompt-bar]"), "no floating unlocked talk card")
  assert.equal(shell.doc.querySelector("[data-device-talk-notice]"), null, "listening does not show a refusal notice")

  // Row 2544: failed talk notices ("Talk is already open.", "Finish the call to talk.") show on the open screen
  // and clear automatically when the kernel clears lock.talk.
  for (const notice of ["Talk is already open.", "Finish the call to talk."]) {
    await emitLock({ ...lock, talk: { state: "failed", words: "", answer: notice } })
    assert.equal(shell.doc.querySelector("[data-device-talk-notice]")?.textContent, notice)
    await emitLock({ ...lock, talk: undefined })
    assert.equal(shell.doc.querySelector("[data-device-talk-notice]"), null)
  }
})

test("row 2046: sendDeviceLockAction in data/use-device-lock forwards lock-screen sound and talk_to actions", async () => {
  const sent: Array<{ readonly kernelId: string; readonly request: unknown }> = []
  const navigator = {
    requestKernel: async (kernelId: string, request: unknown) => {
      sent.push({ kernelId, request })
      return {}
    },
  }
  await sendDeviceLockAction(navigator as never, id("phone-1"), { action: "pause_sound" })
  await sendDeviceLockAction(navigator as never, id("phone-1"), { action: "talk_to", agent: { session_id: "r1", agent_id: "a1" } })
  assert.deepEqual(sent, [
    { kernelId: "phone-1", request: { Device: { command: { op: "lock", action: "pause_sound" } } } },
    { kernelId: "phone-1", request: { Device: { command: { op: "lock", action: "talk_to", agent: { session_id: "r1", agent_id: "a1" } } } } },
  ])
})

function phoneAssistants() {
  const first = {
    assistant_id: "asst-default",
    name: "Assistant",
    is_default: true,
    default_since_ms: 1000,
    machine_name: "k1",
    provider: "codex",
    model: "gpt-5",
    account_profile: null,
    status: "idle" as const,
    last_active_ms: null,
    thread: { session_id: "hidden-asst-1", agent_id: "agent-asst-1" },
    created_at_ms: 1000,
  }
  const second = {
    assistant_id: "asst-work",
    name: "Work",
    is_default: false,
    default_since_ms: null,
    machine_name: "k1",
    provider: "codex",
    model: "gpt-5",
    account_profile: null,
    status: "idle" as const,
    last_active_ms: null,
    thread: { session_id: "hidden-asst-2", agent_id: "agent-asst-2" },
    created_at_ms: 2000,
  }
  const url = "http://127.0.0.1:44123/terminal?local_ui=1&kiosk=1&top_inset=32"

  return { first, second, url }
}

const roomAgent = { session_id: "room-1", agent_id: "agent-1" }

for (const compact of [true, false]) {
  for (const subject of ["Room", "Work"] as const) {
    for (const scenario of ["Browser", "App", "empty Room", "undo last delete", "minimize", "close", "close over Room", "close and reload", "delete default of three", "archive Room", "Home", "lock", "reload", "restart kernel", "delete", "restart Home", "first prompt"] as const) {
      if (subject === "Room" && scenario === "close over Room") continue
      if (subject === "Work" && scenario === "undo last delete") continue
      if (subject === "Work" && (scenario === "delete default of three" || scenario === "archive Room" || scenario === "restart Home" || scenario === "first prompt")) continue
      test(`row 2942: ${compact ? "phone" : "desktop"} ${subject} ${scenario} uses the same recipient for the bar, Power and Send`, async t => {
        const { first, second, url } = phoneAssistants()
        const empty = scenario === "first prompt"
        const retireDefault = scenario === "delete default of three"
        const third = { ...second, assistant_id: "third", name: "Third", created_at_ms: 3000, thread: { session_id: "r3", agent_id: "a3" } }
        const start = (storage?: Awaited<ReturnType<typeof mount>>["storage"]) => mount(t, {
          storage,
          compact, localKernelId: id("k1"), url: compact ? url : "http://127.0.0.1:44123/terminal?local_ui=1",
          beforeStart: parts => {
            codexConfigured(parts)
            parts.kernel.assistants = empty ? [] : retireDefault ? [first, second, third] : [first, second]
            if (scenario === "empty Room") parts.kernel.emptyRoom = { id: "room-empty", alias: "Empty", pinned: true }
          },
        })
        let shell = await start()
        let { kernel, doc, click } = shell
        let focus: typeof roomAgent | undefined = scenario === "restart Home" || empty ? second.thread : undefined
        const writes: unknown[] = []
        const connect = async () => {
          const send = kernel.send.bind(kernel)
          kernel.send = async function<T>(request: Parameters<typeof send>[0]): Promise<T> {
            const command = (request as { Device?: { command?: { op: string; action: string; agent?: typeof roomAgent } } }).Device?.command
            if (command?.op !== "lock") return send<T>(request)
            if (command.action === "talk_to") {
              writes.push(command)
              focus = command.agent
            }
            const lock = { ...locked, locked: false, chariox_locked: false, talk_while_locked: true, talk_to: focus }
            return { Device: { result: { op: "lock", lock } } } as T
          }
          await act(async () => kernel.setStatus({ state: "ready", protocol: 1117 }))
          await refresh()
        }
        const lockSnapshot = (closed: boolean) => act(async () => {
          const lock = { ...locked, locked: closed, chariox_locked: closed, talk_while_locked: true, talk_to: focus }
          kernel.emit({
            event: "kernel_resource_changed", resource: "device_area", params: { area: "lock" }, revision: "lock-" + closed,
            body: { snapshot: { data: { result: { op: "lock", lock } } } },
          } as never)
        })
        const refresh = async () => {
          await act(async () => { await kernel.pushResources() })
          await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
        }
        const input = () => doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
        assert.equal(writes.length, 0)
        await connect()
        let expected: typeof roomAgent | undefined = scenario === "restart Home" ? second.thread : undefined
        if (subject === "Work") {
          if (scenario === "close over Room") {
            await shell.openRoom()
            await refresh()
            assert.deepEqual(focus, roomAgent)
          }
          await click("[data-dock-start]")
          await refresh()
          const work = [...doc.querySelectorAll("button")].find(button => button.textContent?.includes("Work"))
          assert.ok(work)
          await act(async () => { work.click() })
          expected = second.thread
        } else if (retireDefault) {
          assert.equal(input().placeholder, "Ask Assistant…")
          // The kernel has marked the first remaining assistant in its new snapshot.
          kernel.assistants = [{ ...second, is_default: true, default_since_ms: 0 }, third]
          await act(async () => { kernel.emit({ event: "room_list_rows_changed" }) })
        } else if (!empty && scenario !== "restart Home") {
          await shell.openRoom()
          expected = roomAgent
        }
        if (expected && scenario !== "restart Home") {
          await refresh()
          assert.deepEqual(focus, expected)
          if (scenario === "empty Room") {
            await shell.openRoom("room-empty")
          } else if (scenario === "undo last delete") {
            await act(async () => { shell.navigator.prompts.deleteAgentWithUndo({ kernelId: id("k1"), sessionId: "room-1", agentId: "agent-1" }) })
            await refresh()
            assert.equal(input().placeholder, "Ask Assistant…")
            assert.equal(focus, undefined)
            await click("[data-action='undo-delete']")
          } else if (scenario.startsWith("close")) {
            if (compact && subject === "Room") await click(".phone-more-trigger")
            await click(!compact ? "[data-focused='true'] [data-action='close-window']"
              : subject === "Room" ? "[data-action='phone-close-window']" : "[aria-label='Close assistant']")
          } else if (scenario === "delete" || scenario === "archive Room") {
            if (scenario === "archive Room") kernel.ended = true
            else if (subject === "Room") kernel.removedIds.add("agent-1")
            else kernel.assistants = [first]
            await act(async () => { kernel.emit({ event: "room_list_rows_changed" }) })
            expected = undefined
          } else if (scenario === "lock") {
            await lockSnapshot(true)
            assert.deepEqual(focus, expected)
            await lockSnapshot(false)
          } else if (scenario !== "restart kernel") {
            if (!compact) await click("[data-focused='true'] [data-action='minimize-window']")
            else if (scenario === "Home" || subject === "Work") await act(async () => { doc.dispatchEvent(new doc.defaultView!.Event("chariox:phone-home")) })
            else {
              await click(".phone-window-title")
              await click(".phone-switcher-surface")
            }
          }
          await refresh()
          if (scenario === "Browser") await click("[data-dock-item='browser']")
          if (scenario === "App" || scenario === "reload") await click("[data-dock-item='files']")
          if (scenario === "reload" || scenario === "close and reload") {
            await refresh()
            await shell.dispose()
            shell = await start(shell.storage)
            ;({ kernel, doc, click } = shell)
            await connect()
          }
        }
        if (scenario.startsWith("restart")) {
          if (scenario === "restart Home") await refresh()
          focus = undefined
          await lockSnapshot(false)
        }
        await refresh()
        assert.equal(input().placeholder, expected === roomAgent ? "Message reviewer…" : expected || retireDefault ? "Ask Work…" : empty ? "Ask an assistant…" : "Ask Assistant…")
        assert.deepEqual(focus, expected)
        if (!expected) assert.deepEqual(writes.at(-1), { op: "lock", action: "talk_to" })
        if (subject === "Work" && scenario === "close and reload") {
          await act(async () => { input().focus() })
          await refresh()
          const button = doc.querySelector<HTMLButtonElement>("[data-action='toggle-voice-conversation']")!
          assert.match(button.getAttribute("aria-label") ?? "", /Work/)
          await act(async () => { button.click() })
          await refresh()
          const start = kernel.voiceConversations.find(cmd => cmd.op === "start") as { target?: typeof roomAgent } | undefined
          assert.deepEqual(start?.target, second.thread)
          assert.equal(doc.querySelector("[data-action='toggle-voice-conversation']")?.getAttribute("data-voice-target-name"), "Work")
          await click("[data-action='toggle-voice-conversation']")
        }
        const forPower = focus
        kernel.startedPromptId = "row-2942"
        await act(async () => {
          input().value = "Hello"
          input().dispatchEvent(new doc.defaultView!.Event("input", { bubbles: true }))
        })
        await click("[data-action=send-prompt]")
        await refresh()
        const assistants = kernel.assistants.filter(row => row.is_default)
        assert.equal(assistants.length, 1)
        if (!empty) assert.deepEqual(assistants[0]!.thread, retireDefault ? second.thread : first.thread)
        const sends = kernel.requests.flatMap(request => "SubmitPrompt" in request ? [request.SubmitPrompt as { session_id: string; target_agent_id: string }] : [])
        assert.deepEqual(sends.map(req => ({ session_id: req.session_id, agent_id: req.target_agent_id })), [forPower ?? assistants[0]!.thread])
        if (subject === "Room" && expected && ["Home", "minimize"].includes(scenario)) {
          assert.ok(doc.querySelector("[data-focused='true'] [data-room-view]"), "Send brings the minimized Room to the front")
        }
        if (scenario.startsWith("close")) {
          assert.ok(doc.querySelector(subject === "Room" ? "[data-room-view]" : compact ? "[aria-label='Close assistant']" : "[data-window-feature='assistants']"), "Send reopens the conversation")
        }
      })
    }
  }
}

test("row 2942: creating, deleting and undoing a hide on another machine keep the person's default", async t => {
  const { first, second } = phoneAssistants()
  const phone = new FakeKernel(id("phone"))
  const desk = new FakeKernel(id("desk"))
  phone.assistants = []
  desk.assistants = [first]
  const shell = await mount(t, {
    compact: true, localKernelId: id("phone"),
    entries: [
      { kernelId: id("phone"), displayName: "phone", issuer: "cloud", presence: "online" },
      { kernelId: id("desk"), displayName: "desk", issuer: "cloud", presence: "online" },
    ],
    kernels: [phone, desk],
  })
  await act(async () => desk.setStatus({ state: "ready", protocol: 1117 }))
  await act(async () => phone.setStatus({ state: "ready", protocol: 1117 }))
  const other = { ...second, name: "Other", assistant_id: "other", thread: { session_id: "r3", agent_id: "a3" } }
  const fallback = { ...second, is_default: true, default_since_ms: 0 }
  for (const list of [[second], [second, other], [fallback], [], [fallback]]) {
    phone.assistants = list
    await act(async () => { phone.emit({ event: "room_list_rows_changed" }) })
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
    assert.equal(shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!.placeholder, "Ask Assistant…")
  }
})

test("row 2942: a second page with empty storage takes the phone’s live focus after its own list arrives", async (t) => {
  const savedWork = {
    assistant_id: "asst-work",
    name: "Work",
    is_default: false,
    provider: "claude",
    model: "claude-sonnet-4-6",
    effort: "medium",
    account_profile: null,
    activity: "idle" as const,
    created_at_ms: 2_000,
    default_since_ms: null,
    machine_alias: "phone",
    thread: { session_id: "room-asst-work", agent_id: "agent-asst-work" },
  }
  const remoteOther = {
    assistant_id: "asst-remote",
    name: "Laptop",
    is_default: true,
    provider: "claude",
    model: "claude-sonnet-4-6",
    effort: "medium",
    account_profile: null,
    activity: "idle" as const,
    created_at_ms: 1_000,
    default_since_ms: 1_000,
    machine_alias: "laptop",
    thread: { session_id: "room-remote", agent_id: "agent-remote" },
  }
  const phone = new FakeKernel(id("phone"))
  const remote = new FakeKernel(id("remote"))
  phone.assistants = [savedWork]
  remote.assistants = [remoteOther]
  // Hold phone's RoomListSnapshot while remote's assistants load first.
  let releasePhoneSnapshot!: () => void
  const phoneSnapshotGate = new Promise<void>(resolve => { releasePhoneSnapshot = resolve })
  const asked: Record<string, unknown>[] = []
  const lock = {
    ...locked,
    locked: false,
    chariox_locked: false,
    talk_while_locked: true,
    talk_to: { session_id: savedWork.thread.session_id, agent_id: savedWork.thread.agent_id },
  }
  const origPhoneSend = phone.send.bind(phone)
  phone.send = async function<T>(request: Parameters<typeof origPhoneSend>[0]): Promise<T> {
    if ("GetRoomListSnapshot" in request) await phoneSnapshotGate
    const command = (request as { Device?: { command?: Record<string, unknown> } }).Device?.command
    if (command?.op === "lock" && command.action === "talk_to") {
      asked.push(command)
      return { Device: { result: { op: "lock", lock } } } as T
    }
    return origPhoneSend<T>(request)
  }
  const shell = await mount(t, {
    compact: true,
    url: "https://phone.chariox.test/",
    entries: [
      { kernelId: id("phone"), displayName: "phone", issuer: "cloud", presence: "online" },
      { kernelId: id("remote"), displayName: "laptop", issuer: "cloud", presence: "online" },
    ],
    kernels: [phone, remote],
    localKernelId: id("phone"),
  })
  await act(async () => remote.setStatus({ state: "ready", protocol: 1101 }))
  await act(async () => phone.setStatus({ state: "ready", protocol: 1101 }))
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
  // Remote's assistants are already in navigator.assistants while phone's snapshot is still gated.
  assert.ok(id("remote") in shell.navigator.assistants.get(), "remote machine's assistants loaded first")
  assert.equal(id("phone") in shell.navigator.assistants.get(), false, "phone's own assistants have not arrived yet")

  // Push lock state before phone's own RoomListSnapshot arrives.
  await act(async () => {
    phone.emit({
      event: "kernel_resource_changed", resource: "device_area", params: { area: "lock" }, revision: "r-multi-1",
      body: { snapshot: { data: { result: { op: "lock", lock } } } },
    } as never)
  })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 80)) })
  assert.equal(asked.some(cmd => !cmd.agent), false, "must not send talk_to: None before phone kernel's own assistants arrive")

  // The phone already has focus. Loading another page is no reason to clear it.
  releasePhoneSnapshot()
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 80)) })
  assert.deepEqual(asked, [])
  assert.equal(shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!.placeholder, "Ask Work…")
  assert.equal(remote.requests.some(request => "Device" in request && JSON.stringify(request).includes("talk_to")), false)
})

test("row 2429 / tracker #1465: unlocked double-press shows one-line status and Stop in Prompt bar with no floating card, keeps OnGlass listens mark, unifies speaker button, and clears on answered", async t => {
  const realRaf = globalThis.requestAnimationFrame
  const realCaf = globalThis.cancelAnimationFrame
  globalThis.requestAnimationFrame = cb => setTimeout(() => cb(Date.now()), 0) as unknown as number
  globalThis.cancelAnimationFrame = handle => clearTimeout(handle as unknown as ReturnType<typeof setTimeout>)
  t.after(() => {
    globalThis.requestAnimationFrame = realRaf
    globalThis.cancelAnimationFrame = realCaf
  })
  const voicePlayer = { async play() {}, stop() {}, unlock() {}, async close() {} }
  const shell = await mount(t, { compact: true, localKernelId: id("k1"), url: "http://127.0.0.1:44123/terminal?local_ui=1&kiosk=1&top_inset=32", voicePlayer })
  shell.kernel.voice.configured = true
  const asked: Record<string, unknown>[] = []
  let lock: Record<string, unknown> = { ...locked, locked: false, chariox_locked: false, talk_while_locked: false }
  const send = shell.kernel.send.bind(shell.kernel)
  shell.kernel.send = async function<T>(request: Parameters<typeof send>[0]): Promise<T> {
    const command = (request as { Device?: { command?: Record<string, unknown> } }).Device?.command
    if (command?.op !== "lock") return send<T>(request)
    asked.push(command)
    if (command.action === "talk" && command.on === false) lock = { ...lock, talk: undefined }
    return { Device: { result: { op: "lock", lock } } } as T
  }
  const emitLock = async (next: Record<string, unknown>) => {
    lock = next
    await act(async () => {
      shell.kernel.emit({
        event: "kernel_resource_changed", resource: "device_area", params: { area: "lock" }, revision: JSON.stringify(lock),
        body: { snapshot: { data: { result: { op: "lock", lock } } } },
      } as never)
    })
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
  }

  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1065 }))
  await shell.openRoom()
  await shell.kernel.pushResources()
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })

  const promptBar = shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")
  assert.ok(promptBar, "Prompt bar is mounted")
  const speakerBtn = promptBar.querySelector<HTMLButtonElement>("[data-action='toggle-mute']")
  assert.ok(speakerBtn, "speaker button is mounted in Prompt bar")
  assert.equal(speakerBtn.getAttribute("aria-pressed"), "true", "speaker starts muted before a voice question")

  // Fold the phone prompt bar first to prove unlocked double-press surfaces in the Prompt bar's own place and refolds afterwards.
  const shellEl = promptBar.closest<HTMLElement>(".shell")
  assert.ok(shellEl, "shell container is mounted")
  await act(async () => { shell.doc.querySelector<HTMLButtonElement>("[data-action='prompt-plus']")!.click() })
  await act(async () => { shell.doc.querySelector<HTMLButtonElement>("[data-action='hide-prompt']")!.click() })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })
  assert.equal(promptBar.getAttribute("data-phone-folded"), "true", "prompt bar starts folded")
  // Row 2535 (#4634): .shell never drops Browser bottom reserve on fold so the floating Show prompt pill never overlaps page buttons.
  assert.equal(shellEl.dataset.phonePromptFolded, undefined, "shell keeps Browser prompt reserve above the folded Show prompt pill")

  await emitLock({ ...lock, talk: { state: "listening", agent: "Sol", words: "", levels: [35, 60, 45] } })
  assert.equal(shell.doc.querySelector("[data-device-lock-screen]"), null, "phone stays unlocked")
  assert.equal(shell.doc.querySelector(".unlocked-talk-panel"), null, "no floating card covers the page or App")
  assert.equal(promptBar.getAttribute("data-phone-folded"), "false", "folded prompt bar unfolds into the single-line talk bar")
  assert.equal(shellEl.dataset.phonePromptFolded, undefined, "shell reserves Prompt bar space during unlocked talk so nothing overlaps the Browser")
  assert.equal(promptBar.getAttribute("data-unlocked-talk"), "listening")
  assert.equal(promptBar.querySelector("[data-unlocked-talk-status]")?.textContent, "Listening")
  assert.ok(shell.doc.title.includes(glassMarks.listens), "kiosk listens glass mark stays active for kiosk_screen.py")
  assert.ok(promptBar.querySelector(".prompt-unlocked-talk-lead .dictation-waveform"), "live waveform shown inside Prompt bar while listening")
  assert.equal(speakerBtn.getAttribute("aria-pressed"), "false", "tracker #1465: voice question turns the single speaker button ON")
  assert.equal(shell.kernel.voiceConversations.filter(c => c.op === "read_aloud").length, 0, "browser read_aloud stays suspended during unlocked double-press so there is no double audio")

  await emitLock({ ...lock, talk: { state: "thinking", agent: "Sol", words: "What is the weather?", answer: "" } })
  assert.equal(promptBar.getAttribute("data-unlocked-talk"), "thinking")
  assert.equal(promptBar.querySelector("[data-unlocked-talk-status]")?.textContent, "Thinking…")
  assert.equal(speakerBtn.getAttribute("aria-pressed"), "false", "speaker stays ON while thinking")

  await emitLock({ ...lock, talk: { state: "answering", agent: "Sol", words: "What is the weather?", answer: "It is clear and cold." } })
  assert.equal(promptBar.getAttribute("data-unlocked-talk"), "answering")
  assert.equal(promptBar.querySelector("[data-unlocked-talk-status]")?.textContent, "Speaking…")
  assert.equal(speakerBtn.getAttribute("aria-pressed"), "false", "tracker #1465: speaker shows ON while double-press answer is spoken")
  assert.equal(shell.doc.querySelector(".unlocked-talk-panel"), null, "answering renders no floating card over the Browser/App")

  // Tracker #1465: one tap on the speaker button silences immediately and shows OFF.
  await act(async () => { speakerBtn.click() })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
  assert.equal(speakerBtn.getAttribute("aria-pressed"), "true", "one tap on speaker button shows OFF at once")
  assert.deepEqual(asked.at(-1), { op: "lock", action: "talk", on: false }, "tapping speaker OFF silences unlocked double-press immediately")
  await emitLock({ ...lock, talk: undefined })
  assert.equal(promptBar.getAttribute("data-unlocked-talk"), null, "prompt bar returns to idle once silenced")
  assert.equal(promptBar.getAttribute("data-phone-folded"), "true", "folded prompt bar returns to folded after talk ends")
  assert.equal(shellEl.dataset.phonePromptFolded, undefined, "shell keeps Browser prompt reserve above the refolded Show prompt pill")
  assert.ok(!shell.doc.title.includes(glassMarks.listens), "kiosk listens glass mark drops when talk ends")
  assert.equal(speakerBtn.getAttribute("aria-pressed"), "true", "speaker stays OFF after silencing (single state, no second switch)")

  // Next double-press turns speaker ON again; Stop clears talk while speaker stays ON
  // without opening an idle read_aloud stream that would block the kernel's next double-press.
  await emitLock({ ...lock, talk: { state: "listening", agent: "Sol", words: "", levels: [20, 40] } })
  assert.equal(speakerBtn.getAttribute("aria-pressed"), "false", "next voice question turns speaker button back ON")
  await shell.click("[data-action='unlocked-talk-stop']")
  assert.deepEqual(asked.at(-1), { op: "lock", action: "talk", on: false })
  await emitLock({ ...lock, talk: undefined })
  assert.equal(promptBar.getAttribute("data-unlocked-talk"), null)
  assert.equal(speakerBtn.getAttribute("aria-pressed"), "false", "Stop keeps speaker ON")
  assert.equal(shell.kernel.voiceConversations.filter(c => c.op === "read_aloud").length, 0, "no idle read_aloud opened after double-press so subsequent double-presses stay unblocked")

  // Once spoken ("answered"), the page automatically clears talk state so it goes away by itself.
  await emitLock({ ...lock, talk: { state: "answered", agent: "Sol", words: "What is the weather?", answer: "It is clear and cold." } })
  assert.deepEqual(asked.at(-1), { op: "lock", action: "talk", on: false }, "answered state clears itself automatically")
  assert.equal(promptBar.getAttribute("data-unlocked-talk"), null, "answered state shows no lingering bar or card")

  // Problem states (e.g. no_microphone) surface in the prompt banner with plain wording.
  await emitLock({ ...lock, talk: { state: "no_microphone", agent: "Sol", words: "" } })
  assert.match(promptBar.textContent ?? "", /The microphone gives no sound\. Check that it is not muted\./)
})

test("tracker #1465: double-press defers idle read_aloud until a typed prompt is sent so subsequent double-presses stay unblocked", async t => {
  const voicePlayer = { async play() {}, stop() {}, unlock() {}, async close() {} }
  const shell = await mount(t, { compact: true, localKernelId: id("k1"), url: "http://127.0.0.1:44123/terminal?local_ui=1&kiosk=1&top_inset=32", voicePlayer })
  shell.kernel.voice.configured = true
  let lock: Record<string, unknown> = { ...locked, locked: false, chariox_locked: false, talk_while_locked: false }
  const send = shell.kernel.send.bind(shell.kernel)
  shell.kernel.send = async function<T>(request: Parameters<typeof send>[0]): Promise<T> {
    const command = (request as { Device?: { command?: Record<string, unknown> } }).Device?.command
    if (command?.op !== "lock") return send<T>(request)
    if (command.action === "talk" && command.on === false) lock = { ...lock, talk: undefined }
    return { Device: { result: { op: "lock", lock } } } as T
  }
  const emitLock = async (next: Record<string, unknown>) => {
    lock = next
    await act(async () => {
      shell.kernel.emit({
        event: "kernel_resource_changed", resource: "device_area", params: { area: "lock" }, revision: JSON.stringify(lock),
        body: { snapshot: { data: { result: { op: "lock", lock } } } },
      } as never)
    })
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
  }

  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1065 }))
  await shell.openRoom()
  await shell.kernel.pushResources()
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })

  const promptBar = shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
  const speakerBtn = promptBar.querySelector<HTMLButtonElement>("[data-action='toggle-mute']")!
  assert.equal(speakerBtn.getAttribute("aria-pressed"), "true", "speaker starts OFF")

  // Double-press runs and finishes while a Room is focused: speaker turns ON, but NO idle read_aloud opens on the kernel.
  await emitLock({ ...lock, talk: { state: "listening", agent: "Sol", words: "", levels: [20, 40] } })
  assert.equal(speakerBtn.getAttribute("aria-pressed"), "false", "double-press turns speaker ON")
  await emitLock({ ...lock, talk: { state: "answered", agent: "Sol", words: "Hello", answer: "Hi." } })
  await emitLock({ ...lock, talk: undefined })
  assert.equal(speakerBtn.getAttribute("aria-pressed"), "false", "speaker stays ON after double-press ends")
  assert.equal(
    shell.kernel.voiceConversations.filter(c => c.op === "read_aloud").length,
    0,
    "no idle read_aloud opened after double-press so the kernel's next double-press stays unblocked",
  )

  // Sending a typed prompt while speaker is ON releases the defer and opens read_aloud immediately.
  const area = promptBar.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  const setVal = Object.getOwnPropertyDescriptor(shell.doc.defaultView!.HTMLTextAreaElement.prototype, "value")!.set!
  await act(async () => {
    setVal.call(area, "Read this typed reply aloud")
    area.dispatchEvent(new shell.doc.defaultView!.Event("input", { bubbles: true }))
    area.dispatchEvent(new shell.doc.defaultView!.Event("change", { bubbles: true }))
  })
  await shell.click(".send-button")
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 80)) })
  assert.equal(
    shell.kernel.voiceConversations.filter(c => c.op === "read_aloud").length,
    1,
    "typed prompt while speaker is ON opens read_aloud so the typed answer speaks aloud",
  )
})

test("Row 2501: unlocked Nothing heard. banner in Prompt bar clears on next press, touch, key, iframe interaction, or window change without swallowing it", async t => {
  const shell = await mount(t, { compact: true, localKernelId: id("k1"), url: "http://127.0.0.1:44123/terminal?local_ui=1&kiosk=1&top_inset=28" })
  const asked: Record<string, unknown>[] = []
  let lock: Record<string, unknown> = { ...locked, locked: false, chariox_locked: false, talk_while_locked: false }
  const send = shell.kernel.send.bind(shell.kernel)
  shell.kernel.send = async function<T>(request: Parameters<typeof send>[0]): Promise<T> {
    const command = (request as { Device?: { command?: Record<string, unknown> } }).Device?.command
    if (command?.op !== "lock") return send<T>(request)
    asked.push(command)
    return { Device: { result: { op: "lock", lock } } } as T
  }
  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1094 }))
  const emitLock = async (next: Record<string, unknown>) => {
    lock = next
    await act(async () => {
      shell.kernel.emit({
        event: "kernel_resource_changed",
        resource: "device_area",
        params: { area: "lock" },
        revision: JSON.stringify(next),
        body: { snapshot: { data: { result: { op: "lock", lock: next } } } },
      } as never)
    })
  }
  const talkStops = () => asked.filter(c => c.action === "talk" && c.on === false).length
  const bannerText = () => shell.doc.querySelector("[data-prompt-bar] .dictation-error-text")?.textContent ?? null
  const win = shell.doc.defaultView!

  // Non-nothing_heard problem states (e.g. no_microphone) stay visible on unrelated pointerdown and embedded iframe activity.
  await emitLock({ ...lock, talk: { state: "no_microphone", agent: "Sol", words: "" } })
  assert.equal(bannerText(), "The microphone gives no sound. Check that it is not muted.")
  await act(async () => { shell.doc.body.dispatchEvent(new win.Event("pointerdown", { bubbles: true })) })
  await act(async () => { notifyEmbeddedUserActivity(shell.doc) })
  assert.equal(talkStops(), 0, "no_microphone banner must not auto-dismiss on unrelated pointerdown or embedded activity")
  assert.equal(bannerText(), "The microphone gives no sound. Check that it is not muted.")

  // When nobody spoke, "Nothing heard." clears on the next press (pointerdown + click deduplicated to one talk:false).
  await emitLock({ ...lock, talk: { state: "nothing_heard", agent: "Sol", words: "" } })
  assert.equal(bannerText(), "Nothing heard.")
  await act(async () => {
    shell.doc.body.dispatchEvent(new win.Event("pointerdown", { bubbles: true }))
    shell.doc.body.dispatchEvent(new win.MouseEvent("click", { bubbles: true }))
  })
  assert.equal(talkStops(), 1, "pointerdown + click from one press must clear Nothing heard. exactly once")
  assert.equal(bannerText(), null, "Nothing heard. banner must disappear immediately on the press")
  await emitLock({ ...lock, talk: undefined })

  // Any touch that opens something else (e.g. a dock app) clears Nothing heard. AND still opens the tapped item.
  await emitLock({ ...lock, talk: { state: "nothing_heard", agent: "Sol", words: "" } })
  assert.equal(bannerText(), "Nothing heard.")
  const dockTarget = shell.doc.querySelector<HTMLElement>("[data-dock-item='browser'], [data-dock-item='files'], [data-dock-item='settings']")
  assert.equal(Boolean(dockTarget), true, "dock target must exist")
  let clickedTarget = false
  dockTarget!.addEventListener("click", () => { clickedTarget = true }, { once: true })
  await shell.click("[data-dock-item='browser'], [data-dock-item='files'], [data-dock-item='settings']")
  assert.equal(talkStops(), 2, "touching another control must clear Nothing heard.")
  assert.equal(clickedTarget, true, "clearing Nothing heard. must not swallow the touch that opens something else")
  assert.equal(bannerText(), null, "Nothing heard. disappears immediately")
  await emitLock({ ...lock, talk: undefined })

  // A keydown also clears Nothing heard.
  await emitLock({ ...lock, talk: { state: "nothing_heard", agent: "Sol", words: "" } })
  assert.equal(bannerText(), "Nothing heard.")
  await act(async () => { shell.doc.body.dispatchEvent(new win.KeyboardEvent("keydown", { key: "a", bubbles: true })) })
  assert.equal(talkStops(), 3, "keydown must clear Nothing heard.")
  assert.equal(bannerText(), null)
  await emitLock({ ...lock, talk: undefined })

  // Touch/key inside a same-origin embedded iframe clears Nothing heard.
  const frame = shell.doc.createElement("iframe")
  shell.doc.body.append(frame)
  const innerDoc = frame.contentDocument!
  assert.equal(Boolean(innerDoc), true, "test iframe must expose contentDocument")
  await emitLock({ ...lock, talk: { state: "nothing_heard", agent: "Sol", words: "" } })
  assert.equal(bannerText(), "Nothing heard.")
  await act(async () => {
    innerDoc.body.dispatchEvent(new innerDoc.defaultView!.Event("pointerdown", { bubbles: true }))
  })
  assert.equal(talkStops(), 4, "pointerdown inside same-origin iframe must clear Nothing heard.")
  assert.equal(bannerText(), null)
  await emitLock({ ...lock, talk: undefined })

  // Window blur into an opaque iframe clears Nothing heard., while unrelated blur does not.
  await emitLock({ ...lock, talk: { state: "nothing_heard", agent: "Sol", words: "" } })
  assert.equal(bannerText(), "Nothing heard.")
  await act(async () => { win.dispatchEvent(new win.Event("blur")) })
  assert.equal(talkStops(), 4, "window blur without an active iframe must not dismiss Nothing heard.")
  assert.equal(bannerText(), "Nothing heard.")
  await act(async () => {
    frame.focus()
    win.dispatchEvent(new win.Event("blur"))
  })
  assert.equal(talkStops(), 5, "window blur into an iframe must clear Nothing heard.")
  assert.equal(bannerText(), null)
  frame.remove()
  await emitLock({ ...lock, talk: undefined })

  // Programmatic window change (e.g. from AppChromeBridge, notification, or deep link) clears Nothing heard.
  await emitLock({ ...lock, talk: { state: "nothing_heard", agent: "Sol", words: "" } })
  assert.equal(bannerText(), "Nothing heard.")
  await shell.openRoom()
  assert.equal(talkStops(), 6, "changing the active shell window must clear Nothing heard.")
  assert.equal(bannerText(), null)
  await emitLock({ ...lock, talk: undefined })

  // Embedded App/Browser iframe user activity clears Nothing heard. immediately.
  await emitLock({ ...lock, talk: { state: "nothing_heard", agent: "Sol", words: "" } })
  assert.equal(bannerText(), "Nothing heard.")
  await act(async () => { notifyEmbeddedUserActivity(shell.doc) })
  assert.equal(talkStops(), 7, "embedded App/Browser activity must clear Nothing heard.")
  assert.equal(bannerText(), null)
})

test("row 2557 / 2562: on a phone, listening hint names Power or tap when done, and tapping mic finishes instead of swiping", async t => {
  const shell = await mount(t, { compact: true, localKernelId: id("k1"), url: "http://127.0.0.1:44123/terminal?local_ui=1&kiosk=1&top_inset=28" })
  const asked: unknown[] = []
  let shown: Record<string, unknown> | undefined
  const send = shell.kernel.send.bind(shell.kernel)
  shell.kernel.send = async function<T>(request: Parameters<typeof send>[0]): Promise<T> {
    const command = (request as { Device?: { command?: { op?: string; action?: string } } }).Device?.command
    if (command?.op !== "lock" || command.action !== "talk") return send<T>(request)
    asked.push(command)
    return { Device: { result: { op: "lock", lock: { ...locked, talk: shown } } } } as T
  }
  const says = async (lock: Record<string, unknown>) => {
    await act(async () => {
      shell.kernel.emit({
        event: "kernel_resource_changed",
        resource: "device_area",
        params: { area: "lock" },
        revision: JSON.stringify(lock),
        body: { snapshot: { data: { result: { op: "lock", lock } } } },
      } as never)
    })
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
  }
  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1065 }))
  await shell.openRoom()
  await shell.kernel.pushResources()
  await says(locked)
  for (let i = 0; i < 40 && !shell.doc.querySelector("[data-device-lock-screen]"); i++) await says(locked)
  await says({ ...locked, talk: shown = { state: "listening", words: "", agent: "Sol" } })

  assert.equal(
    shell.doc.querySelector(".device-lock-talk-hint")?.textContent,
    "Press the power button or tap when done.",
  )
  assert.equal(
    shell.doc.querySelector("[data-action='lock-talk-stop']")?.getAttribute("aria-label"),
    "Done speaking",
  )
  await shell.click("[data-action='lock-talk-stop']")
  assert.deepEqual(asked, [{ op: "lock", action: "talk", on: false }])
  assert.equal(shell.doc.querySelector(".device-lock-talk-status")?.textContent, "Understanding…")
})

test("row 2562: unlocked Talk listening shows Done speaking and moves status to Understanding… on tap", async t => {
  const shell = await mount(t, { compact: true, localKernelId: id("k1"), url: "http://127.0.0.1:44123/terminal?local_ui=1&kiosk=1&top_inset=28" })
  const unlocked = { ...locked, locked: false, chariox_locked: false, talk_while_locked: false }
  const asked: unknown[] = []
  const send = shell.kernel.send.bind(shell.kernel)
  shell.kernel.send = async function<T>(request: Parameters<typeof send>[0]): Promise<T> {
    const command = (request as { Device?: { command?: { op?: string; action?: string } } }).Device?.command
    if (command?.op !== "lock" || command.action !== "talk") return send<T>(request)
    asked.push(command)
    return { Device: { result: { op: "lock", lock: { ...unlocked, talk: { state: "understanding", words: "", agent: "Sol" } } } } } as T
  }
  const emitLock = async (lock: Record<string, unknown>) => {
    await act(async () => {
      shell.kernel.emit({
        event: "kernel_resource_changed",
        resource: "device_area",
        params: { area: "lock" },
        revision: JSON.stringify(lock),
        body: { snapshot: { data: { result: { op: "lock", lock } } } },
      } as never)
    })
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
  }
  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1065 }))
  await shell.openRoom()
  await shell.kernel.pushResources()
  await emitLock({ ...unlocked, talk: { state: "listening", agent: "Sol", words: "", levels: [20, 40] } })

  assert.equal(
    shell.doc.querySelector("[data-action='unlocked-talk-stop']")?.getAttribute("aria-label"),
    "Done speaking",
    "unlocked listening button says Done speaking (matching lock screen)",
  )
  await shell.click("[data-action='unlocked-talk-stop']")
  assert.deepEqual(asked, [{ op: "lock", action: "talk", on: false }])
  assert.equal(
    shell.doc.querySelector("[data-unlocked-talk-status]")?.textContent,
    "Understanding…",
    "tapping Done speaking while listening moves status to Understanding…",
  )
})

test("row 2562: lock screen listening hint says Power or tap when done, never cancel", async t => {
  const shell = await mount(t, { compact: true, localKernelId: id("k1"), url: "http://127.0.0.1:44123/terminal?local_ui=1&kiosk=1&top_inset=28" })
  const says = async (lock: Record<string, unknown>) => {
    await act(async () => {
      shell.kernel.emit({
        event: "kernel_resource_changed",
        resource: "device_area",
        params: { area: "lock" },
        revision: JSON.stringify(lock),
        body: { snapshot: { data: { result: { op: "lock", lock } } } },
      } as never)
    })
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
  }
  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1065 }))
  await shell.openRoom()
  await shell.kernel.pushResources()
  await says(locked)
  for (let i = 0; i < 40 && !shell.doc.querySelector("[data-device-lock-screen]"); i++) await says(locked)
  await says({ ...locked, talk: { state: "listening", words: "Check my calendar today.", agent: "Sol", levels: [20, 40] } })
  assert.equal(
    shell.doc.querySelector(".device-lock-talk-hint")?.textContent,
    "Press the power button or tap when done.",
    "lock screen listening hint on phone must say Power finishes, not cancels",
  )
  await says({ ...locked, talk: { state: "answering", words: "Check my calendar today.", agent: "Sol", answer: "You have one meeting." } })
  assert.equal(
    shell.doc.querySelector(".device-lock-talk-hint")?.textContent,
    "Press the power button or tap to stop.",
  )
})

test("row 3150: unlocked prompt bar keeps understood words in sight while listening", async t => {
  const shell = await mount(t, { compact: true, localKernelId: id("k1"), url: "http://127.0.0.1:44123/terminal?local_ui=1&kiosk=1&top_inset=28" })
  const unlocked = { ...locked, locked: false, chariox_locked: false, talk_while_locked: false }
  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1065 }))
  await shell.openRoom()
  await shell.kernel.pushResources()
  await act(async () => {
    shell.kernel.emit({
      event: "kernel_resource_changed",
      resource: "device_area",
      params: { area: "lock" },
      revision: "r3150-words",
      body: {
        snapshot: {
          data: {
            result: {
              op: "lock",
              lock: {
                ...unlocked,
                talk: { state: "listening", agent: "Sol", words: "Check my calendar today.", levels: [20, 40] },
              },
            },
          },
        },
      },
    } as never)
  })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
  assert.equal(
    shell.doc.querySelector("[data-unlocked-talk-words]")?.textContent,
    "Check my calendar today.",
    "unlocked Prompt bar must keep understood words visibly in sight while listening",
  )
})

test("row 2942: locked Power and Hey phone keep the agent name while offline, on an older machine and on retry", async t => {
  const phone = await lockedPhone(t)
  for (const [state, expected] of [
    ["remote_unreachable", "I can’t reach this agent’s machine."],
    ["remote_older", "Update this agent’s machine to talk to it from the phone."],
    ["delivery_uncertain", "I can’t tell whether the message arrived."],
    ["listening", "Listening"],
    ["answered", "Answer"],
  ] as const) {
    await phone.hears(state, "", [], state === "answered" ? "Hello" : "")
    assert.equal(phone.text(".device-lock-talk-agent"), "Sol")
    assert.equal(phone.text(".device-lock-talk-status"), expected)
  }
})

test("row 2942: a remote assistant stays the lock target on close and page reload, even with matching local IDs", async t => {
  const { first, second, url } = phoneAssistants()
  const phone = new FakeKernel(id("phone")), laptop = new FakeKernel(id("desk"))
  phone.assistants = [first]
  laptop.assistants = [{ ...second, thread: first.thread }]
  const target = { ...first.thread, kernel_id: "desk", name: "Work" }
  const writes: unknown[] = []
  let focus: unknown
  const send = phone.send.bind(phone)
  const snapshot = () => ({ ...locked, locked: false, chariox_locked: false, talk_while_locked: true, talk_to: focus })
  phone.send = async function<T>(request: Parameters<typeof send>[0]): Promise<T> {
    const cmd = (request as { Device?: { command?: { op: string; action: string; agent?: unknown } } }).Device?.command
    if (cmd?.op !== "lock") return send<T>(request)
    if (cmd.action === "talk_to") writes.push(focus = cmd.agent)
    return { Device: { result: { op: "lock", lock: snapshot() } } } as T
  }
  for (const reload of [false, true]) {
    const shell = await mount(t, {
      compact: true, url, localKernelId: id("phone"), kernels: [phone, laptop],
      entries: [
        { kernelId: id("phone"), displayName: "phone", issuer: "cloud", presence: "online" },
        { kernelId: id("desk"), displayName: "desk", issuer: "cloud", presence: "online" },
      ],
    })
    await act(async () => laptop.setStatus({ state: "ready", protocol: 1124 }))
    await act(async () => phone.setStatus({ state: "ready", protocol: 1124 }))
    await act(async () => phone.emit({
      event: "kernel_resource_changed", resource: "device_area", params: { area: "lock" }, revision: "remote-" + reload,
      body: { snapshot: { data: { result: { op: "lock", lock: snapshot() } } } },
    } as never))
    const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 90)) })
    await settle()
    if (!reload) {
      await shell.click("[data-dock-start]")
      await settle()
      const work = [...shell.doc.querySelectorAll("button")].find(b => b.textContent?.includes("Work"))
      assert.ok(work)
      await act(async () => { work.click() })
      await settle()
      assert.deepEqual(focus, target)
      await shell.click("[aria-label='Close assistant']")
      await settle()
      writes.length = 0
    }
    assert.equal(shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!.placeholder, "Ask Work…")
    assert.deepEqual(focus, target)
    assert.deepEqual(writes, [])
    await shell.dispose()
  }
})

test("row 2942: a remote default follows a new mark after reload without becoming explicit focus", async t => {
  const { first, second, url } = phoneAssistants()
  const phone = new FakeKernel(id("phone")), desk = new FakeKernel(id("desk"))
  phone.assistants = [second]
  desk.assistants = [first]
  let target: unknown
  const send = phone.send.bind(phone)
  const snapshot = () => ({ ...locked, locked: false, chariox_locked: false, talk_while_locked: true, talk_to: target })
  phone.send = async function<T>(request: Parameters<typeof send>[0]): Promise<T> {
    const cmd = (request as { Device?: { command?: { op: string; action: string; agent?: unknown } } }).Device?.command
    if (cmd?.op !== "lock") return send<T>(request)
    if (cmd.action === "talk_to") target = cmd.agent
    return { Device: { result: { op: "lock", lock: snapshot() } } } as T
  }
  for (const reload of [false, true]) {
    const shell = await mount(t, {
      compact: true, url, localKernelId: id("phone"), kernels: [phone, desk],
      entries: [
        { kernelId: id("phone"), displayName: "phone", issuer: "cloud", presence: "online" },
        { kernelId: id("desk"), displayName: "desk", issuer: "cloud", presence: "online" },
      ],
    })
    await act(async () => desk.setStatus({ state: "ready", protocol: 1124 }))
    await act(async () => phone.setStatus({ state: "ready", protocol: 1124 }))
    await act(async () => phone.emit({
      event: "kernel_resource_changed", resource: "device_area", params: { area: "lock" }, revision: "default-" + reload,
      body: { snapshot: { data: { result: { op: "lock", lock: snapshot() } } } },
    } as never))
    const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 90)) })
    await settle()
    const bar = () => shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!.placeholder
    assert.equal(bar(), "Ask Assistant…")
    assert.deepEqual(target, { ...first.thread, kernel_id: "desk", name: "Assistant", follows_default: true })
    if (reload) {
      phone.assistants = [{ ...second, is_default: true, default_since_ms: 5000 }]
      await act(async () => { phone.emit({ event: "room_list_rows_changed" }) })
      await settle()
      assert.equal(bar(), "Ask Work…")
      assert.equal(target, undefined)
    }
    await shell.dispose()
  }
})

test("row 2942: an offline default yields to a newly marked local assistant", async t => {
  const { first, second, url } = phoneAssistants()
  const phone = new FakeKernel(id("phone")), desk = new FakeKernel(id("desk"))
  phone.assistants = [second]
  desk.assistants = [first]
  const saved = { ...first.thread, kernel_id: "desk", name: "Assistant", follows_default: true }
  let target: unknown = saved
  const send = phone.send.bind(phone)
  const snapshot = () => ({ ...locked, locked: false, chariox_locked: false, talk_while_locked: true, talk_to: target })
  phone.send = async function<T>(request: Parameters<typeof send>[0]): Promise<T> {
    const cmd = (request as { Device?: { command?: { op: string; action: string; agent?: unknown } } }).Device?.command
    if (cmd?.op !== "lock") return send<T>(request)
    if (cmd.action === "talk_to") target = cmd.agent
    return { Device: { result: { op: "lock", lock: snapshot() } } } as T
  }
  const shell = await mount(t, {
    compact: true, url, localKernelId: id("phone"), kernels: [phone, desk],
    entries: [
      { kernelId: id("phone"), displayName: "phone", issuer: "cloud", presence: "online" },
      { kernelId: id("desk"), displayName: "desk", issuer: "cloud", presence: "offline" },
    ],
  })
  await act(async () => desk.setStatus({ state: "connecting" }))
  await act(async () => phone.setStatus({ state: "ready", protocol: 1124 }))
  await act(async () => phone.emit({
    event: "kernel_resource_changed", resource: "device_area", params: { area: "lock" }, revision: "offline-default",
    body: { snapshot: { data: { result: { op: "lock", lock: snapshot() } } } },
  } as never))
  const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 90)) })
  await settle()
  const bar = () => shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!.placeholder
  assert.deepEqual(target, saved)
  phone.assistants = [{ ...second, is_default: true, default_since_ms: 0 }]
  await act(async () => { phone.emit({ event: "room_list_rows_changed" }) })
  await settle()
  assert.deepEqual(target, saved)
  phone.assistants = [{ ...second, is_default: true, default_since_ms: 5000 }]
  await act(async () => { phone.emit({ event: "room_list_rows_changed" }) })
  await settle()
  assert.equal(bar(), "Ask Work…")
  assert.equal(target, undefined)
  await shell.dispose()
})

test("open listening after double press says what ends it on phone and non-phone, without jump, and hides on thinking/answering", async t => {
  const { url } = phoneAssistants()
  for (const [label, mountUrl, expectedHint] of [
    ["phone (kiosk)", url, "Press the power button or tap when done."],
    ["non-phone", "http://127.0.0.1:44123/terminal?local_ui=1", "Tap when done."],
  ] as const) {
    const shell = await mount(t, { compact: true, url: mountUrl })
    let lock: Record<string, unknown> = { ...locked, locked: false, chariox_locked: false, talk_while_locked: true }
    const emitLock = async (next: Record<string, unknown>) => {
      lock = next
      await act(async () => {
        shell.kernel.emit({
          event: "kernel_resource_changed", resource: "device_area", params: { area: "lock" }, revision: JSON.stringify(lock),
          body: { snapshot: { data: { result: { op: "lock", lock } } } },
        } as never)
      })
      await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
    }
    await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1125 }))
    await shell.openRoom()
    await shell.kernel.pushResources()
    await emitLock(lock)

    // Before listening: no hint.
    assert.equal(shell.doc.querySelector("[data-unlocked-talk-hint]"), null, `${label}: no hint before listening`)

    // First picture of listening: hint is already present using existing .prompt-bar-note (no delay / no jump).
    await emitLock({ ...lock, talk: { state: "listening", agent: "Sol", words: "", levels: [30, 50] } })
    const hint = shell.doc.querySelector("[data-unlocked-talk-hint]")
    assert.ok(hint, `${label}: hint must render on the first frame of listening`)
    assert.equal(hint.className, "prompt-bar-note", `${label}: must reuse existing .prompt-bar-note`)
    assert.equal(hint.textContent, expectedHint, `${label}: exact ending hint`)

    // Partial words arriving while still listening keep the same hint in place.
    await emitLock({ ...lock, talk: { state: "listening", agent: "Sol", words: "What time", levels: [45, 65] } })
    assert.equal(shell.doc.querySelector("[data-unlocked-talk-hint]")?.textContent, expectedHint, `${label}: hint stays while listening`)

    // Listening ends -> hint disappears on understanding, thinking, answering.
    for (const nextState of ["understanding", "thinking", "answering"] as const) {
      await emitLock({ ...lock, talk: { state: nextState, agent: "Sol", words: "What time is it?" } })
      assert.equal(shell.doc.querySelector("[data-unlocked-talk-hint]"), null, `${label}: hint must disappear in ${nextState}`)
    }

    await shell.dispose()
  }
})

test("Hey phone (auto_ends: true) never claims a press is needed while locked or open, and tap still stops it", async t => {
  const { url } = phoneAssistants()
  const shell = await mount(t, { compact: true, url })
  const asked: Array<{ op?: string; action?: string; on?: boolean }> = []
  let lock: Record<string, unknown> = { ...locked, talk_while_locked: true, hey_phone_while_locked: true }
  const send = shell.kernel.send.bind(shell.kernel)
  shell.kernel.send = async function<T>(request: Parameters<typeof send>[0]): Promise<T> {
    const command = (request as { Device?: { command?: { op?: string; action?: string; on?: boolean } } }).Device?.command
    if (command?.op !== "lock") return send<T>(request)
    asked.push(command)
    return { Device: { result: { op: "lock", lock } } } as T
  }
  const emitLock = async (next: Record<string, unknown>) => {
    lock = next
    await act(async () => {
      shell.kernel.emit({
        event: "kernel_resource_changed", resource: "device_area", params: { area: "lock" }, revision: JSON.stringify(lock),
        body: { snapshot: { data: { result: { op: "lock", lock } } } },
      } as never)
    })
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
  }
  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1125 }))
  await shell.openRoom()
  await shell.kernel.pushResources()
  await emitLock(lock)

  // Locked double press (auto_ends false/absent) on phone: shows exact power-button sentence.
  await emitLock({ ...lock, talk: { state: "listening", agent: "Sol", words: "", levels: [35] } })
  assert.equal(shell.doc.querySelector(".device-lock-talk-hint")?.textContent, "Press the power button or tap when done.")

  // Locked "Hey phone" (auto_ends: true): must NOT claim a press is needed, while tapping mic still stops it.
  await emitLock({ ...lock, talk: { state: "listening", agent: "Sol", words: "", levels: [35], auto_ends: true } })
  const lockedHeyHint = shell.doc.querySelector(".device-lock-talk-hint")?.textContent?.trim() ?? ""
  assert.equal(lockedHeyHint.toLowerCase().includes("press"), false, `Hey phone locked must not claim a press is needed (got: ${lockedHeyHint})`)
  assert.equal(lockedHeyHint.toLowerCase().includes("when done"), false, `Hey phone locked must not claim tap when done (got: ${lockedHeyHint})`)
  await shell.click("[data-action='lock-talk-stop']")
  assert.ok(asked.some(c => c.action === "talk" && c.on === false), "tapping mic still stops Hey phone listening")

  // Open screen with auto_ends: true must also never show the press-needed sentence.
  await emitLock({ ...lock, locked: false, chariox_locked: false, talk: { state: "listening", agent: "Sol", words: "", levels: [35], auto_ends: true } })
  assert.equal(shell.doc.querySelector("[data-unlocked-talk-hint]"), null, "auto_ends listening on open screen must not show press-needed hint")

  await shell.dispose()
})
