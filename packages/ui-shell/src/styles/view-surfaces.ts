// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export const viewSurfaceStyles = `
.device-consent { max-width: 42rem; margin: 3rem auto; padding: 1.5rem; }
.device-consent-code { display: grid; gap: .5rem; margin-bottom: 1.5rem; }
.device-consent-code strong { font-family: var(--font-mono); font-size: var(--display-md); letter-spacing: .08em; }
.device-consent-details { display: grid; grid-template-columns: max-content minmax(0, 1fr); gap: .5rem 1rem; }
.device-consent-details dt { color: var(--muted); }
.device-consent-details dd { margin: 0; overflow-wrap: anywhere; }
.device-consent-entry, .device-consent-actions { display: flex; gap: .75rem; align-items: center; }

.view-stage {
  height: 100dvh;
  overflow: hidden;
  display: grid;
  grid-template-rows: auto minmax(0, 1fr) auto;
  background: var(--panel);
}
`
