export const sharedPaletteStyles = `
:root {
  color-scheme: dark light;
  /* Grayscale foundation. Semantic status tokens below intentionally retain hue. */
  --accent-neutral: #d6d6d6;
  --accent-neutral-ink: #101010;
  --brand-black: #080808;
  --brand-white: #f5f5f5;
  --font-display: "ABC Diatype Mono", "IBM Plex Mono", "SF Mono", "Berkeley Mono", ui-monospace, monospace;
  --radius-xs: 3px;
  --radius-sm: 5px;
  --radius-md: 8px;
  --motion-fast: 160ms;
  --motion-med: 260ms;

  /* Type scale */
  --text-2xs: 10px;
  --text-xs: 11px;
  --text-sm: 12px;

  /* Spacing scale */
  --space-1: 4px;
  --space-2: 8px;

  /* Z-index scale */
  --z-dropdown: 20;

  /* Semantic color tokens */
  --color-warning: #ffb86b;
  --color-danger: #ff8a8a;
  --color-added: #8fd8a8;
  --color-added-bg: color-mix(in srgb, #2e7d45 28%, transparent);
  --color-removed-bg: color-mix(in srgb, #7d2e2e 24%, transparent);

  /* Fix for previously undefined variable references */
  --accent: var(--accent-neutral);
}

:root,
:root[data-theme="dark"] {
  --text: #f2f2f2;
  --muted: #a6a6a6;
  --subtle: #707070;
  --line: #292929;
  --line-strong: #3b3b3b;
  --surface: #121212;
  --surface-raised: #181818;
}

@media (prefers-color-scheme: light) {
  :root:not([data-theme]) {
    --text: #111111;
    --muted: #5f5f5f;
    --subtle: #858585;
    --line: #dedede;
    --line-strong: #c9c9c9;
    --surface: #ffffff;
    --surface-raised: #f0f0f0;
  }
}

:root[data-theme="light"] {
  color-scheme: light;
  --text: #111111;
  --muted: #5f5f5f;
  --subtle: #858585;
  --line: #dedede;
  --line-strong: #c9c9c9;
  --surface: #ffffff;
  --surface-raised: #f0f0f0;
}

`
