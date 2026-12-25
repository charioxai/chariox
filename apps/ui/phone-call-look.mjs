// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The phone's display program draws a call itself while the page hangs (devices/linux-phone/bundle/lockdown/kiosk_own_picture.py).
// So that the change to the real call screen is not seen as a jump, its places, sizes and colours are measured on that screen, in a
// real browser. `node apps/ui/phone-call-look.mjs` writes them anew; phone-call-look.test.mjs fails when the call screen has changed.
import { existsSync, readFileSync, writeFileSync } from "node:fs"
import { join } from "node:path"
import { pathToFileURL } from "node:url"
import { build } from "esbuild"
import { chromium } from "playwright-core"

const root = join(import.meta.dirname, "../..")
const phone = join(root, "devices/linux-phone/bundle/lockdown")
export const lookPath = join(phone, "call-look.json")
export const executablePath = [process.env.CHROME_PATH, "/usr/bin/google-chrome", "/usr/bin/chromium", chromium.executablePath()].find(path => path && existsSync(path))
const origin = "http://127.0.0.1:4173"

/** What the display program draws of each screen: the name it knows it by, and where it is on the page. */
const parts = {
  ringing: {
    time: ".phone-status-bar .status-time", avatar: ".incoming-call-screen-badge .contacts-avatar", name: "h2",
    status: "[data-incoming-call-kicker]", decline: "[data-choice-id=decline]", answer: "[data-choice-id=answer]",
  },
  /** Only a number, or not even that. */
  ringing_unknown: {
    time: ".phone-status-bar .status-time", badge: ".incoming-call-screen-badge", badge_icon: ".incoming-call-screen-badge .icon", name: "h2",
    status: "[data-incoming-call-kicker]", decline: "[data-choice-id=decline]", answer: "[data-choice-id=answer]",
  },
  answered: {
    time: ".phone-status-bar .status-time", avatar: ".contacts-avatar", name: "h2", number: ".phone-incall-head small[dir=ltr]",
    status: "[data-call-status-line]", hang_up: "[data-action=phone-hangup]", hang_up_icon: "[data-action=phone-hangup] .icon",
  },
  locked: { time: ".phone-status-bar .status-time", clock: ".device-lock-time" },
}

const page = `
import { createElement as h } from "react"
import { createRoot } from "react-dom/client"
import { defaultThemeFor } from "@chariox/terminal-os-model"
import { formatDialNumber } from "@chariox/terminal-domain/phone"
import { DataProvider } from "@chariox/ui-shell/terminal-os/data/data-context"
import { lockScreenStyles } from "@chariox/ui-shell/terminal-os/lock-screen-styles"
import { phoneShellStyles } from "@chariox/ui-shell/terminal-os/phone-shell-styles"
import { CallScreen } from "@chariox/ui-shell/terminal-os/programs/phone/call-layer"
import { IncomingCallSurface } from "@chariox/ui-shell/terminal-os/programs/phone/incoming-call-surface"
import { PhoneInCall } from "@chariox/ui-shell/terminal-os/programs/phone/phone-in-call"
import { phoneProgramStyles } from "@chariox/ui-shell/terminal-os/programs/phone/phone-styles"
import { mountShellSheets } from "@chariox/ui-shell/terminal-os/shell-sheets"
import { paintTheme } from "@chariox/ui-shell/terminal-os/theme-paint"
const number = "+358401234567", nothing = () => {}
const store = { view: () => ({ state: "missing" }), holders: () => [], subscribe: () => () => {} }
const kernel = { id: "phone-1", name: "Phone", shared: false, connectivity: { state: "connected" }, availability: { listed: true } }
const interaction = (name, number) => ({ id: "call-ring-c1", cardType: "incoming_call", message: "Incoming call", title: "Call", requestedAtMs: 1, call: { number, contactName: name, machineId: "phone", machineName: "Phone" },
  choices: [{ id: "answer", label: "Answer", style: "primary" }, { id: "decline", label: "Decline", style: "danger" }, { id: "agent_answers", label: "Agent answers" }] })
const call = name => ({ call_id: "c1", state: "active", number, contact_name: name, handler: { kind: "person" }, started_at_ms: 0, answered_at_ms: 0, muted: false, speaker: false })
const bar = h("div", { className: "phone-status-bar", "data-locked": "true", style: { height: "var(--phone-status-height)" } }, h("span", { className: "phone-status-left" }, h("span", { className: "status-time" }, "12:34")))
const screens = {
  ringing: (name, caller = number) => h(IncomingCallSurface, { entries: [{ key: "k", kernel, answerable: true, card: { kind: "needs_you", origin: { kind: "chariox" }, interaction: interaction(name, caller) } }], device: { kind: "phone" }, compact: true, locked: true, localKernelId: "phone-1", pendingKeys: new Set(), onAnswer: nothing, onCallScreenDrawn: nothing }),
  ringing_unknown: caller => screens.ringing(null, caller),
  answered: name => h(CallScreen, { "aria-label": "Phone call" }, h("div", { className: "phone-window" }, h("div", { className: "phone-body", "data-phone-view": "incall" },
    h(PhoneInCall, { call: call(name), contactName: name, photo: null, lines: [], nowMs: 72000, busy: false, onToggleMute: nothing, onToggleSpeaker: nothing, onSendDtmf: nothing, onAnswer: nothing, onDecline: nothing, onHangup: nothing, onTakeOver: nothing })))),
  locked: () => h("div", { className: "device-lock-screen", "data-lock-stage": "cover" }, h("div", { className: "device-lock-cover" }, h("header", { className: "device-lock-hero" }, h("div", { className: "device-lock-date" }, "Friday"), h("h1", { className: "device-lock-time" }, "12:34")))),
}
export const numbers = raw => raw.map(number => [number, formatDialNumber(number)])
export function show(screen, base, name) {
  mountShellSheets(document)
  document.head.append(Object.assign(document.createElement("style"), { textContent: phoneShellStyles + phoneProgramStyles + lockScreenStyles }))
  const host = document.querySelector(".terminal-os")
  paintTheme(host, defaultThemeFor(base))
  createRoot(host).render(h(DataProvider, { store }, bar, screens[screen](name)))
}
`

/** Runs in the page: the box, letters and colours of each part. */
function measure(parts) {
  const colour = value => {
    const [r, g, b, a = 1] = value.match(/[\d.]+/g).map(Number)
    const byte = value.startsWith("color(srgb") ? part => Math.round(part * 255) : part => part
    return a === 1 ? `rgb(${byte(r)}, ${byte(g)}, ${byte(b)})` : `rgba(${byte(r)}, ${byte(g)}, ${byte(b)}, ${a})`
  }
  const ground = document.querySelector("dialog.call-layer, .device-lock-screen")
  const seen = { ground: { colours: { background: colour(getComputedStyle(ground).backgroundColor) } }, bar: { colours: { background: colour(getComputedStyle(document.querySelector(".phone-status-bar")).backgroundColor) } } }
  for (const [name, selector] of Object.entries(parts)) {
    const part = document.querySelector(selector), box = part.getBoundingClientRect(), style = getComputedStyle(part)
    if (part instanceof SVGElement) {
      const size = parseFloat(style.width), turn = style.transform === "none" ? 0 : Math.round(Math.atan2(...style.transform.match(/-?[\d.]+(e-?\d+)?/g).slice(0, 2).map(Number).reverse()) * 180 / Math.PI)
      seen[name] = {
        // A turned icon reaches over the edge of its own 24 units.
        box: { x: box.x + box.width / 2 - size * 17 / 24, y: box.y + box.height / 2 - size * 17 / 24, width: size * 34 / 24, height: size * 34 / 24 },
        svg: `<svg xmlns="http://www.w3.org/2000/svg" viewBox="-5 -5 34 34" fill="none" stroke="currentColor" stroke-width="${parseFloat(style.strokeWidth)}" stroke-linecap="${style.strokeLinecap}" stroke-linejoin="${style.strokeLinejoin}"><g transform="rotate(${turn} 12 12)">${part.innerHTML}</g></svg>`,
        colours: { text: colour(style.color) },
      }
      continue
    }
    // An empty box beside the letters stands on their line.
    const words = document.createTreeWalker(part, NodeFilter.SHOW_TEXT).nextNode(), beside = document.createElement("u"), foot = document.createElement("i")
    let line = {}
    if (words) {
      words.replaceWith(beside)
      beside.append(words, foot)
      foot.style.display = "inline-block"
      line = { line: foot.getBoundingClientRect().bottom, letters: parseFloat(style.fontSize) }
      beside.replaceWith(words)
    }
    seen[name] = {
      box: { x: box.x, y: box.y, width: box.width, height: box.height, ...line },
      text: part.textContent, weight: Number(style.fontWeight), ...(parseFloat(style.letterSpacing) ? { spacing: parseFloat(style.letterSpacing) / parseFloat(style.fontSize) } : {}), ...(style.fontVariantNumeric === "tabular-nums" ? { tabular: true } : {}),
      radius: Math.min(box.height / 2, style.borderTopLeftRadius.endsWith("%") ? box.height * parseFloat(style.borderTopLeftRadius) / 100 : parseFloat(style.borderTopLeftRadius)),
      colours: { text: colour(style.color), background: colour(style.backgroundColor), border: style.borderTopStyle === "none" || !parseFloat(style.borderTopWidth) ? "rgba(0, 0, 0, 0)" : colour(style.borderTopColor) },
    }
  }
  return seen
}

/** Runs in the page: an icon four times as large as `size`. GTK reads such a picture on every phone, an SVG only on some. */
async function paint({ svg, size, colour }) {
  const icon = new Image(), canvas = document.createElement("canvas")
  icon.src = "data:image/svg+xml," + encodeURIComponent(svg.replace("<svg ", `<svg width="${size * 4}" height="${size * 4}" color="${colour}" `))
  await icon.decode()
  canvas.width = canvas.height = Math.ceil(size * 4)
  canvas.getContext("2d").drawImage(icon, 0, 0)
  return canvas.toDataURL("image/png").split(",")[1]
}

const round = number => Number(number.toFixed(3))
const at = { width: 412, height: 869, status: 32 }
/** Who calls: one that fits on a line, and one that takes two. */
const callers = { ringing_unknown: ["+358401234567", "+358401234567890123456"] }
const callersOf = screen => callers[screen] ?? ["Anna Example", "Maximiliane Alexandra Example"]

/** Those of the test's pictures (devices/linux-phone/test/kiosk-own-picture.py). */
const shotNames = [["", undefined], ["-long", "Maximiliane von Hohenstein"], ["-longest", "Maximiliane Alexandra Philippa von Hohenstein-Example"]]
const shotsOf = screen => screen === "locked" ? shotNames.slice(0, 1) : screen === "ringing_unknown" ? [["", undefined], ["-long", callers.ringing_unknown[1]]] : shotNames

/** `shot`, when given, is called with each screen as the phone shows it, and `icon` with each icon as a picture. */
export async function phoneCallLook({ shot, icon } = {}) {
  const script = (await build({ stdin: { contents: page, resolveDir: join(root, "packages/ui-shell") }, bundle: true, write: false, format: "iife", globalName: "phone", platform: "browser", target: "es2022", define: { "import.meta.url": JSON.stringify(origin + "/client.js"), "process.env.NODE_ENV": '"production"' } })).outputFiles[0].text
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  try {
    const open = async (screen, base, { width, height, status, name = callersOf(screen)[0] }) => {
      const tab = await browser.newPage({ viewport: { width, height }, deviceScaleFactor: 2, isMobile: true, hasTouch: true })
      await tab.route("**/*", route => {
        const { pathname } = new URL(route.request().url())
        return route.fulfill(pathname.startsWith("/assets/fonts/")
          ? { body: readFileSync(join(root, "packages/ui-shell/src", pathname)) }
          : { contentType: "text/html", body: `<!doctype html><meta name="viewport" content="width=device-width"><div class="terminal-os" data-phone-status-bar="true" style="--phone-status-height:${status}px"></div>` })
      })
      await tab.goto(origin)
      await tab.addScriptTag({ content: script })
      await tab.evaluate(where => globalThis.phone.show(...where), [screen, base, name])
      await tab.locator(Object.values(parts[screen]).at(-1)).waitFor()
      await tab.evaluate(() => document.fonts.ready)
      return tab
    }
    const read = async (...where) => {
      const tab = await open(...where), seen = await tab.evaluate(measure, parts[where[0]])
      await tab.close()
      return seen
    }
    const look = {}
    await Promise.all(Object.keys(parts).map(async screen => {
      // Every place is a straight line in the width, the height and the status bar of the phone, and a caller
      // that takes a second line moves it once more: five pages tell it.
      const [light, dark, wide, high, notch, long] = await Promise.all([
        read(screen, "light", at), read(screen, "dark", at), read(screen, "light", { ...at, width: at.width - 20 }), read(screen, "light", { ...at, height: at.height - 40 }), read(screen, "light", { ...at, status: at.status + 8 }), read(screen, "light", { ...at, name: callersOf(screen)[1] }),
      ])
      look[screen] = Object.fromEntries(Object.entries(light).map(([name, { box, text, colours, ...rest }]) => {
        const line = edge => {
          const byWidth = (box[edge] - wide[name].box[edge]) / 20
          const byHeight = (box[edge] - high[name].box[edge]) / 40, byStatus = (notch[name].box[edge] - box[edge]) / 8
          const bySecondLine = long[name].box[edge] - box[edge]
          return [byWidth, byHeight, byStatus, bySecondLine, box[edge] - byWidth * at.width - byHeight * at.height - byStatus * at.status].map(round)
        }
        return [name, {
          ...rest, ...(rest.radius === undefined ? {} : { radius: round(rest.radius) }),
          ...(name === "name" ? { lineHeight: round(box.height) } : {}),
          ...(["Decline", "Answer"].includes(text) ? { text } : {}),
          ...(box ? { box: Object.fromEntries(Object.keys(box).map(edge => [edge, line(edge)])) } : {}),
          light: colours, dark: dark[name].colours,
        }]
      }))
    }))
    const tab = await open("ringing", "light", at)
    // How the page writes a number depends on its country: which codes have two digits (the others have three, +1 has one).
    const numbers = await tab.evaluate(raw => globalThis.phone.numbers(raw), Array.from({ length: 80 }, (_, code) => `+${code + 20}5550101`))
    if (icon) for (const screen of Object.values(look)) for (const [name, { svg, box, ...colours }] of Object.entries(screen)) if (svg) for (const base of ["light", "dark"]) {
      await icon(`${name.replaceAll("_", "-")}-${base}`, await tab.evaluate(paint, { svg, size: box.width.at(-1), colour: colours[base].text }))
    }
    if (shot) await Promise.all(Object.keys(parts).flatMap(screen => ["light", "dark"].flatMap(base => shotsOf(screen).map(async ([suffix, name]) =>
      shot(`${screen}-${base}${suffix}`, await open(screen, base, { ...at, name }))))))
    const twoDigitCountryCodes = numbers.filter(([, shown]) => /^\+\d\d 555 0101$/.test(shown)).map(([number]) => number.slice(1, 3))
    return { ringing: look.ringing, ringing_unknown: look.ringing_unknown, answered: look.answered, locked: look.locked, twoDigitCountryCodes }
  } finally {
    await browser.close()
  }
}

export const written = look => JSON.stringify(look, null, 1).replace(/\[[^[\]{}]+\]/g, list => list.replace(/\s+/g, " ")) + "\n"

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [, , folder = phone, pictures] = process.argv
  const look = await phoneCallLook({
    icon: (name, picture) => writeFileSync(join(folder, `call-${name}.png`), Buffer.from(picture, "base64")),
    shot: pictures && ((picture, tab) => tab.screenshot({ path: join(pictures, `page-${picture}.png`) })),
  })
  writeFileSync(join(folder, "call-look.json"), written(look))
}
