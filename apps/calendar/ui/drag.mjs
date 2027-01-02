const minute = 60000;
const quarter = 15;
const holdMs = 400;
const slop = 8;
const edge = 40;

// Times land on the quarter-hour grid of the local wall clock. The rounding moves the instant itself, so a
// time in a repeated hour (the clock falling back) keeps its own offset instead of being read again as wall time.
export function snap(ms) {
  const date = new Date(ms);
  const into = date.getMinutes() + (date.getSeconds() + date.getMilliseconds() / 1000) / 60;
  return ms + Math.round((Math.round(into / quarter) * quarter - into) * minute);
}

// A refresh replaces the rows: one that arrives during a drag waits until the drop is saved, or the
// pointer would be left holding a row that is gone.
let held = 0;
let waiting = [];
export function settled() {
  return held ? new Promise((resolve) => waiting.push(resolve)) : Promise.resolve();
}
function release() {
  held -= 1;
  if (!held) for (const resolve of waiting.splice(0)) resolve();
}

// The day scrolls inside its grid on desktop and with the page on a phone.
function scroller(from) {
  for (let node = from; node; node = node.parentElement) {
    if (node.scrollHeight > node.clientHeight && /auto|scroll/.test(getComputedStyle(node).overflowY))
      return node;
  }
  return document.scrollingElement;
}

// A mouse drags at once; touch needs a long press first so a plain swipe still scrolls.
// `clocks[day]` maps that column's rows to times: Week rows are wall-clock hours shared by the days, so a day
// without that hour (a clock change) has a row that names no time, and positions go through each day's own clock.
export function dragEvents(hours, { label, timeLabel, commit, clocks }) {
  const columns = () => [...hours.querySelectorAll(':scope > .slots')];
  const minuteHeight = (slots) =>
    slots.getBoundingClientRect().height / (Number(hours.style.getPropertyValue('--hour-count')) * 60);
  const dragTime = document.createElement('div');
  dragTime.className = 'drag-time';
  dragTime.setAttribute('aria-hidden', 'true');
  dragTime.hidden = true;
  const dragTimeBadge = document.createElement('span');
  dragTime.append(dragTimeBadge);
  const formatTime = timeLabel ?? ((ms) => label({ startMs: ms, endMs: ms }));
  const showDragTime = (minutePos, perMinute, ms) => {
    if (minutePos == null || !Number.isFinite(minutePos)) {
      dragTime.hidden = true;
      return;
    }
    if (!dragTime.isConnected) hours.append(dragTime);
    dragTime.style.top = minutePos * perMinute + 'px';
    dragTimeBadge.textContent = formatTime(ms);
    dragTime.hidden = false;
  };
  const insideGrid = (e) => {
    const box = hours.getBoundingClientRect();
    return e.clientX >= box.left && e.clientX <= box.right && e.clientY >= box.top && e.clientY <= box.bottom;
  };
  let endedAt = -Infinity;
  const swallow = (event) => {
    if (performance.now() - endedAt < 400) {
      event.stopPropagation();
      event.preventDefault();
    }
  };

  return function attach(row, event, dayIndex) {
    const handle = document.createElement('span');
    handle.className = 'resize';
    handle.setAttribute('aria-hidden', 'true');
    row.append(handle);
    row.classList.add('movable');
    const detail = row.querySelector('small');
    const text = detail?.textContent;
    const top = clocks[dayIndex].rowMinuteOf(event.startMs);
    const bottom = clocks[dayIndex].endMinuteOf(event.endMs);
    let gesture = null;

    function update(e) {
      const { from, view, resize, slots, perMinute } = gesture;
      if (!insideGrid(e)) {
        gesture.outside = true;
        row.classList.add('outside-drop');
        dragTime.hidden = true;
        if (detail) detail.textContent = text;
        return;
      }
      gesture.outside = false;
      row.classList.remove('outside-drop');
      const viewTop = view === document.scrollingElement ? 0 : view.getBoundingClientRect().top;
      if (e.clientY < viewTop + edge) view.scrollTop -= 8;
      else if (e.clientY > viewTop + view.clientHeight - edge) view.scrollTop += 8;
      const moved = (e.clientY - slots.getBoundingClientRect().top) / perMinute - from;
      if (resize) {
        const end = clocks[dayIndex].instantAt(bottom + moved);
        if (end === null) return;
        gesture.times = {
          startMs: event.startMs,
          endMs: Math.max(event.startMs + quarter * minute, snap(end)),
        };
        const endMinute = clocks[dayIndex].endMinuteOf(gesture.times.endMs);
        row.style.height = (endMinute - top) * perMinute + 'px';
        showDragTime(endMinute, perMinute, gesture.times.endMs);
      } else {
        const all = columns();
        const target = Math.max(
          0,
          all.findLastIndex((column) => column.getBoundingClientRect().left <= e.clientX),
        );
        const start = clocks[target].instantAt(top + moved);
        if (start === null) return;
        const startMs = snap(start);
        gesture.times = { startMs, endMs: startMs + (event.endMs - event.startMs) };
        const dx = all[target].getBoundingClientRect().left - slots.getBoundingClientRect().left;
        const snappedMinute = clocks[target].rowMinuteOf(startMs) ?? top + moved;
        const dy = (snappedMinute - top) * perMinute;
        row.style.transform = 'translate(' + dx + 'px, ' + dy + 'px)';
        showDragTime(snappedMinute, perMinute, startMs);
      }
      if (detail) detail.textContent = label(gesture.times);
    }
    function arm() {
      gesture.armed = true;
      row.classList.add('dragging');
      showDragTime(gesture.resize ? bottom : top, gesture.perMinute, gesture.resize ? event.endMs : event.startMs);
    }
    function reset() {
      row.classList.remove('dragging', 'outside-drop');
      row.style.transform = '';
      row.style.height = gesture?.styleHeight ?? row.style.height;
      dragTime.hidden = true;
      if (detail) detail.textContent = text;
      if (gesture) {
        clearTimeout(gesture.timer);
        release();
      }
      gesture = null;
    }
    row.addEventListener('pointerdown', (e) => {
      if (gesture || (e.pointerType === 'mouse' && e.button !== 0)) return;
      const slots = row.closest('.slots');
      const perMinute = minuteHeight(slots);
      held += 1;
      gesture = {
        id: e.pointerId,
        touch: e.pointerType !== 'mouse',
        x: e.clientX,
        y: e.clientY,
        from: (e.clientY - slots.getBoundingClientRect().top) / perMinute,
        view: scroller(hours),
        resize: e.target === handle,
        slots,
        perMinute,
        styleHeight: row.style.height,
        armed: false,
        outside: false,
        times: null,
      };
      if (gesture.touch) gesture.timer = setTimeout(arm, holdMs);
      row.setPointerCapture?.(e.pointerId);
    });
    row.addEventListener('pointermove', (e) => {
      if (!gesture || e.pointerId !== gesture.id) return;
      const moved = Math.hypot(e.clientX - gesture.x, e.clientY - gesture.y);
      if (!gesture.armed) {
        if (gesture.touch) {
          if (moved > slop) reset();
          return;
        }
        if (moved < 4) return;
        arm();
      }
      update(e);
    });
    row.addEventListener('pointerup', (e) => {
      if (!gesture || e.pointerId !== gesture.id) return;
      const { armed, times, outside } = gesture;
      if (armed) endedAt = performance.now();
      const inBounds = !outside && insideGrid(e);
      const changed =
        inBounds && armed && times && (times.startMs !== event.startMs || times.endMs !== event.endMs);
      if (!changed) return reset();
      row.classList.remove('dragging', 'outside-drop');
      dragTime.hidden = true;
      clearTimeout(gesture.timer);
      gesture = null;
      Promise.resolve(commit(event, times)).finally(release);
    });
    row.addEventListener('pointercancel', () => gesture && reset());
    row.addEventListener('lostpointercapture', () => gesture && reset());
    row.addEventListener('keydown', (e) => {
      if (e.key === 'Escape' && gesture) {
        e.stopPropagation();
        reset();
      }
    });
    // A held touch would otherwise scroll the day or open the context menu.
    row.addEventListener('touchmove', (e) => gesture?.armed && e.cancelable && e.preventDefault(), {
      passive: false,
    });
    row.addEventListener('contextmenu', (e) => gesture && e.preventDefault());
    // The release must not also open the event or swipe to the next period.
    row.addEventListener('click', swallow, true);
    row.addEventListener('touchend', swallow);
  };
}
