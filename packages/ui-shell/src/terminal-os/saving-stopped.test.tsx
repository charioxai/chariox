// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { runtimeCardCopy } from "@chariox/kernel-client/runtime-card-copy"
import { createDataStore } from "@chariox/terminal-domain"
import { DataProvider } from "./data/data-context.js"
import { withoutSkipped, type ComponentUpdates } from "./data/use-component-updates.js"
import { isPersonAction, useInboxCardState, waitingCount, type InboxEntry } from "./data/use-person-inbox.js"
import { AgentRow } from "./agents-panel/agents-panel-parts.js"
import { KernelStatus, NotSavingContext } from "./kernel-status.js"
import { bannerContent, emptyBannerQueueState, reconcileBannerQueue } from "./notification-banner-state.js"
import { NotificationBanners } from "./notification-banner.js"
import { OpenSoftwareUpdateContext } from "./pane-turn-info.js"
import { NotificationCenterWindow } from "./notification-center/notification-center-window.js"
import { SelectedMachineContext } from "./selected-machine.js"
import { arrangement, mount } from "./shell-test-support.js"
import { SoftwareUpdate } from "./software-update.js"

const refusal = "local transport `durable_state.fenced` failed: This machine can no longer save. Its notice in the Notification center says what to do now. (code=saving_stopped retryable=false)"

test("row 2135 a Room that cannot be opened because the machine can no longer save says so, instead of loading for ever", async t => {
  const shell = await mount(t, { shell: arrangement([]), beforeStart: ({ kernel }) => { kernel.attachRefusal = refusal } })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1041 }) })
  await shell.openRoom()
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
  const lines = shell.doc.querySelectorAll("[data-saving-stopped]")
  assert.equal(lines.length, 1)
  assert.equal(lines[0]!.textContent, "This machine can no longer save, so this Room cannot be opened.Its notice in the Notification center says what to do now.")
  assert.equal(shell.doc.querySelector(".agent-pane .ap-skeleton"), null, "nothing is loading any more")
})

test("row 2135 a guest is never pointed to the notice only the machine's owner has", async t => {
  const guestRefusal = "local transport `durable_state.fenced_for_guest` failed: This machine can no longer save. Its owner has a notice about it. (code=saving_stopped_guest retryable=false)"
  const shell = await mount(t, { shell: arrangement([]), beforeStart: ({ kernel }) => { kernel.attachRefusal = guestRefusal } })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1041 }) })
  await shell.openRoom()
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
  assert.equal(shell.doc.querySelector("[data-saving-stopped]")?.textContent, "This machine can no longer save, so this Room cannot be opened.Its owner has a notice about it.")
  assert.doesNotMatch(shell.doc.body.textContent ?? "", /Notification center says/)
})

test("row 2135 looking at the notices of a machine that can no longer save raises no second message; a refused press still does", async t => {
  const said: string[] = []
  let change!: ReturnType<typeof useInboxCardState>["change"]
  const navigator = { requestKernel: async () => { throw new Error(refusal) } }
  const Probe = () => { change = useInboxCardState(navigator as never, message => { said.push(message) }).change; return null }
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  await act(async () => root.render(<DataProvider store={createDataStore({ principal: "person-1", persistence: null })}><Probe /></DataProvider>))
  const entry = { kernel: { id: "k1" }, card: { cardId: "n1" } } as unknown as InboxEntry
  await act(async () => { await change.run([entry], { seen: true }) })
  assert.deepEqual(said, [])
  await act(async () => { await change.run([entry], { dismiss: true }) })
  assert.equal(said.length, 1)
  assert.match(said[0]!, /^Couldn’t dismiss notification: This machine can no longer save\./)
  assert.doesNotMatch(said[0]!, /durable|code=/)
})

const kernel = { id: "k1", name: "studio", availability: { listed: true, launchable: true }, connectivity: { state: "connected", protocol: 1041 }, projects: [] }
/** A kernel notice as the Inbox lists it. */
const notice = (cardId: string, more: Record<string, unknown> = {}): InboxEntry => ({
  key: `k1:${cardId}`, kernel, roomTitle: null, appIcon: null, muted: false, reconnecting: false, answerable: true,
  card: {
    kind: "notice", cardId, roomId: "", snoozedUntilMs: null, delivery: "banner_and_sound",
    origin: { kind: "chariox", label: "Chariox", appId: null, appName: null, agentId: null, agentName: null, roomTitle: null, itemTarget: null },
    notice: { cardType: "notify_person_notice_origin_agent", origin: "kernel", agentId: "kernel-presence:k1", agentName: null, title: "This machine can no longer save", body: "Nothing saved before is lost.", link: null, priority: "high", read: false, folded: 0, createdAtMs: 1_700_000_000_000, seenAtMs: 1_700_000_000_000, action: null, ...more },
  },
}) as unknown as InboxEntry
const standing = "kernel-presence:k1:saving_stopped:1700000000000"

async function center(t: { after(fn: () => Promise<void>): void }, entries: readonly InboxEntry[]) {
  const asked: unknown[] = [], opened: string[] = []
  const navigator = { requestKernel: async (_id: string, request: unknown) => { asked.push(request); return { PersonInbox: { cards: [] } } }, watchKernelResource: () => () => {} }
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  await act(async () => root.render(<DataProvider store={createDataStore({ principal: "person-1", persistence: null })}><OpenSoftwareUpdateContext.Provider value={kernelId => { opened.push(kernelId) }}>
    <NotificationCenterWindow navigator={navigator as never} kernels={[kernel] as never} machines={undefined} entries={entries} openRoom={() => {}} openPage={() => {}} openTurn={() => {}} roomBrowser={undefined} notify={() => {}} />
  </OpenSoftwareUpdateContext.Provider></DataProvider>))
  const press = async (find: (button: HTMLButtonElement) => boolean) => { const button = [...document.querySelectorAll<HTMLButtonElement>("button")].find(find); assert.ok(button, "the button is there"); await act(async () => { button.click() }) }
  return { host, asked, opened, press }
}

test("row 2135 the notice of a machine that can no longer save stands under Needs you and offers one press: Software Update of that machine", async t => {
  const { host, asked, opened, press } = await center(t, [notice(standing, { read: false })])
  const section = host.querySelector("section[aria-label='Needs you']")
  assert.ok(section?.querySelector(`[data-card-id='${standing}']`), "first of all, also when it was read")
  assert.equal(host.querySelector("section[aria-label='For your information']"), null)
  assert.doesNotMatch(host.textContent ?? "", /Nothing needs you/)
  assert.deepEqual([...section!.querySelectorAll(".center-card-foot button, [aria-label='More for this card']")].map(button => button.textContent), ["Open Software Update"])
  const seen = asked.length
  await press(button => button.dataset.action === "notice-action")
  await press(button => button.dataset.action === "open-notice-target")
  assert.deepEqual(opened, ["k1", "k1"], "the button and the words lead to the same place")
  assert.equal(asked.length, seen, "it is not read away by the press")
})

test("row 2135 the banner of a machine that can no longer save leads to its Software Update, and says the step first", async t => {
  const opened: string[] = [], entry = notice(standing, { body: runtimeCardCopy.notify_person_notice_origin_agent.kernel_saving_stopped_body })
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  const other = () => { throw new Error("another place") }
  const targets = { openSoftwareUpdate: (kernelId: string) => { opened.push(kernelId) }, openMessages: other, openAccounts: other, openRoom: other, openNotifications: other, onMarkRead: other }
  await act(async () => root.render(<NotificationBanners waiting={[]} entries={[entry]} loadedKernels={new Set(["k1"]) as never} doNotDisturb={false} quietKernels={new Set()} hidden={false} compact={false} targets={targets as never} />))
  assert.match(host.textContent ?? "", /This machine can no longer save\s*Look for a newer Chariox in Settings under Software Update\. Nothing saved before is lost\./)
  const words = [...host.querySelectorAll<HTMLElement>("button")].find(button => button.textContent?.includes("no longer save"))
  assert.ok(words)
  await act(async () => { words.click() })
  assert.deepEqual(opened, ["k1"])
})

test("row 2135 Clear and Mark all read leave the notice of a machine that can no longer save standing", async t => {
  const other = notice("n2", { title: "Copied", read: false })
  const { asked, press } = await center(t, [notice(standing), other])
  await press(button => button.dataset.action === "read-all")
  await press(button => button.dataset.action === "clear-notices")
  assert.deepEqual([...new Set(asked.map(request => JSON.stringify((request as { SetInboxCardState?: { card_ids: string[] } }).SetInboxCardState?.card_ids)))], [JSON.stringify(["n2"])])
})

test("row 2135 it counts on the bell although it was read, and a page opened later still gets its banner, once", () => {
  const entry = notice(standing, { read: false }), old = notice("n2", { title: "Copied" })
  assert.ok(isPersonAction(notice(standing, { read: true })))
  assert.equal(waitingCount([notice(standing, { read: true })]), 1)
  const options = { doNotDisturb: false }, loaded = new Set(["k1"])
  const first = reconcileBannerQueue(emptyBannerQueueState(), [entry, old], loaded, options)
  assert.deepEqual(first.queue, [entry.key], "the older notice stays quiet, as before")
  assert.equal(bannerContent(entry).title, "This machine can no longer save")
  assert.deepEqual(reconcileBannerQueue({ ...first, queue: [] }, [entry, old], loaded, options).queue, [])
})

test("row 2135 a connected machine that can no longer save has the attention dot, not the green one", async t => {
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  const connected = { state: "connected", protocol: 1041 } as never
  await act(async () => root.render(<NotSavingContext.Provider value={new Set(["k1"])}><KernelStatus connectivity={connected} name="studio" kernelId="k1" /><KernelStatus connectivity={connected} name="attic" kernelId="k2" /></NotSavingContext.Provider>))
  assert.deepEqual([...host.querySelectorAll(".kernel-status-dot")].map(dot => [dot.className, dot.getAttribute("aria-label")]), [["kernel-status-dot waiting", "Machine studio can no longer save"], ["kernel-status-dot reachable", "Machine attic reachable"]])
})

test("row 2135 an agent's row in the list shows the attention dot of its machine", async t => {
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  const row = (kernel_id: string, machine: string, unreachable = false) => ({ kernel_id, room_id: "r1", agent_id: `a-${machine}`, name: "agent-1", provider: "codex", status: "idle", worktree: null, machine, project: null, room_name: "Room", activity_line: null, last_said: null, last_active_ms: null, hidden: false, unreachable }) as never
  const where = { machine: "", room: "Room", project: null } as never
  await act(async () => root.render(<NotSavingContext.Provider value={new Set(["k1", "k3"])}>{[row("k1", "studio"), row("k2", "attic"), row("k3", "cellar", true)].map((each, index) => <AgentRow key={index} row={each} where={where} chip active={false} menuOpen={false} />)}</NotSavingContext.Provider>))
  assert.deepEqual([...host.querySelectorAll(".kernel-status-dot")].map(dot => dot.getAttribute("aria-label")), ["Machine studio can no longer save", "Machine attic reachable", "Machine cellar Offline"])
  assert.deepEqual([...host.querySelectorAll(".kernel-status-dot")].map(dot => dot.className), ["kernel-status-dot waiting", "kernel-status-dot reachable", "kernel-status-dot unreachable"])
})

test("row 2135 without a newer Chariox, Software Update of a machine that can no longer save says to look again; every other machine reads as before", async t => {
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  const words = async (notSaving: readonly string[], reported = true, lines: readonly unknown[] = []) => {
    const updates = { view: { lines: lines as never, machines: [], count: lines.length }, reported, ownMachinesCount: 1, machineIdForKernel: () => "m1", reportedForMachine: () => reported, pendingForMachine: () => false, countForKernel: () => 0, outcomes: new Map(), check: () => {}, apply: () => {}, skip: () => {} } satisfies ComponentUpdates
    await act(async () => root.render(<SelectedMachineContext.Provider value={{ kernel: kernel as never, select: () => {} }}><NotSavingContext.Provider value={new Set(notSaving)}><SoftwareUpdate updates={updates} /></NotSavingContext.Provider></SelectedMachineContext.Provider>))
    return host.querySelector("[data-update-empty]")?.textContent
  }
  assert.equal(await words(["k1"]), "No newer Chariox yet. Look here again later.")
  assert.equal(await words(["k2"]), "Everything is up to date.")
  assert.equal(await words([]), "Everything is up to date.")
  assert.equal(await words(["k1"], false), "No machine reports its updates yet.", "nothing is claimed before the machine answered")
  const codex = { entry: { installId: "codex-1", machineId: "m1", componentId: "codex", installedVersion: "0.1.0", availableVersion: "0.2.0", status: "available", servingKernelIds: ["k1"] }, reportedBy: "k1", machineName: "studio" }
  assert.equal(await words(["k1"], true, [codex]), "No newer Chariox yet. Look here again later.", "said too when only a provider has an update")
  const sentence = host.querySelector("[data-update-empty]"), providers = host.querySelector("[aria-label='Providers']")
  assert.ok(sentence && providers && sentence.compareDocumentPosition(providers) & 4, "above the providers, which stay")
  assert.equal(await words([], true, [codex]), undefined, "a machine that saves lists its providers as before")
  const newer = { entry: { installId: "chariox-1", machineId: "m1", componentId: "chariox", installedVersion: "0.1.0", availableVersion: "0.9.9", status: "available", servingKernelIds: ["k1"] }, reportedBy: "k1", machineName: "studio" }
  const offers = async (notSaving: readonly string[]) => { await words(notSaving, true, [newer]); return [Boolean(host.querySelector("[data-action='update-component']")), Boolean(host.querySelector("[aria-label^='More actions for']"))] }
  assert.deepEqual(await offers([]), [true, true], "Update, and the menu with Skip")
  assert.deepEqual(await offers(["k1"]), [true, false], "Update stays; the way out cannot be skipped")
  assert.equal(host.querySelector("[data-update-empty]"), null, "a newer Chariox is there, so nothing says it is not")
})

test("row 2135 a skipped Chariox is offered again while its machine can no longer save; other skipped releases stay away", () => {
  const line = (installId: string, componentId: string, kernelId: string) => ({ entry: { installId, componentId, availableVersion: "0.9.9", servingKernelIds: [kernelId] }, reportedBy: kernelId, machineName: "studio" }) as never
  const lines = [line("chariox-1", "chariox", "k1"), line("codex-1", "codex", "k1"), line("chariox-2", "chariox", "k2")]
  const skipped = new Map([["chariox-1", "0.9.9"], ["codex-1", "0.9.9"], ["chariox-2", "0.9.9"]])
  const left = (notSaving: readonly string[]) => withoutSkipped(lines, skipped, new Set(notSaving)).map(each => each.entry.installId)
  assert.deepEqual(left(["k1"]), ["chariox-1"])
  assert.deepEqual(left([]), [])
  assert.equal(withoutSkipped(lines, new Map([["chariox-1", "0.9.8"]]), new Set()).length, 3, "a newer release than the skipped one shows")
})

test("row 2162 on a phone and desktop, the Prompt bar does not say Loading… or draw a dead configuration button when its Room cannot be opened", async t => {
  const phoneShell = await mount(t, { compact: true, shell: arrangement([]), beforeStart: ({ kernel }) => { kernel.attachRefusal = refusal } })
  await act(async () => { phoneShell.kernel.setStatus({ state: "ready", protocol: 1041 }) })
  await phoneShell.openRoom()
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
  assert.equal(phoneShell.doc.querySelectorAll("[data-saving-stopped]").length, 1)
  const phonePrompt = phoneShell.doc.querySelector(".prompt-bar")
  assert.ok(phonePrompt, "prompt bar is drawn")
  assert.doesNotMatch(phonePrompt!.textContent ?? "", /Loading…/, "phone prompt bar must not say Loading… once the Room cannot be opened")
  assert.equal(phonePrompt!.querySelector("[data-phone-model-trigger]"), null, "phone model trigger hides instead of staying disabled on Loading…")

  const desktopShell = await mount(t, { shell: arrangement([]), beforeStart: ({ kernel }) => { kernel.attachRefusal = refusal } })
  await act(async () => { desktopShell.kernel.setStatus({ state: "ready", protocol: 1041 }) })
  await desktopShell.openRoom()
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
  const desktopPrompt = desktopShell.doc.querySelector(".prompt-bar")
  assert.ok(desktopPrompt, "desktop prompt bar is drawn")
  assert.doesNotMatch(desktopPrompt!.textContent ?? "", /Loading…/)
  assert.equal(desktopPrompt!.querySelector("[data-prompt-configuration-menu]"), null, "desktop prompt bar must not render a dead empty configuration button when settings could not be read")
})

test("row 2162 on a phone, the Prompt bar shows Loading… while reading and switches to the model once a Room opens normally", async t => {
  let releaseAttach!: () => void
  const gate = new Promise<void>(resolve => { releaseAttach = resolve })
  const shell = await mount(t, { compact: true, shell: arrangement([]), beforeStart: ({ kernel }) => { kernel.attachGate = gate } })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1041 }) })
  await shell.openRoom()
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 30)) })
  assert.match(shell.doc.querySelector("[data-phone-model-trigger]")?.textContent ?? "", /Loading…/, "still says Loading… while genuinely reading")
  await act(async () => { releaseAttach(); await new Promise(resolve => setTimeout(resolve, 80)) })
  const trigger = shell.doc.querySelector<HTMLButtonElement>("[data-phone-model-trigger]")
  assert.ok(trigger, "model trigger stays shown once the Room opens")
  assert.equal(trigger!.disabled, false)
  assert.doesNotMatch(trigger!.textContent ?? "", /Loading…/)
})
