// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 3291: refuses extra vertical left-edge highlight lines on marked/active/selected UI items.
// The only allowed vertical left line is the Room multi-open parts marker (`.inner-panel-tabs .view-visible`),
// which must use a non-shifting inset shadow rather than `border-left`.
const STYLE_SCOPE = /^(?:packages\/(?:ui-shell|terminal-os-model)\/src|apps\/(?:mail|calendar|camera|music|store|ui|desktop)\/ui)\/.*\.(?:[cm]?[jt]sx?|css)$/
const TEST_FILE = /\.test\.[cm]?[jt]sx?$/

// Highlighted/marked control selectors where an extra left vertical line is forbidden.
const MARKED_SELECTOR = /(?:^|[\s,:(])(?:\.nav-row\.(?:active|selected)|\.nav-row\[data-pressed\]|\.window-tab\.(?:active|selected)|\.agents-row\.(?:active|selected)|\.assistant-menu-row\.(?:active|selected)|\.agent-work-item\[data-work-choice|\.agent-option-choice\.selected|\.phone-model-sheet-row(?::is\([^)]*(?:selected|aria-checked)|\.(?:active|selected))|\.view-tab\[aria-selected|\.msg-row\.(?:checked|selected)|\.rail-item\.active|\.settings-tab\.active|\[aria-selected=["']?true["']?\]|\[aria-current(?:=["']?[^"'\]]+["']?)?\])/

// Left-edge vertical bar declarations: inset horizontal-only shadow or 2px+ left border.
const LEFT_INSET_BAR = /box-shadow\s*:[^;{}]*inset\s+(?:calc\((?:[^()]*|\([^()]*\))*\)|var\([^)]*\)|[1-9]\d*(?:\.\d+)?px)\s+0(?:\s+0)?(?:\s+0)?\s+(?:var\(|#|rgb|hsl|color-mix)/i
const LEFT_ACCENT_BORDER = /border-(?:left|inline-start)\s*:\s*(?:var\(--line-[2-9]\)|calc\((?:[^()]*|\([^()]*\))*\*\s*[2-9]\s*\)|calc\(\s*[2-9]\s*\*(?:[^()]*|\([^()]*\))*\)|[2-9]\d*(?:\.\d+)?px)\s+solid\b/i
const ACCENT_BAR_TOKEN = /\bglass-accent-bar\b/

// Allowed contexts: blockquotes, per-calendar color swatches, drag-drop carets, and the sole Room multi-open exception.
const ALLOWED_CONTEXT = /\b(?:blockquote|data-drop-before)\b|--cal-color\b/
const ROOM_MULTI_OPEN = /\.inner-panel-tabs\s+\.view-visible\b/

function lineOf(text, index) {
  let line = 1
  for (let i = 0; i < index; i += 1) if (text.charCodeAt(i) === 10) line += 1
  return line
}

export function scanStyleText(file, text) {
  const findings = []
  // 1. Refuse any reintroduction of the retired --glass-accent-bar token anywhere in UI/token scope.
  for (const match of text.matchAll(new RegExp(ACCENT_BAR_TOKEN.source, 'g'))) {
    findings.push({
      file,
      line: lineOf(text, match.index),
      what: 'retired --glass-accent-bar vertical highlight line token is forbidden',
    })
  }
  // 2. Scan CSS rule blocks `{ ... }` for left-edge vertical bars on marked items.
  const ruleRe = /([^{};`]+)\{([^{}]+)\}/g
  for (const match of text.matchAll(ruleRe)) {
    const selector = match[1].trim()
    const body = match[2]
    const line = lineOf(text, match.index)
    if (ALLOWED_CONTEXT.test(selector) || ALLOWED_CONTEXT.test(body)) continue
    if (ROOM_MULTI_OPEN.test(selector)) {
      if (LEFT_ACCENT_BORDER.test(body)) {
        findings.push({
          file,
          line,
          what: '.inner-panel-tabs .view-visible must use non-shifting box-shadow: inset instead of border-left',
        })
      }
      continue
    }
    if (!MARKED_SELECTOR.test(selector)) continue
    if (LEFT_INSET_BAR.test(body)) {
      findings.push({
        file,
        line,
        what: `marked selector "${selector.slice(0, 72)}" adds a left inset vertical bar`,
      })
    }
    if (LEFT_ACCENT_BORDER.test(body)) {
      findings.push({
        file,
        line,
        what: `marked selector "${selector.slice(0, 72)}" adds a left vertical border bar`,
      })
    }
  }
  return findings
}

export default {
  name: 'no-marked-left-bar',
  ratchet: 'none',
  rule: 'Row 3291: marked/highlighted entries use a filled background only, never an extra left vertical line (sole exception: .inner-panel-tabs .view-visible when >1 Room part is open, using inset shadow with 0 px jump)',
  rootFix: 'use the shared filled background (var(--surface-selected)) without border-left or left inset box-shadow; remove --glass-accent-bar',
  scan(ctx) {
    const findings = []
    for (const file of ctx.files) {
      if (!STYLE_SCOPE.test(file) || TEST_FILE.test(file)) continue
      const text = ctx.read(file)
      if (!text) continue
      findings.push(...scanStyleText(file, text))
    }
    return findings
  },
}
