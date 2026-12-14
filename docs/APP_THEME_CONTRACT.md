# Chariox App Theme Contract

Chariox renders App views inside sandboxed `<iframe>` documents (`sandbox="allow-scripts"`, `style-src data: blob:`). To let Apps match Chariox's active light/dark mode, colour palette, glass materials, and window/control radii — without weakening the sandbox or breaking third-party Apps that do not opt in — the App View host passes presentation tokens on mount and updates them live over the existing private `MessagePort`.

## Delivery

1. **Attributes on `<html>`**
   - `data-chariox-theme="light" | "dark"` — the active Chariox colour scheme (even when the OS/browser `prefers-color-scheme` differs).
   - `data-chariox-look="<theme-id>"` — optional active theme ID (for example `original`, `nord`, `catppuccin-mocha`, `opal-light`, `opal-dark`).
2. **CSP-safe stylesheet (`<link id="chariox-theme-sheet" rel="stylesheet" href="data:text/css;base64,...">`)**
   - Declares `--chariox-theme` (`light` or `dark`) and `--chariox-<token>` custom properties on `:root`.
   - Never sets `html`/`body` backgrounds, text colours, `data-theme`, or `color-scheme` on its own, so third-party Apps that ignore these variables keep their exact default look unchanged.
3. **Live updates (`chariox:themechange`)**
   - Dispatched as a `CustomEvent` on `document.documentElement` whenever the theme, customization, preview, reset, viewport (phone vs desktop), or reduced-transparency preference changes.
   - `event.detail` is `{ base: 'light' | 'dark', look?: string, tokens: Readonly<Record<string, string>> }`.

## Token Set

All token names mirror the shared Chariox window theme tokens (`docs/THEME_TOKENS.md` in Cloud), exposed inside App frames with the `--chariox-` prefix:

| Group | Tokens (`--chariox-<name>`) |
| --- | --- |
| Text | `ink`, `muted` |
| Palette surfaces & divider | `paper`, `panel`, `desktop`, `line` |
| Accent & primary action | `accent`, `on-accent`, `action-fill`, `action-label` |
| Selection & hover | `surface-selected`, `surface-hover` |
| Status | `status-idle`, `status-unread`, `status-waiting`, `warning`, `danger` |
| Bars, frame & panes | `chrome`, `frame-surface`, `window-header-surface`, `pane-surface`, `pane-active-surface`, `pane-active-header-surface`, `pane-prompt-surface`, `pane-focus-border` |
| Glass washes | `mist`, `glass`, `lens`, `body-glass`, `card-glass` |
| Blur, rim & depth | `frost`, `edge`, `panel-edge`, `shine`, `lift` |
| Radii & corner shape | `frame-curve`, `pane-curve`, `button-curve`, `cut` |

## Opting In (Built-in and Third-Party Apps)

To follow Chariox light/dark mode, palette, glass, and radii:

```css
:root[data-chariox-theme="dark"] { color-scheme: dark; }
:root[data-chariox-theme="light"] { color-scheme: light; }

html, body {
  background: var(--chariox-body-glass, var(--chariox-paper, #ffffff));
  color: var(--chariox-ink, #1f2328);
}
```

- Setting `color-scheme` to match `data-chariox-theme` enables transparent compositing over Chariox's frosted glass window frame while keeping non-opted-in third-party Apps on their own opaque default canvas.
- Apply `backdrop-filter: var(--chariox-frost, none)` only on floating overlays/modals (`--chariox-lens`), never on scrollable content (the outer window frame already blurs once).
- Use `border-radius: var(--chariox-pane-curve, ...)` / `var(--chariox-button-curve, ...)` and `corner-shape: var(--chariox-cut, round)` on cards, menus, and buttons.
