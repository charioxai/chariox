// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1414: isolated-world listener that observes sign-up/login submissions
// without touching page prototypes or leaving any global in the main world.
export function installPasswordCaptureShim(bindingName) {
  const installed = Symbol.for('chariox.passwordCaptureShim');
  if (Object.hasOwn(globalThis, installed)) return;
  const binding = globalThis[bindingName];
  if (typeof binding !== 'function') return;
  // Remove the named binding immediately so nothing else in this world can find it.
  delete globalThis[bindingName];
  Object.defineProperty(globalThis, installed, { value: true });

  const MAX_PASSWORD_CHARS = 4096;
  const MAX_USERNAME_CHARS = 200;
  const DEDUPE_MS = 800;
  // Reject only all-mask placeholders (bullets or asterisks), never real passwords
  // that happen to contain a middle dot or bullet character (e.g. "blue·river42!").
  const MASKED_PLACEHOLDER = /^[\u2022\u25CF\u2219\u00B7*]{4,}$/;
  const PASSWORD_AUTOCOMPLETE = /\b(?:current|new)-password\b/i;
  const USERNAME_HINT = /(?:user|email|mail|login|account|identifier|phone|handle|member)/i;
  const VISIBILITY_TOGGLE_HINT = /(?:show|hide|toggle|reveal|visibility|eye|unmask|mask)/i;
  const NON_SUBMIT_BUTTON_HINT = /(?:cancel|back|close|forgot|reset|clear|help|show|hide|toggle|reveal)/i;
  const rememberedPasswords = new WeakSet();
  let lastPassword = '';
  let lastSentAt = 0;

  const rememberIfPassword = (el) => {
    if (!el || el.tagName !== 'INPUT') return;
    const type = String(el.type || '').toLowerCase();
    const ac = el.getAttribute?.('autocomplete') || '';
    if (type === 'password' || PASSWORD_AUTOCOMPLETE.test(ac)) {
      rememberedPasswords.add(el);
    }
  };

  const scanPasswords = (root) => {
    if (!root || typeof root.querySelectorAll !== 'function') return;
    for (const el of root.querySelectorAll('input')) rememberIfPassword(el);
  };

  const isPasswordInput = (el) => {
    if (!el || el.tagName !== 'INPUT' || el.disabled) return false;
    rememberIfPassword(el);
    return (
      String(el.type || '').toLowerCase() === 'password' ||
      rememberedPasswords.has(el) ||
      PASSWORD_AUTOCOMPLETE.test(el.getAttribute?.('autocomplete') || '')
    );
  };

  const isMaskedPlaceholder = (value) => MASKED_PLACEHOLDER.test(value);

  const usablePassword = (value) =>
    typeof value === 'string' && value.length > 0 && value.length <= MAX_PASSWORD_CHARS && !isMaskedPlaceholder(value);

  const isCandidateUsernameInput = (el) => {
    if (!el || el.tagName !== 'INPUT' || el.disabled || isPasswordInput(el)) return false;
    const type = String(el.type || 'text').toLowerCase();
    return type === 'text' || type === 'email' || type === 'tel' || type === '';
  };

  const hasUsernameHint = (el) => {
    const attrs = [
      el.getAttribute?.('autocomplete') || '',
      el.getAttribute?.('name') || '',
      el.getAttribute?.('id') || '',
      el.getAttribute?.('placeholder') || '',
      el.getAttribute?.('aria-label') || '',
    ].join(' ');
    return USERNAME_HINT.test(attrs);
  };

  const sanitizeUsername = (raw, password) => {
    if (typeof raw !== 'string') return '';
    const cleaned = raw.replace(/[\x00-\x1f\x7f]/g, '').trim().slice(0, MAX_USERNAME_CHARS);
    if (!cleaned || cleaned === password || cleaned.includes(password)) return '';
    return cleaned;
  };

  const findContainer = (start) => {
    if (!start) return null;
    if (start.form) return start.form;
    let node = start.parentElement;
    for (let depth = 0; node && depth < 8; depth += 1, node = node.parentElement) {
      if (node.tagName === 'FORM') return node;
      if (node.querySelectorAll) {
        const passwords = Array.from(node.querySelectorAll('input')).filter(isPasswordInput);
        if (passwords.length > 0) {
          if (node.tagName === 'BODY' || node.tagName === 'HTML') return node;
          if (passwords.length <= 4) return node;
        }
      }
    }
    return document.body || document.documentElement;
  };

  const pickPassword = (scope, preferred) => {
    const all = Array.from(scope.querySelectorAll?.('input') ?? [])
      .filter((el) => isPasswordInput(el) && usablePassword(el.value));
    if (all.length === 0) {
      return isPasswordInput(preferred) && usablePassword(preferred.value) ? preferred : null;
    }
    // Prefer new-password fields on sign-up or password-change forms; otherwise take the
    // last populated password input (matches both single-field login and confirm-password flows).
    const newPassword = all.filter((el) => /\bnew-password\b/i.test(el.getAttribute?.('autocomplete') || ''));
    if (newPassword.length > 0) return newPassword[newPassword.length - 1];
    if (all.length === 1) return all[0];
    if (preferred && all.includes(preferred)) return preferred;
    return all[all.length - 1];
  };

  const pickUsername = (scope, passwordEl, password) => {
    const inputs = Array.from(scope.querySelectorAll?.('input') ?? []).filter(isCandidateUsernameInput);
    const populated = inputs.filter((el) => sanitizeUsername(el.value, password).length > 0);
    if (populated.length === 0) return '';
    const byAutocomplete = populated.find((el) => /\busername\b/i.test(el.getAttribute?.('autocomplete') || ''));
    if (byAutocomplete) return sanitizeUsername(byAutocomplete.value, password);
    const byEmailType = populated.find((el) => String(el.type || '').toLowerCase() === 'email');
    if (byEmailType) return sanitizeUsername(byEmailType.value, password);
    const byEmailAuto = populated.find((el) => /\bemail\b/i.test(el.getAttribute?.('autocomplete') || ''));
    if (byEmailAuto) return sanitizeUsername(byEmailAuto.value, password);
    const hinted = populated.find(hasUsernameHint);
    if (hinted) return sanitizeUsername(hinted.value, password);
    // Fall back to the nearest populated text/email input before the password input.
    const allInputs = Array.from(scope.querySelectorAll?.('input') ?? []);
    const pwIndex = allInputs.indexOf(passwordEl);
    if (pwIndex > 0) {
      for (let i = pwIndex - 1; i >= 0; i -= 1) {
        if (populated.includes(allInputs[i])) return sanitizeUsername(allInputs[i].value, password);
      }
    }
    return populated.length === 1 ? sanitizeUsername(populated[0].value, password) : '';
  };

  const reportFromScope = (scope, preferred) => {
    if (!scope || typeof scope.querySelectorAll !== 'function') return;
    const passwordEl = pickPassword(scope, preferred);
    if (!passwordEl) return;
    const password = passwordEl.value;
    if (!usablePassword(password)) return;
    const now = Date.now();
    if (password === lastPassword && now - lastSentAt < DEDUPE_MS) return;
    lastPassword = password;
    lastSentAt = now;
    const username = pickUsername(scope, passwordEl, password);
    try {
      binding(JSON.stringify({ username, password }));
    } catch {
      // Context is closing or binding detached during navigation.
    }
  };

  const isSubmitLikeControl = (button) => {
    if (!button) return false;
    const tag = button.tagName;
    const type = String(button.getAttribute?.('type') || '').toLowerCase();
    if (tag === 'INPUT' && (type === 'submit' || type === 'image')) return true;
    const label = [
      button.getAttribute?.('aria-label') || '',
      button.getAttribute?.('title') || '',
      button.textContent || '',
    ].join(' ').trim();
    if (VISIBILITY_TOGGLE_HINT.test(label) || NON_SUBMIT_BUTTON_HINT.test(label)) return false;
    if (tag === 'BUTTON' && (type === '' || type === 'submit')) return true;
    return tag === 'BUTTON' || button.getAttribute?.('role') === 'button';
  };

  scanPasswords(document);
  if (typeof MutationObserver === 'function' && document.documentElement) {
    try {
      const observer = new MutationObserver((mutations) => {
        for (const mutation of mutations) {
          if (mutation.type === 'attributes') {
            rememberIfPassword(mutation.target);
          } else if (mutation.type === 'childList') {
            for (const node of mutation.addedNodes ?? []) {
              rememberIfPassword(node);
              scanPasswords(node);
            }
          }
        }
      });
      observer.observe(document.documentElement, {
        subtree: true,
        childList: true,
        attributes: true,
        attributeFilter: ['type', 'autocomplete'],
      });
    } catch {
      // Document may not expose an observable root yet.
    }
  }

  for (const evt of ['focusin', 'input', 'change']) {
    document.addEventListener(evt, (event) => rememberIfPassword(event?.target), true);
  }

  document.addEventListener('submit', (event) => {
    const target = event?.target;
    if (target && target.tagName === 'FORM') reportFromScope(target, null);
  }, true);

  document.addEventListener('keydown', (event) => {
    if (!event || event.key !== 'Enter' || event.isComposing || event.shiftKey || event.ctrlKey || event.altKey || event.metaKey) return;
    const target = event.target;
    if (!target || target.tagName !== 'INPUT') return;
    const scope = findContainer(target);
    if (scope) reportFromScope(scope, isPasswordInput(target) ? target : null);
  }, true);

  document.addEventListener('click', (event) => {
    const rawTarget = event?.target;
    const button = rawTarget?.closest?.('button, input[type="submit"], input[type="image"], [role="button"]');
    if (!button || !isSubmitLikeControl(button)) return;
    const scope = findContainer(button);
    if (scope) reportFromScope(scope, null);
  }, true);
}
