// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act, type ReactNode } from "react"
import { createRoot } from "react-dom/client"
import { runtimeCardCopy } from "@chariox/kernel-client/runtime-card-copy"
import { createDataStore, personInboxResource, type Navigator, type OutlineKernel } from "@chariox/terminal-domain"
import { bannerEntries } from "./app-requests.js"
import { DataProvider } from "./data/data-context.js"
import { appOfferTransport } from "./data/use-inbox-answer.js"
import type { InboxEntry } from "./data/use-person-inbox.js"
import { NotificationBanners } from "./notification-banner.js"
import { NotificationCenterWindow } from "./notification-center/notification-center-window.js"
import { isDictatableField } from "./phone-field-dictation.js"
import { AppRequestCards } from "./programs/app-request-cards.js"
import { appViewStyles } from "./programs/app-view-styles.js"

const kernel = { id: "k1", name: "Desk", machineName: "Desk", shared: false, availability: { listed: true, state: "ready" }, connectivity: { state: "connected", protocol: 1053 }, projects: [] } as unknown as OutlineKernel
const offered = { "host_action:op-link": { kind: "open_link", url: "https://example.org/a" }, "host_action:op-copy": { kind: "clipboard_write", text: "copied words" } } as const

/** An App's request as the machine lists it while the person has the App open: it belongs to no Room. */
function entry(operation: string, cardType: "app_open_link" | "app_clipboard_write" | "app_file_export", values: Record<string, string>, choice: string, installation = "docs"): InboxEntry {
  const filled: Record<string, string> = { app: "Docs", machine: "Desk", ...values }
  const words = (text: string) => text.replace(/\{(\w+)\}/g, (_, name: string) => filled[name]!), title = words(runtimeCardCopy[cardType].title), message = words(runtimeCardCopy[cardType].message)
  const inbox = personInboxResource.sanitize({ mutes: [], cards: [{
    card_id: `card-${operation}`, session_id: "", snoozed_until_ms: null, delivery: "banner_and_sound",
    origin: { kind: "app", label: "Docs", app_id: "com.example.docs", app_name: "Docs", item_target: { kind: "open_app", kernel_id: "k1", app_id: "com.example.docs" } },
    body: { needs_you: { interaction: {
      surface: "card", card_type: cardType, id: `card-${operation}`, kind: "permission", level: "info", title, message, requested_at_ms: 2_000,
      kernel_operation_id: operation, installation_id: installation,
      choices: [{ id: choice, label: "Accept", reply: choice, style: "primary" }, { id: "decline", label: "Decline", reply: "deny" }],
    } } },
  }] })
  const card = inbox?.cards[0]
  assert.ok(card, "the screen reads the machine's card")
  return { key: `k1:${card.cardId}`, kernel, card, roomTitle: null, reconnecting: false, answerable: true, muted: false }
}
const link = () => entry("host_action:op-link", "app_open_link", { url: "https://example.org/a" }, "accept_host_action")
const copy = () => entry("host_action:op-copy", "app_clipboard_write", { text: "\"copied words\"" }, "accept_host_action")
const file = () => entry("file_export:op-file", "app_file_export", { file: "notes.md", size: "2 bytes" }, "save_file")

/** The one question with a typed answer: the folder's path on the machine. */
function folder(installation = "docs"): InboxEntry {
  const asked = link(), copy = runtimeCardCopy.card_action, words = (text: string) => text.replace("{app}", "Docs").replace("{machine}", "Desk")
  const inbox = personInboxResource.sanitize({ mutes: [], cards: [{
    card_id: "card-folder", session_id: "", snoozed_until_ms: null, delivery: "banner_and_sound",
    origin: { kind: "app", label: "Docs", app_id: "com.example.docs", app_name: "Docs", item_target: { kind: "open_app", kernel_id: "k1", app_id: "com.example.docs" } },
    body: { needs_you: { interaction: {
      surface: "card", card_type: "card_action", id: "card-folder", kind: "choice", level: "info", title: words(copy.app_folder_title), message: words(copy.app_folder_message_read), requested_at_ms: 2_000,
      kernel_operation_id: "folder_grant:op-folder", installation_id: installation, folder_request: { operation_id: "op-folder", installation_id: installation, mode: "read_only" },
      choices: [{ id: "decline", label: "Decline", reply: "deny" }],
      custom_choice: { id: "approve_folder", label: "Approve", description: words(copy.app_folder_path), placeholder: "~/Documents/Notes", min_length: 1, max_length: 4096 },
    } } },
  }] })
  const card = inbox?.cards[0]
  assert.ok(card, "the screen reads the machine's card")
  return { ...asked, key: "k1:card-folder", card }
}
const granted = (path: string) => ({ GrantAppFolder: { installation_id: "docs", operation_id: "op-folder", path, mode: "read_only" } })
async function type(field: HTMLInputElement, value: string) {
  await act(async () => { Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")!.set!.call(field, value); field.dispatchEvent(new window.Event("input", { bubbles: true })) })
}

function machine() {
  const sent: Record<string, any>[] = []
  const navigator = {
    data: { subscribe: () => () => {}, view: () => undefined, invalidate() {}, command: async () => ({ ok: true }) },
    forKernel: () => undefined,
    requestKernel: async (_kernel: string, request: Record<string, any>) => {
      sent.push(request)
      if (request.AcceptAppHostAction) { const operation_id = request.AcceptAppHostAction.operation_id as string; return { AppHostActionAccepted: { operation_id, action: offered[`host_action:${operation_id}` as keyof typeof offered] } } }
      if (request.SaveAppFileExport) return { AppFileExport: { operation_id: request.SaveAppFileExport.operation_id, name: "notes.md", contents_base64: "aGk=" } }
      // As the machine does it: an answer sent to a Room needs one, and these cards belong to none.
      if (request.RespondToInteraction) { if (!request.RespondToInteraction.session_id) throw new Error("session `` was not found"); return { InteractionResponded: request.RespondToInteraction } }
      if (request.AnswerUserDomainInteraction) return { UserDomainInteractionAnswered: { interaction_id: request.AnswerUserDomainInteraction.interaction_id } }
      if (request.GrantAppFolder) return request.GrantAppFolder.path === "/missing" ? { AppRequestFailed: { code: "not_found" } } : { AppFolderGranted: { installation_id: "docs", operation_id: "op-folder", grant: {} } }
      throw new Error(`unexpected ${Object.keys(request)[0]}`)
    },
  } as unknown as Navigator
  return { navigator, sent }
}

async function show(t: TestContext, node: ReactNode) {
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  await act(async () => root.render(<DataProvider store={createDataStore({ principal: "person-1", persistence: null })}>{node}</DataProvider>))
  return { host, press: async (selector: string) => {
    const button = host.querySelector<HTMLButtonElement>(selector)
    assert.ok(button, `no ${selector} in: ${host.textContent}`)
    await act(async () => { button.click(); await new Promise(done => setTimeout(done, 20)) })
  } }
}

function tabs(t: TestContext) {
  const opened: { location: { href: string }; opener: unknown; close(): void }[] = [], before = window.open
  window.open = (() => { const tab = { location: { href: "" }, opener: window as unknown, close() {} }; opened.push(tab); return tab }) as unknown as typeof window.open
  t.after(() => { window.open = before })
  return opened
}

const center = (navigator: Navigator, entries: readonly InboxEntry[]) => <NotificationCenterWindow navigator={navigator} kernels={[kernel]} machines={undefined} entries={entries} openRoom={() => {}} openPage={() => {}} openTurn={() => {}} roomBrowser={undefined} notify={() => {}} active />
const window_ = (navigator: Navigator, entries: readonly InboxEntry[], installationId = "docs", visible = true) => <AppRequestCards navigator={navigator} inbox={entries} kernelId={kernel.id} installationId={installationId} roomId={null} visible={visible} />

for (const [place, view] of [["the notification center", center], ["the App's own window", window_]] as const) {
  test(`a link an App offers opens from ${place}`, async t => {
    const opened = tabs(t), { navigator, sent } = machine()
    const { press } = await show(t, view(navigator, [link()]))
    await press('[data-choice-id="accept_host_action"]')
    assert.deepEqual(sent, [{ AcceptAppHostAction: { session_id: "", operation_id: "op-link" } }])
    assert.deepEqual(opened.map(tab => [tab.location.href, tab.opener]), [["https://example.org/a", null]])
  })

  test(`a text the browser did not copy stays to copy again in ${place}`, async t => {
    const { navigator } = machine()
    const { host, press } = await show(t, view(navigator, [copy()]))
    await press('[data-choice-id="accept_host_action"]')
    assert.match(host.querySelector('[data-offer-notice="clipboard_write"]')?.textContent ?? "", /copied words/)
  })

  test(`a file an App offers is taken from ${place}, and Decline is an answer`, async t => {
    const { navigator, sent } = machine()
    const { press } = await show(t, view(navigator, [file()]))
    await press('[data-choice-id="save_file"]')
    assert.deepEqual(sent, [{ SaveAppFileExport: { session_id: "", operation_id: "op-file" } }])
    const other = machine(), second = await show(t, view(other.navigator, [link()]))
    await second.press('[data-choice-id="decline"]')
    assert.deepEqual(other.sent, [{ AnswerUserDomainInteraction: { interaction_id: "card-host_action:op-link", choice_id: "decline", passkey: null, passkey_remember_minutes: null } }])
    assert.doesNotMatch(second.host.textContent ?? "", /was not found|did not confirm/)
  })
}

test("a folder an App asks for is named on the App's own window, and a path the machine does not take says why", async t => {
  const { navigator, sent } = machine()
  const { host, press } = await show(t, window_(navigator, [folder()]))
  assert.match(host.textContent ?? "", /Docs asks for a folder/)
  assert.equal(host.querySelector('[data-action="reply-interaction-inline"]')?.textContent, "Approve", "the same word as on the phone")
  await type(host.querySelector<HTMLInputElement>("[data-inline-reply] input")!, "/missing")
  await press('[data-action="reply-interaction-inline"]')
  assert.match(host.querySelector("[role=alert]")?.textContent ?? "", /There is no such folder on that machine/)
  assert.equal(host.querySelector<HTMLInputElement>("[data-inline-reply] input")!.value, "/missing", "the path stays to correct")
  await type(host.querySelector<HTMLInputElement>("[data-inline-reply] input")!, "~/Music")
  await press('[data-action="reply-interaction-inline"]')
  assert.deepEqual(sent, [granted("/missing"), granted("~/Music")])
  assert.equal((await show(t, window_(navigator, [folder("other-app")]))).host.textContent, "", "another App's window does not show it")
})

test("a folder is answered from the notification center, too", async t => {
  const { navigator, sent } = machine()
  const { host, press } = await show(t, center(navigator, [folder()]))
  const field = () => host.querySelector<HTMLInputElement>("[data-inline-reply] input")!
  assert.equal(host.querySelector('[data-action="reply-interaction-inline"]')?.textContent, "Approve")
  await type(field(), "/missing")
  await press('[data-action="reply-interaction-inline"]')
  assert.match(host.textContent ?? "", /There is no such folder on that machine/)
  assert.equal(field().value, "/missing", "the path stays to correct")
  await type(field(), "~/Music")
  await press('[data-action="reply-interaction-inline"]')
  assert.deepEqual(sent.filter(request => request.GrantAppFolder), [granted("/missing"), granted("~/Music")])
})

test("on the phone the sheet for a folder has a field for its path", async t => {
  const before = window.matchMedia
  window.matchMedia = ((query: string) => ({ matches: query.includes("max-width: 700px"), media: query, addEventListener() {}, removeEventListener() {} })) as unknown as typeof window.matchMedia
  t.after(() => { window.matchMedia = before })
  const { navigator, sent } = machine()
  await show(t, window_(navigator, [folder()]))
  const sheet = document.querySelector<HTMLElement>("[role=dialog].short-sheet")!
  const approve = sheet.querySelector<HTMLButtonElement>('[data-choice-id="approve_folder"]')!
  assert.match(sheet.querySelector("label")?.textContent ?? "", /The folder on Desk/)
  assert.equal(approve.disabled, true, "nothing named yet")
  assert.equal(isDictatableField(sheet.querySelector("input")), false, "no Dictate button lies over Approve while the path is typed")
  await type(sheet.querySelector("input")!, "~/Music")
  assert.equal(approve.disabled, false)
  await act(async () => { approve.click(); await new Promise(done => setTimeout(done, 20)) })
  assert.deepEqual(sent, [granted("~/Music")])
})

test("an App's window shows only its own requests", async t => {
  const { navigator } = machine()
  const { host } = await show(t, window_(navigator, [entry("host_action:op-link", "app_open_link", { url: "https://example.org/a" }, "accept_host_action", "other-app")]))
  assert.equal(host.textContent, "")
})

test("a banner for such a request opens the center, where it can be answered", async t => {
  const went: string[] = []
  const targets = { openNotifications: () => went.push("center"), openApp: () => { went.push("app") }, openRoom: async () => { went.push("room") }, openAccounts() {}, openMessages() {} } as unknown as Parameters<typeof NotificationBanners>[0]["targets"]
  const loadedKernels = new Set([kernel.id]), quiet = { doNotDisturb: false, quietKernels: new Set<OutlineKernel["id"]>() }
  const { press } = await show(t, <NotificationBanners waiting={[{ entries: [], loadedKernels, ...quiet }]} entries={[link()]} loadedKernels={loadedKernels} {...quiet} hidden={false} compact={false} targets={targets} />)
  await press(".notification-banner-body")
  assert.deepEqual(went, ["center"])
  const asked = link()
  if (asked.card.kind !== "needs_you") throw new Error("not a request")
  const { hostAction: _, ...question } = asked.card.interaction
  const signIn = { ...asked, key: "sign-in", card: { ...asked.card, cardId: "sign-in", roomId: "room-1", interaction: { ...question, id: "sign-in" } } } as InboxEntry
  const inRoom = await show(t, <NotificationBanners waiting={[{ entries: [], loadedKernels, ...quiet }]} entries={[signIn]} loadedKernels={loadedKernels} {...quiet} hidden={false} compact={false} targets={targets} />)
  await inRoom.press(".notification-banner-body")
  assert.deepEqual(went, ["center", "center"], "a question in a Room that the App's window does not show")
})

test("a request the App's window in front shows raises no banner, until that window is behind", async t => {
  const targets = {} as unknown as Parameters<typeof NotificationBanners>[0]["targets"], loadedKernels = new Set([kernel.id]), quiet = { doNotDisturb: false, quietKernels: new Set<OutlineKernel["id"]>() }
  const app = (installationId: string, kernelId = "k1") => ({ id: "w", kind: "app-view", kernel: kernelId, installationId, title: "Docs" }) as unknown as Parameters<typeof bannerEntries>[1]
  const banner = async (front: Parameters<typeof bannerEntries>[1]) => (await show(t, <NotificationBanners waiting={[{ entries: [], loadedKernels, ...quiet }]} entries={bannerEntries([link()], front)} loadedKernels={loadedKernels} {...quiet} hidden={false} compact={false} targets={targets} />)).host.textContent ?? ""
  assert.equal(await banner(app("docs")), "", "its own window shows it with its buttons")
  for (const front of [null, app("other-app"), app("docs", "k2"), { id: "w", kind: "room", title: "Docs" } as unknown as Parameters<typeof bannerEntries>[1]]) assert.match(await banner(front), /wants to open a link/)
})

test("a link or a text an App asks about is told once, with the exact address or text on a line of its own", () => {
  const said = (request: InboxEntry) => request.card.kind === "needs_you" ? [request.card.interaction.title, request.card.interaction.message] : []
  assert.deepEqual(said(link()), ["Docs wants to open a link on this device", "https://example.org/a"])
  assert.deepEqual(said(copy()), ["Docs wants to copy a text on this device", "\"copied words\""])
})

test("on a computer an App's question has its own place above the page", async t => {
  const style = document.createElement("style")
  style.textContent = appViewStyles
  document.head.appendChild(style)
  t.after(() => style.remove())
  const { host } = await show(t, <div className="terminal-os"><div className="workspace-app-view">{window_(machine().navigator, [link()])}</div></div>)
  assert.notEqual(window.getComputedStyle(host.querySelector(".app-view-requests")!).position, "absolute")
})

test("on the phone an App's questions are sheets, one after the other, and closing one declines it", async t => {
  const before = window.matchMedia
  window.matchMedia = ((query: string) => ({ matches: query.includes("max-width: 700px"), media: query, addEventListener() {}, removeEventListener() {} })) as unknown as typeof window.matchMedia
  t.after(() => { window.matchMedia = before })
  const opened = tabs(t), { navigator, sent } = machine()
  const other = entry("host_action:op-other", "app_open_link", { url: "https://example.org/other" }, "accept_host_action", "other-app"), asked = [other, link(), copy()]
  const { host } = await show(t, <>{window_(navigator, asked, "other-app", false)}{window_(navigator, asked)}</>)
  assert.equal(host.textContent, "", "nothing takes a place in the App's window")
  const sheets = () => [...document.querySelectorAll<HTMLElement>("[role=dialog].short-sheet")]
  const buttons = () => [...sheets()[0]!.querySelectorAll<HTMLButtonElement>(".dialog-actions > button")]
  assert.equal(sheets().length, 1, "an App kept behind the window in front raises no sheet over it")
  assert.match(sheets()[0]!.textContent ?? "", /wants to open a link on this device.*https:\/\/example\.org\/a/)
  assert.deepEqual(buttons().map(button => button.dataset.choiceId), ["decline", "accept_host_action"])
  await act(async () => { document.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true })); await new Promise(done => setTimeout(done, 20)) })
  assert.deepEqual(sent.map(({ AnswerUserDomainInteraction: answer }) => [answer?.interaction_id, answer?.choice_id]), [["card-host_action:op-link", "decline"]], "a request left open would hold back the App's next one")
  assert.match(sheets()[0]?.textContent ?? "", /wants to copy a text on this device/, "the next one shows")
  await act(async () => { buttons()[1]!.click(); await new Promise(done => setTimeout(done, 20)) })
  assert.deepEqual(sent.slice(1), [{ AcceptAppHostAction: { session_id: "", operation_id: "op-copy" } }])
  assert.equal(opened.length, 0)
})

test("row 2046: appOfferTransport in data/use-inbox-answer routes host-action and file-export offers through the data layer", async () => {
  const { navigator, sent } = machine()
  const transport = appOfferTransport(navigator, kernel.id, "")
  const action = await transport.take("op-link")
  const exported = await transport.takeFile("op-file")
  assert.deepEqual(action, { kind: "open_link", url: "https://example.org/a" })
  assert.equal(exported?.name, "notes.md")
  assert.deepEqual(sent, [
    { AcceptAppHostAction: { session_id: "", operation_id: "op-link" } },
    { SaveAppFileExport: { session_id: "", operation_id: "op-file" } },
  ])
})

test("row 2409: agent file-request Question card renders Choose file and answers with sanitized RespondToInteraction.files", async t => {
  const { InteractionCards } = await import("./interaction-cards.js")
  const answered: { choiceId: string; reply?: string; files?: readonly { readonly name: string; readonly contents_base64: string; readonly mime_type?: string }[] }[] = []
  const interaction = {
    cardType: "Question",
    id: "interaction-file-2409",
    agentId: "agent-1",
    shownInAgentId: "agent-1",
    askerName: "opencode-1",
    kind: "choice" as const,
    level: "info" as const,
    title: "Share report",
    message: "Choose a .txt file to send.",
    requestedAtMs: Date.now(),
    choices: [
      { id: "files", label: "Choose file", style: "primary" as const, requiresPasskey: false, unlock: null },
      { id: "cancel", label: "Cancel", style: "secondary" as const, requiresPasskey: false, unlock: null },
    ],
    customChoice: { id: "reply", label: "", placeholder: "", minLength: 1, maxLength: null, secret: false },
    fileRequest: { multiple: false, accept: [".txt"] },
  }
  const { host } = await show(t, <InteractionCards roomId="room-1" interactions={[interaction]} actions={{
    answer: async (_item, choiceId, reply, files) => { answered.push({ choiceId, ...(reply !== undefined ? { reply } : {}), ...(files ? { files } : {}) }) },
    sudo: async () => {},
    passkey: () => false,
  }} />)
  const previousFileReader = globalThis.FileReader
  globalThis.FileReader = window.FileReader
  t.after(() => { globalThis.FileReader = previousFileReader })
  const chooseBtn = host.querySelector<HTMLButtonElement>("[data-action='choose-files']")
  assert.ok(chooseBtn, "renders Choose file button for agent file_request card")
  assert.equal(chooseBtn.textContent, "Choose file")
  assert.equal(host.querySelector("[data-choice-id='files']"), null, "raw files choice button is replaced by file chooser")
  const input = host.querySelector<HTMLInputElement>("[data-choose-files-input]")
  assert.ok(input)
  assert.equal(input.multiple, false)
  assert.equal(input.accept, ".txt")
  const file = new window.File(["row2409-bytes"], "../notes\u0007.txt", { type: "text/plain" })
  Object.defineProperty(input, "files", { value: [file], configurable: true })
  await act(async () => { input.dispatchEvent(new window.Event("change", { bubbles: true })); await new Promise(done => setTimeout(done, 40)) })
  assert.equal(answered.length, 1)
  assert.equal(answered[0]!.choiceId, "files")
  assert.equal(answered[0]!.files?.length, 1)
  assert.equal(answered[0]!.files![0]!.name, "notes.txt")
  assert.equal(Buffer.from(answered[0]!.files![0]!.contents_base64, "base64").toString("utf8"), "row2409-bytes")
})
