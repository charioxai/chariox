/**
 * Normalizes an email address into a kernel-valid App account name matching
 * `apps/kernel/state/src/runtime/state/app_account_runtime.rs::account_name`:
 * 1..=32 ASCII lowercase letters, digits, or `-`.
 */
export function normalizeAccountSlug(email) {
  const cleaned = String(email ?? '')
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-+|-+$/g, '')
    .slice(0, 32)
    .replace(/-+$/, '');
  return cleaned || 'mail-account';
}
