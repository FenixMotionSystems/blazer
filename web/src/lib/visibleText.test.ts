import { test, expect } from 'bun:test';
import { visibleAnswerText } from './visibleText';

// The stored assistant text keeps the `<tool_call>` envelope on purpose (the
// model re-reads its own call); the screen never shows it. Same rules as
// `blazer_core::visible_answer_text`, which is what the TUI hides them with
// (`crates/blazer-core/src/agent/thinking_parser.rs`).

test('an envelope is not part of the answer', () => {
  const stored =
    'Leo el fichero. <tool_call>{"name": "read_file", "arguments": {"path": "a"}}</tool_call>';
  expect(visibleAnswerText(stored)).toBe('Leo el fichero.');
});

test('every envelope goes, not only the first', () => {
  const stored = [
    'Dos lecturas:',
    '<tool_call>{"name": "read_file", "arguments": {"path": "a"}}</tool_call>',
    'y otra más.',
    '<tool_call>{"name": "read_file", "arguments": {"path": "b"}}</tool_call>',
  ].join('\n');
  expect(visibleAnswerText(stored)).toBe('Dos lecturas:\n\ny otra más.');
});

test('an envelope still streaming is hidden from the first byte', () => {
  // The bubble is painted on every chunk: neither the opening tag nor the JSON
  // behind it may show up while it arrives.
  expect(visibleAnswerText('Lo abro: <tool_call>{"name": "workspace_exec"')).toBe('Lo abro:');
  expect(visibleAnswerText('Lo abro: <tool_c')).toBe('Lo abro:');
  expect(visibleAnswerText('Lo abro: <')).toBe('Lo abro:');
  expect(visibleAnswerText('Lo abro: <tool_call>')).toBe('Lo abro:');
});

test('a closing tag inside the arguments does not end the block early', () => {
  // `sub_agent_resume` carries a literal example inside a JSON string; cutting
  // at the first `</tool_call>` spilled the rest of the call onto the screen.
  const stored =
    '<tool_call>{"name": "sub_agent_resume", "arguments": {"message": "Ejemplo: ' +
    '<tool_call>{\\"name\\": \\"read_file\\"}</tool_call> no pegues ficheros enteros.", ' +
    '"attach": "standalone"}}</tool_call>';
  expect(visibleAnswerText(stored)).toBe('');
});

test('a fenced example of the tag stays: it is documentation, not a call', () => {
  const example =
    'ejemplo:\n```\n<tool_call>{"name":"bash"}</tool_call>\n```\nfin';
  expect(visibleAnswerText(example)).toBe(example);
});

test('an echoed tool result goes: the real one is a tool card', () => {
  const stored =
    'Mira:\n<tool_result>{"ok": true, "stdout": "..."}</tool_result>\nlisto.';
  expect(visibleAnswerText(stored)).toBe('Mira:\n\nlisto.');
});

test('an unterminated echo leaves nothing after it', () => {
  expect(visibleAnswerText('Mira:\n<tool_result>{"ok": tr')).toBe('Mira:');
});

test('the blank lines the model wrote before a call are not left behind', () => {
  const stored =
    'mientras leo el plan.\n\n\n\n<tool_call>{"name": "read_file", "arguments": {"path": "a"}}</tool_call>';
  expect(visibleAnswerText(stored)).toBe('mientras leo el plan.');
});

test('prose without a call is returned as written', () => {
  const text = 'Una respuesta normal, con `código` y **negritas**.\n\nY un párrafo.';
  expect(visibleAnswerText(text)).toBe(text);
});

test('an unterminated call is dropped whole, as the TUI drops it', () => {
  // There is no way to tell "a call still streaming" from "prose that mentions
  // the tag" without state, and the stream is the case that matters: the TUI's
  // parser cuts here too (`thinking_parser.rs`, `InToolCall` at flush).
  const text = 'El modelo escribe un bloque <tool_call> cuando quiere una herramienta.';
  expect(visibleAnswerText(text)).toBe('El modelo escribe un bloque');
});

test('painted on every chunk, the bubble never shows a piece of the call', () => {
  const stored = [
    'Voy a leerlo.',
    '<tool_call>{"name": "read_file", "arguments": {"path": "a"}}</tool_call>',
    'Y ahora ejecuto:',
    '<tool_call>{"name": "workspace_exec", "arguments": {"command": "ls"}}</tool_call>',
  ].join('\n');
  let shown = '';
  for (let at = 0; at <= stored.length; at += 1) {
    shown = visibleAnswerText(stored.slice(0, at));
    expect(shown).not.toContain('<tool_call>');
    expect(shown).not.toContain('<tool_result>');
    expect(shown).not.toContain('"arguments"');
    expect(shown).not.toContain('<tool_c');
  }
  expect(shown).toBe('Voy a leerlo.\n\nY ahora ejecuto:');
});

// 08-12: the answer of a turn that called a tool ended in a line with `{}`
// alone, right above the tool card. Those are the call's arguments, echoed in
// the reply's own content — the card already shows them, so they are not part
// of what the person is being told. Same cases as
// `visible_answer_text_drops_a_trailing_echo_of_the_call_arguments` in
// `thinking_parser.rs`.
test('a trailing echo of the call arguments is not the answer', () => {
  expect(visibleAnswerText('Voy a buscar en la web.\n\n{}')).toBe('Voy a buscar en la web.');
  expect(visibleAnswerText('Voy a buscar en la web.\n\n  {}  \n')).toBe('Voy a buscar en la web.');
  // An object with fields is prose until the block says otherwise.
  expect(visibleAnswerText('Voy a buscar.\n\n{"query": "x"}')).toBe('Voy a buscar.\n\n{"query": "x"}');
  // An answer that IS the object is the answer.
  expect(visibleAnswerText('{}')).toBe('{}');
});
