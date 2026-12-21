// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The two Opal palettes keep multicolour tiles. The other themes use one highlight.
export const materialThemes = `
/* Apps share one corner size across both axes and all four corners, even
   when a theme uses a different silhouette for its windows and buttons. */
@property --opal-tile-corner { syntax: "<percentage>"; inherits: true; initial-value: 29%; }
.terminal-os[data-look="opal-dark"] {
  --frame-curve: 8px 29px;
  --opal-tile-corner: 26%;
  --tile-cut: superellipse(0.55);
  --pane-curve: 6px 21px;
  --button-curve: 4px 14px;
}
.terminal-os[data-look="opal-light"] {
  --frame-curve: 34px;
  --opal-tile-corner: 29%;
  --tile-cut: squircle;
  --pane-curve: 23px;
  --button-curve: 16px;
  --cut: squircle;
}
.terminal-os[data-look="original"] {
  --frame-curve: 18px 18px 6px 6px;
  --pane-curve: 13px 13px 4px 4px;
  --button-curve: 9px 9px 3px 3px;
  --highlight: var(--accent);
  --opal-tile-corner: 22%;
  --tint: #fff9e9;
  --finish: linear-gradient(142deg, #fffffbd9, #fff4d888 54%, #f5d69c80);
  --depth: 4px 10px 12px -4px #76431355, inset 0 2px #fff, inset 0 -3px #a367252c;
}
.terminal-os[data-look="neutral"] {
  --frame-curve: 9px;
  --pane-curve: 6px;
  --button-curve: 4px;
  --cut: bevel;
  --opal-tile-corner: 10%;
  --tile-cut: bevel;
  --highlight: var(--ink);
  --tint: var(--paper);
  --sheet: 71%;
  --finish: linear-gradient(150deg, #ffffffed, #e9ebee66 53%, #bfc2c759 54%, #fefeffbc);
  --depth: 0 6px 12px -5px #1e273955, inset 1px 1px 1px white, inset -1px -1px #373f5340;
}
.terminal-os[data-look="catppuccin-latte"] {
  --frame-curve: 30px;
  --pane-curve: 21px;
  --button-curve: 32px;
  --opal-tile-corner: 34%;
  --highlight: var(--pane-keyword);
  --tint: #f9f5ff;
  --sheet: 80%;
  --finish: radial-gradient(circle at 34% 18%, #fff 2%, #fff9 23%, #c4aaff44 64%, #8151c04a 83%, #fff9 94%);
  --depth: 0 9px 14px -5px #64439861, inset 0 2px 3px white, inset 0 -3px 4px #ffffffc9;
}
.terminal-os[data-look="catppuccin-mocha"] {
  --frame-curve: 6px 6px 27px 27px;
  --pane-curve: 4px 4px 17px 17px;
  --button-curve: 4px 4px 12px 12px;
  --opal-tile-corner: 38%;
  --tile-cut: squircle;
  --highlight: var(--pane-number);
  --tint: #15141f;
  --sheet: 68%;
  --finish: linear-gradient(158deg, #ffffff20, #282633ad 46%, #131219e0);
  --depth: 0 10px 16px -4px #050409ca, inset 0 1px #fff6, inset 0 -1px #fab3878a;
}
.terminal-os[data-look="tokyonight"] {
  --frame-curve: 2px 18px;
  --pane-curve: 2px 13px;
  --button-curve: 1px 9px;
  --cut: bevel;
  --opal-tile-corner: 6%;
  --tile-cut: bevel;
  --highlight: var(--status-unread);
  --tint: #0c1937;
  --sheet: 67%;
  --finish: linear-gradient(155deg, #4375b84d, #060f28bb 63%);
  --depth: inset 0 0 0 1px #7dcfff69, inset 0 -3px #62b9ff, 0 6px 18px -5px #147bff94;
}
.terminal-os[data-look="gruvbox"] {
  --frame-curve: 6px;
  --pane-curve: 5px;
  --button-curve: 4px;
  --cut: squircle;
  --opal-tile-corner: 4%;
  --highlight: var(--action-fill);
  --tint: #241e19;
  --sheet: 73%;
  --finish: linear-gradient(#543f2fda, #281e18e6);
  --depth: inset 0 2px #fabd2f66, inset 0 -2px #160e0a, 0 3px #201611, 0 10px 13px -4px #1d1008b3;
}
.terminal-os[data-look="nord"] {
  --frame-curve: 28px 4px;
  --pane-curve: 18px 3px;
  --button-curve: 14px 3px;
  --opal-tile-corner: 13%;
  --highlight: #dbffff;
  --tint: #172a3d;
  --panel-edge: var(--accent);
  --sheet: 62%;
  --finish: linear-gradient(140deg, #d5faff47, #468caa30 50%, #1b385999);
  --depth: inset 1px 2px 2px #efffff80, inset -1px -1px #bafcff69, 0 6px 14px -4px #08162688;
}
.terminal-os[data-look="dracula"] {
  --frame-curve: 48px 48px 4px 4px / 23px 23px 4px 4px;
  --pane-curve: 31px 31px 3px 3px / 16px 16px 3px 3px;
  --button-curve: 16px 16px 3px 3px;
  --opal-tile-corner: 11%;
  --tile-cut: bevel;
  --highlight: #e6befd;
  --tint: #1b0e2e;
  --finish: linear-gradient(160deg, #b37cff47, #1d0d39d6 68%, #37134c);
  --depth: inset 0 0 0 1px #bd93f9a8, inset 0 3px 9px #ce95ff4a, 0 6px 16px #0f021e99;
}
`
