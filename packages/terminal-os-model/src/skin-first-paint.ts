// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The page's first colours follow the person's look. A page cannot wait for the shell to mount before it paints, so this script (inlined
// in the hosted page, a file beside the self-hosted one) reads the look copy (person-look.ts) straight from storage and leaves its desktop
// colour, text colours and scheme as custom properties on the root; the first-screen styles read them. No request, no database read: a
// missing or unreadable copy paints as Original, and the page keeps the light or dark the first-paint script took from the system.
//
// It also installs Reset look before any theme or React code: a capture-phase key listener that paints the
// built-in default for the device's mode at once, keeps it as the look copy, leaves a note for the person-doc client (which writes the
// person document's entries) and tells the shell.
import { defaultThemeFor, lookResetStorageName, lookStorageName } from "./person-look.js"
import { defaultThemeId, themeColour, themes } from "./themes.js"

/** The root custom properties the script sets, in the order of each skin's values. */
export const skinFirstPaintProperties = ["--skin-page", "--skin-scheme", "--skin-ink", "--skin-muted", "--skin-line"] as const

/** The event the boot script sends when Reset look is pressed; its detail is the built-in theme it chose. */
export const resetLookEvent = "chariox:reset-look"

/** The colour the shell's desktop paints in a skin: the first frame and the desktop window start in it. */
export function skinFirstColour(id: unknown): string {
  return themeColour(id, "desktop")
}

export function skinFirstPaintScript(): string {
  // Only the themes the script paints without a full copy: Original for a page with none, and Reset look's two defaults.
  const skins = themes.filter(({ id }) => id === defaultThemeId || id === defaultThemeFor("light") || id === defaultThemeFor("dark"))
    .map(({ id, base }) => [id, themeColour(id, "desktop"), base, themeColour(id, "ink"), themeColour(id, "muted"), themeColour(id, "line")])
  const json = JSON.stringify
  return `(function(){var skins=${json(skins)},names=${json(skinFirstPaintProperties)},root=document.documentElement;`
    + `function builtIn(id){return skins.filter(function(skin){return skin[0]===id})[0]}`
    + `function paint(look){`
    + `var own=look&&look.skin&&look.skin.length===4&&(look.base==="light"||look.base==="dark")?[look.theme,look.skin[0],look.base,look.skin[1],look.skin[2],look.skin[3]]:null;`
    + `var skin=own||builtIn(look&&look.theme)||builtIn(${json(defaultThemeId)});`
    + `names.forEach(function(name,index){root.style.setProperty(name,skin[index+1])});if(look&&skin[0]===look.theme)root.dataset.theme=skin[2]}`
    + `var saved;try{saved=JSON.parse(localStorage.getItem(${json(lookStorageName)}))}catch(denied){}paint(saved);`
    + `var mac=/mac|iphone|ipad|ipod/i.test(((navigator.userAgentData||{}).platform||"")+" "+navigator.platform+" "+navigator.userAgent);`
    + `addEventListener("keydown",function(event){if(event.key!=="Backspace"||!event.altKey||!event.shiftKey||event.ctrlKey||event.metaKey!==mac)return;`
    + `event.preventDefault();event.stopImmediatePropagation();`
    + `var id=matchMedia("(prefers-color-scheme: dark)").matches?${json(defaultThemeFor("dark"))}:${json(defaultThemeFor("light"))};`
    + `try{localStorage.setItem(${json(lookStorageName)},JSON.stringify({theme:id}));localStorage.setItem(${json(lookResetStorageName)},id)}catch(denied){}`
    + `paint({theme:id});dispatchEvent(new CustomEvent(${json(resetLookEvent)},{detail:id}))},true)})()`
}
