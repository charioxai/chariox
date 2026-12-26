// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1409: what the locked phone shows after a double press of its power key.
import "./test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import { glassMarks } from "./glass-mark.js"
import { id, mount } from "./shell-test-support.js"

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

test("a tap on the microphone finishes listening, and Talk again starts, with an answer at once", async t => {
  const phone = await lockedPhone(t)
  await phone.hears("listening")
  assert.equal(phone.doc.querySelector("[data-action='lock-talk-stop']")?.getAttribute("aria-label"), "Done speaking")
  await phone.click("[data-action='lock-talk-stop']")
  assert.deepEqual(phone.asked, [{ op: "lock", action: "talk", on: false }])
  assert.equal(phone.text(".device-lock-talk-status"), "Understanding…")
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
  // Even with talk_while_locked unset and nothing focused, no dialog interrupts the person (rule 12).
  await says()
  await says()
  assert.equal(shell.doc.querySelector("[data-talk-question]"), null)
  assert.equal(shell.doc.querySelector("[role='dialog']"), null)
  assert.equal(asked.some(command => command.action === "set_talk_while_locked"), false)
})

test("row 2429: unlocked phone keeps focused agent over an open App, renders compact talk panel without locking, and ignores kiosk Power keydown", async t => {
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

  // Kernel pushes unlocked talk states: compact UnlockedTalkPanel renders without mounting DeviceLockScreen.
  await emitLock({ ...lock, talk: { state: "listening", agent: "Sol", words: "", levels: [35, 60, 45] } })
  assert.equal(shell.doc.querySelector("[data-device-lock-screen]"), null, "phone stays unlocked")
  assert.equal(shell.doc.querySelector("[data-unlocked-talk='listening']") !== null, true)
  assert.equal(shell.doc.querySelector("[data-unlocked-talk-agent]")?.textContent, "Sol")
  assert.equal(shell.doc.querySelector("[data-unlocked-talk-status]")?.textContent, "Listening")
  assert.equal(shell.doc.querySelector("[data-unlocked-talk-hint]"), null, "no standing explanation text in the card")
  assert.ok(shell.doc.querySelector(".unlocked-talk-level .dictation-waveform"), "live waveform shown while listening")

  await emitLock({ ...lock, talk: { state: "answering", agent: "Sol", words: "What is the weather?", answer: "It is clear and cold." } })
  assert.equal(shell.doc.querySelector("[data-unlocked-talk='answering']") !== null, true)
  assert.equal(shell.doc.querySelector("[data-unlocked-talk-words]")?.textContent, "What is the weather?")
  assert.equal(shell.doc.querySelector("[data-unlocked-talk-answer]")?.textContent, "It is clear and cold.")

  // Clicking Stop/Close tells the kernel to stop talking.
  await shell.click("[data-action='unlocked-talk-stop']")
  assert.deepEqual(asked.at(-1), { op: "lock", action: "talk", on: false })
  await emitLock({ ...lock, talk: undefined })
  assert.equal(shell.doc.querySelector("[data-unlocked-talk]"), null, "panel disappears once ended")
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
    if (command?.op !== "lock") return send<T>(request)
    asked.push(command)
    return { Device: { result: { op: "lock", lock } } } as T
  }
  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1102 }))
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

test("row 2557: onPhone listening shows exact mic-done and power-cancel copy", async t => {
  const shell = await mount(t, { compact: true, localKernelId: id("k1"), url: "http://127.0.0.1:44123/terminal?local_ui=1&kiosk=1&top_inset=28" })
  const asked: unknown[] = []
  const send = shell.kernel.send.bind(shell.kernel)
  shell.kernel.send = async function<T>(request: Parameters<typeof send>[0]): Promise<T> {
    const command = (request as { Device?: { command?: { op?: string; action?: string } } }).Device?.command
    if (command?.op !== "lock" || command.action !== "talk") return send<T>(request)
    asked.push(command)
    return { Device: { result: { op: "lock", lock: { ...locked, talk: { state: "understanding", words: "", agent: "Sol" } } } } } as T
  }
  const emit = async (lock: Record<string, unknown>) => {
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
  await emit({ ...locked, talk: { state: "listening", words: "", agent: "Sol" } })
  for (let i = 0; i < 40 && !shell.doc.querySelector("[data-lock-talk='listening']"); i++) {
    await emit({ ...locked, talk: { state: "listening", words: "", agent: "Sol" } })
  }
  assert.equal(
    shell.doc.querySelector(".device-lock-talk-hint")?.textContent,
    "Tap the microphone when done. Press the power button to cancel.",
  )
  await shell.click("[data-action='lock-talk-stop']")
  assert.deepEqual(asked, [{ op: "lock", action: "talk", on: false }])
  assert.equal(shell.doc.querySelector(".device-lock-talk-status")?.textContent, "Understanding…")
})
