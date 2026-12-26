// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1409: what the locked phone shows after a double press of its power key.
import "./test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import { glassMarks } from "./glass-mark.js"
import { notifyEmbeddedUserActivity } from "../embedded-user-activity.js"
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
    ["waits_for_unlock", "Unlock the phone to go on."],
    ["no_agent", "There is nobody to talk to yet. Unlock, then create an Assistant."],
    ["turned_off", "Unlock, then turn on Talk while locked in Settings → Lock screen."],
    ["voice_not_recorded", "Unlock, then record your voice in Settings\u00a0→\u00a0Voice."],
  ] as const) {
    await phone.hears(state)
    assert.equal(phone.text(".device-lock-talk-status"), says)
    assert.equal(phone.doc.querySelector("[data-action='lock-talk-again']"), null, state)
    assert.ok(phone.doc.querySelector("[data-action='lock-swipe-unlock']"), state)
  }
})

test("an unlocked phone asks once whether it may be talked to while locked, and tells which agent is open", async t => {
  const shell = await mount(t, { compact: true, localKernelId: id("k1"), url: "http://127.0.0.1:44123/terminal?local_ui=1&kiosk=1&top_inset=32" })
  const asked: Record<string, unknown>[] = []
  let lock: Record<string, unknown> = { ...locked, locked: false, chariox_locked: false }
  const send = shell.kernel.send.bind(shell.kernel)
  shell.kernel.send = async function<T>(request: Parameters<typeof send>[0]): Promise<T> {
    const command = (request as { Device?: { command?: Record<string, unknown> } }).Device?.command
    if (command?.op !== "lock" || !["talk_to", "set_talk_while_locked"].includes(String(command.action))) return send<T>(request)
    asked.push(command)
    if (command.action === "set_talk_while_locked") lock = { ...lock, talk_while_locked: command.on }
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
  const question = () => shell.doc.querySelector("[data-talk-question]")
  const field = shell.doc.createElement("input")
  shell.doc.body.append(field)
  field.focus()
  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1065 }))
  await shell.openRoom()
  field.focus()
  await shell.kernel.pushResources()
  for (let i = 0; i < 40 && asked.length === 0; i++) await says()
  assert.equal(asked[0]?.action, "talk_to")
  assert.ok((asked[0]?.agent as { agent_id?: string } | undefined)?.agent_id, "the agent of the open Room")
  assert.equal(question(), null, "not while the person types")

  await act(async () => { field.blur(); await new Promise(resolve => setTimeout(resolve, 30)) })
  for (let i = 0; i < 40 && !question(); i++) await says()
  assert.match(question()?.textContent ?? "", /Someone who imitates your voice, or plays a recording of it, can use your Apps/)
  await shell.click("[data-action='talk-while-locked-on']")
  await says()
  assert.deepEqual(asked.at(-1), { op: "lock", action: "set_talk_while_locked", on: true })
  assert.equal(question(), null, "it is answered")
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

test("Row 2501: unlocked Nothing heard. clears on the next press or touch opening something else, without blocking it", async t => {
  const shell = await mount(t, { compact: true, localKernelId: id("k1"), url: "http://127.0.0.1:44123/terminal?local_ui=1&kiosk=1&top_inset=28" })
  const asked: Record<string, unknown>[] = []
  const lock: Record<string, unknown> = { ...locked, locked: false, chariox_locked: false }
  const send = shell.kernel.send.bind(shell.kernel)
  shell.kernel.send = async function<T>(request: Parameters<typeof send>[0]): Promise<T> {
    const command = (request as { Device?: { command?: Record<string, unknown> } }).Device?.command
    if (command?.op !== "lock") return send<T>(request)
    asked.push(command)
    return { Device: { result: { op: "lock", lock } } } as T
  }
  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1094 }))
  const emitLock = async (next: Record<string, unknown>) => {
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

  // Non-nothing_heard states (e.g. answered) stay visible when the user presses elsewhere to scroll/read.
  const win = shell.doc.defaultView!
  await emitLock({ ...lock, talk: { state: "answered", agent: "Sol", words: "Time?", answer: "Noon." } })
  assert.equal(Boolean(shell.doc.querySelector("[data-unlocked-talk='answered']")), true)
  await act(async () => { shell.doc.body.dispatchEvent(new win.Event("pointerdown", { bubbles: true })) })
  assert.equal(talkStops(), 0, "answered panel must not dismiss on unrelated pointerdown")
  assert.equal(Boolean(shell.doc.querySelector("[data-unlocked-talk='answered']")), true)

  // When nobody spoke, "Nothing heard." clears on the next press (pointerdown + click deduplicated to one talk:false).
  await emitLock({ ...lock, talk: { state: "nothing_heard", agent: "Sol", words: "" } })
  assert.equal(shell.doc.querySelector("[data-unlocked-talk-status]")?.textContent, "Nothing heard.")
  await act(async () => {
    shell.doc.body.dispatchEvent(new win.Event("pointerdown", { bubbles: true }))
    shell.doc.body.dispatchEvent(new win.MouseEvent("click", { bubbles: true }))
  })
  assert.equal(talkStops(), 1, "pointerdown + click from one press must clear Nothing heard. exactly once")
  assert.equal(Boolean(shell.doc.querySelector("[data-unlocked-talk]")), false, "Nothing heard. must clear immediately on the press")
  await emitLock({ ...lock, talk: undefined })

  // Any touch that opens something else (e.g. a dock app) clears Nothing heard. AND still opens the tapped item.
  await emitLock({ ...lock, talk: { state: "nothing_heard", agent: "Sol", words: "" } })
  assert.equal(Boolean(shell.doc.querySelector("[data-unlocked-talk='nothing_heard']")), true)
  const dockTarget = shell.doc.querySelector<HTMLElement>("[data-dock-item='browser'], [data-dock-item='files'], [data-dock-item='settings']")
  assert.equal(Boolean(dockTarget), true, "dock target must exist")
  let clickedTarget = false
  dockTarget!.addEventListener("click", () => { clickedTarget = true }, { once: true })
  await shell.click("[data-dock-item='browser'], [data-dock-item='files'], [data-dock-item='settings']")
  assert.equal(talkStops(), 2, "touching another control must clear Nothing heard.")
  assert.equal(clickedTarget, true, "clearing Nothing heard. must not swallow the touch that opens something else")
  assert.equal(Boolean(shell.doc.querySelector("[data-unlocked-talk]")), false, "Nothing heard. disappears immediately")
})

test("Row 2501: unlocked Nothing heard. clears on embedded iframe interaction, iframe focus, and active window/overlay change", async t => {
  const shell = await mount(t, { compact: true, localKernelId: id("k1"), url: "http://127.0.0.1:44123/terminal?local_ui=1&kiosk=1&top_inset=28" })
  const asked: Record<string, unknown>[] = []
  const lock: Record<string, unknown> = { ...locked, locked: false, chariox_locked: false }
  const send = shell.kernel.send.bind(shell.kernel)
  shell.kernel.send = async function<T>(request: Parameters<typeof send>[0]): Promise<T> {
    const command = (request as { Device?: { command?: Record<string, unknown> } }).Device?.command
    if (command?.op !== "lock") return send<T>(request)
    asked.push(command)
    return { Device: { result: { op: "lock", lock } } } as T
  }
  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1094 }))
  const emitLock = async (next: Record<string, unknown>) => {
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
  const win = shell.doc.defaultView!

  // 1. Embedded user activity (from an opaque App iframe host or BrowserPageSurface) clears Nothing heard.
  //    but leaves other states (e.g. answered) visible.
  await emitLock({ ...lock, talk: { state: "answered", agent: "Sol", words: "Ping?", answer: "Pong." } })
  assert.equal(Boolean(shell.doc.querySelector("[data-unlocked-talk='answered']")), true)
  await act(async () => { notifyEmbeddedUserActivity(shell.doc) })
  assert.equal(talkStops(), 0, "answered panel must stay visible on embedded iframe activity")

  await emitLock({ ...lock, talk: { state: "nothing_heard", agent: "Sol", words: "" } })
  assert.equal(Boolean(shell.doc.querySelector("[data-unlocked-talk='nothing_heard']")), true)
  await act(async () => { notifyEmbeddedUserActivity(shell.doc) })
  assert.equal(talkStops(), 1, "embedded App/Browser activity must clear Nothing heard.")
  assert.equal(Boolean(shell.doc.querySelector("[data-unlocked-talk]")), false)
  await emitLock({ ...lock, talk: undefined })

  // 2. Touch/key inside a same-origin embedded iframe document (e.g. Browser mirror) clears Nothing heard.
  //    even when no DOM event bubbles to the host document.
  const frame = shell.doc.createElement("iframe")
  shell.doc.body.append(frame)
  const innerDoc = frame.contentDocument!
  assert.equal(Boolean(innerDoc), true, "test iframe must expose contentDocument")

  await emitLock({ ...lock, talk: { state: "nothing_heard", agent: "Sol", words: "" } })
  assert.equal(Boolean(shell.doc.querySelector("[data-unlocked-talk='nothing_heard']")), true)
  await act(async () => {
    innerDoc.body.dispatchEvent(new innerDoc.defaultView!.Event("pointerdown", { bubbles: true }))
  })
  assert.equal(talkStops(), 2, "pointerdown inside same-origin iframe must clear Nothing heard.")
  assert.equal(Boolean(shell.doc.querySelector("[data-unlocked-talk]")), false)
  await emitLock({ ...lock, talk: undefined })

  // 3. Focusing/tapping into an opaque iframe (window blur with document.activeElement === iframe) clears Nothing heard.,
  //    while an unrelated window blur with body focused does not.
  await emitLock({ ...lock, talk: { state: "nothing_heard", agent: "Sol", words: "" } })
  assert.equal(Boolean(shell.doc.querySelector("[data-unlocked-talk='nothing_heard']")), true)
  await act(async () => {
    win.dispatchEvent(new win.Event("blur"))
  })
  assert.equal(talkStops(), 2, "window blur without an active iframe must not dismiss Nothing heard.")
  assert.equal(Boolean(shell.doc.querySelector("[data-unlocked-talk='nothing_heard']")), true)
  await act(async () => {
    frame.focus()
    win.dispatchEvent(new win.Event("blur"))
  })
  assert.equal(talkStops(), 3, "window blur into an iframe must clear Nothing heard.")
  assert.equal(Boolean(shell.doc.querySelector("[data-unlocked-talk]")), false)
  frame.remove()
  await emitLock({ ...lock, talk: undefined })

  // 4. Opening another shell window programmatically (e.g. from inside an App via AppChromeBridge,
  //    a notification, or a deep link — with zero host pointer/key events) clears Nothing heard.
  await emitLock({ ...lock, talk: { state: "nothing_heard", agent: "Sol", words: "" } })
  assert.equal(Boolean(shell.doc.querySelector("[data-unlocked-talk='nothing_heard']")), true)
  await shell.openRoom()
  assert.equal(talkStops(), 4, "changing the active shell window must clear Nothing heard.")
  assert.equal(Boolean(shell.doc.querySelector("[data-unlocked-talk]")), false)
})
