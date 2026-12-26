// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1409: what the locked phone shows after a double press of its power key.
import "./test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import { sendDeviceLockAction } from "./data/use-lock-enforcement.js"
import { glassMarks } from "./glass-mark.js"
import { FakeKernel, id, mount } from "./shell-test-support.js"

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
  assert.equal(phone.text(".device-lock-talk-hint"), "Tap the microphone to stop.", "this page has no power button")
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

test("a tap on the microphone stops, and Talk again starts, with an answer at once", async t => {
  const phone = await lockedPhone(t)
  await phone.hears("listening")
  await phone.click("[data-action='lock-talk-stop']")
  assert.deepEqual(phone.asked, [{ op: "lock", action: "talk", on: false }])
  assert.equal(phone.text(".device-lock-talk-status"), "Stopping…")
  assert.ok(phone.doc.querySelector("[data-action='lock-talk-stop']:disabled"), "a second tap does it once")
  await phone.says(locked)
  assert.equal(phone.text("[data-lock-talk]"), null)

  for (const state of ["nothing_heard", "no_microphone", "another_voice", "answered", "failed"]) {
    await phone.hears(state)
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

  // Switch away from the Room to an App (Settings/Files/Browser): talk_to must NOT be cleared to empty/default Assistant.
  const talkToCountBeforeApp = talkToCalls().length
  const dockTarget = shell.doc.querySelector<HTMLElement>("[data-dock-item='browser'], [data-dock-item='files'], [data-dock-item='settings']")
  assert.ok(dockTarget, "dock app button must exist to switch away from Room")
  await shell.click("[data-dock-item='browser'], [data-dock-item='files'], [data-dock-item='settings']")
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
  assert.equal(shell.doc.querySelector("[data-unlocked-talk]"), null, "no floating unlocked talk card")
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

test("row 2507: choosing a second assistant on the phone persists in the kernel, survives page/kernel restart on Home bar and Talk, and both show who receives it", async t => {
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

  // Session 1: choose the second assistant ("Work") and return to Home.
  let savedTalkTo: { session_id: string; agent_id: string } | undefined
  {
    const shell = await mount(t, {
      compact: true,
      localKernelId: id("k1"),
      url,
      beforeStart: parts => { parts.kernel.assistants = [first, second] },
    })
    const asked: Record<string, unknown>[] = []
    let lock: Record<string, unknown> = { ...locked, locked: false, chariox_locked: false, talk_while_locked: true }
    const send = shell.kernel.send.bind(shell.kernel)
    shell.kernel.send = async function<T>(request: Parameters<typeof send>[0]): Promise<T> {
      const command = (request as { Device?: { command?: Record<string, unknown> } }).Device?.command
      if (command?.op === "lock" && command.action === "talk_to") {
        asked.push(command)
        savedTalkTo = command.agent as { session_id: string; agent_id: string } | undefined
        lock = { ...lock, ...(savedTalkTo ? { talk_to: savedTalkTo } : {}) }
        if (!savedTalkTo) delete lock.talk_to
        return { Device: { result: { op: "lock", lock } } } as T
      }
      return send<T>(request)
    }
    const pushLock = async () => {
      await act(async () => {
        shell.kernel.emit({
          event: "kernel_resource_changed", resource: "device_area", params: { area: "lock" }, revision: JSON.stringify(lock),
          body: { snapshot: { data: { result: { op: "lock", lock } } } },
        } as never)
      })
      await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
    }
    await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1101 }))
    await shell.kernel.pushResources()
    await pushLock()

    // Open Start / Agents panel and choose the second assistant ("Work").
    await shell.click("[data-dock-start]")
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
    const workBtn = [...shell.doc.querySelectorAll<HTMLButtonElement>("button")].find(b => b.textContent?.includes("Work"))
    assert.ok(workBtn, "Agents panel lists the second assistant Work")
    await act(async () => { workBtn.click() })
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
    await pushLock()

    // Close the floating assistant window back to the Home screen.
    const closeAssistant = shell.doc.querySelector<HTMLButtonElement>("[aria-label='Close assistant']")
    if (closeAssistant) {
      await act(async () => { closeAssistant.click() })
      await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
      await pushLock()
    }

    assert.deepEqual(savedTalkTo, { session_id: second.thread.session_id, agent_id: second.thread.agent_id }, "kernel keeps Work as talk_to on Home screen")
    const input = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
    assert.equal(input.placeholder, "Ask Work…", "Home bar shows whom you talk to")
    const talkBtn = shell.doc.querySelector<HTMLButtonElement>("[data-action='toggle-voice-conversation']")!
    assert.match(talkBtn.getAttribute("aria-label") ?? "", /Work/, "Talk button names who receives it")
  }

  // Session 2: fresh page after kernel + page restart; kernel reports saved talk_to = Work.
  {
    const shell = await mount(t, {
      compact: true,
      localKernelId: id("k1"),
      url,
      beforeStart: parts => { parts.kernel.assistants = [first, second] },
    })
    const asked: Record<string, unknown>[] = []
    let lock: Record<string, unknown> = {
      ...locked,
      locked: false,
      chariox_locked: false,
      talk_while_locked: true,
      talk_to: savedTalkTo,
    }
    const send = shell.kernel.send.bind(shell.kernel)
    shell.kernel.send = async function<T>(request: Parameters<typeof send>[0]): Promise<T> {
      const command = (request as { Device?: { command?: Record<string, unknown> } }).Device?.command
      if (command?.op === "lock" && command.action === "talk_to") {
        asked.push(command)
        savedTalkTo = command.agent as { session_id: string; agent_id: string } | undefined
        lock = { ...lock, ...(savedTalkTo ? { talk_to: savedTalkTo } : {}) }
        if (!savedTalkTo) delete lock.talk_to
        queueMicrotask(() => {
          shell.kernel.emit({
            event: "kernel_resource_changed", resource: "device_area", params: { area: "lock" }, revision: JSON.stringify(lock),
            body: { snapshot: { data: { result: { op: "lock", lock } } } },
          } as never)
        })
        return { Device: { result: { op: "lock", lock } } } as T
      }
      return send<T>(request)
    }
    const pushLock = async () => {
      await act(async () => {
        shell.kernel.emit({
          event: "kernel_resource_changed", resource: "device_area", params: { area: "lock" }, revision: JSON.stringify(lock),
          body: { snapshot: { data: { result: { op: "lock", lock } } } },
        } as never)
      })
      await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
    }
    await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1101 }))
    await shell.kernel.pushResources()
    await pushLock()

    // Reloaded page must NEVER clear the kernel's saved talk_to back to default/None.
    assert.equal(asked.some(cmd => !cmd.agent), false, "reloaded page must not clobber kernel talk_to with None")
    const input = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
    assert.equal(input.placeholder, "Ask Work…", "after restart, Home bar still targets Work")
    // Focusing and typing keeps Work visible in the bar even after the placeholder disappears.
    await act(async () => { input.focus() })
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })
    assert.match(shell.doc.querySelector("[data-prompt-recipient]")?.textContent ?? "", /Work/, "expanded bar keeps showing whom you talk to")

    // Clicking Talk targets Work (not default Assistant) and shows Work on the voice pill.
    const talkBtn = shell.doc.querySelector<HTMLButtonElement>("[data-action='toggle-voice-conversation']")!
    assert.match(talkBtn.getAttribute("aria-label") ?? "", /Work/, "after restart, Talk button still names Work")
    await act(async () => { talkBtn.click() })
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
    const startCmd = shell.kernel.voiceConversations.find(cmd => cmd.op === "start") as { op: string; target?: { session_id: string; agent_id: string } } | undefined
    assert.deepEqual(startCmd?.target, { session_id: second.thread.session_id, agent_id: second.thread.agent_id }, "Talk starts on Work, not the default Assistant")
    const activeTalkBtn = shell.doc.querySelector<HTMLButtonElement>("[data-action='toggle-voice-conversation']")
    assert.ok(activeTalkBtn?.getAttribute("data-voice-state"), "Talk becomes active on Work")
    assert.equal(activeTalkBtn?.getAttribute("data-voice-target-name"), "Work", "Talk button names Work as the active recipient")
    assert.equal(shell.doc.querySelector("[data-prompt-recipient]")?.textContent, "Work", "Prompt bar keeps showing Work during Talk")
    // End Talk, open a Room, then close that Room and return Home: the chosen assistant (Work) must survive!
    await act(async () => { talkBtn.click() })
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })
    await shell.openRoom()
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
    const moreBtn = shell.doc.querySelector<HTMLButtonElement>(".phone-more-trigger")
    assert.ok(moreBtn, "phone window menu trigger is present")
    await act(async () => { moreBtn.click() })
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })
    const closeRoomBtn = shell.doc.querySelector<HTMLButtonElement>("[data-action='phone-close-window']")
    assert.ok(closeRoomBtn, "Close window menu item is present")
    await act(async () => { closeRoomBtn.click() })
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 80)) })
    const homeInputAfterRoom = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
    assert.equal(homeInputAfterRoom.placeholder, "Ask Work…", "returning Home after visiting a Room keeps Work chosen")
    assert.deepEqual(
      asked[asked.length - 1]?.agent,
      { session_id: second.thread.session_id, agent_id: second.thread.agent_id },
      "returning Home re-syncs Work as kernel talk_to",
    )
  }
})

test("multi-machine reload does not clobber phone talk_to when another machine's assistants load first", async (t) => {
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

  // Release phone's RoomListSnapshot: Work is restored cleanly without ever wiping talk_to.
  releasePhoneSnapshot()
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 80)) })
  const input = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  assert.equal(input.placeholder, "Ask Work…", "phone Home restores Work once phone's own assistants arrive")
  assert.equal(asked.some(cmd => !cmd.agent), false, "still never cleared talk_to")
})
