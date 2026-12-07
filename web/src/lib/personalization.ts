// Personalización (lote 156): the person's own instructions, who they are and
// the tone they chose, as `GET|POST /api/settings/personalization` returns
// them (crates/blazer-server/src/personalization.rs).
//
// Kept out of the Svelte component for the same reason `skillsSettings.ts` is:
// the decisions worth getting right are testable. Here they are two — what a
// partial or malformed response means (nothing written, which is the prompt
// every installation had), and what the page sends back (the whole block, with
// `default` axes left out so the file never says a third state).

/** One tone axis. `default` is the absence of an opinion, not a middle value. */
export type ToneAxisValue = 'less' | 'default' | 'more';

export const TONE_AXES = ['warmth', 'enthusiasm', 'emoji', 'structure'] as const;
export type ToneAxis = (typeof TONE_AXES)[number];

export const TONE_VALUES: readonly ToneAxisValue[] = ['less', 'default', 'more'];

/** What the page reads and writes. An absent text is an empty box, not a null
 *  to render: the server answers with the fields the person wrote. */
export interface Personalization {
  instructions: string;
  nickname: string;
  occupation: string;
  about: string;
  tone: Record<ToneAxis, ToneAxisValue>;
}

export interface PersonalizationSettings {
  personalization: Personalization;
  /** The file the server keeps it in, so the page can name it. */
  file: string | null;
  /** A server-side write failure, when the save did not stick. */
  error: string | null;
}

export function emptyPersonalization(): Personalization {
  return {
    instructions: '',
    nickname: '',
    occupation: '',
    about: '',
    tone: { warmth: 'default', enthusiasm: 'default', emoji: 'default', structure: 'default' },
  };
}

function text(value: unknown): string {
  return typeof value === 'string' ? value : '';
}

function toneValue(value: unknown): ToneAxisValue {
  return typeof value === 'string' && (TONE_VALUES as readonly string[]).includes(value)
    ? (value as ToneAxisValue)
    : 'default';
}

/** One response, read leniently: a field the server did not send is empty, and
 *  an axis it did not send carries no opinion. Nothing here can fail — a
 *  settings panel that throws because a field drifted is worse than one that
 *  shows what it understood. */
export function parsePersonalization(body: unknown): PersonalizationSettings {
  const data = (body ?? {}) as Record<string, unknown>;
  const raw = (data.personalization ?? {}) as Record<string, unknown>;
  const rawTone = (raw.tone ?? {}) as Record<string, unknown>;
  const tone = emptyPersonalization().tone;
  for (const axis of TONE_AXES) {
    tone[axis] = toneValue(rawTone[axis]);
  }
  return {
    personalization: {
      instructions: text(raw.instructions),
      nickname: text(raw.nickname),
      occupation: text(raw.occupation),
      about: text(raw.about),
      tone,
    },
    file: typeof data.file === 'string' && data.file.trim() !== '' ? data.file : null,
    error: typeof data.error === 'string' && data.error.trim() !== '' ? data.error : null,
  };
}

/** The body the page posts: the whole block, trimmed, with the axes nobody
 *  touched left out — `default` is the absence of an opinion and the server's
 *  store says so by not writing the key. An empty text is left out for the same
 *  reason: a blank box is «cleared», and a cleared field is not a field. */
export function personalizationBody(person: Personalization): Record<string, unknown> {
  const block: Record<string, unknown> = {};
  for (const field of ['instructions', 'nickname', 'occupation', 'about'] as const) {
    const value = person[field].trim();
    if (value !== '') block[field] = value;
  }
  const tone: Record<string, string> = {};
  for (const axis of TONE_AXES) {
    const value = person.tone[axis];
    if (value !== 'default') tone[axis] = value;
  }
  if (Object.keys(tone).length > 0) block.tone = tone;
  return { personalization: block };
}

/** Whether the person has anything in force, for the section's summary line. */
export function personalizationIsEmpty(person: Personalization): boolean {
  return (
    person.instructions.trim() === '' &&
    person.nickname.trim() === '' &&
    person.occupation.trim() === '' &&
    person.about.trim() === '' &&
    TONE_AXES.every((axis) => person.tone[axis] === 'default')
  );
}
