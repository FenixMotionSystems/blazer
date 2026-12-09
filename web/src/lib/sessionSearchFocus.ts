// Who may take the focus to «Buscar sesiones…» when the sidebar opens.
//
// The field is the most circumstantial thing in the panel: on a phone, focusing
// it raises the glass keyboard over the list the person just asked to see, and
// the drawer's whole job is to show sessions (09-12). On a desktop the
// keyboard is already there and typing filters the list, so it keeps the focus
// it has always taken.

import { hasSoftKeyboard, type InputEnvironment } from './softKeyboard';

/** The surface's shape, as far as the focus decision cares. */
export interface SearchFocusEnvironment extends InputEnvironment {
  /** `(max-width: 768px)` — the width the sidebar becomes a drawer at. */
  narrow: boolean;
}

/**
 * True when opening the sidebar may focus the session search.
 *
 * Two refusals, and the first is the one that was missing:
 *
 *  - A narrow window is the drawer. The list is what was asked for; a keyboard
 *    on top of it is not.
 *  - A touch surface is a device whose keyboard is drawn on glass, whatever
 *    width it reports (`hasSoftKeyboard` explains the signals).
 *
 * A desktop that happens to have a touchscreen keeps the focus: its primary
 * pointer is precise and its keyboard is plastic.
 */
export function shouldFocusSessionSearch(env: SearchFocusEnvironment): boolean {
  if (env.narrow) return false;
  return !hasSoftKeyboard(env);
}
