// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { firstDayOfWeek, formatDate, parseInputDate } from './time.mjs';

const pad2 = (n) => String(n).padStart(2, '0');
const toIso = (d) => `${d.getFullYear()}-${pad2(d.getMonth() + 1)}-${pad2(d.getDate())}`;
const fromIso = (iso) => {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(iso || '');
  return m ? new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3])) : null;
};
const shiftMonthClamped = (date, delta) => {
  const target = date.getMonth() + delta;
  const last = new Date(date.getFullYear(), target + 1, 0).getDate();
  return new Date(date.getFullYear(), target, Math.min(date.getDate(), last));
};

export function createDatePicker(panel, { onSelect }) {
  const weekStart = firstDayOfWeek();
  // 2026-01-04 is a Sunday (getDay() === 0).
  const weekdayLabels = Array.from({ length: 7 }, (_, i) => {
    const day = (weekStart + i) % 7;
    return formatDate(new Date(2026, 0, 4 + day), { weekday: 'short' }).replace(/\.$/, '');
  });

  let activeFieldId = null;
  let activeTrigger = null;
  let focusedDay = null;
  let chosenIso = '';

  function todayDate() {
    const now = new Date();
    return new Date(now.getFullYear(), now.getMonth(), now.getDate());
  }

  function setExpanded(expanded) {
    if (activeTrigger) activeTrigger.setAttribute('aria-expanded', String(expanded));
  }

  function close({ restoreFocus = false } = {}) {
    if (panel.hidden && !activeFieldId) return;
    const trigger = activeTrigger;
    setExpanded(false);
    activeFieldId = null;
    activeTrigger = null;
    focusedDay = null;
    panel.hidden = true;
    panel.replaceChildren();
    if (restoreFocus && trigger) trigger.focus();
  }

  function commit(day) {
    const fieldId = activeFieldId;
    const iso = toIso(day);
    close({ restoreFocus: true });
    if (fieldId) onSelect(fieldId, iso);
  }

  function render(focusTarget = 'none') {
    if (!focusedDay) return;
    const year = focusedDay.getFullYear();
    const month = focusedDay.getMonth();
    const todayIso = toIso(todayDate());
    const focusedIso = toIso(focusedDay);
    const first = new Date(year, month, 1);
    const daysInMonth = new Date(year, month + 1, 0).getDate();
    const lead = (first.getDay() - weekStart + 7) % 7;

    panel.replaceChildren();

    const head = document.createElement('div');
    head.className = 'dp-head';
    const title = document.createElement('strong');
    title.className = 'dp-title';
    title.textContent = formatDate(first, { month: 'long', year: 'numeric' });

    const nav = document.createElement('div');
    nav.className = 'dp-nav';

    const todayBtn = document.createElement('button');
    todayBtn.type = 'button';
    todayBtn.className = 'dp-today';
    todayBtn.textContent = 'Today';
    todayBtn.onclick = () => {
      focusedDay = todayDate();
      render('grid');
    };

    const prevBtn = document.createElement('button');
    prevBtn.type = 'button';
    prevBtn.className = 'dp-step';
    prevBtn.textContent = '‹';
    prevBtn.setAttribute('aria-label', 'Previous month');
    prevBtn.onclick = () => {
      focusedDay = shiftMonthClamped(focusedDay, -1);
      render('prev');
    };

    const nextBtn = document.createElement('button');
    nextBtn.type = 'button';
    nextBtn.className = 'dp-step';
    nextBtn.textContent = '›';
    nextBtn.setAttribute('aria-label', 'Next month');
    nextBtn.onclick = () => {
      focusedDay = shiftMonthClamped(focusedDay, 1);
      render('next');
    };

    nav.append(todayBtn, prevBtn, nextBtn);
    head.append(title, nav);
    panel.append(head);

    const grid = document.createElement('div');
    grid.className = 'dp-grid';
    grid.setAttribute('role', 'grid');

    for (const label of weekdayLabels) {
      const wd = document.createElement('span');
      wd.className = 'dp-weekday';
      wd.textContent = label;
      grid.append(wd);
    }

    let focusedDayBtn = null;
    for (let d = 1; d <= daysInMonth; d++) {
      const day = new Date(year, month, d);
      const iso = toIso(day);
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.className = 'dp-day';
      btn.textContent = String(d);
      btn.dataset.iso = iso;
      btn.setAttribute('aria-label', formatDate(day, { dateStyle: 'full' }));
      if (iso === todayIso) btn.setAttribute('aria-current', 'date');
      btn.setAttribute('aria-pressed', String(iso === chosenIso));
      btn.tabIndex = iso === focusedIso ? 0 : -1;
      if (d === 1 && lead > 0) btn.style.gridColumnStart = String(lead + 1);
      btn.onclick = () => commit(day);
      if (iso === focusedIso) focusedDayBtn = btn;
      grid.append(btn);
    }

    grid.onkeydown = (event) => {
      let next = null;
      switch (event.key) {
        case 'ArrowLeft':
          next = new Date(focusedDay.getFullYear(), focusedDay.getMonth(), focusedDay.getDate() - 1);
          break;
        case 'ArrowRight':
          next = new Date(focusedDay.getFullYear(), focusedDay.getMonth(), focusedDay.getDate() + 1);
          break;
        case 'ArrowUp':
          next = new Date(focusedDay.getFullYear(), focusedDay.getMonth(), focusedDay.getDate() - 7);
          break;
        case 'ArrowDown':
          next = new Date(focusedDay.getFullYear(), focusedDay.getMonth(), focusedDay.getDate() + 7);
          break;
        case 'PageUp':
          next = shiftMonthClamped(focusedDay, -1);
          break;
        case 'PageDown':
          next = shiftMonthClamped(focusedDay, 1);
          break;
        case 'Home':
        case 't':
        case 'T':
          if (event.ctrlKey || event.metaKey || event.altKey) return;
          next = todayDate();
          break;
        case 'Enter':
        case ' ':
          event.preventDefault();
          event.stopPropagation();
          commit(focusedDay);
          return;
        case 'Escape':
          event.preventDefault();
          event.stopPropagation();
          close({ restoreFocus: true });
          return;
        default:
          return;
      }
      event.preventDefault();
      event.stopPropagation();
      focusedDay = next;
      render('grid');
    };

    panel.append(grid);
    if (focusTarget === 'grid' && focusedDayBtn) focusedDayBtn.focus();
    else if (focusTarget === 'prev') prevBtn.focus();
    else if (focusTarget === 'next') nextBtn.focus();
  }

  panel.addEventListener('keydown', (event) => {
    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      close({ restoreFocus: true });
    }
  });

  function open(fieldId, trigger, { focusGrid = true } = {}) {
    if (!panel.hidden && activeFieldId === fieldId) {
      close({ restoreFocus: true });
      return;
    }
    setExpanded(false);
    const input = document.getElementById(fieldId);
    const row = input?.closest('label');
    if (!input || !row) return;
    activeFieldId = fieldId;
    activeTrigger = trigger;
    const iso = parseInputDate(input.value) || input.dataset.iso || '';
    chosenIso = iso;
    focusedDay = fromIso(iso) ?? todayDate();
    row.after(panel);
    panel.hidden = false;
    setExpanded(true);
    render(focusGrid ? 'grid' : 'none');
    panel.scrollIntoView?.({ block: 'nearest' });
  }

  function sync(fieldId, iso) {
    if (panel.hidden || activeFieldId !== fieldId) return;
    chosenIso = iso || '';
    const parsed = fromIso(iso);
    if (parsed) focusedDay = parsed;
    render('none');
  }

  return {
    open,
    close,
    sync,
    activeField: () => (panel.hidden ? null : activeFieldId),
  };
}
