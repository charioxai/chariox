// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { materialThemes } from "@chariox/terminal-os-model"
import { materialSurfaces } from "./material-surface-styles.js"

const shell = ".terminal-os[data-look] .shell.variant-a"
// With a still copy of the frosted wallpaper ready (landscape.ts).
const frosted = ":root .terminal-os[data-look][data-frosted] .shell.variant-a"
/** The wallpaper under its theme's own light, and the same with the frosted copy. */
const wall = (light: string) => `--wall: ${light}var(--landscape, none) center / cover no-repeat;
    --wall-frosted: ${light}var(--landscape-frosted, none) center / cover no-repeat;`

export const materialStyles = materialThemes + materialSurfaces + `
.terminal-os:where([data-look]) {
  --frame-curve: var(--glass-frame-curve);
  --pane-curve: var(--glass-pane-curve);
  --button-curve: var(--density-radius);
}
/* Set defaults on the same element as paintLook. The active theme, a saved
   customization or an agent's temporary preview can then override them. */
.terminal-os[data-look] {
  --sheet-shade: var(--glass-sheet-shade);
  --mist: color-mix(in srgb, var(--panel) 72%, transparent);
  --card-glass: color-mix(in srgb, var(--panel) 64%, transparent);
  --body-glass: color-mix(in srgb, var(--paper) 36%, transparent);
  --glass-secondary: color-mix(in srgb, var(--muted) 76%, var(--ink));
  --glass-danger: color-mix(in srgb, var(--danger) 70%, var(--ink));
  --chrome: var(--mist);
  --frame-surface: var(--glass);
  --window-header-surface: var(--mist);
  --pane-surface: var(--card-glass);
  --glass: color-mix(in srgb, var(--panel) 82%, transparent);
  --lens: color-mix(in srgb, var(--panel) 94%, transparent);
  --edge: color-mix(in srgb, var(--ink) 16%, transparent);
  --shine: var(--glass-shine);
  --lift: 0 calc(8 * var(--px)) calc(22 * var(--px)) calc(-8 * var(--px)) color-mix(in srgb, var(--desktop) 25%, var(--glass-lift-shadow-base)), inset 0 var(--px) var(--shine);
  --prompt-lift: 0 calc(10 * var(--px)) calc(14 * var(--px)) calc(-6 * var(--px)) color-mix(in srgb, var(--desktop) 25%, var(--glass-lift-shadow-base)), inset 0 var(--px) var(--shine);
  --glass-edge-ring: inset 0 0 0 var(--px) var(--edge);
  --glass-edge-bottom: inset 0 calc(-1 * var(--px)) var(--edge);
  --glass-shine-top: inset 0 var(--px) var(--shine);
  --glass-menu-shadow: var(--window-shadow), inset 0 var(--px) var(--shine);
  --glass-card-shadow: inset 0 var(--px) var(--shine), 0 calc(2 * var(--px)) calc(6 * var(--px)) var(--glass-card-shadow-base);
  --glass-accent-bar: inset calc(3 * var(--px)) 0 var(--accent);
  --cool: color-mix(in srgb, var(--pane-ansi-cyan) 36%, var(--glass-cool-base));
  --warm: color-mix(in srgb, var(--pane-ansi-magenta) 40%, var(--glass-warm-base));
  --sky: color-mix(in srgb, var(--pane-ansi-blue) 40%, var(--glass-sky-base));
  --sun: color-mix(in srgb, var(--pane-ansi-yellow) 38%, var(--glass-sun-base));
  ${wall("")}
  --tile-radius: var(--opal-tile-corner, 29%);
  --frost: var(--glass-frost);
  --pane-active-surface: color-mix(in srgb, var(--panel) 46%, transparent);
  --pane-active-header-surface: color-mix(in srgb, var(--surface-selected) 65%, transparent);
  --pane-prompt-surface: var(--surface-selected);
  --pane-active-shadow-deep: 0%;
  --pane-active-shadow-side: 0%;
  --agent-pane-radius: var(--pane-curve, var(--glass-pane-curve));
  --caption-wash: color-mix(in srgb, var(--glass-caption-base) 68%, transparent);
}
.terminal-os .shell.variant-a { background: var(--wall), var(--desktop); }
.terminal-os .shell .desktop { background: transparent; }
.terminal-os .shell .desktop[data-desk-active="false"], .terminal-os .shell .desktop-home[inert] { opacity: 0; }
.terminal-os .shell :is(.system-bar,.phone-bar,.phone-status-bar,.dock,.person-call-dock-layer),
.terminal-os[data-look] .person-call-dock-layer {
  background: var(--chrome);
  backdrop-filter: none;
  box-shadow: var(--glass-edge-ring) !important;
}
.terminal-os .shell.variant-a .agents-panel {
  background: var(--glass);
  border-color: var(--panel-edge, var(--edge));
  box-shadow: var(--lift) !important;
}
.terminal-os .shell .agents-panel:not(.pinned) { backdrop-filter: var(--frost); }
.terminal-os .shell :is(.window-frame,.provider-menu,.prompt-bar .prompt-box) {
  background: var(--glass);
  border-color: var(--edge);
  box-shadow: var(--lift) !important;
}
/* Row 2778: keep the Prompt card's shadow strictly below its top edge so it never bleeds upward over a Browser page on desktop or phone. */
.terminal-os .shell .prompt-bar .prompt-box {
  box-shadow: var(--prompt-lift) !important;
}
.terminal-os[data-look] .shell .window-frame { background: var(--frame-surface); }
.terminal-os .shell .desk-preview-surface { background: var(--wall), var(--desktop); }
.terminal-os .shell .shell-overlay { backdrop-filter: none; }
.terminal-os .shell .window-frame .inner-panel {
  background: linear-gradient(165deg, color-mix(in srgb, var(--sky) 10%, var(--panel)), var(--mist));
}
.terminal-os .shell .ap-turn .pane-transcript-prompt { background: var(--pane-prompt-surface); }
.terminal-os .shell .agent-pane.pane-active .agent-head {
  background: var(--pane-active-header-surface);
}
.terminal-os .shell .prompt-bar { backdrop-filter: none; }
.terminal-os .shell.variant-a .provider-menu {
  background: var(--lens);
  backdrop-filter: var(--frost);
  box-shadow: var(--glass-menu-shadow) !important;
}
.terminal-os .shell .prompt-bar .prompt-box:focus-within { border-color: var(--accent); }
.terminal-os .shell .prompt-composer::placeholder { opacity: 1; color: var(--muted); }
.terminal-os .shell :is(.nav-row.active,.nav-row[data-pressed],.window-tab.active) {
  background: var(--surface-selected);
  box-shadow: var(--glass-accent-bar) !important;
}
.terminal-os .shell .desktop-icon-bubble {
  --tile-face: linear-gradient(155deg, var(--lens), color-mix(in srgb, var(--tone) 28%, var(--mist)));
  --tile-ink: color-mix(in srgb, var(--tone) 40%, var(--ink));
  --tile-depth: inset 0 calc(2 * var(--px)) var(--shine), inset 0 calc(-2 * var(--px)) var(--edge), 0 calc(7 * var(--px)) calc(14 * var(--px)) calc(-6 * var(--px)) color-mix(in srgb, var(--tone) 48%, var(--glass-tile-shadow-base));
  --tone: var(--sky);
  corner-shape: var(--tile-cut, round);
  grid-template: minmax(0, 1fr) / minmax(0, 1fr);
  border-radius: var(--tile-radius);
  /* Keep the same face when the dark dock or an open mark would replace it. */
  background: var(--tile-face) !important;
  border-color: var(--edge);
  box-shadow: var(--tile-depth) !important;
  transition: transform calc(140 * var(--ms)) ease-out;
}
.terminal-os .shell :is([data-tile="phone"],[data-tile="files"],[data-tile="browser"]) { --tone: var(--cool); }
.terminal-os .shell :is([data-tile="workflows"],[data-tile="notifications"],.desktop-room-icon) { --tone: var(--warm); }
.terminal-os .shell :is([data-tile="machines"],[data-tile="vault"],[data-tile="apps"]) { --tone: var(--sun); }
.terminal-os .shell .desktop-icon-bubble > :is(.icon, .app-icon-monochrome, .app-icon-monochrome-raster) { color: var(--tile-ink) !important; }
/* Signed icons can be transparent dark strokes. Outline their alpha, keeping
   the original artwork, dimensions and colours intact. */
:root[data-theme="dark"] .terminal-os .desktop-app-icon > img:not(.app-icon-monochrome-raster) {
  filter: var(--icon-dark-outline);
}
/* The grid wraps over different parts of the landscape as tiles are added. */
.terminal-os .shell .desktop-tile-caption strong {
  font-weight: 600;
  color: color-mix(in srgb, var(--ink) 44%, light-dark(black, white));
  padding-inline: calc(6 * var(--px));
  margin-inline: calc(-6 * var(--px));
  background: var(--caption-wash);
  border-radius: var(--density-radius);
  box-shadow: var(--tile-caption-shadow);
}
.terminal-os .shell :is(.desktop-tile,.dock-tile):focus-visible .desktop-icon-bubble { outline: calc(2 * var(--px)) solid var(--accent); }
@media (hover: hover) {
  .terminal-os .shell :is(.desktop-tile,.dock-tile):hover .desktop-icon-bubble { transform: translateY(calc(-2 * var(--px))); }
}
.terminal-os .shell :is(.desktop-tile,.dock-tile):active .desktop-icon-bubble { transform: scale(.96); }
@media (prefers-reduced-motion: reduce) {
  .terminal-os .shell .desktop-icon-bubble { transform: none !important; transition: none; }
}
@media (max-width: 700px) {
  .terminal-os[data-look] { --chrome: var(--lens); --frost: none; }
}
@media (prefers-reduced-transparency: reduce) {
  :root[data-theme] .terminal-os[data-look] .shell.variant-a { --wall: none; --frost: none; }
  :root[data-theme] .terminal-os[data-look] { --mist: var(--paper); --glass: var(--panel); --lens: var(--panel); --frost: none; --card-glass: var(--panel); --body-glass: var(--paper); }
}
.terminal-os[data-look]:not([data-look="opal-light"], [data-look="opal-dark"]) {
  --sky: var(--accent);
  --mist: color-mix(in srgb, var(--tint, var(--paper)) 70%, transparent);
  --glass: color-mix(in srgb, var(--tint, var(--panel)) var(--sheet, 66%), transparent);
  --lens: color-mix(in srgb, var(--tint, var(--panel)) 94%, transparent);
  --edge: color-mix(in srgb, var(--ink) 23%, transparent);
  --lift: inset 0 var(--px) var(--shine), 0 calc(12 * var(--px)) calc(26 * var(--px)) calc(-8 * var(--px)) var(--glass-lift-non-opal-deep), 0 calc(2 * var(--px)) calc(5 * var(--px)) var(--glass-lift-non-opal-soft);
  --prompt-lift: inset 0 var(--px) var(--shine), 0 calc(12 * var(--px)) calc(16 * var(--px)) calc(-8 * var(--px)) var(--glass-lift-non-opal-deep), 0 calc(4 * var(--px)) calc(4 * var(--px)) calc(-2 * var(--px)) var(--glass-lift-non-opal-soft);
}
.terminal-os[data-look]:not([data-look="opal-light"], [data-look="opal-dark"]) .shell .desktop-icon-bubble {
  --tile-ink: var(--highlight, var(--ink));
  --tile-face: var(--finish, var(--glass));
  --tile-depth: var(--depth, var(--lift));
}
/* Match the smaller radii to the nested glass. The full-screen phone window
   keeps square edges so controls remain flush with the safe area. */

${shell} :is(.window-frame,.agents-panel,.inner-panel,.agent-pane,.dock,.provider-menu,.prompt-box,
    .agents-search,.nav-row,.window-tab,.prompt-setting,.prompt-icon-button,.send-button,.pane-transcript-prompt,.dock-totals) {
  corner-shape: var(--cut, round);
}
${shell} :is(.agents-search,.nav-row,.window-tab,.prompt-setting,.prompt-icon-button,.send-button,.pane-transcript-prompt,.dock-totals) {
  border-radius: var(--button-curve);
}
${shell} :is(.provider-menu,.prompt-bar .prompt-box,.dock,.inner-panel) {
  border-radius: var(--pane-curve);
}
/* Blink's corner-shape: squircle clips diagonally across a collapsed rail when
   2 * --pane-curve exceeds its narrow width; use round corners and button-curve radius there. */
${shell} .inner-panel-collapsed .inner-panel {
  corner-shape: round;
  border-radius: var(--button-curve);
}
@media (max-width: 700px) {
  ${shell} :is(.phone-bar,.phone-status-bar,.dock) { background: var(--chrome); }
  ${shell} .prompt-bar .prompt-box { background: var(--lens); }
  ${shell} .desktop-icon-bubble {
    background-color: color-mix(in srgb, var(--tint, var(--panel)) 50%, transparent) !important;
  }
}
${shell} :is(.room-workspace,.room-view-surface,.room-strip,.agent-terminal,.agent-work-stack,.ds-modal-inner,.person-call-dock-layer > .person-call-banner),
.terminal-os[data-look] .person-call-dock-layer > .person-call-banner {
  background: transparent;
}
${shell} .agent-pane.pane-active {
  background: var(--pane-active-surface);
}
@media (min-width: 701px) {
  /* Preserve the palette’s secondary text colour over darker areas of a light landscape. */
  :root[data-theme="light"] ${shell} .agents-panel { --wash: color-mix(in srgb, var(--panel) 22%, var(--glass)); background: var(--wash); }
  :root[data-theme="light"] ${shell} .prompt-bar .prompt-box { --wash: color-mix(in srgb, var(--panel) 58%, var(--glass)); background: var(--wash); }
  ${shell} :is(.agents-panel,.window-frame) {
    border: var(--px) solid var(--panel-edge, var(--edge));
    border-radius: var(--frame-curve);
  }
  ${shell} :is(.agents-panel,.dock) { margin-block: var(--density-pad-block); }
  ${shell} .window-header { padding-inline: calc(14 * var(--px)); }
  ${shell} .inner-panel { margin: var(--density-pad-block); }
  ${shell} :is(.agents-panel,.prompt-box,.dock,.window-frame,.person-call-dock-layer),
  .terminal-os[data-look] .person-call-dock-layer { backdrop-filter: var(--frost); }
  /* Only the wallpaper lies behind the pinned panel, the dock and the Prompt bar. A live blur
     there runs again for every picture of a video beside it, so they show the still copy.
     The filter changes no colour: like the blur, it keeps the smooth letters and holds fixed menus.
     The colour under the copy is the live one, so nothing fades when they change places. */
  ${frosted} .dock:not(.auto-hidden) { --wash: var(--chrome); }
  ${frosted}.agents-panel-beside .agents-panel.pinned:not([data-width="expanded"]),
  ${frosted} .dock:not(.auto-hidden),
  ${frosted} .prompt-bar .prompt-box {
    background: linear-gradient(var(--wash, var(--glass)), var(--wash, var(--glass))), var(--wall-frosted), var(--wash, var(--glass));
    background-attachment: fixed;
    backdrop-filter: none;
    filter: opacity(1);
  }
  /* Tiled windows share one stationary copy of the wallpaper so
     scrolling a transcript does not repaint the full blur on every frame. */
  ${shell} .desktop-home[inert] + .window-layer::before {
    content: "";
    position: absolute;
    inset: var(--desktop-tile-gap);
    border-radius: var(--frame-curve);
    corner-shape: var(--cut, round);
    background: var(--wall), var(--desktop);
    background-attachment: fixed;
    filter: var(--frost);
    pointer-events: none;
  }
  /* Tiled windows drop backdrop-filter (shared ::before blurs once). Promote only active,
     visible tiled frames to their own composited layer (not inactive desks or hidden
     preserveAppLayout frames) without a filter pass so asymmetric border-radius on frames
     and nested cards does not zero wallpaper alpha or drop the frame backing store under ANGLE. */
  ${shell} .desktop-home[inert] + .window-layer > .window-frame:not([data-floating]) { backdrop-filter: none; }
  ${shell} .desktop:not([data-desk-active="false"]) > .desktop-home[inert] + .window-layer > .window-frame:not([data-floating]):not([hidden]) { will-change: transform; }
  .terminal-os[data-look="original"] .shell {
    ${wall("radial-gradient(ellipse 32% 20% at 40% 34%, color-mix(in srgb, var(--tint) 48%, transparent) 35%, transparent), ")}
  }
  :root[data-theme="dark"] .terminal-os[data-look] .shell {
    ${wall("linear-gradient(var(--glass-wall-dark-top), var(--glass-wall-dark-mid) 20%, transparent 33%), radial-gradient(ellipse 29% 15% at 39% 34%, var(--glass-wall-dark-glow), transparent), ")}
  }
}
`
