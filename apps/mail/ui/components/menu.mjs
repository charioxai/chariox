/**
 * Shared Chariox Menu Controller
 * Implements the standard Chariox menu contract (matching apps/web/src/design-system/Menu.tsx
 * and .provider-menu / .agent-option-choice): ARIA attributes, single open menu at a time,
 * roving Arrow/Home/End keyboard navigation, Escape-to-close with focus restoration, and
 * outside-click dismissal.
 */

const openMenus = new Set();

export function createCharioxMenu({ triggerEl, menuEl, onSelect }) {
  if (!triggerEl || !menuEl) {
    return {
      open() {},
      close() {},
      toggle() {},
      isOpen: () => false,
      destroy() {},
    };
  }

  let open = false;

  triggerEl.setAttribute('aria-haspopup', 'menu');
  triggerEl.setAttribute('aria-expanded', 'false');
  if (menuEl.id) triggerEl.setAttribute('aria-controls', menuEl.id);
  menuEl.setAttribute('role', 'menu');
  if (triggerEl.id && !menuEl.getAttribute('aria-labelledby')) {
    menuEl.setAttribute('aria-labelledby', triggerEl.id);
  }

  const getItems = () =>
    Array.from(
      menuEl.querySelectorAll(
        '[role="menuitem"]:not(:disabled), [role="menuitemcheckbox"]:not(:disabled), [role="menuitemradio"]:not(:disabled)',
      ),
    );

  function closeMenu({ restoreFocus = false } = {}) {
    if (!open) return;
    open = false;
    openMenus.delete(api);
    if (menuEl.popover) {
      menuEl.hidePopover();
      menuEl.removeAttribute('popover');
    }
    menuEl.classList.add('hidden');
    triggerEl.setAttribute('aria-expanded', 'false');
    const canFocus = globalThis.navigator?.userActivation
      ? globalThis.navigator.userActivation.isActive
      : true;
    if (restoreFocus && canFocus && typeof triggerEl.focus === 'function') {
      triggerEl.focus();
    }
  }

  function openMenu({ focusIndex = 0 } = {}) {
    if (open) return;
    for (const other of [...openMenus]) {
      if (other !== api) other.close();
    }
    open = true;
    openMenus.add(api);
    menuEl.classList.remove('hidden');
    triggerEl.setAttribute('aria-expanded', 'true');
    // Use the top layer so the sheet escapes the toolbar and scrolling panes.
    if (globalThis.matchMedia?.('(max-width: 767px)').matches) {
      menuEl.popover = 'manual';
      menuEl.showPopover();
      menuEl.scrollTop = 0;
    }
    const items = getItems();
    const target = focusIndex < 0 ? items[items.length - 1] : items[focusIndex] ?? items[0];
    const canFocus = globalThis.navigator?.userActivation
      ? globalThis.navigator.userActivation.isActive
      : true;
    if (canFocus) target?.focus?.();
  }

  function toggleMenu() {
    if (open) closeMenu();
    else openMenu();
  }

  const onTriggerClick = (e) => {
    e.stopPropagation();
    toggleMenu();
  };

  const onTriggerKeyDown = (e) => {
    if (e.key === 'ArrowDown' || e.key === 'Enter' || e.key === ' ') {
      e.preventDefault();
      openMenu({ focusIndex: 0 });
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      openMenu({ focusIndex: -1 });
    } else if (e.key === 'Escape' && open) {
      e.preventDefault();
      e.stopPropagation();
      closeMenu({ restoreFocus: true });
    }
  };

  const onMenuClick = (e) => {
    if (menuEl.popover && e.target === menuEl) {
      const rect = menuEl.getBoundingClientRect();
      if (e.clientY < rect.top || e.clientY > rect.bottom || e.clientX < rect.left || e.clientX > rect.right) {
        closeMenu({ restoreFocus: true });
      }
      return;
    }
    const item = e.target?.closest?.('[role="menuitem"], [role="menuitemcheckbox"], [role="menuitemradio"]');
    if (!item || item.disabled) return;
    e.stopPropagation();
    closeMenu();
    onSelect?.(item, e);
  };

  const onMenuKeyDown = (e) => {
    if (!open) return;
    const items = getItems();
    const idx = items.indexOf(document.activeElement);
    if (e.key === 'ArrowDown') {
      e.preventDefault();
      if (items.length > 0) items[(idx + 1) % items.length]?.focus?.();
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      if (items.length > 0) items[(idx - 1 + items.length) % items.length]?.focus?.();
    } else if (e.key === 'Home') {
      e.preventDefault();
      items[0]?.focus?.();
    } else if (e.key === 'End') {
      e.preventDefault();
      items[items.length - 1]?.focus?.();
    } else if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      closeMenu({ restoreFocus: true });
    } else if (e.key === 'Tab') {
      closeMenu();
    }
  };

  const onDocClick = (e) => {
    if (!open) return;
    if (triggerEl.contains?.(e.target) || menuEl.contains?.(e.target)) return;
    closeMenu();
  };

  const onDocKeyDown = (e) => {
    if (!open || e.key !== 'Escape') return;
    e.preventDefault();
    e.stopPropagation();
    closeMenu({ restoreFocus: true });
  };

  triggerEl.addEventListener('click', onTriggerClick);
  triggerEl.addEventListener('keydown', onTriggerKeyDown);
  menuEl.addEventListener('click', onMenuClick);
  menuEl.addEventListener('keydown', onMenuKeyDown);
  document.addEventListener('click', onDocClick);
  document.addEventListener('keydown', onDocKeyDown);

  const api = {
    open: openMenu,
    close: closeMenu,
    toggle: toggleMenu,
    isOpen: () => open,
    destroy() {
      closeMenu();
      triggerEl.removeEventListener('click', onTriggerClick);
      triggerEl.removeEventListener('keydown', onTriggerKeyDown);
      menuEl.removeEventListener('click', onMenuClick);
      menuEl.removeEventListener('keydown', onMenuKeyDown);
      document.removeEventListener('click', onDocClick);
      document.removeEventListener('keydown', onDocKeyDown);
    },
  };

  return api;
}
