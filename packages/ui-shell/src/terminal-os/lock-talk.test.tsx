// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1409: what the locked phone shows after a double press of its power key.
import "./test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import { glassMarks } from "./glass-mark.js"
import { mount } from "./shell-test-support.js"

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
  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1062 }))
  await shell.openRoom()
  await shell.kernel.pushResources()
  await says(locked)
  for (let i = 0; i < 40 && !shell.doc.querySelector("[data-device-lock-screen]"); i++) await says(locked)
  assert.ok(shell.doc.querySelector("[data-lock-cover]"))
  const text = (selector: string) => shell.doc.querySelector(selector)?.textContent ?? null
  const hears = (state: string, words = "", levels?: readonly number[]) => says({ ...locked, talk: shown = { state, words, ...(levels ? { levels } : {}) } })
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
  assert.ok(phone.text(".device-lock-talk-agent"), "the agent's name is on top")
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

  for (const state of ["nothing_heard", "no_microphone", "heard", "failed"]) {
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
  await phone.hears("heard", "What is the weather today?")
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
