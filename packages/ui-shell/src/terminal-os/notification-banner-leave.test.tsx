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
import { CARD_OPENING_WAIT_MS, useCardOnScreen } from "./passkey-card-on-screen.js"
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
  await page.show([entry("one-after")])
  await page.close()
  assert.equal(page.leaving().length, 1)
  await page.show([entry("one-after")], true)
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
async function cardAndBanners(t: { after(run: () => unknown): void }, compact = true) {
  const page = document.createElement("div"), root = createRoot(page), seen: string[] = [], globals = globalThis as { AudioContext?: unknown }, real = globals.AudioContext
  let sounds = 0
  const node = () => ({ connect() {}, start() {}, stop() {}, frequency: { setValueAtTime() {}, exponentialRampToValueAtTime() {} }, gain: { setValueAtTime() {}, exponentialRampToValueAtTime() {} } })
  globals.AudioContext = class { state = "running"; currentTime = 0; destination = {}; constructor() { sounds += 1 } createOscillator = node; createGain = node; close = async () => {} }
  page.className = "terminal-os"
  document.body.append(page)
  const titles = () => [...page.querySelectorAll("[data-notification-banner] [data-banner-title]")].map(item => item.textContent ?? "")
  const watch = new window.MutationObserver(changes => { for (const change of changes) for (const added of change.addedNodes) for (const title of (added as Element).querySelectorAll?.("[data-notification-banner] [data-banner-title]") ?? []) seen.push(title.textContent ?? "") })
  watch.observe(page, { childList: true, subtree: true })
  t.after(async () => { watch.disconnect(); await act(async () => root.unmount()); page.remove(); globals.AudioContext = real })
  const draw = (card: React.ReactNode, entries: readonly InboxEntry[]) => act(async () => root.render(<div className="shell"><div className="shell-overlay" />{card}<NotificationBanners waiting={waiting} entries={entries} loadedKernels={loadedKernels} doNotDisturb={false} quietKernels={quietKernels} hidden={false} compact={compact} targets={targets} /></div>))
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

test("row 2602: no duplicate banner while the same question stands with its buttons in the open Inbox; banner appears when Inbox is closed, filtered, or on another tab", async t => {
  const { createDataStore } = await import("@chariox/terminal-domain")
  const { DataProvider } = await import("./data/data-context.js")
  const { NotificationCenterWindow } = await import("./notification-center/notification-center-window.js")
  const question = (id: string, title = `Question ${id}`, originKind: "assistant" | "room_agent" = "assistant") => ({
    key: `k1:${id}`,
    kernel: { id: "k1", name: "studio", availability: { listed: true, reachable: true } },
    answerable: true,
    card: {
      kind: "needs_you", id, cardId: id, snoozedUntilMs: null, roomId: "room-1",
      origin: originKind === "assistant"
        ? { kind: "assistant", label: "Assistant 14", appId: null, appName: null, agentId: "a1", agentName: "Assistant 14", roomTitle: null, itemTarget: null }
        : { kind: "room_agent", label: "Room Agent", appId: null, appName: null, agentId: "a2", agentName: "Room Agent", roomTitle: "Work", itemTarget: null },
      interaction: {
        id, kind: "choice", cardType: "Question", title, message: "Pick a colour", askerName: originKind === "assistant" ? "Assistant 14" : "Room Agent",
        requestedAtMs: 1_700_000_000_000,
        choices: [{ id: "blue", label: "Blue", style: "primary", requiresPasskey: false, unlock: null }, { id: "green", label: "Green", style: null, requiresPasskey: false, unlock: null }],
        customChoice: null,
      },
    },
  }) as unknown as InboxEntry
  const kernel = { id: "k1" as KernelId, name: "studio", availability: { listed: true, reachable: true }, connectivity: { state: "connected" }, projects: [] }
  const nav = {
    kernels: { get: () => ({ byId: {}, order: [] }), subscribe: () => () => {} },
    watchKernelResource: () => () => {},
    requestKernel: async () => ({}),
  } as unknown as Parameters<typeof NotificationCenterWindow>[0]["navigator"]

  for (const compact of [false, true]) {
    await t.test(compact ? "phone" : "desktop", async st => {
      const store = createDataStore({ principal: "person-1", persistence: null })
      const inboxWindow = (entries: readonly InboxEntry[], active: boolean) => (
        <DataProvider store={store}>
          <NotificationCenterWindow
            navigator={nav}
            kernels={[kernel as never]}
            machines={undefined}
            entries={entries}
            openRoom={() => {}}
            openPage={() => {}}
            openTurn={() => {}}
            roomBrowser={undefined}
            notify={() => {}}
            active={active}
          />
        </DataProvider>
      )
      const page = await cardAndBanners(st, compact)
      const q1 = question("color-1", "Color")
      // 1. Inbox open on screen showing Color with its answer buttons: 0 banners, 1 chime.
      await page.draw(inboxWindow([q1], true), [q1])
      assert.ok(document.querySelector('[data-notification-center] [data-choice-id="blue"]'), "buttons stand in Inbox")
      assert.deepEqual([page.titles(), page.seen, page.sounds()], [[], [], 1], "no duplicate banner over open Inbox")

      // 2. Unrelated notice still banners while Inbox is open.
      await page.draw(inboxWindow([q1, notice("mail", 20)], true), [q1, notice("mail", 20)])
      assert.deepEqual([page.titles(), page.sounds()], [["Notice mail"], 2], "unrelated notice still banners")
      await page.close()
      assert.deepEqual(page.titles(), [])

      // 3. When Inbox is not active, a new question DOES raise its banner.
      const q2 = question("color-2", "Second question")
      await page.draw(inboxWindow([q1, q2], false), [q1, q2])
      assert.deepEqual([page.titles(), page.sounds()], [["Second question"], 3], "banner appears when Inbox is closed")

      // 4. Opening Inbox while that banner stands takes the duplicate banner away at once.
      await page.draw(inboxWindow([q1, q2], true), [q1, q2])
      assert.deepEqual(page.titles(), [], "standing banner leaves once Inbox shows the question")

      // 5. Filtering Inbox to "Room agents" hides Assistant questions, so a new Assistant question banners.
      await act(async () => { document.querySelector<HTMLButtonElement>('[data-filter-menu="origin"]')!.click() })
      await act(async () => { document.querySelector<HTMLButtonElement>('[data-origin-filter="room_agent"]')!.click() })
      const qFiltered = question("color-filtered", "Filtered question", "assistant")
      await page.draw(inboxWindow([q1, q2, qFiltered], true), [q1, q2, qFiltered])
      assert.deepEqual(page.titles(), ["Filtered question"], "banner appears when question is hidden by active filter")
      await page.close()

      // 6. Switching away from Inbox tab (to Subscriptions) lets a new question banner; switching back clears it.
      const subsTab = document.querySelector<HTMLButtonElement>('[data-center-tab="subscriptions"]')!
      await act(async () => { subsTab.click() })
      const q3 = question("color-3", "Third question", "room_agent")
      await page.draw(inboxWindow([q1, q2, qFiltered, q3], true), [q1, q2, qFiltered, q3])
      assert.deepEqual(page.titles(), ["Third question"], "banner appears when Notifications is on Subscriptions tab")

      const inboxTab = document.querySelector<HTMLButtonElement>('[data-center-tab="inbox"]')!
      await act(async () => { inboxTab.click() })
      assert.deepEqual(page.titles(), [], "switching back to Inbox clears standing duplicate banner")
    })
  }
})

test("row 2602: minimised Inbox, Inbox behind another window, Inbox on another desktop, and undrawn questions never swallow banners", async t => {
  const { createDataStore } = await import("@chariox/terminal-domain")
  const { initialShellState, openWindow, minimizeWindow, toggleWindowMaximized, addDesk, switchDesk } = await import("@chariox/terminal-os-model")
  const { DataProvider } = await import("./data/data-context.js")
  const { Desktop, isWindowCovered } = await import("./desktop.js")
  const { NotificationCenterWindow } = await import("./notification-center/notification-center-window.js")
  const { emptyFavoriteEntries } = await import("./favorite-entries.js")
  const question = (id: string, title = `Question ${id}`) => ({
    key: `k1:${id}`,
    kernel: { id: "k1", name: "studio", availability: { listed: true, reachable: true } },
    answerable: true,
    card: {
      kind: "needs_you", id, cardId: id, snoozedUntilMs: null, roomId: "room-1",
      origin: { kind: "assistant", label: "Assistant 14", appId: null, appName: null, agentId: "a1", agentName: "Assistant 14", roomTitle: null, itemTarget: null },
      interaction: {
        id, kind: "choice", cardType: "Question", title, message: "Pick a colour", askerName: "Assistant 14",
        requestedAtMs: 1_700_000_000_000,
        choices: [{ id: "blue", label: "Blue", style: "primary", requiresPasskey: false, unlock: null }, { id: "green", label: "Green", style: null, requiresPasskey: false, unlock: null }],
        customChoice: null,
      },
    },
  }) as unknown as InboxEntry
  const kernel = { id: "k1" as KernelId, name: "studio", availability: { listed: true, reachable: true }, connectivity: { state: "connected" }, projects: [] }
  const nav = {
    kernels: { get: () => ({ byId: {}, order: [] }), subscribe: () => () => {} },
    watchKernelResource: () => () => {},
    requestKernel: async () => ({}),
  } as unknown as Parameters<typeof NotificationCenterWindow>[0]["navigator"]
  const noopDesktopActions = {
    popOutWindow: () => {},
    setFloatRect: () => {},
    focusWindow: () => {},
    selectTab: () => {},
    closeTab: () => {},
    closeWindow: () => {},
    maximizeWindow: () => {},
    minimizeWindow: () => {},
    arrangeTabs: () => {},
    swapWindows: () => {},
    resizeSplit: () => {},
    moveTab: () => {},
    detachTab: () => {},
  }
  const noopBuiltins = { kept: [], badges: {}, open: () => {}, menu: () => {}, beginDrag: () => {} }
  const noopFavoriteActions = {} as Parameters<typeof Desktop>[0]["favoriteActions"]

  await t.test("desktop: minimised, behind maximized window, behind floating window, on another desktop", async st => {
    const store = createDataStore({ principal: "person-1", persistence: null })
    const page = await cardAndBanners(st, false)
    const renderDesks = (shell: ReturnType<typeof initialShellState>, entries: readonly InboxEntry[]) => (
      <DataProvider store={store}>
        {shell.desks.map(desk => {
          const deskActive = desk.id === shell.activeDeskId
          return (
            <Desktop
              key={desk.id}
              favorites={emptyFavoriteEntries}
              favoriteActions={noopFavoriteActions}
              apps={[]}
              openApp={() => {}}
              builtins={noopBuiltins}
              desk={desk}
              active={deskActive}
              compact={false}
              actions={noopDesktopActions}
              tabLabel={tab => String(tab.title ?? tab.id)}
              tabStatus={() => null}
              renderTab={(tab, _winId, _focused, tabActive = true, covered = false) =>
                tab.kind === "feature" && (tab.feature as { id?: string } | undefined)?.id === "notifications"
                  ? <NotificationCenterWindow navigator={nav} kernels={[kernel as never]} machines={undefined} entries={entries} openRoom={() => {}} openPage={() => {}} openTurn={() => {}} roomBrowser={undefined} notify={() => {}} active={deskActive && tabActive && !covered} />
                  : <div data-other-window={tab.id} />
              }
            />
          )
        })}
      </DataProvider>
    )

    // Base state: Notifications window open on Desk 1 alongside another window.
    let shell = openWindow(initialShellState(), { id: "tab-inbox", title: "Notifications", kind: "feature", feature: { id: "notifications" } })
    const inboxWinId = shell.desks[0]!.windows[0]!.id
    shell = openWindow(shell, { id: "tab-other", title: "Settings", kind: "feature", feature: { id: "settings" } })
    const otherWinId = shell.desks[0]!.windows.find(w => w.id !== inboxWinId)!.id

    // Visible beside Settings: no duplicate banner.
    const q0 = question("vis-0", "Visible beside Settings")
    await page.draw(renderDesks(shell, [q0]), [q0])
    assert.deepEqual(page.titles(), [], "uncovered Inbox beside Settings suppresses duplicate banner")

    // 1. Minimised Inbox: new question DOES banner.
    const minimizedShell = minimizeWindow(shell, inboxWinId)
    const qMin = question("vis-min", "Minimised Inbox question")
    await page.draw(renderDesks(minimizedShell, [q0, qMin]), [q0, qMin])
    assert.deepEqual(page.titles(), ["Minimised Inbox question"], "minimised Inbox never swallows banner")
    await page.close()

    // 2a. Behind another maximized window: new question DOES banner.
    const maxOtherShell = toggleWindowMaximized(shell, otherWinId)
    const qMax = question("vis-max", "Behind maximized window")
    await page.draw(renderDesks(maxOtherShell, [q0, qMin, qMax]), [q0, qMin, qMax])
    assert.deepEqual(page.titles(), ["Behind maximized window"], "Inbox behind maximized window never swallows banner")
    await page.close()

    // 2b. Behind a floating window covering Inbox's rect: new question DOES banner.
    const desk0 = shell.desks[0]!
    const coveredByFloatShell = {
      ...shell,
      desks: [{
        ...desk0,
        windows: desk0.windows.map(frame => frame.id === otherWinId
          ? { ...frame, float: { x: 0, y: 0, w: 0.7, h: 0.8 }, z: 5 }
          : frame),
      }, ...shell.desks.slice(1)] as typeof shell.desks,
    }
    const qFloat = question("vis-float", "Behind floating window")
    await page.draw(renderDesks(coveredByFloatShell, [q0, qMin, qMax, qFloat]), [q0, qMin, qMax, qFloat])
    assert.deepEqual(page.titles(), ["Behind floating window"], "Inbox behind overlapping floating window never swallows banner")

    // Moving the float away (non-overlapping right half while Inbox is on left) clears the standing banner.
    assert.equal(isWindowCovered({ id: "a", rect: { x: 0, y: 0, w: 0.5, h: 1 }, z: 0 }, [{ id: "b", rect: { x: 0.5, y: 0, w: 0.5, h: 1 }, z: 2 }], false), false)
    assert.equal(isWindowCovered({ id: "a", rect: { x: 0, y: 0, w: 0.5, h: 1 }, z: 0 }, [{ id: "b", rect: { x: 0.4, y: 0, w: 0.5, h: 1 }, z: 2 }], false), true)
    await page.draw(renderDesks(shell, [q0, qMin, qMax, qFloat]), [q0, qMin, qMax, qFloat])
    assert.deepEqual(page.titles(), [], "uncovering Inbox clears the standing duplicate banner")

    // 3. On another desktop: switching to Desk 2 lets new question banner; switching back to Desk 1 clears it.
    let twoDesks = addDesk(shell)
    const desk2Id = twoDesks.desks[1]!.id
    twoDesks = switchDesk(twoDesks, desk2Id)
    const qDesk = question("vis-desk", "Other desktop question")
    await page.draw(renderDesks(twoDesks, [q0, qMin, qMax, qFloat, qDesk]), [q0, qMin, qMax, qFloat, qDesk])
    assert.deepEqual(page.titles(), ["Other desktop question"], "Inbox on inactive desktop never swallows banner")

    const backOnDesk1 = switchDesk(twoDesks, shell.desks[0]!.id)
    await page.draw(renderDesks(backOnDesk1, [q0, qMin, qMax, qFloat, qDesk]), [q0, qMin, qMax, qFloat, qDesk])
    assert.deepEqual(page.titles(), [], "switching back to Inbox desktop clears standing banner")
  })

  await t.test("phone: behind another window & question not yet drawn in Inbox list", async st => {
    const { compactScreen } = await import("./use-compact.js")
    const prevMatchMedia = window.matchMedia
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      value: (query: string) => ({
        matches: query === compactScreen,
        media: query,
        addEventListener: () => {},
        removeEventListener: () => {},
      }),
    })
    st.after(() => {
      if (prevMatchMedia) Object.defineProperty(window, "matchMedia", { configurable: true, value: prevMatchMedia })
      else delete (window as { matchMedia?: unknown }).matchMedia
    })
    const store = createDataStore({ principal: "person-1", persistence: null })
    const page = await cardAndBanners(st, true)
    // Simulate a question arriving in NotificationBanners before NotificationCenterWindow has drawn it
    // (for example, trimmed beyond INITIAL_PHONE_CARDS=6 or before the list re-renders with the new entry).
    const initialSix = Array.from({ length: 6 }, (_, i) => question(`p-${i}`, `Card ${i}`))
    const seventh = question("p-7", "Seventh undrawn question")
    const inboxOnly = (entries: readonly InboxEntry[], active: boolean) => (
      <DataProvider store={store}>
        <NotificationCenterWindow navigator={nav} kernels={[kernel as never]} machines={undefined} entries={entries} openRoom={() => {}} openPage={() => {}} openTurn={() => {}} roomBrowser={undefined} notify={() => {}} active={active} />
      </DataProvider>
    )
    // All 6 fit in INITIAL_PHONE_CARDS and are drawn -> 0 banners.
    await page.draw(inboxOnly(initialSix, true), initialSix)
    assert.deepEqual(page.titles(), [], "first 6 drawn questions suppress duplicate banners")

    // 7th arrives while phone list has only drawn the first 6 (not yet drawn in DOM) -> banner MUST show!
    await page.draw(inboxOnly([...initialSix, seventh], true), [...initialSix, seventh])
    assert.equal(Boolean(document.querySelector('[data-interaction-id="p-7"]')), false, "7th card is not drawn yet")
    assert.deepEqual(page.titles(), ["Seventh undrawn question"], "question not yet drawn in Inbox list still banners")
    await page.close()

    // Also test a newly arrived question that NotificationBanners sees before Inbox list has rendered it at all.
    const arrived = question("p-arrived", "Just arrived undrawn")
    await page.draw(inboxOnly(initialSix, true), [...initialSix, arrived])
    assert.deepEqual(page.titles(), ["Just arrived undrawn"], "newly arrived question not yet in Inbox list still banners")
    // Once Inbox renders it (e.g. list updates with it at top), the standing banner clears.
    await page.draw(inboxOnly([arrived, ...initialSix], true), [arrived, ...initialSix])
    assert.equal(Boolean(document.querySelector('[data-interaction-id="p-arrived"]')), true, "newly arrived card is now drawn")
    assert.deepEqual(page.titles(), [], "drawing the question in Inbox clears its standing banner")

    // On phone, another window focused in front hides Inbox via Desktop (`hidden=true`, `active=false`) -> banner shows!
    let phoneShell = openWindow(initialShellState(), { id: "tab-inbox", title: "Notifications", kind: "feature", feature: { id: "notifications" } })
    phoneShell = openWindow(phoneShell, { id: "tab-front", title: "Settings", kind: "feature", feature: { id: "settings" } })
    const qBehindPhone = question("p-behind", "Behind phone window")
    await page.draw(
      <DataProvider store={store}>
        <Desktop
          favorites={emptyFavoriteEntries}
          favoriteActions={noopFavoriteActions}
          apps={[]}
          openApp={() => {}}
          builtins={noopBuiltins}
          desk={phoneShell.desks[0]!}
          active
          compact
          actions={noopDesktopActions}
          tabLabel={tab => String(tab.title ?? tab.id)}
          tabStatus={() => null}
          renderTab={(tab, _winId, focused, tabActive = true, covered = false) =>
            tab.kind === "feature" && (tab.feature as { id?: string } | undefined)?.id === "notifications"
              ? <NotificationCenterWindow navigator={nav} kernels={[kernel as never]} machines={undefined} entries={[qBehindPhone]} openRoom={() => {}} openPage={() => {}} openTurn={() => {}} roomBrowser={undefined} notify={() => {}} active={tabActive && !covered && focused} />
              : <div data-other-window={tab.id} />
          }
        />
      </DataProvider>,
      [qBehindPhone],
    )
    assert.deepEqual(page.titles(), ["Behind phone window"], "Inbox behind another window on phone never swallows banner")
  })

  await t.test("wide and phone: scrolled-off question still banners, clears once buttons scroll into view, stays gone after scrolling away, and updates on resize", async st => {
    const store = createDataStore({ principal: "person-1", persistence: null })
    const makeRect = (top: number, bottom: number, left = 0, right = 360): DOMRect => ({
      x: left,
      y: top,
      top,
      bottom,
      left,
      right,
      width: Math.max(0, right - left),
      height: Math.max(0, bottom - top),
      toJSON: () => ({}),
    } as DOMRect)

    for (const compact of [false, true]) {
      await st.test(compact ? "phone" : "wide", async sst => {
        const page = await cardAndBanners(sst, compact)
        const viewWidth = compact ? 390 : 1200
        let viewportBottom = 600
        const cardTops = new Map<string, number>()

        const origRect = window.HTMLElement.prototype.getBoundingClientRect
        const origInnerW = Object.getOwnPropertyDescriptor(window, "innerWidth")
        const origInnerH = Object.getOwnPropertyDescriptor(window, "innerHeight")
        Object.defineProperty(window, "innerWidth", { configurable: true, get: () => viewWidth })
        Object.defineProperty(window, "innerHeight", { configurable: true, get: () => viewportBottom })
        Object.defineProperty(window.HTMLElement.prototype, "getBoundingClientRect", {
          configurable: true,
          value(this: HTMLElement) {
            if (this === document.documentElement || this === document.body) return makeRect(0, viewportBottom, 0, viewWidth)
            if (this.hasAttribute("data-notification-center") || this.classList.contains("center-view")) {
              return makeRect(60, viewportBottom, 0, viewWidth)
            }
            const cardEl = this.hasAttribute("data-interaction-id") ? this : this.closest<HTMLElement>("[data-interaction-id]")
            if (cardEl) {
              const id = cardEl.getAttribute("data-interaction-id")!
              const top = cardTops.get(id) ?? 100
              if (this === cardEl) return makeRect(top, top + 200, 16, viewWidth - 16)
              if (this.classList.contains("center-card-actions") || this.classList.contains("center-card-foot")) {
                return makeRect(top + 150, top + 190, 16, viewWidth - 16)
              }
            }
            return makeRect(0, 0, 0, 0)
          },
        })
        sst.after(() => {
          Object.defineProperty(window.HTMLElement.prototype, "getBoundingClientRect", { configurable: true, value: origRect })
          if (origInnerW) Object.defineProperty(window, "innerWidth", origInnerW)
          if (origInnerH) Object.defineProperty(window, "innerHeight", origInnerH)
        })

        const renderInbox = (entries: readonly InboxEntry[]) => (
          <DataProvider store={store}>
            <NotificationCenterWindow navigator={nav} kernels={[kernel as never]} machines={undefined} entries={entries} openRoom={() => {}} openPage={() => {}} openTurn={() => {}} roomBrowser={undefined} notify={() => {}} active={true} />
          </DataProvider>
        )

        // 1. Existing card visible inside scroll area suppresses its banner, and stays gone if scrolled away later.
        const qVis = question("scroll-vis", "Already visible question")
        cardTops.set("scroll-vis", 100)
        await page.draw(renderInbox([qVis]), [qVis])
        assert.deepEqual(page.titles(), [], "visible card with answer buttons in view suppresses banner")

        // Scroll down so qVis is now off-screen above, and a brand-new question arrives at top (also scrolled above).
        cardTops.set("scroll-vis", -900)
        const qOffTop = question("scroll-off-top", "New top question while scrolled down")
        cardTops.set("scroll-off-top", -600)
        await page.draw(renderInbox([qOffTop, qVis]), [qOffTop, qVis])
        assert.equal(Boolean(document.querySelector('[data-interaction-id="scroll-off-top"]')), true, "card is mounted in DOM")
        assert.deepEqual(page.titles(), ["New top question while scrolled down"], "scrolled-off new question MUST still banner and already-seen qVis stays gone")

        // 2. Scroll up so qOffTop and its answer buttons enter the visible scroll area -> standing banner clears!
        cardTops.set("scroll-off-top", 120)
        await act(async () => {
          document.querySelector("[data-notification-center]")!.dispatchEvent(new window.Event("scroll"))
        })
        assert.deepEqual(page.titles(), [], "scrolling the card's answer buttons into view clears its banner")

        // 3. Scroll back down -> once seen in view, its banner stays gone.
        cardTops.set("scroll-off-top", -600)
        await act(async () => {
          document.querySelector("[data-notification-center]")!.dispatchEvent(new window.Event("scroll"))
        })
        assert.deepEqual(page.titles(), [], "banner that was held back/cleared while visible stays gone after scrolling away")

        // 4. Card whose top is visible (top=440) but answer buttons are clipped below bottom (440+190=630 > 600) MUST banner;
        //    resizing the viewport taller brings the answer buttons into view and clears the banner!
        const qClipped = question("scroll-clipped", "Buttons clipped below fold")
        cardTops.set("scroll-clipped", 440)
        await page.draw(renderInbox([qClipped, qOffTop, qVis]), [qClipped, qOffTop, qVis])
        assert.deepEqual(page.titles(), ["Buttons clipped below fold"], "card whose answer buttons are below the scroll viewport still banners")

        viewportBottom = 720
        await act(async () => {
          window.dispatchEvent(new window.Event("resize"))
        })
        assert.deepEqual(page.titles(), [], "resizing the viewport so answer buttons are visible clears its banner")
      })
    }
  })
})
