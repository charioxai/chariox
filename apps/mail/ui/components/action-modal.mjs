/**
 * Mail's own question window. An App's page runs in a sandbox where confirm(), alert() and prompt()
 * return at once without showing anything, so everything Mail asks or tells goes through here.
 */
const el = (id) => document.getElementById(id);

let dismissed = null;
let returnFocusTo = null;

// A page the person has not touched yet may not take the focus from its surroundings.
const focus = (target) => {
  if (navigator.userActivation?.isActive) target?.focus?.();
};

export const isActionModalOpen = () => Boolean(el('action-modal') && !el('action-modal').classList.contains('hidden'));

function hide() {
  el('action-modal')?.classList.add('hidden');
  dismissed = null;
  const target = returnFocusTo;
  returnFocusTo = null;
  if (target?.isConnected) focus(target);
}

export function closeActionModal() {
  const onDismiss = dismissed;
  hide();
  onDismiss?.();
}

/** `check` keeps the window open while it returns false; `onDismiss` runs when the person says no. */
export function openActionModal({ title, bodyEl, confirmLabel = 'Confirm', danger = false, cancel = true, check, onConfirm, onDismiss }) {
  const modal = el('action-modal');
  const confirmBtn = el('btn-action-confirm');
  if (isActionModalOpen()) closeActionModal();
  dismissed = onDismiss ?? null;
  returnFocusTo = document.activeElement;

  el('action-modal-title').textContent = title;
  el('action-modal-body').replaceChildren(bodyEl);
  el('btn-action-cancel').classList.toggle('hidden', !cancel);
  confirmBtn.textContent = confirmLabel;
  confirmBtn.className = danger ? 'btn-danger' : 'btn-primary';
  confirmBtn.onclick = async () => {
    if (check && !check()) return;
    hide();
    await onConfirm?.();
  };
  modal.onkeydown = (event) => {
    if (event.key === 'Escape') closeActionModal();
    else if (event.key === 'Enter' && event.target.matches?.('input') && !event.isComposing) confirmBtn.click();
    else return;
    event.preventDefault();
    event.stopPropagation();
  };
  modal.classList.remove('hidden');
  focus(bodyEl.querySelector?.('input, select') ?? confirmBtn);
}

function paragraph(text) {
  const p = document.createElement('p');
  p.className = 'action-modal-text';
  p.textContent = text;
  return p;
}

/** Resolves true only when the person says yes. */
export const ask = ({ title, text, confirmLabel, danger }) => new Promise((resolve) => {
  openActionModal({ title, bodyEl: paragraph(text), confirmLabel, danger, onConfirm: () => resolve(true), onDismiss: () => resolve(false) });
});

/** Tells the person something they need to have read. */
export const tell = ({ title, text }) => new Promise((resolve) => {
  openActionModal({ title, bodyEl: paragraph(text), confirmLabel: 'OK', cancel: false, onConfirm: resolve, onDismiss: resolve });
});

/** Resolves the web address the person typed, or null. */
export const askWebAddress = ({ title, confirmLabel }) => new Promise((resolve) => {
  const field = document.createElement('label');
  field.className = 'field';
  const name = document.createElement('span');
  name.textContent = 'Web address';
  const input = document.createElement('input');
  input.type = 'text';
  input.inputMode = 'url';
  input.placeholder = 'https://';
  const problem = document.createElement('span');
  problem.setAttribute('role', 'alert');
  field.append(name, input, problem);
  openActionModal({
    title,
    bodyEl: field,
    confirmLabel,
    check: () => {
      const usable = /^https?:\/\/\S+$/i.test(input.value.trim());
      problem.textContent = usable ? '' : 'The address must start with https:// or http://';
      return usable;
    },
    onConfirm: () => resolve(input.value.trim()),
    onDismiss: () => resolve(null),
  });
});
