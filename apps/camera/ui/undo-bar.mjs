// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
const SHOWN_FOR_MS = 6000;

/**
 * The bar that offers to bring the last deleted photo or video back. It shows for a moment after a deletion, by the
 * person or by an agent, and once when Camera opens. Its time runs only while the album is in view (`isInView`) and
 * neither the pointer nor the keyboard is on the bar.
 */
export function createUndoBar({
  bar,
  text,
  undo,
  dismiss,
  isInView,
  onUndo,
  setTimer = setTimeout,
  clearTimer = clearTimeout,
}) {
  let offered = null;
  let lastDeletedAt = 0;
  let timer = null;

  const hold = () => clearTimer(timer);
  const run = () => {
    hold();
    if (offered && isInView()) timer = setTimer(hide, SHOWN_FOR_MS);
  };
  const hide = () => {
    hold();
    offered = null;
    bar.hidden = true;
  };

  for (const type of ['pointerenter', 'focusin']) bar.addEventListener(type, hold);
  for (const type of ['pointerleave', 'focusout']) bar.addEventListener(type, run);
  dismiss.addEventListener('click', hide);
  undo.addEventListener('click', () => {
    const item = offered;
    hide();
    if (item) onUndo(item);
  });

  return {
    /** Every camera state names what can still come back, newest deletion first. */
    follow(deleted) {
      const [latest] = deleted;
      if (latest && latest.deleted_at_ms > lastDeletedAt) {
        lastDeletedAt = latest.deleted_at_ms;
        offered = latest;
        text.textContent = latest.kind === 'video' ? 'Video deleted' : 'Photo deleted';
        bar.hidden = false;
        run();
      } else if (offered && !deleted.some((item) => item.path === offered.path)) {
        hide();
      }
    },
    /** The album came into view. */
    run,
  };
}
