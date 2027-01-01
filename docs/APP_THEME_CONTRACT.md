# Chariox App Theme Contract

Chariox renders App views inside sandboxed `<iframe>` documents (`sandbox="allow-scripts allow-forms"`, `style-src data: blob:`). To let third-party Apps match Chariox's active light/dark mode and colour palette — without weakening the sandbox or changing Apps that do not opt in — the App View host exposes light/dark theme and palette colour tokens on mount and updates them live over the existing private `MessagePort`.

## Delivery

1. **Attribute on `<html>`**
   - `data-chariox-theme="light" | "dark"` — the active Chariox colour scheme (even when the OS/browser `prefers-color-scheme` differs).
2. **CSP-safe stylesheet (`<link id="chariox-theme-sheet" rel="stylesheet" href="data:text/css;base64,...">`)**
   - Declares `--chariox-theme` (`light` or `dark`) and `--chariox-<token>` palette colour custom properties on `:root`.
   - Never sets `html`/`body` backgrounds, text colours, `data-theme`, or `color-scheme` on its own, so third-party Apps that do not opt in keep their exact default styling unchanged.
3. **Live updates (`chariox:themechange`)**
   - Dispatched as a `CustomEvent` on `document.documentElement` whenever the user switches Chariox's theme or palette.
   - `event.detail` is `{ base: 'light' | 'dark', tokens: Readonly<Record<string, string>> }`.

## Public Token Set

Third-party Apps receive the active light/dark scheme and the following palette colour tokens (`--chariox-<name>`):

| Group | Tokens (`--chariox-<name>`) |
| --- | --- |
| Text | `ink`, `muted` |
| Surfaces & divider | `paper`, `panel`, `desktop`, `line` |
| Accent & primary action | `accent`, `on-accent`, `action-fill`, `action-label` |
| Selection & hover | `surface-selected`, `surface-hover` |
| Status | `status-idle`, `status-unread`, `status-waiting`, `warning`, `danger` |

## Opting In

Opting in is optional. Apps that ignore `data-chariox-theme` and `--chariox-*` keep their own colours and default canvas untouched.

To follow Chariox's light/dark mode and colour-match its palette:

```css
:root[data-chariox-theme="dark"] { color-scheme: dark; }
:root[data-chariox-theme="light"] { color-scheme: light; }

html, body {
  background: var(--chariox-paper, #ffffff);
  color: var(--chariox-ink, #1f2328);
}

.card {
  background: var(--chariox-panel, #f6f8fa);
  border: 1px solid var(--chariox-line, #d0d7de);
}

.button-primary {
  background: var(--chariox-action-fill, var(--chariox-accent, #0969da));
  color: var(--chariox-action-label, var(--chariox-on-accent, #ffffff));
}
```
