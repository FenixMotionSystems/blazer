import type { CoderJobStatus } from '$lib/types';

/** What the Coder tab is showing. */
export type CoderPane = 'locked' | 'form' | 'job';

export interface CoderPaneState {
  /** The server has the coder lane (`caps.coder`). */
  coderAvailable: boolean;
  /** The job the tab has open, if any. */
  activeJob: { status: CoderJobStatus } | null;
}

/**
 * Which pane the Coder tab shows.
 *
 * The job decides, not the run: `app.coderState` is "is a turn being written
 * right now", and a job that has just finished is still the job you were
 * looking at. Reading the run state here is what sent the pane to an empty
 * form at the exact moment the answer arrived (2026-11-30, screenshots 28 and
 * 29), leaving the result and the error only in the side list.
 *
 * Going back to the form is "no job open", which is what the sidebar's *New
 * job* and the panel's `+` do.
 */
export function coderPaneFor(state: CoderPaneState): CoderPane {
  if (!state.activeJob) return state.coderAvailable ? 'form' : 'locked';
  return 'job';
}
