import { describe, test, expect } from 'bun:test';
import { questionFromWire } from './askUser';

// 2026-10-31: ask_user did nothing on the web. The server sent
// `ask_user_question` and no handler read it, so the agent waited forever.
describe('askUser', () => {
  test('reads the question the server forwards', () => {
    expect(
      questionFromWire({
        type: 'ask_user_question',
        session_id: 's1',
        id: 'q1',
        question: '¿Rama nueva o main?',
        options: ['Rama nueva', 'main'],
        allow_freeform: true,
      }),
    ).toEqual({
      sessionId: 's1',
      question: { id: 'q1', text: '¿Rama nueva o main?', options: ['Rama nueva', 'main'], allowFreeform: true },
    });
  });

  test('a question without a session or text is not shown', () => {
    expect(questionFromWire({ type: 'ask_user_question', id: 'q1', question: 'x' })).toBeNull();
    expect(questionFromWire({ type: 'ask_user_question', session_id: 's1', id: 'q1', question: ' ' })).toBeNull();
  });

  test('options that are not text are dropped, and freeform defaults on', () => {
    const read = questionFromWire({
      session_id: 's1',
      id: 'q1',
      question: '¿Sigo?',
      options: ['Sí', 3, null],
    });
    expect(read?.question.options).toEqual(['Sí']);
    expect(read?.question.allowFreeform).toBe(true);
  });
  test('una opción repetida es un botón, no dos', () => {
    const read = questionFromWire({
      session_id: 's1',
      id: 'q2',
      question: '¿Sigo?',
      options: ['Sí', 'No', 'Sí'],
    });
    expect(read?.question.options).toEqual(['Sí', 'No']);
  });
});
