import type { CoderJobStatus, Mode } from '$lib/types';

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

export interface CoderRefreshState {
  /** The pane the person is in. */
  mode: Mode;
  /** The form was opened on purpose (the sidebar's *New job*, the panel's +). */
  wantsNewJob: boolean;
  /** The job already open, if any. */
  activeJobId: string | null;
  /** The server's list, as the last refresh brought it. */
  jobs: { id: string }[];
}

/**
 * The job a refresh of the list opens by itself, or `null` to leave the pane
 * alone.
 *
 * With no job open the newest one is the one to show: that is what a reloaded
 * tab lands on instead of an empty form. An empty slot is only "nothing
 * chosen" when nobody chose it — a form opened on purpose is a choice, and a
 * refresh that fills the slot takes the form away three seconds after it was
 * asked for (2026-12-01).
 */
export function jobToOpenOnRefresh(state: CoderRefreshState): string | null {
  if (state.mode !== 'coder') return null;
  if (state.wantsNewJob) return null;
  if (state.activeJobId) return null;
  return state.jobs[0]?.id ?? null;
}
