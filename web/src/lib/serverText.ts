import { copyFor } from '$lib/i18n';
// Type-only: erased at run time, so this module stays usable without the store.
import type { Locale } from '$lib/stores/app.svelte';

/**
 * A sentence the SERVER worded, said in the language of the person reading it.
 *
 * The server has no language of its own: it does not know who is on the other
 * side of the socket. Any copy it writes reaches half the people in the wrong
 * language — the launch refusal said "No GitHub account connected. Connect
 * GitHub first." with the web in Spanish, and the question label "Opciones:"
 * only ever existed in Spanish (2026-12-01). So a message the server authored
 * travels with a `code`, and the words for it live here, in `i18n.ts`, next to
 * every other string the person reads.
 *
 * `message` is still the fallback: an older server sends no code, a newer one
 * may send a code this build has never heard of, and losing the reason in
 * either case is worse than reading it in English.
 */
const SERVER_TEXT_KEYS = {
  coder_no_github_account: 'serverCoderNoGithubAccount',
  coder_server_restarted: 'serverCoderServerRestarted',
  coder_unknown_provider: 'serverCoderUnknownProvider',
  coder_stopped: 'serverCoderStopped',
  // A coder job with no project: it clones and pushes, so it cannot guess one.
  coder_no_project: 'serverCoderNoProject',
  // A resume that could not start (lote 193): the workspace is gone, the job is
  // not stopped, or the server could not bring it back.
  coder_workspace_gone: 'serverCoderWorkspaceGone',
  coder_not_stopped: 'serverCoderNotStopped',
  coder_job_not_found: 'serverCoderJobNotFound',
  coder_resume_failed: 'serverCoderResumeFailed',
  // `/compact`: the two refusals the server words, and the "nothing to shrink".
  compact_needs_session: 'serverCompactNeedsSession',
  compact_busy: 'serverCompactBusy',
  compact_nothing: 'serverCompactNothing',
  // A turn that carried no words and no attachment, and a turn whose loop
  // failed after starting. Both leave the message that asked on screen with
  // nothing after it, so the chat offers the retry (lote 147).
  empty_message: 'serverEmptyMessage',
  turn_failed: 'serverTurnFailed',
  // 21.3: the turn's own task on the server panicked. Same retry as a failed
  // turn, different sentence — nothing about the request was wrong.
  turn_crashed: 'serverTurnCrashed',
  // A session another window of Blazer holds: the core carries who and since
  // when, the reader gets the sentence in their language.
  session_open_elsewhere: 'sessionOpenElsewhere',
} as const;

export type ServerTextCode = keyof typeof SERVER_TEXT_KEYS;

/** The message to show: our words when we have them, the server's otherwise. */
export function serverText(
  code: string | null | undefined,
  fallback: string,
  locale: Locale,
  copy: Record<string, unknown> | undefined = undefined,
): string {
  const key = code ? SERVER_TEXT_KEYS[code as ServerTextCode] : undefined;
  // `copy` is passed in where it is already at hand (a component's `$derived`
  // copy); reading the locale here keeps the two in step either way.
  const words = (copy ?? copyFor(locale)) as Record<string, string>;
  const translated = key ? words[key] : undefined;
  return translated?.trim() ? translated : fallback;
}
