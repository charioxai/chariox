// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/**
 * Message / Thread Reader Component
 * Covers: RD-01..RD-15.
 * - Thread conversation view with expandable recipients (From/To/Cc/Reply-To/Date)
 * - Strict sandboxed `<iframe sandbox="allow-scripts" referrerpolicy="no-referrer" srcdoc="...">` whose CSP lets
 *   nothing of the email run: only the fixed link reporter, by its fingerprint (`buildSafeHtmlCsp`)
 * - Remote-image blocked banner with "Load once" AND "Always allow for <sender>"
 * - "Unsubscribe" banner of a mailing list
 * - HTML/Plain toggle, fixed-width font toggle, per-message light/dark toggle, zoom
 * - Show Headers / Raw Source (with SPF/DKIM/DMARC badges), Download Full Message
 * - Attachment chips with size, preview, & download
 * - Reply / Reply All / Forward / Forward as Attachment / Edit as New / Archive / Move / Label / Star / Delete
 */
import { readLink, splitTextLinks } from './link-address.mjs';
import { LINK_REPORTER_HASH } from '../../../../packages/app-view-host/link-reporter.mjs';
import { createCharioxMenu } from './menu.mjs';
import { hasRest } from './whole-message.mjs';
import {
  blockedImageUrls,
  buildReaderIframeSpec,
  formatAddress,
  formatBytes,
  formatCount,
  formatTimestamp,
  getMonogram,
  normalizeSenderEmail,
  parseAuthResultsSummary,
} from './utils.mjs';

const OWN_LINE = new Set(['BR', 'P', 'DIV', 'LI', 'UL', 'OL', 'TABLE', 'TR', 'TD', 'TH', 'H1', 'H2', 'H3', 'H4', 'H5', 'H6', 'BLOCKQUOTE', 'PRE', 'HR', 'SECTION', 'ARTICLE', 'HEADER', 'FOOTER', 'CENTER']);

/** The links of a cleaned email by number, each with the text the browser shows for it. Read by the browser itself, so nothing is read differently from what the person sees. */
function readFrameLinks({ html, hrefs }) {
  const links = new Map();
  if (!hrefs.size) return links;
  const textOf = (node) => {
    if (node.nodeType === Node.TEXT_NODE) return node.data;
    if (node.nodeType !== Node.ELEMENT_NODE) return '';
    // A picture speaks through its description, also where Mail shows a placeholder for it.
    const picture = node.getAttribute('alt') ?? (node.classList.contains('chx-blocked-img') ? node.getAttribute('aria-label') : null);
    const inside = `${picture ? ` ${picture} ` : ''}${[...node.childNodes].map(textOf).join('')}`;
    return OWN_LINE.has(node.tagName) ? ` ${inside} ` : inside;
  };
  // A browser may show one link in several pieces, each with the same number: what all of them say together counts.
  const texts = new Map();
  for (const element of new DOMParser().parseFromString(html, 'text/html').querySelectorAll('[data-chx-link]')) {
    const number = Number(element.getAttribute('data-chx-link'));
    texts.set(number, `${texts.get(number) ?? ''} ${textOf(element)}`);
  }
  for (const [number, href] of hrefs) {
    if (texts.has(number)) links.set(number, readLink(href, texts.get(number).replace(/\s+/g, ' ').trim()));
  }
  return links;
}

/** Links in an email are pressed through the one script its frame may run. The page around it must allow that script too; an older Chariox does not. */
function bodyLinksWork() {
  const rules = document.querySelector('meta[http-equiv="Content-Security-Policy"]')?.content;
  return !rules || rules.includes(LINK_REPORTER_HASH);
}

function resolveReaderPalette(hostThemeTokens) {
  if (hostThemeTokens && typeof hostThemeTokens === 'object') {
    const hasGlass = Boolean(hostThemeTokens['card-glass'] || hostThemeTokens['body-glass']);
    const bg = hasGlass ? 'transparent' : (hostThemeTokens.panel || hostThemeTokens.paper || '');
    const fg = hostThemeTokens.ink || '';
    const link = hostThemeTokens['status-unread'] || hostThemeTokens.accent || '';
    const border = hostThemeTokens.edge || hostThemeTokens.line || '';
    if (bg || fg || link || border) return { bg, fg, link, border };
  }
  if (typeof window !== 'undefined' && typeof window.getComputedStyle === 'function') {
    const computed = window.getComputedStyle(document.documentElement);
    const hasGlass = Boolean(
      computed.getPropertyValue('--chariox-card-glass').trim()
      || computed.getPropertyValue('--chariox-body-glass').trim(),
    );
    return {
      bg: hasGlass ? 'transparent' : computed.getPropertyValue('--surface').trim(),
      fg: computed.getPropertyValue('--text').trim(),
      link: computed.getPropertyValue('--color-done').trim(),
      border: (computed.getPropertyValue('--chariox-edge').trim() || computed.getPropertyValue('--line').trim()),
    };
  }
  return null;
}

export function createReaderView({
  emptyEl,
  shellEl,
  subjectEl,
  bannersEl,
  threadListEl,
  toolbarEl,
  rawModalEl,
  rawAuthBadgesEl,
  rawHeadersCodeEl,
  callbacks,
}) {
  let formatMode = 'html'; // 'html' | 'plain'
  let fixedWidth = false;
  let readerThemeOverride = null; // null | 'light' | 'dark'
  let zoomPercent = 100;
  let lastRenderKey = '';
  const expandedMessageIds = new Set();
  const expandedRecipientIds = new Set();
  // The links of each email frame on show, by the number its link reporter names; frames may also report their content height.
  const MAX_READER_FRAME_HEIGHT = 500_000;
  const frameLinks = new WeakMap();
  window.addEventListener('message', ({ source, data }) => {
    const frame = [...threadListEl.querySelectorAll('.reader-html-frame')].find(({ contentWindow }) => contentWindow === source);
    if (!frame) return;
    if (Number.isSafeInteger(data)) {
      const link = frameLinks.get(frame)?.get(Math.abs(data));
      if (link) (data > 0 ? callbacks.onOpenExternalLink : callbacks.onShowLinkAddress)?.(link);
      return;
    }
    if (data && typeof data === 'object' && !Array.isArray(data) && Number.isSafeInteger(data.height) && data.height > 0) {
      frame.classList.add('is-sized');
      frame.style.height = `${Math.min(MAX_READER_FRAME_HEIGHT, data.height)}px`;
    }
  });

  function resolveEffectiveReaderTheme() {
    const docTheme = document.documentElement.dataset.theme;
    const systemLight = typeof window !== 'undefined' && Boolean(window.matchMedia?.('(prefers-color-scheme: light)')?.matches);
    return readerThemeOverride || (docTheme === 'dark' ? 'dark' : (docTheme === 'light' || systemLight ? 'light' : 'dark'));
  }

  function setMenuLabel(itemEl, label) {
    if (!itemEl) return;
    const labelEl = itemEl.querySelector?.('.chariox-menu-label');
    if (labelEl) labelEl.textContent = label;
    else itemEl.textContent = label;
  }

  function handleReaderAction(action) {
    if (!action) return;
    if (action === 'toggle-format') {
      formatMode = formatMode === 'html' ? 'plain' : 'html';
      callbacks.onRerenderReader();
      return;
    }
    if (action === 'toggle-fixed-width') {
      fixedWidth = !fixedWidth;
      callbacks.onRerenderReader();
      return;
    }
    if (action === 'toggle-reader-theme') {
      const effective = resolveEffectiveReaderTheme();
      readerThemeOverride = effective === 'dark' ? 'light' : 'dark';
      callbacks.onRerenderReader();
      return;
    }
    if (action === 'zoom-in') {
      zoomPercent = Math.min(200, zoomPercent + 10);
      callbacks.onRerenderReader();
      return;
    }
    if (action === 'zoom-out') {
      zoomPercent = Math.max(50, zoomPercent - 10);
      callbacks.onRerenderReader();
      return;
    }
    callbacks.onReaderAction(action);
  }

  const moreTriggerEl = toolbarEl?.querySelector?.('#btn-reader-more') ?? null;
  const moreMenuEl = toolbarEl?.querySelector?.('#reader-more-menu') ?? null;
  const moreMenu = createCharioxMenu({
    triggerEl: moreTriggerEl,
    menuEl: moreMenuEl,
    onSelect: (item) => handleReaderAction(item.dataset?.readerAction),
  });

  toolbarEl?.addEventListener('click', (e) => {
    const btn = e.target.closest('button[data-reader-action]');
    if (!btn || btn.closest('.chariox-menu')) return;
    moreMenu.close();
    handleReaderAction(btn.dataset.readerAction);
  });

  function showRawHeadersModal(msg) {
    if (!rawModalEl || !rawHeadersCodeEl) return;
    const raw = msg.rawHeaders || 'The technical details of this email are not here.';
    rawHeadersCodeEl.textContent = raw;
    if (rawAuthBadgesEl) {
      const auth = parseAuthResultsSummary(raw);
      const badges = [];
      for (const [k, v] of Object.entries(auth)) {
        if (!v) continue;
        const span = document.createElement('span');
        span.className = `auth-badge ${v === 'pass' ? 'pass' : 'fail'}`;
        span.textContent = `${k.toUpperCase()}: ${v}`;
        badges.push(span);
      }
      if (badges.length === 0) {
        const span = document.createElement('span');
        span.className = 'auth-badge';
        span.textContent = 'The mail server did not check the sender';
        badges.push(span);
      }
      rawAuthBadgesEl.replaceChildren(...badges);
    }
    rawModalEl.classList.remove('hidden');
  }

  function renderMessageCard(msg, idx, total, state) {
    const isLast = idx === total - 1;
    const isExpanded = isLast || expandedMessageIds.has(msg.id);
    const showRecipients = expandedRecipientIds.has(msg.id);
    const senderEmail = normalizeSenderEmail(msg.from);
    const remoteAllowed = state.remoteImagePolicy.isAllowed(
      msg.id,
      senderEmail,
      state.preferences.blockRemoteImages !== false,
      msg.accountId,
    );

    const card = document.createElement('article');
    card.className = `thread-message${isExpanded ? '' : ' collapsed'}`;
    card.dataset.messageId = msg.id;

    // Header
    const head = document.createElement('div');
    head.className = 'thread-msg-head';
    head.addEventListener('click', () => {
      if (isLast) return;
      if (expandedMessageIds.has(msg.id)) expandedMessageIds.delete(msg.id);
      else expandedMessageIds.add(msg.id);
      render(state);
    });

    const senderBlock = document.createElement('div');
    senderBlock.className = 'thread-msg-sender-block';

    const avatar = document.createElement('span');
    avatar.className = 'account-avatar lg';
    avatar.textContent = getMonogram(msg.from?.name || msg.from?.address);

    const meta = document.createElement('div');
    meta.className = 'thread-msg-meta';

    const fromRow = document.createElement('div');
    fromRow.className = 'thread-msg-from';
    fromRow.textContent = msg.from?.name || msg.from?.address || '(unknown)';
    if (msg.from?.name && msg.from?.address) {
      const addrSpan = document.createElement('span');
      addrSpan.className = 'thread-msg-addr';
      addrSpan.textContent = ` <${msg.from.address}>`;
      fromRow.append(addrSpan);
    }

    const rcptSummary = document.createElement('div');
    rcptSummary.className = 'thread-msg-recipients-summary';
    const toPreview = (msg.to ?? []).slice(0, 2).map((t) => t.name || t.address).join(', ');
    const moreTo = (msg.toTotal || msg.to?.length || 0) > 2 ? ` +${(msg.toTotal || msg.to.length) - 2}` : '';
    const toText = document.createElement('span');
    toText.textContent = `to ${toPreview || 'me'}${moreTo}`;

    const detailsToggle = document.createElement('button');
    detailsToggle.type = 'button';
    detailsToggle.className = 'btn-ghost';
    detailsToggle.style.minHeight = '20px';
    detailsToggle.style.padding = '0 6px';
    detailsToggle.textContent = showRecipients ? 'Hide details' : 'Details';
    detailsToggle.addEventListener('click', (ev) => {
      ev.stopPropagation();
      if (expandedRecipientIds.has(msg.id)) expandedRecipientIds.delete(msg.id);
      else expandedRecipientIds.add(msg.id);
      render(state);
    });
    rcptSummary.append(toText, detailsToggle);
    meta.append(fromRow, rcptSummary);

    if (showRecipients) {
      const dl = document.createElement('dl');
      dl.className = 'thread-msg-recipients-detail';
      const addRow = (label, value) => {
        if (!value) return;
        const dt = document.createElement('dt');
        dt.textContent = label;
        const dd = document.createElement('dd');
        dd.textContent = value;
        dl.append(dt, dd);
      };
      addRow('From', formatAddress(msg.from));
      if (msg.to?.length) addRow('To', msg.to.map(formatAddress).join(', '));
      if (msg.cc?.length) addRow('Cc', msg.cc.map(formatAddress).join(', '));
      if (msg.replyTo) addRow('Reply-To', formatAddress(msg.replyTo));
      addRow('Date', formatTimestamp(msg.dateMs, 'full'));
      if (msg.folder) addRow('Folder', msg.folder);
      meta.append(dl);
    }

    senderBlock.append(avatar, meta);

    const rightMeta = document.createElement('div');
    rightMeta.className = 'reader-toolbar-group';
    const dateSpan = document.createElement('span');
    dateSpan.className = 'msg-date';
    dateSpan.textContent = formatTimestamp(msg.dateMs, 'contextual');
    const starBtn = document.createElement('button');
    starBtn.type = 'button';
    starBtn.className = `star-btn${msg.starred ? ' starred' : ''}`;
    starBtn.textContent = msg.starred ? '★' : '☆';
    starBtn.title = msg.starred ? 'Unstar' : 'Star';
    starBtn.addEventListener('click', (ev) => {
      ev.stopPropagation();
      callbacks.onToggleStar(msg.id, !msg.starred);
    });
    rightMeta.append(dateSpan, starBtn);

    head.append(senderBlock, rightMeta);
    card.append(head);

    if (!isExpanded) return card;

    // Remote image blocked banner (RD-02)
    const hasBlockedImages = !remoteAllowed && (msg.blockedRemoteImages > 0 || /data-blocked-src=/i.test(msg.sanitizedHtmlExcerpt || ''));
    if (hasBlockedImages) {
      const imgBanner = document.createElement('div');
      imgBanner.className = 'reader-banner';
      imgBanner.style.margin = '12px 16px 0';
      const count = msg.blockedRemoteImages || 1;
      const text = document.createElement('span');
      text.textContent = `${formatCount(count, 'picture')} not loaded: the sender would see that you read this.`;
      const actions = document.createElement('div');
      actions.className = 'reader-banner-actions';

      const onceBtn = document.createElement('button');
      onceBtn.type = 'button';
      onceBtn.className = 'btn-secondary';
      onceBtn.textContent = 'Load once';
      onceBtn.addEventListener('click', () => callbacks.onLoadImagesOnce(msg.id));

      const allowBtn = document.createElement('button');
      allowBtn.type = 'button';
      allowBtn.className = 'btn-primary';
      allowBtn.textContent = `Always allow for ${senderEmail || 'sender'}`;
      allowBtn.addEventListener('click', () => callbacks.onAlwaysAllowSender(senderEmail, msg.accountId));

      actions.append(onceBtn, allowBtn);
      imgBanner.append(text, actions);
      card.append(imgBanner);
    }

    // Body rendering (RD-01, RD-14)
    const bodyWrap = document.createElement('div');
    const resolvedTheme = resolveEffectiveReaderTheme();
    bodyWrap.className = `thread-msg-body-wrap${readerThemeOverride ? ` reader-${readerThemeOverride}` : ''}`;

    const hasHtml = Boolean(msg.sanitizedHtmlExcerpt && msg.sanitizedHtmlExcerpt.trim());
    if (formatMode === 'html' && hasHtml) {
      if (remoteAllowed) {
        // Images the person allowed load through the kernel and come back as data: URLs.
        const missing = blockedImageUrls(msg.sanitizedHtmlExcerpt).filter((url) => !state.loadedImages?.has(url));
        if (missing.length) callbacks.onLoadRemoteImages?.(missing);
      }
      const palette = !readerThemeOverride ? resolveReaderPalette(state.hostThemeTokens) : null;
      const isPhoneViewport = typeof window !== 'undefined' && window.innerWidth < 768;
      const spec = buildReaderIframeSpec(msg.sanitizedHtmlExcerpt, {
        loadedImages: remoteAllowed ? state.loadedImages : null,
        readerTheme: resolvedTheme,
        palette,
        fixedWidth,
        zoomPercent,
        baseFontSizePx: isPhoneViewport ? 16 : 14,
      });
      const iframe = document.createElement('iframe');
      iframe.className = 'reader-html-frame';
      iframe.setAttribute('sandbox', spec.sandbox);
      iframe.setAttribute('referrerpolicy', spec.referrerPolicy);
      iframe.setAttribute('title', `Email body: ${msg.subject || 'message'}`);
      iframe.srcdoc = spec.srcdoc;
      const links = readFrameLinks(spec);
      frameLinks.set(iframe, links);
      bodyWrap.append(iframe);

      // Where a link cannot be pressed in the email itself, the same links are listed below it (docs/MAIL.md §6).
      const extractedLinks = [...new Map([...links.values()].map((link) => [`${link.href}|${link.text}`, link])).values()];
      if (extractedLinks.length > 0 && !bodyLinksWork()) {
        const linksBar = document.createElement('div');
        linksBar.className = 'reader-links-bar';
        linksBar.style.marginTop = '10px';
        linksBar.style.display = 'flex';
        linksBar.style.flexWrap = 'wrap';
        linksBar.style.gap = '6px';
        const lbl = document.createElement('span');
        lbl.className = 'muted';
        lbl.style.fontSize = '12px';
        lbl.textContent = 'Links:';
        linksBar.append(lbl);
        const addLink = (link) => {
          const btn = document.createElement('button');
          btn.type = 'button';
          btn.className = 'btn-ghost';
          btn.style.minHeight = '24px';
          btn.style.fontSize = '12px';
          btn.textContent = link.ask ? `⚠ ${link.text} (${link.host})` : `${link.text} (${link.host})`;
          btn.title = link.shown;
          btn.addEventListener('click', () => callbacks.onOpenExternalLink?.(link));
          linksBar.append(btn);
        };
        extractedLinks.slice(0, 12).forEach(addLink);
        if (extractedLinks.length > 12) {
          const more = document.createElement('button');
          more.type = 'button';
          more.className = 'btn-secondary';
          more.style.minHeight = '24px';
          more.style.fontSize = '12px';
          more.textContent = `Show ${formatCount(extractedLinks.length - 12, 'more link')}`;
          more.addEventListener('click', () => {
            more.remove();
            extractedLinks.slice(12).forEach(addLink);
          });
          linksBar.append(more);
        }
        bodyWrap.append(linksBar);
      }
    } else {
      const pre = document.createElement('pre');
      pre.className = `reader-plain-body${fixedWidth ? ' fixed-width' : ''}`;
      pre.style.fontSize = `${Math.round((14 * zoomPercent) / 100)}px`;
      for (const part of splitTextLinks(msg.textBody || '(empty message body)')) {
        if (!part.link) {
          pre.append(part.text);
          continue;
        }
        const link = document.createElement('span');
        link.className = 'reader-text-link';
        link.setAttribute('role', 'link');
        link.tabIndex = 0;
        link.textContent = part.text;
        link.title = part.link.shown;
        const openLink = () => callbacks.onOpenExternalLink?.(part.link);
        link.addEventListener('click', openLink);
        link.addEventListener('keydown', (event) => {
          if (event.key === 'Enter') openLink();
        });
        pre.append(link);
      }
      bodyWrap.append(pre);
    }

    // The rest of a long email (RD-15). An HTML email shows only its HTML, so only that counts.
    const missing = hasHtml && formatMode === 'html'
      ? (msg.nextHtmlOffset != null ? msg.sanitizedHtmlTotalBytes - msg.nextHtmlOffset : 0)
      : (msg.nextBodyOffset != null ? msg.textBodyTotalBytes - msg.nextBodyOffset : 0);
    if (missing > 0 || hasRest(msg, ['to', 'cc', 'files'])) {
      if (msg.restNotLoaded) {
        const why = document.createElement('p');
        why.className = 'field-error reader-rest-error';
        why.setAttribute('role', 'alert');
        why.textContent = `The rest of this email was not loaded. ${msg.restNotLoaded.message || ''}`.trim();
        bodyWrap.append(why);
      }
      const moreBtn = document.createElement('button');
      moreBtn.type = 'button';
      moreBtn.className = 'btn-secondary reader-more';
      moreBtn.textContent = missing > 0 ? `Show the whole email (${formatBytes(missing)} more)` : 'Show the whole email';
      moreBtn.addEventListener('click', async () => {
        moreBtn.disabled = true;
        await callbacks.onLoadRest(msg.id);
        // Still here when nothing came: then it can be pressed again.
        moreBtn.disabled = false;
      });
      bodyWrap.append(moreBtn);
    }

    card.append(bodyWrap);

    if (Array.isArray(msg.attachments) && msg.attachments.length > 0) {
      const attWrap = document.createElement('div');
      attWrap.className = 'reader-attachments';
      for (const att of msg.attachments) {
        const chip = document.createElement('button');
        chip.type = 'button';
        chip.className = 'att-chip';
        chip.title = `Save ${att.filename}`;
        chip.setAttribute('aria-label', `Save ${att.filename}, ${formatBytes(att.sizeBytes)}`);
        chip.addEventListener('click', async () => {
          chip.disabled = true;
          size.textContent = 'Saving…';
          await callbacks.onSaveFile(msg.id, att);
          chip.disabled = false;
          size.textContent = formatBytes(att.sizeBytes);
        });
        const name = document.createElement('span');
        name.textContent = `📎 ${att.filename}`;
        const size = document.createElement('span');
        size.className = 'att-size';
        size.textContent = formatBytes(att.sizeBytes);
        chip.append(name, size);
        attWrap.append(chip);
      }
      card.append(attWrap);
    }

    return card;
  }

  function render(state) {
    const threadMessages = state.selectedThreadMessages ?? [];
    const primary = state.selectedMessage || threadMessages[threadMessages.length - 1];

    if (!primary) {
      lastRenderKey = '';
      emptyEl?.classList.remove('hidden');
      shellEl?.classList.add('hidden');
      return;
    }

    emptyEl?.classList.add('hidden');
    shellEl?.classList.remove('hidden');

    if (subjectEl) {
      subjectEl.textContent = primary.subject || '(no subject)';
    }

    // Update overflow menu labels and checked states
    if (toolbarEl) {
      const fmtBtn = toolbarEl.querySelector('[data-reader-action="toggle-format"]');
      if (fmtBtn) setMenuLabel(fmtBtn, formatMode === 'html' ? 'View as plain text' : 'View with layout');
      const fwBtn = toolbarEl.querySelector('[data-reader-action="toggle-fixed-width"]');
      if (fwBtn) {
        fwBtn.setAttribute('aria-checked', String(fixedWidth));
        fwBtn.classList?.toggle('selected', fixedWidth);
      }
      const themeBtn = toolbarEl.querySelector('[data-reader-action="toggle-reader-theme"]');
      if (themeBtn) {
        const effective = resolveEffectiveReaderTheme();
        setMenuLabel(
          themeBtn,
          effective === 'dark' ? 'Use light message background' : 'Use dark message background',
        );
      }
      const readBtn = toolbarEl.querySelector('[data-reader-action="toggle-read"]');
      if (readBtn) setMenuLabel(readBtn, primary.unread ? 'Mark read' : 'Mark unread');
      const starBtn = toolbarEl.querySelector('[data-reader-action="star"]');
      if (starBtn) {
        setMenuLabel(starBtn, primary.starred ? 'Remove star' : 'Star');
        starBtn.classList?.toggle('selected', Boolean(primary.starred));
      }
    }

    // Thread-level banners: Unsubscribe (RD-06)
    if (bannersEl) {
      const banners = [];
      const lu = primary.listUnsubscribe || {};
      if (lu.http || lu.mailto) {
        const unsub = document.createElement('div');
        unsub.className = 'reader-banner info';
        const txt = document.createElement('span');
        txt.textContent = 'This email is from a mailing list.';
        const btn = document.createElement('button');
        btn.type = 'button';
        btn.className = 'btn-secondary';
        btn.textContent = 'Unsubscribe';
        btn.addEventListener('click', () => callbacks.onUnsubscribe(primary));
        unsub.append(txt, btn);
        banners.push(unsub);
      }
      bannersEl.replaceChildren(...banners);
    }

    // Thread messages (skip rebuilding HTML iframes if rendered content & view options are unchanged)
    if (threadListEl) {
      const list = threadMessages.length > 0 ? threadMessages : [primary];
      const renderKey = JSON.stringify({
        ids: list.map((m) => [
          m.id,
          m.starred ? 1 : 0,
          (m.sanitizedHtmlExcerpt || '').length,
          m.nextHtmlOffset ?? null,
          (m.textBody || '').length,
          m.nextBodyOffset ?? null,
          m.to?.length, m.nextToOffset ?? null,
          m.cc?.length, m.nextCcOffset ?? null,
          m.attachments?.length, m.nextAttachmentOffset ?? null,
          m.restNotLoaded?.message ?? null,
          state.remoteImagePolicy.isAllowed(
            m.id,
            normalizeSenderEmail(m.from),
            state.preferences.blockRemoteImages !== false,
            m.accountId,
          ) ? 1 : 0,
        ]),
        loadedImages: state.loadedImages?.size ?? 0,
        formatMode,
        fixedWidth,
        readerThemeOverride,
        docTheme: document.documentElement.dataset.theme || '',
        palette: !readerThemeOverride ? resolveReaderPalette(state.hostThemeTokens) : null,
        zoomPercent,
        expanded: [...expandedMessageIds].sort(),
        recipients: [...expandedRecipientIds].sort(),
      });
      if (renderKey === lastRenderKey) return;
      lastRenderKey = renderKey;
      threadListEl.replaceChildren(
        ...list.map((msg, idx) => renderMessageCard(msg, idx, list.length, state)),
      );
    }
  }

  return {
    render,
    showRawHeadersModal,
    resetOverrides() {
      moreMenu.close();
      lastRenderKey = '';
      readerThemeOverride = null;
      expandedMessageIds.clear();
      expandedRecipientIds.clear();
    },
  };
}
