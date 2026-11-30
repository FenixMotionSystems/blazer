export type ToolRowStatus = 'error' | 'done';

/// How the chat paints the row that closes a tool call.
///
/// A failing call reaches the web in one of three shapes, and all three mean
/// the same thing: `error` (what the agent loop sends live), `success: false`
/// (the same frame's verdict, which is what `remote/watch.ts` reads), and a
/// result text that opens with "Error: " — the rule the session file uses, so
/// a replayed conversation does not turn a failure into a tick
/// (`blazer-core/src/session.rs::tool_result_failed`). The text alone is why
/// a failed `artifact_publish` sat there reading "✓ done" (Inkling, 29-11).
export function toolRowStatus(frame: {
	success?: unknown;
	error?: unknown;
	output?: unknown;
}): ToolRowStatus {
	const error = typeof frame.error === 'string' ? frame.error.trim() : '';
	if (error.length > 0) return 'error';
	if (frame.success === false) return 'error';
	const output = typeof frame.output === 'string' ? frame.output : '';
	if (output.startsWith('Error: ')) return 'error';
	return 'done';
}
