// Passing notifications, for what is not part of any conversation.

import type { ToastContent } from './toastMessages';

interface Toast extends ToastContent {
  id: number;
}

const LIFETIME_MS = 6_000;
const MAX_VISIBLE = 4;

export const toasts = $state({
  items: [] as Toast[],
  /** Goes up when an MCP server changes state, for views that list them. */
  mcpChanges: 0,
});

let nextId = 1;

export function dismissToast(id: number): void {
  toasts.items = toasts.items.filter((toast) => toast.id !== id);
}

export function pushToast(content: ToastContent): void {
  const toast = { ...content, id: nextId++ };
  // A server flapping must not bury one that gave up: the oldest passing card
  // leaves first, and a sticky one only if there is nothing else to drop.
  const items = [...toasts.items, toast];
  while (items.length > MAX_VISIBLE) {
    const passing = items.findIndex((item) => !item.sticky);
    items.splice(passing === -1 ? 0 : passing, 1);
  }
  toasts.items = items;
  if (!toast.sticky) {
    setTimeout(() => dismissToast(toast.id), LIFETIME_MS);
  }
}
