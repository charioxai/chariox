// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// critical presentation only; full UI styles load after first paint.
import { firstScreenTokens } from "./tokens/first-screen.js"
export const terminalFirstScreenStyles = firstScreenTokens + `
html{color-scheme:dark light;background:var(--page);color:var(--text);font:var(--size-14)/1.5 var(--font-body)}
html[data-terminal-boot="pending"]{font-family:var(--system-font)}
.terminal-connecting-placeholder{display:block;padding:var(--size-24);color:var(--muted)}html[data-route-shell="marketing"] .terminal-connecting-placeholder{display:none}
.sr-only{position:absolute;width:var(--px);height:var(--px);padding:0;margin:calc(var(--px) * -1);overflow:hidden;clip:rect(0,0,0,0);white-space:nowrap;border:0}
.terminal-connecting-placeholder a{color:inherit;margin-left:var(--size-16)}
body{margin:0}html:not([data-route-shell="marketing"]) .site-header{display:none}
html:is([data-terminal-boot="pending"],[data-terminal-boot="error"]) #app,
html:is([data-terminal-boot="pending"],[data-terminal-boot="error"]) [data-cached-agent-id],
html:is([data-terminal-boot="pending"],[data-terminal-boot="error"]) [data-initial-terminal-view]{visibility:hidden}
[data-terminal-boot-placeholder]{font-family:var(--system-font);position:fixed;inset:0;z-index:var(--z-toast);display:grid;grid-template-columns:calc(var(--px) * 340) 1fr;background:var(--page);color:var(--muted)}
html[data-os-view-cached] [data-terminal-boot-placeholder]{display:none}
[data-terminal-boot-area]{padding:var(--size-24);box-sizing:border-box}
[data-terminal-boot-area="sidebar"]{border-right:var(--rule)}
[data-terminal-boot-area="main"]{display:flex;align-items:center;justify-content:center;flex-wrap:wrap;align-content:center;gap:var(--density-gap)}
[data-terminal-boot-area] a{color:inherit}
@keyframes terminal-boot-pulse{50%{opacity:.55}}
html[data-terminal-boot="pending"] [data-terminal-boot-area="main"]{animation:terminal-boot-pulse calc(var(--ms) * 1600) ease-in-out infinite}
@media(prefers-reduced-motion:reduce){html[data-terminal-boot="pending"] [data-terminal-boot-area="main"]{animation:none}}
@keyframes terminal-boot-show{to{opacity:1}}
@keyframes terminal-boot-hide{to{opacity:0}}
[data-terminal-boot-area="main"]::after{content:"Taking longer than usual. Still loading, keep this page open.";opacity:0;flex-basis:100%;text-align:center;font-size:var(--ui-text-small);animation:terminal-boot-show var(--motion-0) calc(var(--ms) * 8000) forwards,terminal-boot-hide var(--motion-0) calc(var(--ms) * 90000) forwards}
[data-terminal-boot-area="main"]::before{content:"Still not loaded after 90 seconds. Check your connection, or reload the page.";order:1;opacity:0;flex-basis:100%;text-align:center;font-size:var(--ui-text-small);animation:terminal-boot-show var(--motion-0) calc(var(--ms) * 90000) forwards}
html[data-terminal-boot="error"] [data-terminal-boot-area]::after,html[data-terminal-boot="error"] [data-terminal-boot-area]::before{content:none}
html[data-route-shell="marketing"] [data-terminal-boot-placeholder]{display:none}
@media(max-width:700px){[data-terminal-boot-placeholder]{grid-template-columns:var(--size-48) 1fr}[data-terminal-boot-area="sidebar"]{color:transparent;padding:0}[data-terminal-boot-area="sidebar"]::before{content:"";display:block;width:var(--size-18);height:var(--size-20);margin:var(--size-24) auto;background:linear-gradient(var(--muted) 0 var(--ap-gap-small),transparent var(--ap-gap-small) var(--density-gap),var(--muted) var(--density-gap) calc(var(--density-gap) + var(--ap-gap-small)),transparent calc(var(--density-gap) + var(--ap-gap-small)) var(--size-16),var(--muted) var(--size-16) var(--size-20))}}
.terminal-initial-view{position:fixed;inset:0;z-index:var(--z-sidebar);box-sizing:border-box;overflow:auto;padding:var(--size-24) clamp(var(--size-16),5vw,calc(var(--px) * 80));background:var(--page);color:inherit}
.terminal-initial-view-error{position:fixed;bottom:0;left:0;right:0;z-index:var(--z-dropdown);background:var(--page);padding:var(--size-16);margin:0}.browser-too-old{position:fixed;top:0;right:0;bottom:0;left:0;z-index:var(--z-lock);display:flex;align-items:center;justify-content:center;padding:var(--size-24);background:var(--page);color:var(--text);text-align:center}.browser-too-old p{max-width:36em;margin:0}.terminal-initial-view-error a{color:inherit;text-decoration:underline}
.terminal-initial-view header{font-size:var(--ui-text);font-weight:600;border-bottom:var(--rule);padding-bottom:var(--size-16)}
.terminal-initial-view-status{color:var(--muted);font-size:var(--ui-text-small)}
.terminal-initial-view article{max-width:calc(var(--px) * 1000);margin:var(--size-24) auto}
.terminal-initial-view h2{font-size:var(--ui-text);font-weight:600;white-space:pre-wrap;overflow-wrap:anywhere}
.terminal-initial-view-answer{white-space:pre-wrap;overflow-wrap:anywhere;margin:var(--size-16) 0 var(--size-32)}
[data-cached-agent-id]{font:var(--ap-text)/1.5 var(--font-body);color:inherit}
[data-cached-agent-id] pre,[data-cached-agent-id] code{white-space:pre-wrap;overflow-wrap:anywhere}
[data-cached-agent-id] svg{width:1em;height:1em;max-width:1em;max-height:1em;vertical-align:middle}
[data-cached-agent-id] .freeform-turn-prompt{font-weight:600}
[data-cached-agent-id] [data-collapsed="true"]{display:none}
`
