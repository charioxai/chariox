// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Through the steps of a voice menu the keyboard stays inside it, and the menu keeps its size.
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { DictationMenu } from "./dictation-menu.js"

test("the keyboard stays in a voice menu when the pressed line is locked and then goes", async t => {
  const host = document.body.appendChild(document.createElement("div")), trigger = document.body.appendChild(document.createElement("button"))
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove(); trigger.remove() })
  const show = (step: "ask" | "checking" | "downloading") => act(async () => { root.render(<DictationMenu trigger={trigger} label="Dictation setup" close={() => {}}>
    {step === "downloading" ? <p>Downloading</p> : <><button type="button" id="download" disabled={step === "checking"}>On this machine</button><button type="button" id="services">Use a service</button></>}
    <button type="button" id="leave">{step === "downloading" ? "Hide" : "Not now"}</button>
  </DictationMenu>) })
  await show("ask")
  document.querySelector<HTMLElement>("#download")!.focus()
  await show("checking")
  assert.equal(document.activeElement?.id, "leave", "a locked line cannot hold the keyboard")
  await show("downloading")
  assert.equal(document.activeElement?.id, "leave")
})
