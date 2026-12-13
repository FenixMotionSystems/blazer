import { describe, test, expect } from 'bun:test';
import { MAX_PREVIEW_CHARS, previewDoc, questionFromWire } from './askUser';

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
      question: {
        id: 'q1',
        text: '¿Rama nueva o main?',
        header: undefined,
        place: undefined,
        multiple: false,
        options: [{ label: 'Rama nueva' }, { label: 'main' }],
        allowFreeform: true,
      },
    });
  });

  test('a question without a session or text is not shown', () => {
    expect(questionFromWire({ type: 'ask_user_question', id: 'q1', question: 'x' })).toBeNull();
    expect(
      questionFromWire({ type: 'ask_user_question', session_id: 's1', id: 'q1', question: ' ' }),
    ).toBeNull();
  });

  test('options that are not text are dropped, and freeform defaults on', () => {
    const read = questionFromWire({
      session_id: 's1',
      id: 'q1',
      question: '¿Sigo?',
      options: ['Sí', 3, null],
    });
    expect(read?.question.options).toEqual([{ label: 'Sí' }]);
    expect(read?.question.allowFreeform).toBe(true);
  });

  test('una opción repetida es un botón, no dos', () => {
    const read = questionFromWire({
      session_id: 's1',
      id: 'q2',
      question: '¿Sigo?',
      options: ['Sí', 'No', 'Sí'],
    });
    expect(read?.question.options.map((option) => option.label)).toEqual(['Sí', 'No']);
  });

  // Decision 10.3: the question of the form arrives with its header, its place
  // in the call, its option descriptions and each option's drawing.
  test('a question of the form keeps its header, its place and the drawings', () => {
    const read = questionFromWire({
      session_id: 's1',
      id: 'q3',
      question: '¿Qué maqueta prefieres?',
      options: ['Una columna', 'Dos columnas'],
      allow_freeform: true,
      position: { index: 1, total: 3 },
      rich: {
        header: 'Diseño',
        question: '¿Qué maqueta prefieres?',
        multiple: false,
        options: [
          { label: 'Una columna', description: 'estrecha' },
          {
            label: 'Dos columnas',
            preview: { type: 'html', content: '<div class="card">hola</div>' },
          },
        ],
      },
    });
    expect(read?.question.header).toBe('Diseño');
    expect(read?.question.place).toEqual({ number: 2, total: 3 });
    expect(read?.question.multiple).toBe(false);
    expect(read?.question.options).toEqual([
      { label: 'Una columna', description: 'estrecha', preview: undefined },
      {
        label: 'Dos columnas',
        description: undefined,
        preview: { kind: 'html', content: '<div class="card">hola</div>' },
      },
    ]);
  });

  test('a question that takes several answers says so', () => {
    const read = questionFromWire({
      session_id: 's1',
      id: 'q4',
      question: '¿Qué más?',
      rich: {
        header: 'Extras',
        question: '¿Qué más?',
        multiple: true,
        options: [{ label: 'pruebas' }, { label: 'docs' }],
      },
    });
    expect(read?.question.multiple).toBe(true);
    expect(read?.question.options.map((option) => option.label)).toEqual(['pruebas', 'docs']);
  });

  test('a preview of an unknown kind is not a drawing', () => {
    const read = questionFromWire({
      session_id: 's1',
      id: 'q5',
      question: '¿?',
      rich: {
        header: 'X',
        question: '¿?',
        options: [
          { label: 'a', preview: { type: 'pdf', content: 'x' } },
          { label: 'b', preview: { type: 'text', content: '   ' } },
        ],
      },
    });
    expect(read?.question.options[0].preview).toBeUndefined();
    expect(read?.question.options[1].preview).toBeUndefined();
  });

  // The frame the model's page is shown in: no scripts, no network, no access
  // to this page, and a size cap.
  test('an html drawing is shown in a document that reaches nowhere', () => {
    const doc = previewDoc('<div class="card">hola</div>');
    expect(doc).toContain('<div class="card">hola</div>');
    expect(doc).toContain("default-src 'none'");
    expect(doc).toContain('Content-Security-Policy');
    expect(doc).not.toContain('allow-scripts');
    expect(doc).not.toContain('<script');
  });

  test('a drawing larger than the cap is cut, not painted whole', () => {
    const huge = `<p>${'x'.repeat(MAX_PREVIEW_CHARS + 500)}</p>`;
    const doc = previewDoc(huge);
    expect(doc).not.toContain('x'.repeat(MAX_PREVIEW_CHARS + 1));
    const read = questionFromWire({
      session_id: 's1',
      id: 'q6',
      question: '¿?',
      rich: {
        header: 'X',
        question: '¿?',
        options: [
          { label: 'a', preview: { type: 'text', content: 'y'.repeat(MAX_PREVIEW_CHARS + 100) } },
        ],
      },
    });
    expect(read?.question.options[0].preview?.content.length).toBe(MAX_PREVIEW_CHARS);
  });
});
