// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The visual host: the static document a visual's frame loads from its own address. Served with the visual's own policy, it does
// not inherit the pane's script policy as an srcdoc frame would (an enforced script-src 'self' leaves such a frame blank), and it
// draws the page the pane posts to it once it says it is ready.

// Scripts only from the CDNs chart pages load their libraries from; nothing else leaves the frame: no fetch, sockets,
// forms, frames or base changes. The sandbox gives the page an opaque origin, so it cannot reach the pane, its storage or the kernel.
const scriptHosts = ["https://cdn.jsdelivr.net", "https://cdnjs.cloudflare.com", "https://unpkg.com", "https://esm.sh"]
export const visualPolicy = `default-src 'none'; connect-src 'none'; frame-src 'none'; child-src 'none'; worker-src blob:; object-src 'none'; base-uri 'none'; form-action 'none'; img-src data: blob:; media-src data: blob:; font-src data: ${scriptHosts.join(" ")}; style-src 'unsafe-inline' ${scriptHosts.join(" ")}; script-src 'unsafe-inline' ${scriptHosts.join(" ")}`

declare const __CHARIOX_VISUAL_HOST_URL__: string | undefined

// The hosted web build serves the host under /assets. A standalone build sets a path relative to the page's own script (as it
// does for the fonts and the Mermaid renderer), which resolves against that script's address, so any mount point serves it.
const configuredHostUrl = typeof __CHARIOX_VISUAL_HOST_URL__ === "string" ? __CHARIOX_VISUAL_HOST_URL__ : "/assets/visual-host/host.html"
export const visualHostUrl = configuredHostUrl.startsWith("./") ? new URL(configuredHostUrl, import.meta.url).href : configuredHostUrl

const receiver = `addEventListener("message",function m(e){var d=e.data;if(e.source!==parent||!d||d.chariox!=="visual-page"||typeof d.html!=="string")return;removeEventListener("message",m);document.open();document.write(d.html);document.close()});parent.postMessage({chariox:"visual-ready"},"*")`

/** The host document the web build ships; its policy leads it, where the server reads it for the response's own header. */
export function visualHostDocument(): string {
  return `<!doctype html><html><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="${visualPolicy}"><script>${receiver}</script></head><body></body></html>`
}
