// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { timeline } from './timeline.mjs';
import { settled } from './drag.mjs';
import { clock, firstDayOfWeek, formatDate } from './time.mjs';
import { eventSheet } from './sheet.mjs';
const el = (id) => document.getElementById(id);
const invoke = (name, input = {}) => window.chariox.call('calendar_' + name, input);
const day = (d) => new Date(d.getFullYear(), d.getMonth(), d.getDate());
const plus = (d, n) => new Date(d.getFullYear(), d.getMonth(), d.getDate() + n);
// A DATE value names a civil day, independent of the display zone.
const dateBoundary = (d) => Date.UTC(d.getFullYear(), d.getMonth(), d.getDate());
function displayDay({ startMs, allDay }) {
  const instant = new Date(startMs);
  return allDay
    ? new Date(instant.getUTCFullYear(), instant.getUTCMonth(), instant.getUTCDate())
    : day(instant);
}
const same = (d, v) => +day(v) === +day(d);
const format = (d, options) => formatDate(d, options);
const weekStart = firstDayOfWeek();
const dateLabel = (d) => format(d, { weekday: 'long', month: 'short', day: 'numeric' });
const grid = el('grid'),
  panel = el('panel');
let selected = day(new Date()),
  mode = 'month',
  calendars = [],
  sequence = 0,
  loaded = false,
  following = false,
  pendingCreateDay = null;
const sheet = eventSheet(invoke, async (event) => {
  if (event.startMs != null) selected = displayDay(event);
  await render();
});
const visible = () => calendars.filter((c) => !c.hidden);
function calendarColor(calendarId) {
  const index = calendars.findIndex((c) => c.id === calendarId);
  return 'var(--cal-' + (index >= 0 ? index % 6 : 0) + ')';
}
function element(tag, text, cls) {
  const item = document.createElement(tag);
  item.textContent = text;
  if (cls) item.className = cls;
  return item;
}
function showError(error) {
  const target = panel.open ? el('feedback') : el('status');
  target.textContent =
    error.message || 'Unable to update Calendar. Try again.';
  if (!panel.open) {
    const retry = el('retry');
    if (retry) retry.hidden = loaded;
  }
}
function openDate(date, view = mode) {
  selected = day(date);
  mode = view;
  render().catch(showError);
}
function move(step) {
  if (mode === 'year') return openDate(new Date(selected.getFullYear() + step, selected.getMonth(), 1));
  if (mode !== 'month') return openDate(plus(selected, step * { day: 1, week: 7, list: 90 }[mode]));
  const last = new Date(selected.getFullYear(), selected.getMonth() + step + 1, 0);
  last.setDate(Math.min(selected.getDate(), last.getDate()));
  openDate(last);
}
function defaultStart(d) {
  const start = day(d);
  start.setHours(same(d, new Date()) ? Math.min(new Date().getHours() + 1, 23) : 9);
  return start;
}
function add(start, options) {
  sheet.editor(start ?? defaultStart(selected), visible().some((c) => !c.readOnly) ? visible() : calendars, undefined, options);
}
function eventRow(entry) {
  const row = element('button', entry.title, 'event');
  row.style.setProperty('--cal-color', calendarColor(entry.calendarId));
  const times = entry.allDay ? 'All day' : clock(entry.startMs) + ' – ' + clock(entry.endMs);
  row.append(
    element('small', [times, entry.location, entry.invited && entry.response].filter(Boolean).join(' · ')),
  );
  row.title = entry.title + ' · ' + times;
  row.onclick = () => {
    panel.close();
    sheet.show(entry, calendars);
  };
  return row;
}
function onDay(d, events) {
  const tomorrow = plus(d, 1);
  return events.filter((e) =>
    e.allDay
      ? e.endMs > dateBoundary(d) && e.startMs < dateBoundary(tomorrow)
      : e.endMs > +d && e.startMs < +tomorrow,
  );
}
function agenda(container, days, events, showEmpty = false) {
  for (const d of days) {
    const entries = onDay(d, events);
    if (!entries.length && !showEmpty) continue;
    const heading = element('h2', '');
    const jump = element('button', dateLabel(d), 'agenda-day');
    jump.type = 'button';
    jump.setAttribute('aria-label', 'Open ' + dateLabel(d));
    jump.onclick = () => openDate(d, 'day');
    heading.append(jump);
    container.append(heading);
    if (!entries.length) {
      container.append(element('p', 'No events'));
      const create = element('button', 'New event', 'empty-add');
      create.type = 'button';
      create.onclick = () => add(defaultStart(d));
      container.append(create);
    }
    for (const entry of entries) container.append(eventRow(entry));
  }
}
function yearGrid() {
  for (let i = 0; i < 12; i++) {
    const date = new Date(selected.getFullYear(), i, 1);
    const button = element('button', '', 'mini');
    button.setAttribute('aria-label', format(date, { month: 'long', year: 'numeric' }));
    button.setAttribute('aria-pressed', String(i === selected.getMonth()));
    button.append(element('strong', format(date, { month: 'long' })));
    button.onclick = () => openDate(date, 'month');
    for (let d = date; d.getMonth() === i; d = plus(d, 1)) {
      const label = element('span', d.getDate());
      if (d.getDate() === 1) label.style.gridColumn = String(((d.getDay() - weekStart + 7) % 7) + 1);
      if (same(d, new Date())) label.className = 'current';
      button.append(label);
    }
    grid.append(button);
  }
}
function dateButton(d, nextMode = 'day') {
  const button = element('button', '', 'date');
  button.append(element('b', d.getDate()));
  button.setAttribute('aria-label', dateLabel(d));
  button.setAttribute('aria-pressed', String(same(d, selected)));
  if (same(d, new Date())) button.setAttribute('aria-current', 'date');
  button.onclick = () => openDate(d, nextMode);
  return button;
}
function monthGrid(days, events) {
  const weeks = Math.round(days.length / 7);
  grid.style.setProperty('--month-weeks', String(weeks));
  grid.dataset.weeks = String(weeks);
  const chipLimit = weeks >= 6 ? 1 : 2;
  for (const d of days.slice(0, 7)) grid.append(element('div', format(d, { weekday: 'short' }), 'weekday'));
  for (const d of days) {
    // First tap selects a day in Month view to update the split agenda (iOS Calendar); tapping the selected day drills into Day view.
    const button = dateButton(d, same(d, selected) ? 'day' : 'month');
    button.classList.toggle('outside', d.getMonth() !== selected.getMonth());
    const items = onDay(d, events);
    for (const entry of items.slice(0, chipLimit)) {
      const chip = element('span', entry.title);
      chip.style.setProperty('--cal-color', calendarColor(entry.calendarId));
      button.append(chip);
    }
    if (items.length > chipLimit) button.append(element('small', '+' + (items.length - chipLimit) + ' more', 'more'));
    grid.append(button);
  }
}
// A series asks which occurrences to change, so it stays in the editor.
function movable(entry) {
  const calendar = calendars.find((c) => c.id === entry.calendarId);
  return (
    calendar && !calendar.readOnly && !entry.readOnly && !entry.invited && !entry.seriesId && !entry.repeat
  );
}
async function reschedule(entry, { startMs, endMs }) {
  const meeting = entry.guests?.length;
  let failure = null;
  try {
    await invoke(meeting ? 'update_meeting' : 'edit', {
      id: entry.id,
      revision: entry.revision,
      startMs,
      endMs,
    });
  } catch (error) {
    failure = error;
  }
  // The redraw runs once the drop has settled; a declined or stale move snaps back, and the reason stays visible.
  render().then(() => failure && showError(failure), showError);
}
function schedule(days, events, scroll) {
  const strip = element('div', '', 'strip');
  for (const d of days) {
    const button = dateButton(d);
    button.prepend(element('small', format(d, { weekday: 'short' }), 'weekday'));
    strip.append(button);
  }
  grid.append(strip);
  const columns = (mode === 'week' ? days : [selected]).map((date) => ({
    date,
    entries: onDay(date, events),
  }));
  const hours = timeline(grid, columns, {
    element,
    dateLabel,
    eventRow,
    add,
    now: new Date(),
    drag: {
      movable,
      label: ({ startMs, endMs }) => clock(startMs) + ' – ' + clock(endMs),
      timeLabel: clock,
      commit: reschedule,
    },
  });
  const focus =
    hours.querySelector('.now-line') ?? hours.querySelector('.event') ?? hours.querySelector('.axis').children[8];
  hours.scrollTop = scroll ?? Math.max(0, focus.offsetTop - 80);
}
async function render() {
  await settled();
  const current = ++sequence;
  const first = mode === 'month' ? new Date(selected.getFullYear(), selected.getMonth(), 1) : selected;
  const timed = mode === 'day' || mode === 'week';
  const lead = (first.getDay() - weekStart + 7) % 7;
  const begin = mode === 'month' || timed ? plus(first, -lead) : first;
  const monthWeeks =
    mode === 'month'
      ? Math.ceil((lead + new Date(selected.getFullYear(), selected.getMonth() + 1, 0).getDate()) / 7)
      : 6;
  const count = { day: 7, week: 7, month: monthWeeks * 7, year: 1, list: 90 }[mode];
  const days = Array.from({ length: count }, (_, i) => plus(begin, i));
  const end = new Date(Math.max(+plus(begin, count), +plus(selected, 8)));
  const [list, result] = await Promise.all([
    invoke('list'),
    invoke('events', {
      startMs: Math.min(+begin, dateBoundary(begin)),
      endMs: Math.max(+end, dateBoundary(end)),
    }),
  ]);
  if (current !== sequence) return;
  calendars = list.calendars;
  if (showingCalendars() && !visibilityPending) renderChoices();
  el('undo').hidden = !list.undo;
  const inboxCount = el('inboxCount');
  inboxCount.textContent = list.pendingInvitations ? String(list.pendingInvitations) : '';
  inboxCount.hidden = !list.pendingInvitations;
  if (list.undo) {
    const { changeId, title, action } = list.undo;
    el('undo').title = 'Undo ' + action + ' · ' + title;
    el('undo').setAttribute('aria-label', el('undo').title);
    el('undo').onclick = async () => {
      try {
        await invoke('undo', { changeId });
        await render();
      } catch (error) {
        showError(error);
      }
    };
  }
  const shown = new Set(visible().map((c) => c.id));
  const events = result.events.filter((e) => shown.has(e.calendarId));
  el('back').textContent =
    mode === 'year'
      ? 'Calendar'
      : mode === 'month'
        ? '‹ ' + selected.getFullYear()
        : '‹ ' + format(selected, { month: 'short' });
  el('back').disabled = mode === 'year';
  for (const button of document.querySelectorAll('[data-mode]'))
    button.setAttribute('aria-pressed', String(mode === button.dataset.mode));
  el('period').textContent =
    mode === 'year'
      ? selected.getFullYear()
      : mode === 'day'
        ? dateLabel(selected)
        : format(selected, { month: 'long', year: 'numeric' });
  const viewKey = mode + '-' + +selected;
  const scroll = grid.dataset.view === viewKey ? grid.querySelector('.hours')?.scrollTop : null;
  grid.dataset.view = viewKey;
  grid.replaceChildren();
  grid.className = mode;
  if (mode === 'year') yearGrid();
  else if (timed) schedule(days, events, scroll);
  else if (mode === 'list') {
    agenda(grid, days, events);
    if (!grid.children.length) {
      grid.append(element('p', 'No upcoming events'));
      const create = element('button', 'New event', 'empty-add');
      create.type = 'button';
      create.onclick = () => add();
      grid.append(create);
    }
  } else monthGrid(days, events);
  const pane = el('agenda');
  pane.replaceChildren();
  agenda(pane, [selected], events, true);
  agenda(
    pane,
    Array.from({ length: 7 }, (_, i) => plus(selected, i + 1)),
    events,
  );
  loaded = true;
  const retry = el('retry');
  if (retry) retry.hidden = true;
  if (pendingCreateDay) {
    const target = pendingCreateDay;
    pendingCreateDay = null;
    for (const openDialog of document.querySelectorAll('dialog[open]')) openDialog.close();
    add(defaultStart(target));
  }
  el('status').textContent = list.uncertain ? 'A change is unconfirmed. Sync Calendars before retrying.' : '';
}
const showingCalendars = () => panel.open && !el('sync').hidden;
let visibilityPending = false;
function disableChoices() {
  for (const control of el('choices').querySelectorAll('button, input')) control.disabled = true;
}
async function setVisibility(group, visible) {
  visibilityPending = true;
  disableChoices();
  el('feedback').textContent = '';
  try {
    await invoke('set_visibility', { calendarIds: group.map((c) => c.id), visible });
    visibilityPending = false;
    await render();
  } catch (error) {
    visibilityPending = false;
    if (showingCalendars()) {
      renderChoices();
      showError(error);
    } else el('status').textContent = error.message;
  }
}
function renderChoices() {
  const choices = el('choices');
  choices.replaceChildren();
  const accounts = new Set(calendars.map((c) => c.account));
  for (const account of accounts) {
    const group = calendars.filter((c) => c.account === account);
    const heading = element('header', '');
    heading.append(element('h2', account || 'On this device'));
    if (group.length > 1) {
      const show = group.some((c) => c.hidden);
      const toggle = element('button', show ? 'Show all' : 'Hide all');
      toggle.setAttribute('aria-label', toggle.textContent + ' ' + account);
      toggle.onclick = () => setVisibility(group, show);
      heading.append(toggle);
    }
    choices.append(heading);
    for (const c of group) {
      const label = element('label', '');
      const name = element('span', '', 'cal-name');
      const swatch = element('span', '', 'swatch');
      swatch.setAttribute('aria-hidden', 'true');
      swatch.style.setProperty('--cal-color', calendarColor(c.id));
      name.append(swatch, document.createTextNode(c.name));
      const box = element('input', '');
      box.type = 'checkbox';
      box.checked = !c.hidden;
      box.onchange = () => setVisibility([c], box.checked);
      label.append(name, box);
      choices.append(label);
    }
  }
  if (visibilityPending) disableChoices();
}
let panelReturnFocus = null;
el('calendars').onclick = () => {
  panelReturnFocus = el('calendars');
  renderChoices();
  el('feedback').textContent = '';
  el('sync').hidden = false;
  el('addAccount').hidden = false;
  panel.showModal();
};
el('inbox').onclick = async () => {
  panelReturnFocus = el('inbox');
  try {
    const { events } = await invoke('inbox');
    el('choices').replaceChildren(...events.map(eventRow));
    el('feedback').textContent = events.length ? '' : 'No invitations';
    el('sync').hidden = true;
    el('addAccount').hidden = true;
    panel.showModal();
  } catch (error) {
    showError(error);
  }
};
panel.addEventListener('close', () => {
  if (!document.querySelector('dialog[open]') && panelReturnFocus?.isConnected) panelReturnFocus.focus();
  panelReturnFocus = null;
});
el('done').onclick = () => panel.close();
el('sync').onclick = async () => {
  el('feedback').textContent = '';
  el('sync').disabled = true;
  try {
    await invoke('sync');
    await render();
    if (showingCalendars() && calendars.length === 1)
      el('feedback').textContent =
        'Use Add account to connect Google, Microsoft, or CalDAV, or share an account from Mail.';
  } catch (error) {
    showError(error);
  } finally {
    el('sync').disabled = false;
  }
};
const connectDialog = el('connectDialog');
const connectProvider = el('connectProvider');
const connectEmail = el('connectEmail');
const connectLabel = el('connectLabel');
const connectSubmit = el('connectSubmit');
const connectAbort = el('connectAbort');
const connectHelp = el('connectHelp');
const connectStatus = el('connectStatus');
const connectError = el('connectError');
const oauthLabels = { google: 'Google', microsoft: 'Microsoft' };
let connectFlowId = null;
let connectPollTimer = null;
let connectPollInFlight = false;
let connectPollFailures = 0;
let connectAttempt = 0;
function normalizeAccountLabel(raw, fallback = 'calendar') {
  const cleaned = String(raw || '')
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9._-]+/g, '-')
    .replace(/^-+|-+$/g, '')
    .slice(0, 64);
  return cleaned || fallback;
}
function stopConnectPoll() {
  connectAttempt += 1;
  if (connectPollTimer) {
    clearInterval(connectPollTimer);
    connectPollTimer = null;
  }
  connectPollInFlight = false;
  connectPollFailures = 0;
  connectFlowId = null;
  connectSubmit.disabled = false;
  connectAbort.hidden = true;
}
function updateConnectForm() {
  const p = connectProvider.value;
  const isDav = p === 'caldav';
  el('connectEmailRow').hidden = isDav;
  el('connectLabelRow').hidden = isDav;
  connectSubmit.textContent = isDav ? 'Sync CalDAV' : 'Sign in with ' + oauthLabels[p];
  connectHelp.textContent = isDav
    ? 'Grant a CalDAV Vault secret to Calendar (credential “calendar-account” on port 443), or connect CalDAV in Mail, then press Sync CalDAV.'
    : 'Sign in with ' + oauthLabels[p] + ' in Browser. Credentials stay in Chariox Vault.';
  connectError.textContent = '';
  connectStatus.textContent = '';
}
connectProvider.onchange = () => {
  stopConnectPoll();
  updateConnectForm();
};
el('addAccount').onclick = () => {
  panel.close();
  stopConnectPoll();
  connectProvider.value = 'google';
  connectEmail.value = '';
  connectLabel.value = '';
  updateConnectForm();
  connectDialog.showModal();
  connectEmail.focus();
};
el('connectCancel').onclick = () => {
  const flowId = connectFlowId;
  stopConnectPoll();
  if (flowId) window.chariox.call('chariox.oauth.cancel', { flow_id: flowId }).catch(() => undefined);
  connectDialog.close();
};
connectAbort.onclick = async () => {
  const flowId = connectFlowId;
  stopConnectPoll();
  connectStatus.textContent = 'Sign-in cancelled.';
  if (flowId) await window.chariox.call('chariox.oauth.cancel', { flow_id: flowId }).catch(() => undefined);
};
connectDialog.addEventListener('close', () => {
  const flowId = connectFlowId;
  stopConnectPoll();
  if (flowId) window.chariox.call('chariox.oauth.cancel', { flow_id: flowId }).catch(() => undefined);
});
connectSubmit.onclick = async () => {
  connectError.textContent = '';
  connectStatus.textContent = '';
  const provider = connectProvider.value;
  if (provider === 'caldav') {
    connectSubmit.disabled = true;
    connectStatus.textContent = 'Syncing CalDAV accounts…';
    try {
      await invoke('sync');
      await render();
      if (calendars.some((c) => c.account)) {
        connectDialog.close();
      } else {
        connectStatus.textContent = 'No CalDAV calendar account found yet.';
      }
    } catch (error) {
      connectError.textContent = error.message || 'Unable to sync CalDAV calendars.';
    } finally {
      connectSubmit.disabled = false;
    }
    return;
  }
  const email = connectEmail.value.trim();
  if (!email || !email.includes('@')) {
    connectError.textContent = 'Enter your ' + oauthLabels[provider] + ' email address first.';
    connectEmail.focus();
    return;
  }
  const account = normalizeAccountLabel(connectLabel.value || email.split('@')[0], provider);
  stopConnectPoll();
  const thisAttempt = connectAttempt;
  connectSubmit.disabled = true;
  connectStatus.textContent = 'Opening ' + oauthLabels[provider] + ' sign-in in Browser…';
  try {
    const started = await window.chariox.call('chariox.oauth.start', { sign_in: provider, account, email });
    if (thisAttempt !== connectAttempt) {
      if (started?.flow_id)
        await window.chariox.call('chariox.oauth.cancel', { flow_id: started.flow_id }).catch(() => undefined);
      return;
    }
    if (started?.status === 'failed' || !started?.flow_id) {
      stopConnectPoll();
      connectError.textContent = started?.error_code || 'Unable to start sign-in.';
      return;
    }
    connectFlowId = started.flow_id;
    connectAbort.hidden = false;
    connectStatus.textContent = 'Finish signing in to ' + oauthLabels[provider] + ' in Browser.';
    connectPollTimer = setInterval(async () => {
      if (!connectFlowId || connectPollInFlight) return;
      connectPollInFlight = true;
      let flow;
      try {
        flow = await window.chariox.call('chariox.oauth.status', { flow_id: connectFlowId });
      } catch (err) {
        connectPollInFlight = false;
        if (thisAttempt !== connectAttempt) return;
        if (err?.code === 'NOT_FOUND' || ++connectPollFailures >= 5) {
          stopConnectPoll();
          connectStatus.textContent = '';
          connectError.textContent = 'Lost track of the ' + oauthLabels[provider] + ' sign-in. Try again.';
        }
        return;
      }
      connectPollFailures = 0;
      try {
        if (thisAttempt !== connectAttempt || !connectFlowId) return;
        if (flow.status === 'exchanging') {
          connectStatus.textContent = 'Finishing ' + oauthLabels[provider] + ' sign-in…';
        } else if (flow.status === 'failed') {
          stopConnectPoll();
          if (flow.error_code === 'cancelled') connectStatus.textContent = 'Sign-in cancelled.';
          else connectError.textContent = flow.error_code || 'Sign-in failed.';
        } else if (flow.status === 'completed') {
          if (flow.binding_status === 'awaiting_approval') {
            connectStatus.textContent = 'Approve connecting your account to finish.';
          } else if (flow.binding_status === 'bound') {
            stopConnectPoll();
            connectStatus.textContent = 'Syncing calendars…';
            try {
              await invoke('sync');
              await render();
              connectDialog.close();
            } catch (syncErr) {
              connectError.textContent = syncErr?.message || 'Account connected, but calendar sync failed.';
            }
          } else if (flow.binding_status === 'denied') {
            stopConnectPoll();
            connectError.textContent = 'Account connection was cancelled; nothing was saved.';
          } else if (flow.binding_status === 'failed') {
            stopConnectPoll();
            connectError.textContent = 'Sign-in succeeded, but connecting the account failed. Try again.';
          }
        }
      } finally {
        connectPollInFlight = false;
      }
    }, 800);
  } catch (error) {
    if (thisAttempt !== connectAttempt) return;
    stopConnectPoll();
    connectError.textContent = error?.message || 'Unable to start sign-in.';
  }
};
el('add').onclick = () => add();
const searchDialog = el('searchDialog');
const searchInput = el('searchInput');
const searchResults = el('searchResults');
const searchStatus = el('searchStatus');
let searchSeq = 0;
async function runSearch() {
  const token = ++searchSeq;
  const query = searchInput.value.trim();
  searchResults.replaceChildren();
  if (!query) {
    searchStatus.textContent = '';
    return;
  }
  searchStatus.textContent = 'Searching…';
  try {
    const { events } = await invoke('search', { query, includeHidden: false });
    if (token !== searchSeq) return;
    searchStatus.textContent = events.length ? '' : 'No matching events';
    let lastDayKey = null;
    for (const entry of events) {
      const entryDay = displayDay(entry);
      const dayKey = +entryDay;
      if (dayKey !== lastDayKey) {
        lastDayKey = dayKey;
        const heading = element('h2', '');
        const jump = element('button', dateLabel(entryDay), 'agenda-day');
        jump.type = 'button';
        jump.setAttribute('aria-label', 'Open ' + dateLabel(entryDay));
        jump.onclick = () => {
          searchDialog.close();
          openDate(entryDay, 'day');
        };
        heading.append(jump);
        searchResults.append(heading);
      }
      const row = eventRow(entry);
      row.onclick = () => {
        searchDialog.close();
        openDate(entryDay, 'day');
        sheet.show(entry, calendars);
      };
      searchResults.append(row);
    }
  } catch (error) {
    if (token === searchSeq) searchStatus.textContent = error.message || 'Unable to search Calendar.';
  }
}
let searchReturnFocus = null;
el('search').onclick = () => {
  searchReturnFocus = el('search');
  ++searchSeq;
  searchInput.value = '';
  searchResults.replaceChildren();
  searchStatus.textContent = '';
  searchDialog.showModal();
  searchInput.focus();
};
searchDialog.addEventListener('close', () => {
  ++searchSeq;
  if (!document.querySelector('dialog[open]') && searchReturnFocus?.isConnected) searchReturnFocus.focus();
  searchReturnFocus = null;
});
el('searchClose').onclick = () => searchDialog.close();
searchInput.oninput = () => {
  runSearch();
};
const viewModes = ['year', 'month', 'week', 'day', 'list'];
document.addEventListener('keydown', (event) => {
  if (event.isComposing || document.querySelector('dialog[open]')) return;
  if (event.target?.closest?.('input, textarea, select, [contenteditable]')) return;
  const mod = event.metaKey || event.ctrlKey;
  const lower = event.key.toLowerCase();
  if ((mod && lower === 'k') || (!mod && !event.altKey && event.key === '/')) {
    event.preventDefault();
    el('search').click();
    return;
  }
  if (mod && !event.shiftKey && lower === 'z') {
    if (!el('undo').hidden) {
      event.preventDefault();
      el('undo').click();
    }
    return;
  }
  if (mod || event.altKey) return;
  if (lower === 't') {
    event.preventDefault();
    el('today').click();
  } else if (lower === 'n') {
    event.preventDefault();
    el('add').click();
  } else if (event.key === 'ArrowLeft') {
    event.preventDefault();
    move(-1);
  } else if (event.key === 'ArrowRight') {
    event.preventDefault();
    move(1);
  } else if (event.key >= '1' && event.key <= '5') {
    event.preventDefault();
    openDate(selected, viewModes[Number(event.key) - 1]);
  }
});
el('previous').onclick = () => move(-1);
el('next').onclick = () => move(1);
el('back').onclick = () => openDate(selected, mode === 'month' ? 'year' : 'month');
el('period').onclick = () => openDate(selected, mode === 'year' ? 'month' : 'year');
el('today').onclick = () => openDate(new Date(), mode === 'year' ? 'month' : mode);
for (const button of document.querySelectorAll('[data-mode]'))
  button.onclick = () => openDate(selected, button.dataset.mode);
for (const dialog of document.querySelectorAll('dialog'))
  dialog.onclick = (e) => {
    if (e.target !== dialog) return;
    const r = dialog.getBoundingClientRect();
    if (e.clientY < r.top || e.clientY > r.bottom || e.clientX < r.left || e.clientX > r.right)
      dialog.close();
  };
const dates = document.querySelector('.dates');
let touch;
dates.addEventListener(
  'touchstart',
  (e) => {
    touch = e.touches.length === 1 ? e.touches[0] : null;
  },
  { passive: true },
);
dates.addEventListener('touchend', (e) => {
  if (!touch) return;
  const target = e.changedTouches[0],
    dx = target.clientX - touch.clientX;
  if (Math.abs(dx) > 60 && Math.abs(dx) > 2 * Math.abs(target.clientY - touch.clientY)) move(dx > 0 ? -1 : 1);
  touch = null;
});
window.chariox.onNavigate?.(({ route, params } = {}) => {
  const wantsCreate = route === '/calendar/new' || params?.create === '1';
  if (!params?.startMs && !wantsCreate) return;
  const target = params?.startMs ? displayDay(params) : selected;
  if (wantsCreate) {
    if (loaded) {
      if (sheet.isSaving() || sheet.hasUnsavedDraft()) {
        el('title').focus();
        return;
      }
      for (const openDialog of document.querySelectorAll('dialog[open]')) openDialog.close();
      openDate(target, 'day');
      add(defaultStart(target));
    } else {
      pendingCreateDay = target;
      selected = day(target);
      mode = 'day';
      if (sequence > 0) render().catch(showError);
    }
    return;
  }
  pendingCreateDay = null;
  if (sequence > 0) openDate(target, 'day');
  else {
    selected = day(target);
    mode = 'day';
  }
});
async function follow() {
  let revision = 0;
  while (window.chariox.changes) {
    try {
      const feed = await window.chariox.changes(revision, 25000);
      if (!loaded || feed.latest !== revision || feed.dropped) await render();
      revision = feed.latest;
    } catch {
      await new Promise((resolve) => setTimeout(resolve, 5000));
    }
  }
}
function startFollow() {
  if (following) return;
  following = true;
  void follow();
}
function loadCalendar() {
  const retry = el('retry');
  if (retry) retry.hidden = true;
  el('status').textContent = '';
  render().then(startFollow, (error) => {
    showError(error);
    startFollow();
  });
}
el('retry')?.addEventListener('click', loadCalendar);
loadCalendar();
