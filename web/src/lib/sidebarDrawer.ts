// When the sidebar is the drawer that lies over the pane.
//
// On a desktop the sidebar is a column, and folding it is the person's call. In
// a narrow window it is a drawer covering the pane, so picking something in it
// (a conversation, a session on somebody's computer, a job) has already done
// its job and the drawer gets out of the way.
//
// The width is the one in `Sidebar.svelte`'s media query —`(max-width: 768px)`,
// boundary included: at 768 the sidebar is already the drawer. Every handler
// used to carry its own copy of the sum with `< 768`, which left that exact
// width out.

/** The widest window in which the sidebar is still the drawer. */
export const DRAWER_MAX_WIDTH = 768;

/** Is the sidebar a drawer over the pane at this width? */
export function isDrawerWidth(width: number): boolean {
  return width <= DRAWER_MAX_WIDTH;
}
