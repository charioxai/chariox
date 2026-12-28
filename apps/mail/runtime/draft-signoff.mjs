// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

/**
 * Ensures agent-written email drafts never end with a dangling closing greeting and no name.
 * When a sanitized owner/sender name is known, it is placed directly beneath the closing greeting
 * (replacing any unfilled placeholder like `[Your Name]`). When no name is known, the cut-off
 * closing greeting line is removed so the message ends cleanly on its preceding sentence.
 */

// Closings that always look cut off without a name underneath, even without a trailing comma.
const ALWAYS_DANGLING_CLOSING_RE = new RegExp(
  '^(?:' +
    [
      'best\\s+regards',
      'kind\\s+regards',
      'warm\\s+regards',
      'warmest\\s+regards',
      'with\\s+regards',
      'with\\s+warm\\s+regards',
      'with\\s+kind\\s+regards',
      'regards',
      'sincerely',
      'yours\\s+sincerely',
      'yours\\s+truly',
      'yours\\s+faithfully',
      'faithfully\\s+yours',
      'cordially',
      'respectfully',
      'all\\s+the\\s+best',
      'un\\s+abrazo',
      'un\\s+fuerte\\s+abrazo',
      'un\\s+gran\\s+abrazo',
      'abrazos',
      'saludos\\s+cordiales',
      'un\\s+saludo\\s+cordial',
      'un\\s+cordial\\s+saludo',
      'un\\s+saludo',
      'saludos',
      'cordialmente',
      'atentamente',
      'mit\\s+freundlichen\\s+grüßen',
      'mit\\s+freundlichen\\s+gruessen',
      'freundliche\\s+grüße',
      'freundliche\\s+gruesse',
      'viele\\s+grüße',
      'viele\\s+gruesse',
      'liebe\\s+grüße',
      'liebe\\s+gruesse',
      'beste\\s+grüße',
      'beste\\s+gruesse',
      'herzliche\\s+grüße',
      'herzliche\\s+gruesse',
      'schöne\\s+grüße',
      'schoene\\s+gruesse',
      'cordialement',
      'bien\\s+cordialement',
      'très\\s+cordialement',
      'meilleures\\s+salutations',
      'salutations\\s+distinguées',
      'amitiés',
      'bien\\s+à\\s+vous',
      'bien\\s+à\\s+toi',
      'um\\s+abraço',
      'um\\s+grande\\s+abraço',
      'abraço',
      'abraços',
      'atenciosamente',
      'com\\s+os\\s+melhores\\s+cumprimentos',
      'cordiali\\s+saluti',
      'distinti\\s+saluti',
      'un\\s+caro\\s+saluto',
      'un\\s+saluto',
      'saluti',
      'met\\s+vriendelijke\\s+groet',
      'vriendelijke\\s+groeten',
    ].join('|') +
    ')(?:\\s*[,:\\-—–])?$',
  'iu',
);

// Shorter closings that are complete on their own with `!` or `.` ("Thanks!"), so they only count
// as dangling when ended with a comma/colon/dash (e.g. "Best," / "Thanks," / "Cheers,") or when
// followed by an explicit name placeholder.
const COMMA_DANGLING_CLOSING_RE = new RegExp(
  '^(?:' +
    [
      'best',
      'thanks',
      'thank\\s+you',
      'many\\s+thanks',
      'cheers',
      'take\\s+care',
      'warmly',
      'see\\s+you\\s+soon',
      'talk\\s+soon',
      'gracias',
      'muchas\\s+gracias',
      'besos',
      'un\\s+beso',
      'cariños',
      'hasta\\s+pronto',
      'nos\\s+vemos',
      'merci',
      'à\\s+bientôt',
      'obrigado',
      'obrigada',
      'grazie',
      'a\\s+presto',
      'groeten',
      'groetjes',
    ].join('|') +
    ')\\s*[,:\\-—–]$',
  'iu',
);

const COMMA_OPTIONAL_BEFORE_PLACEHOLDER_RE = new RegExp(
  '^(?:' +
    [
      'best',
      'thanks',
      'thank\\s+you',
      'many\\s+thanks',
      'cheers',
      'take\\s+care',
      'warmly',
      'see\\s+you\\s+soon',
      'talk\\s+soon',
      'gracias',
      'muchas\\s+gracias',
      'besos',
      'un\\s+beso',
      'cariños',
      'hasta\\s+pronto',
      'nos\\s+vemos',
      'merci',
      'à\\s+bientôt',
      'obrigado',
      'obrigada',
      'grazie',
      'a\\s+presto',
      'groeten',
      'groetjes',
    ].join('|') +
    ')(?:\\s*[,:\\-—–!])?$',
  'iu',
);

const PLACEHOLDER_LINE_RE =
  /^(?:\[\s*(?:your\s+name|name|sender(?:\s+name)?|tu\s+nombre|nombre|su\s+nombre|votre\s+nom|nom|ihr\s+name|seu\s+nome|il\s+tuo\s+nome)\s*\]|<\s*(?:your\s+name|name|tu\s+nombre|nombre)\s*>|\{\{\s*(?:your_?name|name|sender_?name)\s*\}\}|_{2,}|\.{3,})$/iu;

function isDanglingGreeting(line, hasPlaceholderBelow) {
  const trimmed = line.trim();
  if (!trimmed || trimmed.length > 64) return false;
  if (ALWAYS_DANGLING_CLOSING_RE.test(trimmed)) return true;
  if (COMMA_DANGLING_CLOSING_RE.test(trimmed)) return true;
  if (hasPlaceholderBelow && COMMA_OPTIONAL_BEFORE_PLACEHOLDER_RE.test(trimmed)) return true;
  return false;
}

function escapeHtml(text) {
  return String(text)
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;');
}

/**
 * Normalizes a dangling closing greeting at the end of a plain-text agent draft.
 * Leaves bodies without a dangling closing greeting (and single-line greetings) unchanged.
 */
export function normalizeAgentDraftSignOff(textBody, senderName = '') {
  if (typeof textBody !== 'string' || !textBody.trim()) return textBody ?? '';
  const name = String(senderName ?? '').trim();
  const eol = textBody.includes('\r\n') ? '\r\n' : '\n';
  const lines = textBody.split(/\r?\n/);

  let lastIdx = lines.length - 1;
  while (lastIdx >= 0 && lines[lastIdx].trim() === '') lastIdx -= 1;
  if (lastIdx < 0) return textBody;

  let greetingIdx = lastIdx;
  let hasPlaceholder = false;
  if (PLACEHOLDER_LINE_RE.test(lines[lastIdx].trim())) {
    hasPlaceholder = true;
    greetingIdx = lastIdx - 1;
    while (greetingIdx >= 0 && lines[greetingIdx].trim() === '') greetingIdx -= 1;
    if (greetingIdx < 0) return textBody;
  }

  const greetingLine = lines[greetingIdx];
  if (!isDanglingGreeting(greetingLine, hasPlaceholder)) {
    return textBody;
  }

  // Must have non-empty body content before the closing greeting (never strip a 1-line greeting).
  let prevContentIdx = greetingIdx - 1;
  while (prevContentIdx >= 0 && lines[prevContentIdx].trim() === '') prevContentIdx -= 1;
  if (prevContentIdx < 0) {
    return textBody;
  }

  // Comma-less greetings only count as a standalone sign-off when separated by a blank line
  // (or followed by a placeholder), preventing false matches on inline prose.
  const endsWithPunctuation = /[,:\-—–]\s*$/.test(greetingLine.trim());
  const hasBlankLineAbove = greetingIdx - prevContentIdx >= 2;
  if (!endsWithPunctuation && !hasBlankLineAbove && !hasPlaceholder) {
    return textBody;
  }

  if (name) {
    const kept = lines.slice(0, greetingIdx + 1);
    kept.push(name);
    return kept.join(eol);
  }

  // No sender name known: drop the cut-off closing greeting and any trailing blank lines above it.
  return lines.slice(0, prevContentIdx + 1).join(eol);
}

/**
 * Mirrors sign-off normalization for simple HTML agent drafts when `htmlBody` is supplied.
 */
export function normalizeAgentDraftHtmlSignOff(htmlBody, senderName = '') {
  if (typeof htmlBody !== 'string' || !htmlBody.trim()) return htmlBody;
  const name = String(senderName ?? '').trim();

  // Handle trailing placeholder block preceded by a closing greeting block:
  // e.g. `<p>Best regards,</p><p>[Your Name]</p>`
  const pairRe =
    /(<(p|div)\b[^>]*>\s*([^<>]+?)\s*<\/\2>)\s*(<(p|div)\b[^>]*>\s*([^<>]+?)\s*<\/\5>)\s*$/iu;
  const pairMatch = pairRe.exec(htmlBody);
  if (pairMatch) {
    const [, firstBlock, , firstText, , tag2, secondText] = pairMatch;
    const prefix = htmlBody.slice(0, pairMatch.index);
    if (
      prefix.trim() &&
      PLACEHOLDER_LINE_RE.test(secondText.trim()) &&
      isDanglingGreeting(firstText, true)
    ) {
      if (name) {
        return `${prefix}${firstBlock}<${tag2}>${escapeHtml(name)}</${tag2}>`;
      }
      return prefix.trimEnd();
    }
  }

  // Handle trailing standalone dangling closing block: e.g. `<p>Un abrazo,</p>` or `<p>Best regards,<br></p>`
  const singleRe = /(<(p|div)\b[^>]*>)\s*([^<>]+?)\s*(?:<br\s*\/?>\s*)*<\/\2>\s*$/iu;
  const singleMatch = singleRe.exec(htmlBody);
  if (singleMatch) {
    const [, openTag, tag, innerText] = singleMatch;
    const prefix = htmlBody.slice(0, singleMatch.index);
    if (prefix.trim() && isDanglingGreeting(innerText, false)) {
      if (name) {
        return `${prefix}${openTag}${innerText.trim()}<br>${escapeHtml(name)}</${tag}>`;
      }
      return prefix.trimEnd();
    }
  }

  return htmlBody;
}
