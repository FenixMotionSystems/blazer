// The props of a media card, somewhere a test can move them.
//
// `bun test` mounts a component with its props fixed for the whole test, and
// the transition that matters in the card (lote 165) is a prop that changes
// under it: the call runs, the cloud is up, and the result lands later. A
// wrapper reads this state, so a test can hand the card its file mid-flight
// and flush, the way the transcript does.

export interface LiveMediaState {
  tool: string;
  args: string;
  output: string;
  status: 'running' | 'done' | 'error';
}

export const liveMedia = $state<LiveMediaState>({
  tool: 'generate_image',
  args: '',
  output: '',
  status: 'running',
});

/** Back to a call that has not produced anything yet. */
export function resetLiveMedia(): void {
  liveMedia.tool = 'generate_image';
  liveMedia.args = '';
  liveMedia.output = '';
  liveMedia.status = 'running';
}
