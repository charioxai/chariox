// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The built-in skins as theme documents: each sets its colour roles and its panes' syntax and
// terminal hues; every other token follows the registry default. They are compiled into the app, so the default theme never needs a download.
import type { ThemeDocument } from "../tokens/theme-document.js"

const original: ThemeDocument = { schema: 1, id: "original", name: "Original", base: "light", tokens: {
  global: { "ink": "#25211f", "muted": "#685f58", "paper": "#f8f7ef", "panel": "#fffef5", "desktop": "#ffffeb", "line": "#ccc5bc", "accent": "#75513c", "on-accent": "#25211f", "action-fill": "#25211f", "action-label": "#fffef5", "warning": "#c2410c", "surface-selected": "#eee5dc", "status-idle": "#38a970", "status-unread": "#438bd3", "danger": "#bf4038", "terminal-prompt": "#c7538d", "pink": "#f0a7cf", "pink-strong": "#eb92c4", "pink-soft": "#f8e5f0" },
  services: { panes: { "keyword": "#75513c", "string": "#306d4c", "number": "#9a456e", "type": "#386592", "comment": "#68615a", "ansi-red": "#a64039", "ansi-yellow": "#7b5d2e", "ansi-blue": "#386592", "ansi-magenta": "#9a456e", "ansi-cyan": "#316b6c", "link": "#75513c" } },
} }

const mocha: ThemeDocument = { schema: 1, id: "catppuccin-mocha", name: "Catppuccin Mocha", base: "dark", tokens: {
  global: { "ink": "#cdd6f4", "muted": "#a6adc8", "paper": "#181825", "panel": "#242438", "desktop": "#11111b", "line": "#4c4f69", "accent": "#b4befe", "on-accent": "#181825", "action-fill": "#cba6f7", "action-label": "#181825", "warning": "#f9e2af", "surface-selected": "#383a4c", "status-idle": "#a6e3a1", "status-unread": "#89b4fa", "danger": "#f38ba8", "terminal-prompt": "#f5c2e7", "window-shadow": "0 16px 40px rgba(0, 0, 0, 0.56), 0 2px 8px rgba(0, 0, 0, 0.36)" },
  services: { panes: { "keyword": "#cba6f7", "string": "#a6e3a1", "number": "#fab387", "type": "#89dceb", "comment": "#a6adc8", "ansi-red": "#f38ba8", "ansi-yellow": "#f9e2af", "ansi-blue": "#89b4fa", "ansi-magenta": "#f5c2e7", "ansi-cyan": "#94e2d5" } },
} }

export const builtInThemes: readonly ThemeDocument[] = [
  original,
  { schema: 1, id: "neutral", name: "Neutral", base: "light", tokens: {
    global: { "ink": "#1f2328", "muted": "#596069", "paper": "#f9fafb", "panel": "#ffffff", "desktop": "#f3f4f6", "line": "#c8ccd2", "accent": "#555b60", "on-accent": "#ffffff", "action-fill": "#1f2328", "action-label": "#ffffff", "warning": "#c2410c", "surface-selected": "#eceef1", "status-idle": "#38a970", "status-unread": "#438bd3", "danger": "#c64840", "terminal-prompt": "#666b6f", "pink": "#1f2328", "pink-strong": "#32383f" },
    services: { panes: { "keyword": "#6e40c9", "string": "#24663c", "number": "#0550ae", "type": "#355f89", "comment": "#585d60", "ansi-red": "#9a3f3a", "ansi-yellow": "#6e5a29", "ansi-blue": "#355f89", "ansi-magenta": "#824875", "ansi-cyan": "#2c6467", "link": "#0969da" } },
  } },
  { schema: 1, id: "catppuccin-latte", name: "Catppuccin Latte", base: "light", tokens: {
    global: { "ink": "#3c3f57", "muted": "#585c77", "paper": "#ebedf3", "panel": "#f3f5f9", "desktop": "#e1e5ed", "line": "#b8becc", "accent": "#1757d6", "on-accent": "#ffffff", "action-fill": "#3c3f57", "action-label": "#f3f5f9", "warning": "#a84300", "surface-selected": "#dce0e8", "status-idle": "#40a02b", "status-unread": "#1e66f5", "danger": "#d20f39", "terminal-prompt": "#8839ef" },
    services: { panes: { "keyword": "#614798", "string": "#1d6314", "number": "#9c4305", "type": "#36578f", "comment": "#52546d", "ansi-red": "#9f274b", "ansi-yellow": "#585463", "ansi-blue": "#415489", "ansi-magenta": "#595271", "ansi-cyan": "#2c6d7a" } },
  } },
  mocha,
  { schema: 1, id: "tokyonight", name: "Tokyo Night", base: "dark", tokens: {
    global: { "ink": "#c0caf5", "muted": "#a8b3dc", "paper": "#1a1b26", "panel": "#24283b", "desktop": "#16161e", "line": "#4a5375", "accent": "#7aa2f7", "on-accent": "#16161e", "action-fill": "#7aa2f7", "action-label": "#1a1b26", "warning": "#e0af68", "surface-selected": "#333952", "status-idle": "#9ece6a", "status-unread": "#7dcfff", "danger": "#f7768e", "terminal-prompt": "#bb9af7", "window-shadow": "0 16px 40px rgba(0, 0, 0, 0.56), 0 2px 8px rgba(0, 0, 0, 0.36)" },
    services: { panes: { "keyword": "#bb9af7", "string": "#9ece6a", "number": "#ff9e64", "type": "#7dcfff", "comment": "#a9b1d6", "ansi-red": "#ea8aa7", "ansi-yellow": "#e0af68", "ansi-blue": "#80a6f7", "ansi-magenta": "#bb9af7", "ansi-cyan": "#7dcfff" } },
  } },
  { schema: 1, id: "gruvbox", name: "Gruvbox", base: "dark", tokens: {
    global: { "ink": "#ebdbb2", "muted": "#cbbba0", "paper": "#282828", "panel": "#363331", "desktop": "#1d2021", "line": "#5f5852", "accent": "#83a598", "on-accent": "#1d2021", "action-fill": "#fabd2f", "action-label": "#282828", "warning": "#fabd2f", "surface-selected": "#48433f", "status-idle": "#8ec07c", "status-unread": "#83a598", "danger": "#ff7360", "terminal-prompt": "#d3869b", "window-shadow": "0 16px 40px rgba(0, 0, 0, 0.56), 0 2px 8px rgba(0, 0, 0, 0.36)" },
    services: { panes: { "keyword": "#f29979", "string": "#b8bb26", "number": "#dba1a2", "type": "#fabd2f", "comment": "#bdae93", "ansi-red": "#fb7d6b", "ansi-yellow": "#fabd2f", "ansi-blue": "#a1b5a0", "ansi-magenta": "#dba1a2", "ansi-cyan": "#8ec07c" } },
  } },
  { schema: 1, id: "nord", name: "Nord", base: "dark", tokens: {
    global: { "ink": "#eceff4", "muted": "#c4d0e2", "paper": "#292f3a", "panel": "#3b4252", "desktop": "#20252e", "line": "#5a657d", "accent": "#88c0d0", "on-accent": "#2e3440", "action-fill": "#88c0d0", "action-label": "#292f3a", "warning": "#ebcb8b", "surface-selected": "#4c566a", "status-idle": "#a7cc90", "status-unread": "#81a1c1", "danger": "#f5adb4", "terminal-prompt": "#b48ead", "window-shadow": "0 16px 40px rgba(0, 0, 0, 0.56), 0 2px 8px rgba(0, 0, 0, 0.36)" },
    services: { panes: { "keyword": "#8fb5d9", "string": "#a3be8c", "number": "#ebb097", "type": "#88c0d0", "comment": "#b4c0d3", "ansi-red": "#f6a8b0", "ansi-yellow": "#ebcb8b", "ansi-blue": "#8fb5d9", "ansi-magenta": "#d4aed1", "ansi-cyan": "#88c0d0" } },
  } },
  { schema: 1, id: "dracula", name: "Dracula", base: "dark", tokens: {
    global: { "ink": "#f8f8f2", "muted": "#bfc2dc", "paper": "#252734", "panel": "#323546", "desktop": "#1c1d26", "line": "#555972", "accent": "#bd93f9", "on-accent": "#282a36", "action-fill": "#bd93f9", "action-label": "#252734", "warning": "#f1fa8c", "surface-selected": "#44475a", "status-idle": "#50fa7b", "status-unread": "#8be9fd", "danger": "#ff8a8a", "terminal-prompt": "#ff79c6", "window-shadow": "0 16px 40px rgba(0, 0, 0, 0.56), 0 2px 8px rgba(0, 0, 0, 0.36)" },
    services: { panes: { "keyword": "#fd9ad1", "string": "#f1fa8c", "number": "#cbabf7", "type": "#8be9fd", "comment": "#c7c7d4", "ansi-red": "#fca29f", "ansi-yellow": "#f1fa8c", "ansi-blue": "#cbabf7", "ansi-magenta": "#fd9ad1", "ansi-cyan": "#8be9fd", "ansi-green": "#50fa7b" } },
  } },
  // Opal preserves the original study's light and dark reading palettes.
  { ...original, id: "opal-light", name: "Opal Light" },
  { ...mocha, id: "opal-dark", name: "Opal Dark" },
]
