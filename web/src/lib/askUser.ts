import { uniqueStrings } from '$lib/unique';

// A question the agent asked with ask_user and is waiting on. The server sends
// it as `ask_user_question`; before 2026-10-31 nothing on the page read that
// message, so the question never appeared and the agent waited forever.

export interface AgentQuestion {
  id: string;
  text: string;
  options: string[];
  allowFreeform: boolean;
}

/** The question in a server message, with the session it belongs to. */
export function questionFromWire(
  msg: Record<string, unknown>,
): { sessionId: string; question: AgentQuestion } | null {
  const sessionId = typeof msg.session_id === 'string' ? msg.session_id : '';
  const text = typeof msg.question === 'string' ? msg.question.trim() : '';
  if (!sessionId || !text) return null;
  // One button per answer: the card draws them with the wording as the key,
  // and a question that repeats an option (`["Sí", "Sí"]`) is not two buttons.
  const options = uniqueStrings(
    Array.isArray(msg.options)
      ? msg.options.filter((option): option is string => typeof option === 'string')
      : [],
  );
  return {
    sessionId,
    question: {
      id: typeof msg.id === 'string' ? msg.id : '',
      text,
      options,
      allowFreeform: msg.allow_freeform !== false,
    },
  };
}
