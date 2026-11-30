import { describe, expect, test } from 'bun:test';
import { toolRowStatus } from './toolRowStatus';

// The real case (Inkling, 29-11): `artifact_publish` on a path that is not
// there, seen on the chat's own socket. The agent loop answers with
// `success: false` and the failure repeated in `error`, and its output text
// starts with "Error: " like every other failed call in the session file.
describe('toolRowStatus', () => {
	test('a failed artifact_publish is a failure', () => {
		expect(
			toolRowStatus({
				success: false,
				error: 'Error: Artifact source not found: /w/art/inexistente.pdf',
				output: 'Error: Artifact source not found: /w/art/inexistente.pdf',
			}),
		).toBe('error');
	});

	// A stored call replayed into the chat carries the failure in the text
	// alone: the session file keeps the result, not the flag.
	test('a failure written only in the result text is a failure', () => {
		expect(
			toolRowStatus({ output: 'Error: Artifact source not found: /w/art/x.pdf' }),
		).toBe('error');
	});

	test('a call that ran is done', () => {
		expect(
			toolRowStatus({ success: true, error: null, output: 'artifact: x.pdf' }),
		).toBe('done');
	});

	// "Error" inside the text is not a verdict: only the loop's own prefix is.
	test('a result that merely mentions an error is still done', () => {
		expect(
			toolRowStatus({ success: true, error: null, output: 'grep: 2 lines about Error: none' }),
		).toBe('done');
	});
});
