// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1912: a notification banner goes out with movement, as it came in, and holds nothing while it does.
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { KernelId, PasskeyPopupEntry, PasskeyPopupState } from "@chariox/terminal-domain"
import type { InboxEntry } from "./data/use-person-inbox.js"
import { phoneBrowserStyles } from "../kernel-browser/phone-browser-pages.js"
import { screenshotStyles } from "../styles/screenshot.js"
import { hiddenAnimationStyles } from "./hidden-animation-styles.js"
import { NotificationBanners, type BannerTargets } from "./notification-banner.js"
import { notificationBannerStyles } from "./notification-banner-styles.js"
import { outOfReach } from "./out-of-reach.js"
import { CARD_OPENING_WAIT_MS, isInCard, opensOwnCard, useCardOnScreen, useOpenQuestionCards } from "./passkey-card-on-screen.js"
import { PasskeyContext } from "./passkey-context.js"
import type { PasskeyHub } from "./passkey-hub.js"
import { ChunkedPasskeyPopup } from "./passkey-popup-chunk.js"
import { phoneFloatingStyles } from "./phone-floating-styles.js"
import PhoneSheetControls from "./phone-sheet-controls.js"

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const entry = (id: string) => ({
  key: `k1:${id}`,
  kernel: { id: "k1", name: "studio" },
  answerable: true,
  card: {
    kind: "needs_you", id, cardId: id, snoozedUntilMs: null, roomId: "kernel-access",
    origin: { kind: "chariox", label: "Chariox", appId: null, appName: null, agentId: null, agentName: null, roomTitle: null, itemTarget: null },
    interaction: { id, kind: "decision", cardType: "card_action", title: `Question ${id}`, message: "Yes or no?", askerName: "", requestedAtMs: 1_700_000_000_000, choices: [] },
  },
}) as unknown as InboxEntry

const quietKernels = new Set<KernelId>(), loadedKernels = new Set(["k1" as KernelId]), targets = {} as BannerTargets
const waiting = [{ entries: [], loadedKernels, doNotDisturb: false, quietKernels }]

/** The banners of a page on which each movement ends when the test says so; `moves: false` is a page without movement. */
async function banners(t: { after(run: () => unknown): void }, moves: boolean) {
  const ends: (() => void)[] = [], page = document.createElement("div"), root = createRoot(page), real = Object.getOwnPropertyDescriptor(window.HTMLElement.prototype, "getAnimations")
  document.body.append(page)
  Object.defineProperty(window.HTMLElement.prototype, "getAnimations", { configurable: true, value: () => moves ? [{ finished: new Promise<void>(done => { ends.push(done) }) }] : [] })
  t.after(async () => {
    await act(async () => root.unmount())
    page.remove()
    if (real) Object.defineProperty(window.HTMLElement.prototype, "getAnimations", real)
    else delete (window.HTMLElement.prototype as { getAnimations?: unknown }).getAnimations
  })
  return {
    show: (entries: readonly InboxEntry[], hidden = false) => act(async () => root.render(<NotificationBanners waiting={waiting} entries={entries} loadedKernels={loadedKernels} doNotDisturb={false} quietKernels={quietKernels} hidden={hidden} compact targets={targets} />)),
    close: () => act(async () => page.querySelector<HTMLElement>("[data-action='close-notification-banner']")!.click()),
    end: () => act(async () => { for (const end of ends.splice(0)) end() }),
    standing: () => [...page.querySelectorAll("[data-notification-banner] [data-banner-title]")].map(node => node.textContent),
    leaving: () => [...page.querySelectorAll<HTMLElement>(".notification-banner-layer[data-leaving]")],
  }
}

test("row 1912: a closed banner moves out without input or name, and is gone when its movement ends", async t => {
  const page = await banners(t, true)
  await page.show([entry("one")])
  assert.deepEqual(page.standing(), ["Question one"])
  await page.close()
  assert.deepEqual(page.standing(), [], "it is no banner any more")
  const [gone] = page.leaving()
  assert.equal(gone?.textContent?.includes("Question one"), true, "it leaves with what it said")
  assert.equal(gone?.inert && gone.getAttribute("aria-hidden"), "true")
  assert.equal(gone?.querySelector("[data-action]"), null, "nothing in it can be pressed")
  await page.end()
  assert.deepEqual(page.leaving(), [])
})

test("row 1912: the next banner does not wait for the one that leaves", async t => {
  const page = await banners(t, true)
  await page.show([entry("one"), entry("two")])
  const [first] = page.standing()
  await page.close()
  assert.equal(page.standing().length, 1)
  assert.notEqual(page.standing()[0], first)
  assert.equal(page.leaving().length, 1)
})

test("row 1912: the lock screen takes a banner away at once, also one that is leaving", async t => {
  const page = await banners(t, true)
  await page.show([entry("one")])
  await page.show([entry("one")], true)
  assert.deepEqual([page.standing().length, page.leaving().length], [0, 0])
  await page.show([entry("one")])
  await page.close()
  assert.equal(page.leaving().length, 1)
  await page.show([entry("one")], true)
  assert.equal(page.leaving().length, 0)
  await page.show([entry("two"), entry("three")])
  await page.close()
  await page.close()
  assert.equal(page.leaving().length, 2, "closed one right after the other, both are on their way")
  await page.show([entry("two"), entry("three")], true)
  assert.equal(page.leaving().length, 0, "neither stands still under the lock screen")
})

test("row 1912: where nothing moves, a closed banner is just gone", async t => {
  const page = await banners(t, false)
  await page.show([entry("one")])
  await page.close()
  assert.deepEqual([page.standing().length, page.leaving().length], [0, 0])
})

test("row 1912: the banner, a page's row, the page zoom and a floating window take the length battery saving shortens", () => {
  // Where the page has no shared length, each keeps the length it had: the banner 180 ms, the others the Desk's.
  const banner = "var(--move-duration, calc(var(--ms) * 180))", desk = "var(--move-duration, var(--desk-slide-duration))"
  for (const [name, css, rule] of [
    ["banner in", notificationBannerStyles, /animation: notification-banner-slide-in ([^;]*)/g],
    ["banner out", notificationBannerStyles, /animation: notification-banner-slide-out ([^;]*)/g],
    ["page row", phoneBrowserStyles, /\.phone-browser-page-row \{[^}]*?transition: ([^;]*)/g],
    ["page zoom", screenshotStyles, /\[data-page-zoom-moves\][^{]*\{ transition: ([^;]*)/g],
    ["floating window", phoneFloatingStyles, /\.phone-floating:not\(\[data-dragging\]\) \{\s*transition: ([^;]*)/g],
  ] as const) {
    const lengths = [...css.matchAll(rule)].map(found => found[1]!).filter(length => length !== "none")
    const shared = name.startsWith("banner") ? banner : desk
    assert.ok(lengths.length > 0, name)
    for (const length of lengths) {
      assert.ok(length.includes(shared), `${name}: ${length}`)
      assert.doesNotMatch(length.replaceAll(shared, ""), /duration|--ms/, name)
    }
  }
})

test("row 1912: a card's sheet that opens with the banner leaves the banner alone, it stands above the sheet", async t => {
  const page = document.createElement("div"), root = createRoot(page)
  document.body.append(page)
  t.after(async () => { await act(async () => root.unmount()); page.remove() })
  await act(async () => root.render(<div className="shell"><div className="desktop" /><div data-notification-banner-layer /><div className="shell-overlay"><section role="dialog" aria-modal="true"><PhoneSheetControls back={() => {}} /></section></div></div>))
  assert.ok(page.querySelector(".desktop")!.matches(outOfReach), "what the sheet covers takes no input")
  assert.equal(page.querySelector("[data-notification-banner-layer]")!.closest(outOfReach), null)
})

test("row 1912: what leaves takes no input and still moves", () => {
  const held = hiddenAnimationStyles.slice(0, hiddenAnimationStyles.indexOf("{")).split(",\n").filter(selector => !selector.includes("::")).join(","), page = document.createElement("div")
  page.className = "terminal-os"
  page.innerHTML = '<div inert><i class="agent-dot working"></i></div>' + ['class="ap-leave" inert', "inert data-leaving", "hidden inert data-leaving"].map(leaves => `<div ${leaves}><i class="agent-dot working"></i></div>`).join("")
  document.body.append(page)
  try { assert.deepEqual([...page.querySelectorAll("i")].map(element => element.matches(held)), [true, false, false, false]) } finally { page.remove() }
})

/** A request as the machine's approval feed gives it; its Inbox entry is `entry(id)`. */
const request = (id: string, origin = "k1") => ({
  key: `${origin}:${id}`, origin, remainingMs: 60_000, confirmed: true, answer: async () => {},
  prompt: { interactionId: id, kind: "approval", sessionId: "kernel-access", title: `Question ${id}`, message: "Yes or no?", approveChoiceId: "yes", refuseChoiceId: "no" },
}) as unknown as PasskeyPopupEntry

/** The approval card and the banner as the shell draws them, side by side; `seen` holds every banner that ever stood, `sounds` counts the chimes. */
async function cardAndBanners(t: { after(run: () => unknown): void }, compact = true, withPasskeyHub = true, bannerTargets: BannerTargets = targets) {
  const page = document.createElement("div"), root = createRoot(page), seen: string[] = [], globals = globalThis as { AudioContext?: unknown }, real = globals.AudioContext
  const fakeHub = {} as PasskeyHub
  let sounds = 0
  const node = () => ({ connect() {}, start() {}, stop() {}, frequency: { setValueAtTime() {}, exponentialRampToValueAtTime() {} }, gain: { setValueAtTime() {}, exponentialRampToValueAtTime() {} } })
  globals.AudioContext = class { state = "running"; currentTime = 0; destination = {}; constructor() { sounds += 1 } createOscillator = node; createGain = node; close = async () => {} }
  page.className = "terminal-os"
  document.body.append(page)
  const titles = () => [...page.querySelectorAll("[data-notification-banner] [data-banner-title]")].map(item => item.textContent ?? "")
  const watch = new window.MutationObserver(changes => { for (const change of changes) for (const added of change.addedNodes) for (const title of (added as Element).querySelectorAll?.("[data-notification-banner] [data-banner-title]") ?? []) seen.push(title.textContent ?? "") })
  watch.observe(page, { childList: true, subtree: true })
  t.after(async () => { watch.disconnect(); await act(async () => root.unmount()); page.remove(); globals.AudioContext = real })
  const draw = (card: React.ReactNode, entries: readonly InboxEntry[]) => act(async () => root.render(
    <PasskeyContext.Provider value={withPasskeyHub ? fakeHub : null}>
      <div className="shell"><div className="shell-overlay" />{card}<NotificationBanners waiting={waiting} entries={entries} loadedKernels={loadedKernels} doNotDisturb={false} quietKernels={quietKernels} hidden={false} compact={compact} targets={bannerTargets} /></div>
    </PasskeyContext.Provider>,
  ))
  return {
    draw, titles, seen,
    show: async (requests: readonly PasskeyPopupEntry[], entries: readonly InboxEntry[], focus: PasskeyPopupState["focus"] = null) => {
      await draw(<ChunkedPasskeyPopup state={{ entries: requests, focus }} />, entries)
      for (let turn = 0; requests.length > 0 && !document.querySelector("[data-passkey-prompt]") && turn < 400; turn += 1) await act(async () => { await new Promise(done => setTimeout(done, 25)) })
    },
    card: () => document.querySelector("[data-passkey-prompt]"),
    close: () => act(async () => page.querySelector<HTMLElement>("[data-action='close-notification-banner']")!.click()),
    escape: () => act(async () => { document.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true })) }),
    sounds: () => sounds,
  }
}

test("row 1912: on the phone a request whose own card opens gets its sound and no banner, from the first moment to after the card is closed", async t => {
  const page = await cardAndBanners(t)
  await page.show([request("one")], [entry("one")])
  assert.ok(page.card(), "its card stands")
  await page.escape()
  assert.equal(page.card(), null)
  assert.deepEqual([page.titles(), page.seen, page.sounds()], [[], [], 1])
})

test("row 1912: a banner that already stands leaves as soon as its card opens, and sounds once", async t => {
  const page = await cardAndBanners(t)
  await page.show([], [entry("one")])
  assert.deepEqual(page.titles(), ["Question one"])
  await page.show([request("one")], [entry("one")])
  assert.ok(page.card())
  assert.deepEqual([page.titles(), page.sounds()], [[], 1])
})

/** A notice, raised `atMs` after the first; `agentId` says what of the machine raised it. */
const notice = (id: string, atMs: number, agentId = `app-notify:${id}`) => ({
  key: `k1:${id}`, kernel: { id: "k1", name: "studio" }, answerable: true,
  card: {
    kind: "notice", id, cardId: id, snoozedUntilMs: null, roomId: "",
    origin: { kind: "chariox", label: "Chariox", appId: null, appName: null, agentId: null, agentName: null, roomTitle: null, itemTarget: null },
    notice: { agentId, agentName: null, title: `Notice ${id}`, body: null, link: null, priority: "high", origin: "kernel", action: null, createdAtMs: 1_700_000_000_000 + atMs, read: false, seenAtMs: null, folded: 0 },
  },
}) as unknown as InboxEntry

test("row 1912: a second request that waits in the open card has its sound and no banner, also when its own card comes forward and is closed", async t => {
  const page = await cardAndBanners(t), requests = [request("one"), request("two")], entries = [entry("one"), entry("two")]
  await page.show([request("one")], [entry("one")])
  await page.show(requests, entries)
  assert.match(page.card()?.parentElement?.textContent ?? "", /Request 1 of 2/, "the card says it")
  assert.deepEqual([page.seen, page.sounds()], [[], 2])
  await page.show(requests, entries, { key: "k1:two", nonce: 1 })
  await page.escape()
  await page.escape()
  assert.equal(page.card(), null)
  assert.deepEqual([page.seen, page.sounds()], [[], 2])
})

test("row 1912: another banner sounds at once over an open card and comes when the card is closed, of several only the newest", async t => {
  const page = await cardAndBanners(t), one = [request("one")]
  await page.show(one, [entry("one")])
  await page.show(one, [entry("one"), notice("late", 20)])
  assert.equal(page.sounds(), 2)
  await page.show(one, [entry("one"), notice("late", 20), notice("early", 10)])
  assert.deepEqual([page.seen, page.sounds()], [[], 3])
  await page.escape()
  assert.deepEqual([page.titles(), page.seen, page.sounds()], [["Notice late"], ["Notice late"], 3])
  await page.close()
  assert.deepEqual(page.titles(), [], "the other one stays in Notifications")
})

test("row 1912: a banner that stands when a card opens makes room and comes back after it, and so does the same request on another machine", async t => {
  const page = await cardAndBanners(t), entries = [entry("one")]
  await page.show([], entries)
  assert.deepEqual(page.titles(), ["Question one"])
  await page.show([request("one", "k2")], entries)
  assert.deepEqual(page.titles(), [], "the card is of the machine k2, the banner of k1")
  await page.escape()
  assert.deepEqual([page.titles(), page.sounds()], [["Question one"], 1])
})

test("row 1912: the warning that the machine runs out of power waits for no card", async t => {
  const page = await cardAndBanners(t)
  await page.show([request("one")], [entry("one")])
  await page.show([request("one")], [entry("one"), notice("mail", 10)])
  await page.show([request("one")], [entry("one"), notice("mail", 10), notice("battery", 20, "device:battery_low")])
  assert.ok(page.card())
  assert.deepEqual([page.titles(), page.seen], [["Notice battery"], ["Notice battery"]])
  await page.escape()
  assert.deepEqual([page.titles(), page.seen], [["Notice battery"], ["Notice battery"]], "what waited does not take its place when the card is closed")
  await page.close()
  assert.deepEqual(page.titles(), ["Notice mail"])
})

test("row 2602: on the desktop a request whose own card is open gets its sound and no duplicate banner, while unrelated notices still appear and a late card still banners", async t => {
  const page = await cardAndBanners(t, false)
  await page.show([request("one")], [entry("one")])
  assert.ok(page.card(), "its card stands")
  assert.deepEqual([page.titles(), page.seen, page.sounds()], [[], [], 1], "no duplicate banner for the open approval card")

  // An unrelated notice still shows beside the open card on desktop.
  await page.show([request("one")], [entry("one"), notice("mail", 20)])
  assert.deepEqual([page.titles(), page.sounds()], [["Notice mail"], 2])
  await page.close()
  assert.deepEqual(page.titles(), [])

  // Closing the card does not resurrect the dismissed duplicate banner for that question.
  await page.escape()
  assert.equal(page.card(), null)
  assert.deepEqual([page.titles(), page.seen], [[], ["Notice mail"]])

  // When no card is in view (or its chunk fails to load), the question's banner still arrives on desktop.
  const Opening = () => { useCardOnScreen(request("two"), [request("two")], false); return null }
  await page.draw(<Opening />, [entry("two")])
  assert.deepEqual([page.titles(), page.sounds()], [[], 3], "waits while its card is opening")
  await act(async () => { await new Promise(done => setTimeout(done, CARD_OPENING_WAIT_MS + 100)) })
  assert.deepEqual([page.titles(), page.sounds()], [["Question two"], 3], "appears when its card is not in view")
})

test("row 2576: rendered app_install NotificationBanner uses Store catalog displayName (Sheets) rather than fallback Univer", async t => {
  const { createDataStore, storeCatalogResource } = await import("@chariox/terminal-domain")
  const { DataProvider } = await import("./data/data-context.js")
  const { NotificationBanner } = await import("./notification-banner.js")
  const store = createDataStore({ principal: "person-1", persistence: null })
  store.put(storeCatalogResource, "k1" as KernelId, undefined, {
    storeUrl: "https://store.example",
    generatedAtMs: 1_800_000_000_000,
    expiresAtMs: 1_802_592_000_000,
    publisher: { id: "com.chariox", name: "Chariox", keyId: "prod-1", verified: true },
    apps: [{
      appId: "com.chariox.univer",
      displayName: "Sheets",
      summary: "Spreadsheets",
      category: "Productivity",
      version: "1.0.1",
      publisher: { id: "com.chariox", name: "Chariox", keyId: "prod-1", verified: true },
      runtimeEngine: "wasm",
      iconDataUrl: null,
      status: "not_installed",
      installationId: null,
      installedVersion: null,
      generation: null,
    }],
  })
  const installEntry = {
    key: "k1:install-sheets",
    kernel: { id: "k1", name: "box-1" },
    answerable: true,
    card: {
      kind: "needs_you",
      id: "install-sheets",
      cardId: "install-sheets",
      snoozedUntilMs: null,
      roomId: "room-1",
      origin: { kind: "app", label: "Univer", appId: "com.chariox.univer", appName: "Univer", agentId: null, agentName: null, roomTitle: null, itemTarget: null },
      interaction: {
        id: "install-sheets",
        kind: "choice",
        cardType: "app_install",
        title: "Install App",
        message: "Install this App with the declared capabilities?",
        askerName: "",
        requestedAtMs: 1_700_000_000_000,
        choices: [],
        appInstall: {
          requestId: "req-sheets",
          operation: "install",
          review: { appId: "com.chariox.univer", publisherId: "com.chariox", publisherName: "Chariox", version: "1.0.1", capabilities: { filePicker: true } },
        },
      },
    },
  } as unknown as InboxEntry
  const page = document.createElement("div")
  const root = createRoot(page)
  document.body.append(page)
  t.after(async () => { await act(async () => root.unmount()); page.remove() })
  await act(async () => {
    root.render(
      <DataProvider store={store}>
        <NotificationBanner entry={installEntry} compact={false} audible={false} autoHideMs={0} onOpen={() => {}} onClose={() => {}} />
      </DataProvider>,
    )
  })
  assert.equal(page.querySelector("[data-banner-sender]")?.textContent, "Sheets")
  assert.equal(page.querySelector("[data-banner-title]")?.textContent, "Install Sheets?")
  assert.doesNotMatch(page.textContent ?? "", /Univer/i)
})

test("row 1912: a card whose code takes long does not leave the person without a word", async t => {
  const Opening = () => { useCardOnScreen(request("one"), [request("one")], false); return null }
  const page = await cardAndBanners(t)
  await page.draw(<Opening />, [entry("one")])
  assert.deepEqual([page.titles(), page.sounds()], [[], 1], "it waits for its card, its sound does not")
  await act(async () => { await new Promise(done => setTimeout(done, CARD_OPENING_WAIT_MS + 100)) })
  assert.deepEqual([page.titles(), page.sounds()], [["Question one"], 1])
})

const installInboxEntry = (id: string, atMs = 0) => ({
  key: `k1:${id}`,
  kernel: { id: "k1", name: "studio" },
  answerable: true,
  card: {
    kind: "needs_you",
    id,
    cardId: id,
    snoozedUntilMs: null,
    roomId: "",
    origin: { kind: "app", label: "Sheets", appId: "com.chariox.sheets", appName: "Sheets", agentId: null, agentName: null, roomTitle: null, itemTarget: null },
    interaction: {
      id,
      kind: "choice",
      cardType: "app_install",
      title: "Install App",
      message: "Install this App with the declared capabilities?",
      askerName: "",
      requestedAtMs: 1_700_000_000_000 + atMs,
      choices: [],
      appInstall: {
        requestId: `req-${id}`,
        operation: "install",
        review: { appId: "com.chariox.sheets", displayName: "Sheets", publisherId: "com.chariox", publisherName: "Chariox", version: "1.0.1", capabilities: {} },
      },
    },
  },
}) as unknown as InboxEntry

const installPopupRequest = (id: string, origin = "k1") => ({
  key: `${origin}:${id}`,
  origin,
  remainingMs: 60_000,
  confirmed: true,
  answer: async () => {},
  prompt: {
    interactionId: id,
    kind: "app_install",
    sessionId: "",
    title: "Install Sheets?",
    message: "Install this App with the declared capabilities?",
    approveChoiceId: "approve",
    refuseChoiceId: "decline",
    requestedAtMs: 1_700_000_000_000,
    expiresAtMs: Number.MAX_SAFE_INTEGER,
    appInstall: {
      requestId: `req-${id}`,
      operation: "install",
      review: { appId: "com.chariox.sheets", displayName: "Sheets", publisherId: "com.chariox", publisherName: "Chariox", version: "1.0.1", capabilities: {} },
    },
  },
}) as unknown as PasskeyPopupEntry

test("row 2891: opensOwnCard matches app_install and sibling PasskeyPopup requests, not ordinary questions", () => {
  assert.equal(opensOwnCard(installInboxEntry("inst-check")), true)
  assert.equal(opensOwnCard(entry("ordinary")), false)
  assert.equal(opensOwnCard(notice("n1", 0)), false)
  const passkeyEntry = {
    ...entry("pk-1"),
    card: {
      ...entry("pk-1").card,
      interaction: {
        ...(entry("pk-1").card as unknown as { interaction: Record<string, unknown> }).interaction,
        choices: [{ id: "approve", label: "Approve", style: "primary", requiresPasskey: true, unlock: null }],
      },
    },
  } as unknown as InboxEntry
  const vaultSecretPromptEntry = {
    ...entry("vault-sec-1"),
    card: {
      ...entry("vault-sec-1").card,
      interaction: {
        ...(entry("vault-sec-1").card as unknown as { interaction: Record<string, unknown> }).interaction,
        cardType: "vault_secret_request",
        customChoice: { id: "secret", label: "Secret", placeholder: "", minLength: 1, maxLength: null, secret: true },
      },
    },
  } as unknown as InboxEntry
  const roomSecretEntry = {
    ...entry("vault-unlock-1"),
    card: {
      ...entry("vault-unlock-1").card,
      interaction: {
        ...(entry("vault-unlock-1").card as unknown as { interaction: Record<string, unknown> }).interaction,
        cardType: "card_action",
        customChoice: { id: "secret", label: "Passphrase", placeholder: "", minLength: 1, maxLength: null, secret: true },
      },
    },
  } as unknown as InboxEntry
  const nonAnswerableInstall = { ...installInboxEntry("inst-readonly"), answerable: false } as unknown as InboxEntry
  assert.equal(opensOwnCard(passkeyEntry), true)
  assert.equal(opensOwnCard(vaultSecretPromptEntry), true)
  assert.equal(opensOwnCard(roomSecretEntry), false, "Room-scoped secret cards never open PasskeyPopup")
  assert.equal(opensOwnCard(nonAnswerableInstall), false, "non-answerable entries cannot open PasskeyPopup")
})

test("row 2891: Room-scoped secret cards (e.g. Vault unlock) show their banner immediately instead of waiting behind their sound", async t => {
  const page = await cardAndBanners(t, false)
  const roomSecret = {
    ...entry("vault-unlock"),
    card: {
      ...entry("vault-unlock").card,
      interaction: {
        ...(entry("vault-unlock").card as unknown as { interaction: Record<string, unknown> }).interaction,
        cardType: "card_action",
        customChoice: { id: "passphrase", label: "Passphrase", placeholder: "", minLength: 1, maxLength: null, secret: true },
      },
    },
  } as unknown as InboxEntry
  await page.show([], [roomSecret])
  assert.deepEqual([page.titles(), page.sounds()], [["Question vault-unlock"], 1], "banner appears at once with its chime")
})

test("row 2891: slow-machine PasskeyHub arrival and late-loading CardOpening share one combined CARD_OPENING_WAIT_MS budget", async t => {
  const page = await cardAndBanners(t, false)
  const item = installInboxEntry("inst-slow")
  await page.show([], [item])
  assert.deepEqual([page.titles(), page.seen], [[], []], "waits for PasskeyHub at t=0")
  await act(async () => { await new Promise(done => setTimeout(done, 600)) })
  assert.deepEqual(page.titles(), [], "still waiting at 600 ms")
  // PasskeyHub arrives at 600 ms while the popup chunk is still loading (open: false).
  const Opening = () => { useCardOnScreen(installPopupRequest("inst-slow"), [installPopupRequest("inst-slow")], false); return null }
  await page.draw(<Opening />, [item])
  assert.deepEqual(page.titles(), [], "still held while chunk loads within the remaining 400 ms")
  // 550 ms later (1,150 ms total from arrival, well before a doubled 1,600 ms timer) the fallback banner must appear.
  await act(async () => { await new Promise(done => setTimeout(done, 550)) })
  assert.deepEqual(page.titles(), ["Install Sheets?"], "combined wait must not stretch past one CARD_OPENING_WAIT_MS budget")
})

test("row 2891: non-answerable install cards and views without PasskeyHub show their banner immediately", async t => {
  const withHub = await cardAndBanners(t, false, true)
  const nonAnswerable = { ...installInboxEntry("inst-guest"), answerable: false } as unknown as InboxEntry
  await withHub.show([], [nonAnswerable])
  assert.deepEqual(withHub.titles(), ["Install Sheets?"], "non-answerable card does not wait for a popup it cannot open")

  const withoutHub = await cardAndBanners(t, false, false)
  await withoutHub.show([], [installInboxEntry("inst-no-hub")])
  assert.deepEqual(withoutHub.titles(), ["Install Sheets?"], "view without PasskeyHub does not delay banner")
})

test("row 2917: an already-open inline question card hides its top notice without marking it read or answered, and brings it back if the Room closes unanswered", async t => {
  for (const compact of [false, true]) {
    let markedRead = 0, dismissedCard = 0
    const spyTargets = { ...targets, onMarkRead: () => { markedRead += 1 }, onDismiss: () => { dismissedCard += 1 } } as BannerTargets
    const page = await cardAndBanners(t, compact, true, spyTargets)
    const OpenRoomQuestion = ({ ids, visible }: { readonly ids: readonly string[]; readonly visible: boolean }) => {
      useOpenQuestionCards("k1", "kernel-access", ids, visible)
      return null
    }

    // 1) Question card already open in the active Room when the inbox item arrives -> no top notice, unrelated notice still shows.
    await page.draw(<OpenRoomQuestion ids={["q-open"]} visible={true} />, [entry("q-open"), notice("mail", 10)])
    assert.deepEqual(page.titles(), ["Notice mail"], `${compact ? "phone" : "desktop"}: open inline question card hides its own top notice while unrelated notices still show`)
    assert.equal(page.seen.includes("Question q-open"), false, "no top notice flashed for the already-open question card")
    await page.close()
    assert.deepEqual(page.titles(), [])
    // Closing the Room while q-open is still unanswered brings its top notice back without marking it read/answered.
    await page.draw(<OpenRoomQuestion ids={[]} visible={true} />, [entry("q-open")])
    assert.deepEqual(page.titles(), ["Question q-open"], "closing the Room without answering brings the top notice back")
    await page.close()
    assert.deepEqual(page.titles(), [])

    // 2) Top notice already standing when the user opens the Room containing that question card -> top notice hides while open, and comes back if the Room closes unanswered.
    await page.draw(<OpenRoomQuestion ids={[]} visible={true} />, [entry("q-later")])
    assert.deepEqual(page.titles(), ["Question q-later"], "top notice shows while its Room is not open")
    const soundsBeforeOpen = page.sounds()
    await page.draw(<OpenRoomQuestion ids={["q-later"]} visible={true} />, [entry("q-later")])
    assert.deepEqual(page.titles(), [], "top notice hides immediately once the same question card opens")
    await page.draw(<OpenRoomQuestion ids={[]} visible={true} />, [entry("q-later")])
    assert.deepEqual(page.titles(), ["Question q-later"], "top notice comes back when the Room closes without answering")
    assert.equal(page.sounds(), soundsBeforeOpen, "returning top notice does not chime a second time")
    assert.deepEqual([markedRead, dismissedCard], [0, 0], "hiding the top notice for an open question card never marks the question read or dismissed")

    // 3) Backgrounded/hidden Room (visible=false) must NOT suppress the top notice.
    await page.draw(<OpenRoomQuestion ids={["q-hidden"]} visible={false} />, [entry("q-hidden")])
    assert.deepEqual(page.titles(), ["Question q-hidden"], "hidden Room still raises top notice")
  }
})

test("row 2917: PasskeyPopup card matches kernel-scoped inbox roomId across empty string and kernel-access", () => {
  const popupEmptySession = { key: "k1:ka-1", open: true, requests: [{ origin: "k1", sessionId: "", interactionId: "ka-1" }] }
  const popupKernelAccessSession = { key: "k1:ka-2", open: true, requests: [{ origin: "k1", sessionId: "kernel-access", interactionId: "ka-2" }] }
  assert.equal(isInCard(popupEmptySession, entry("ka-1")), true, "empty sessionId in PasskeyPopup matches kernel-access roomId in PersonInbox")
  assert.equal(isInCard(popupKernelAccessSession, installInboxEntry("ka-2")), true, "kernel-access sessionId in PasskeyPopup matches empty roomId in PersonInbox")
  const otherRoomEntry = { ...entry("ka-1"), card: { ...entry("ka-1").card, roomId: "room-other" } } as unknown as InboxEntry
  assert.equal(isInCard(popupEmptySession, otherRoomEntry), false, "different real Room IDs must never match")
})

test("row 2891: an App install card arriving in person_inbox ahead of PasskeyHub never flashes a banner before the install card opens, on desktop or phone", async t => {
  for (const compact of [false, true]) {
    const page = await cardAndBanners(t, compact)
    const item = installInboxEntry(`inst-${compact ? "phone" : "desk"}`)
    // Inbox arrives first (cardOnScreen is still null for ~0.4 s while PasskeyHub catches up).
    await page.show([], [item])
    assert.deepEqual([page.titles(), page.seen], [[], []], `${compact ? "phone" : "desktop"}: no banner flash while install card is on its way`)

    // Unrelated notice still renders on desktop while the install card is arriving.
    if (!compact) {
      await page.show([], [item, notice("mail", 10)])
      assert.deepEqual(page.titles(), ["Notice mail"])
      await page.close()
      assert.deepEqual(page.titles(), [])
    }

    // Install card arrives ~400 ms later before CARD_OPENING_WAIT_MS expires.
    await act(async () => { await new Promise(done => setTimeout(done, 400)) })
    assert.deepEqual(page.titles(), [], "still no flash at 400 ms")
    await page.show([installPopupRequest(item.card.cardId)], [item])
    assert.ok(page.card(), "install card stands")
    assert.deepEqual(page.titles(), [], "no duplicate banner once install card opens")
    assert.equal(page.seen.some(title => title.includes("Sheets")), false, "install banner never flashed into the DOM")

    // Once the card closes, the dismissed banner never resurrects.
    await page.show([], [item])
    assert.equal(page.card(), null)
    assert.deepEqual(page.titles(), [])
  }
})

test("row 2891: if an App install card never opens within the grace window, its fallback banner still appears", async t => {
  const page = await cardAndBanners(t, false)
  const item = installInboxEntry("inst-fallback")
  await page.show([], [item])
  assert.deepEqual([page.titles(), page.seen], [[], []], "waits for install card")
  await act(async () => { await new Promise(done => setTimeout(done, CARD_OPENING_WAIT_MS + 100)) })
  assert.deepEqual(page.titles(), ["Install Sheets?"], "fallback banner appears when install card never arrives")
})
