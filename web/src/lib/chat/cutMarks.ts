// A cut turn, said in the language the page is being read in.
//
// The transcript stores the mark in English because one of its readers is the
// model, which reads the turn back when the conversation is reopened (see
// `TURN_CUT_PROVIDER_MARK` in `crates/blazer-core/src/session.rs`). The other
// reader is the person, and nothing in this page should answer them in English
// because of it.
//
// The `kind` the stored message carries says which cut it was, so nothing here
// is guessed from the text: the very sentence the core wrote is the one taken
// out, and both constants live in the test that pins them to the core's.

/** `ChatMessage::kind` of a turn the provider cut mid-answer. */
export const TURN_CUT_PROVIDER_KIND = 'turn_cut_provider';
/** `ChatMessage::kind` of a turn that ran out of output before saying anything. */
export const TURN_CUT_OUTPUT_LIMIT_KIND = 'turn_cut_output_limit';

/** The two marks as the transcript stores them (English, for the model). */
export const TURN_CUT_PROVIDER_MARK = '_[Turn cut: the provider failed.]_';
export const TURN_CUT_OUTPUT_LIMIT_MARK = '_[Turn cut: it ran out of output.]_';

/** What this page says instead, per cut, in the reader's language. */
export interface CutMarks {
  provider: string;
  outputLimit: string;
}

/**
 * `content` with the stored mark replaced by the one this page says, or the
 * content exactly as it was when the message is not a cut or does not end with
 * the mark the core writes.
 */
export function cutMarkInTheScreenLanguage(
  content: string,
  kind: string | null | undefined,
  cut: CutMarks,
): string {
  const stored =
    kind === TURN_CUT_PROVIDER_KIND
      ? { mark: TURN_CUT_PROVIDER_MARK, text: cut.provider }
      : kind === TURN_CUT_OUTPUT_LIMIT_KIND
        ? { mark: TURN_CUT_OUTPUT_LIMIT_MARK, text: cut.outputLimit }
        : null;
  if (!stored) return content;
  const trimmed = content.trimEnd();
  if (!trimmed.endsWith(stored.mark)) return content;
  const said = trimmed.slice(0, trimmed.length - stored.mark.length).trimEnd();
  return said === '' ? stored.text : `${said}\n\n${stored.text}`;
}
