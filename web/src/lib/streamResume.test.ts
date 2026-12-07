import { describe, test, expect } from 'bun:test';
import {
  appendBackgroundDelta,
  appendBackgroundToolCall,
  applyStreamCatchup,
  closeBackgroundReply,
  discardReplyInFlight,
  forgetCatchup,
  mergeInFlightAssistant,
  rememberCatchup,
  settleBackgroundToolCall,
  takeCatchup,
  type PendingCatchups,
} from './streamResume';
import type { ChatMessage } from '$lib/types';

type Msg = { id: string; role: string; content: string; done?: boolean };

const user = (id: string, content: string): Msg => ({ id, role: 'user', content, done: true });
const assistant = (id: string, content: string, done: boolean): Msg => ({ id, role: 'assistant', content, done });

describe('mergeInFlightAssistant', () => {
  test('returns the server snapshot untouched when the session is not generating', () => {
    const server = [user('u1', 'hola'), assistant('a1', 'respuesta', true)];
    const local = [user('u1', 'hola'), assistant('a2', 'parcial', false)];
    expect(mergeInFlightAssistant(server, local, false)).toEqual(server);
  });

  test('appends the trailing in-flight assistant to a snapshot ending in a user message', () => {
    const partial = assistant('a2', 'la respuesta va por aqu', false);
    const server = [user('u1', 'hola'), user('u2', 'sigue')];
    const local = [partial];
    expect(mergeInFlightAssistant(server, local, true)).toEqual([...server, partial]);
  });

  test('appends only the trailing partial, never earlier local messages', () => {
    const partial = assistant('a9', 'stream en curso', false);
    const server = [user('u1', 'hola')];
    const local = [user('u-local', 'duplicada'), partial];
    expect(mergeInFlightAssistant(server, local, true)).toEqual([...server, partial]);
  });

  test('keeps the snapshot when the local tail is a finished assistant message', () => {
    const server = [user('u1', 'hola')];
    const local = [assistant('a1', 'ya terminada', true)];
    expect(mergeInFlightAssistant(server, local, true)).toEqual(server);
  });

  test('keeps the snapshot when it already ends in an assistant message', () => {
    // While generating, a trailing server-side assistant message means the
    // snapshot is at least as fresh as the local buffer (e.g. a partial persist
    // on cancel) — appending would duplicate the reply.
    const server = [user('u1', 'hola'), assistant('a1', 'persistida', true)];
    const local = [assistant('a2', 'parcial vieja', false)];
    expect(mergeInFlightAssistant(server, local, true)).toEqual(server);
  });

  test('handles an empty local buffer', () => {
    const server = [user('u1', 'hola')];
    expect(mergeInFlightAssistant(server, [], true)).toEqual(server);
  });

  test('handles an empty snapshot with a live partial (session not yet persisted)', () => {
    const partial = assistant('a1', 'primeros tokens', false);
    expect(mergeInFlightAssistant([], [partial], true)).toEqual([partial]);
  });
});

describe('appendBackgroundDelta', () => {
  const fresh = (): ChatMessage => ({ id: 'new', role: 'assistant', content: '', timestamp: 't', done: false });

  test('creates an assistant reply when the buffer is empty', () => {
    const buf: ChatMessage[] = [];
    appendBackgroundDelta(buf, 'chunk', 'hola', fresh);
    expect(buf.length).toBe(1);
    expect(buf[0].content).toBe('hola');
  });

  test('extends the unfinished reply at the tail instead of starting a new bubble', () => {
    const buf: ChatMessage[] = [fresh()];
    appendBackgroundDelta(buf, 'chunk', 'ho', fresh);
    appendBackgroundDelta(buf, 'chunk', 'la', fresh);
    expect(buf.length).toBe(1);
    expect(buf[0].content).toBe('hola');
  });

  test('starts a new bubble after a finished reply, never writing into it', () => {
    const finished: ChatMessage = { ...fresh(), content: 'ya terminada', done: true };
    const buf: ChatMessage[] = [finished];
    appendBackgroundDelta(buf, 'chunk', 'nueva', fresh);
    expect(buf.length).toBe(2);
    expect(buf[0].content).toBe('ya terminada');
    expect(buf[1].content).toBe('nueva');
  });

  test('routes thinking into thinkingContent on the same reply, not into the answer', () => {
    const buf: ChatMessage[] = [];
    appendBackgroundDelta(buf, 'thinking', 'pien', fresh);
    appendBackgroundDelta(buf, 'thinking', 'so', fresh);
    expect(buf.length).toBe(1);
    expect(buf[0].isThinking).toBe(true);
    expect(buf[0].thinkingContent).toBe('pienso');
    expect(buf[0].content).toBe('');
  });

  test('marks thinking done once answer text follows it', () => {
    const buf: ChatMessage[] = [];
    appendBackgroundDelta(buf, 'thinking', 'razono', fresh);
    expect(buf[0].isThinkingDone).toBeUndefined();
    appendBackgroundDelta(buf, 'chunk', 'respuesta', fresh);
    expect(buf[0].isThinkingDone).toBe(true);
    expect(buf[0].content).toBe('respuesta');
  });
});

// 2026-10-31: back on a chat that was mid-tool, only the sentence before the
// call showed ("déjame ver en experimentos…"); the call that was running did
// not appear until it finished, because background tool traffic was dropped
// and the server copy (already ending on that sentence) won the merge.
describe('tool calls made while the chat was in the background', () => {
  const fresh = (): ChatMessage => ({ id: 'new', role: 'assistant', content: '', timestamp: 't', done: false });
  const running = { id: 't1', name: 'workspace_exec', args: '{}', status: 'running' as const };

  test('a call lands on the unfinished reply in the buffer and its result settles it', () => {
    const buf: ChatMessage[] = [];
    appendBackgroundDelta(buf, 'chunk', 'Déjame ver en experimentos…', fresh);
    appendBackgroundToolCall(buf, { ...running }, fresh);
    expect(buf).toHaveLength(1);
    expect(buf[0].toolCalls?.[0].status).toBe('running');
    settleBackgroundToolCall(buf, 't1', 'done', 'ok');
    expect(buf[0].toolCalls?.[0]).toMatchObject({ status: 'done', output: 'ok' });
  });

  test('the running call joins the server copy that already ends on the reply', () => {
    const server = [user('u1', 'mira esto'), assistant('a1', 'Déjame ver en experimentos…', true)];
    const local = [{ ...assistant('a-local', 'Déjame ver en experimentos…', false), toolCalls: [{ ...running }] }];
    const merged = mergeInFlightAssistant(server, local, true);
    expect(merged).toHaveLength(2);
    expect(merged[1].content).toBe('Déjame ver en experimentos…');
    expect((merged[1] as { toolCalls?: unknown[] }).toolCalls).toEqual([running]);
    expect(server[1]).not.toHaveProperty('toolCalls');
  });

  test('a call that already finished is left to the server copy', () => {
    const server = [user('u1', 'mira esto'), assistant('a1', 'Hecho.', true)];
    const local = [{ ...assistant('a-local', 'Hecho.', false), toolCalls: [{ ...running, status: 'done' as const }] }];
    expect(mergeInFlightAssistant(server, local, true)).toEqual(server);
  });
});

// 29-11: a chat that was in the background came back with two generations in
// one bubble — «…lote 4.Bien el resultado…», no space at the join — and both
// reasonings in one box. It showed up after a tool result, because the reply
// carrying the call kept taking the next generation's text.
describe('a generation that follows a tool call', () => {
  const fresh = (): ChatMessage => ({ id: crypto.randomUUID(), role: 'assistant', content: '', timestamp: 't', done: false });
  const tool = (id: string) => ({ id, name: 'workspace_exec', args: '{}', status: 'running' as const });

  test('opens its own bubble instead of growing the one that made the call', () => {
    const buf: ChatMessage[] = [];
    appendBackgroundDelta(buf, 'thinking', 'pienso el cierre', fresh);
    appendBackgroundDelta(buf, 'chunk', 'Cierro el lote 4.', fresh);
    appendBackgroundToolCall(buf, tool('t1'), fresh);
    settleBackgroundToolCall(buf, 't1', 'done', 'a.txt');
    appendBackgroundDelta(buf, 'thinking', 'ya lo tengo', fresh);
    appendBackgroundDelta(buf, 'chunk', 'Bien el resultado es 4.', fresh);

    expect(buf).toHaveLength(2);
    expect(buf[0].content).toBe('Cierro el lote 4.');
    expect(buf[0].thinkingContent).toBe('pienso el cierre');
    expect(buf[1].content).toBe('Bien el resultado es 4.');
    expect(buf[1].thinkingContent).toBe('ya lo tengo');
    for (const message of buf) {
      expect(message.content).not.toContain('lote 4.Bien');
    }
  });

  test('a call the chat made while idle still keeps its own row and the answer after it', () => {
    // The generation started in the background produced only a call: the bubble
    // holds the call, and the text that follows the result belongs to the next
    // generation.
    const buf: ChatMessage[] = [];
    appendBackgroundToolCall(buf, tool('t1'), fresh);
    settleBackgroundToolCall(buf, 't1', 'done', 'ok');
    appendBackgroundDelta(buf, 'chunk', 'Hecho.', fresh);
    expect(buf).toHaveLength(2);
    expect(buf[0].toolCalls?.[0].id).toBe('t1');
    expect(buf[1].content).toBe('Hecho.');
  });
});

describe('closeBackgroundReply', () => {
  const fresh = (): ChatMessage => ({ id: crypto.randomUUID(), role: 'assistant', content: '', timestamp: 't', done: false });

  test('the next generation opens its own bubble, with its own reasoning', () => {
    const buf: ChatMessage[] = [];
    appendBackgroundDelta(buf, 'thinking', 'pienso el cierre', fresh);
    appendBackgroundDelta(buf, 'chunk', 'Cierro el lote 4.', fresh);
    closeBackgroundReply(buf);
    appendBackgroundDelta(buf, 'thinking', 'ya lo tengo', fresh);
    appendBackgroundDelta(buf, 'chunk', 'Bien el resultado es 4.', fresh);

    expect(buf).toHaveLength(2);
    expect(buf[0].content).toBe('Cierro el lote 4.');
    expect(buf[0].thinkingContent).toBe('pienso el cierre');
    expect(buf[1].content).toBe('Bien el resultado es 4.');
    expect(buf[1].thinkingContent).toBe('ya lo tengo');
  });

  test('an empty buffer, or one already closed, is left alone', () => {
    const buf: ChatMessage[] = [];
    closeBackgroundReply(buf);
    expect(buf).toHaveLength(0);
    const done: ChatMessage = { ...fresh(), content: 'ya', done: true };
    closeBackgroundReply([done]);
    expect(buf).toHaveLength(0);
  });
});

// F5 while the answer is being written: the tab comes back to a turn that never
// stopped, and the server hands it the words already written (`stream_catchup`,
// right after the transcript). The transcript has no reply in it — it is saved
// when the turn ends — so without this the bubble started blank and only grew
// from the next chunk on.
describe('applyStreamCatchup', () => {
  const fresh = (): ChatMessage => ({ id: crypto.randomUUID(), role: 'assistant', content: '', timestamp: 't', done: false });

  test('fills the bubble the reload left blank', () => {
    const messages: ChatMessage[] = [{ id: 'u1', role: 'user', content: 'mira el fichero', timestamp: 't' }];
    applyStreamCatchup(messages, { text: 'Hola, est', thinking: 'miro el fichero' }, fresh);
    expect(messages).toHaveLength(2);
    expect(messages[1].role).toBe('assistant');
    expect(messages[1].content).toBe('Hola, est');
    expect(messages[1].thinkingContent).toBe('miro el fichero');
    expect(messages[1].done).toBe(false);
  });

  test('replaces what the bubble holds instead of doubling it', () => {
    // A local partial was merged back on the way in; the server's copy is the
    // whole message, so it wins and the second caption of the same catch-up
    // changes nothing.
    const partial: ChatMessage = { id: 'a1', role: 'assistant', content: 'Hola', timestamp: 't', done: false };
    const messages: ChatMessage[] = [partial];
    applyStreamCatchup(messages, { text: 'Hola, est', thinking: '' }, fresh);
    applyStreamCatchup(messages, { text: 'Hola, est', thinking: '' }, fresh);
    expect(messages).toHaveLength(1);
    expect(messages[0].content).toBe('Hola, est');
  });

  test('a finished reply is never rewritten: the catch-up opens its own bubble', () => {
    const messages: ChatMessage[] = [{ id: 'a1', role: 'assistant', content: 'ya está', timestamp: 't', done: true }];
    applyStreamCatchup(messages, { text: 'otra respuesta', thinking: '' }, fresh);
    expect(messages).toHaveLength(2);
    expect(messages[0].content).toBe('ya está');
    expect(messages[1].content).toBe('otra respuesta');
  });

  test('reasoning alone spins the box, and it closes when the answer starts', () => {
    const messages: ChatMessage[] = [];
    applyStreamCatchup(messages, { text: '', thinking: 'pienso' }, fresh);
    expect(messages[0].isThinking).toBe(true);
    expect(messages[0].isThinkingDone).toBeUndefined();

    applyStreamCatchup(messages, { text: 'Hola', thinking: 'pienso' }, fresh);
    expect(messages[0].isThinkingDone).toBe(true);
    expect(messages[0].content).toBe('Hola');
  });

  test('answers with nothing to say open no bubble', () => {
    const messages: ChatMessage[] = [{ id: 'u1', role: 'user', content: 'hola', timestamp: 't' }];
    applyStreamCatchup(messages, { text: '', thinking: '' }, fresh);
    expect(messages).toHaveLength(1);
  });

  test('the reply it fills is the one the next chunk keeps growing', () => {
    const messages: ChatMessage[] = [];
    const target = applyStreamCatchup(messages, { text: 'Hola', thinking: '' }, fresh);
    expect(messages.at(-1)).toBe(target);
    expect(target?.done).toBe(false);
  });
});

// 06-12, 19:00, chat web. El guard de respuesta degenerada cortó una respuesta y
// volvió a preguntar al modelo. El aviso («…se ha descartado. Intentando de
// nuevo.») cerró la burbuja y el reintento abrió otra: dos respuestas «Blazer»
// a la vez, una de ellas con el texto que el servidor había tirado. El reintento
// SUSTITUYE al intento descartado, así que en pantalla queda una sola respuesta
// en curso.
describe('discardReplyInFlight', () => {
  const fromUser = (id: string, content: string): ChatMessage => ({
    id,
    role: 'user',
    content,
    timestamp: '19:00',
    done: true,
  });
  const notice = (id: string, content: string): ChatMessage => ({
    id,
    role: 'system',
    content,
    timestamp: '19:00',
    done: true,
    kind: 'skill_notice',
  });

  test('empties the discarded reply and leaves it as the answer in progress', () => {
    const discarded: ChatMessage = {
      id: 'a1',
      role: 'assistant',
      content: 'La habitación seguía igual…',
      thinkingContent: 'Let me look at the archive again…',
      isThinking: true,
      timestamp: '19:00',
      done: true,
    };
    const messages: ChatMessage[] = [
      fromUser('u1', 'abre el paquete'),
      discarded,
      notice('n1', 'La respuesta del modelo repitió el mismo bloque 3 veces seguidas…'),
    ];

    const kept = discardReplyInFlight(messages, 'a1');

    expect(kept).toBe(discarded);
    expect(messages.map((message) => message.id)).toEqual(['u1', 'n1', 'a1']);
    expect(messages.at(-1)).toMatchObject({
      id: 'a1',
      content: '',
      thinkingContent: '',
      isThinking: false,
      done: false,
    });
  });

  test('the bubble the discarded reply already was needs no move', () => {
    const messages: ChatMessage[] = [
      fromUser('u1', 'abre el paquete'),
      { id: 'a1', role: 'assistant', content: 'basura repetida', timestamp: '19:00', done: false },
    ];
    discardReplyInFlight(messages, 'a1');
    expect(messages.map((message) => message.id)).toEqual(['u1', 'a1']);
    expect(messages[1].content).toBe('');
    expect(messages[1].done).toBe(false);
  });

  test('an earlier reply is never touched: only the discarded one is emptied', () => {
    const toolBubble: ChatMessage = {
      id: 'a0',
      role: 'assistant',
      content: 'Voy a abrir el paquete.',
      timestamp: '19:00',
      done: true,
      toolCalls: [{ id: 't1', name: 'workspace_exec', args: '{}', status: 'done', startedAt: 0 }],
    };
    const messages: ChatMessage[] = [
      fromUser('u1', 'abre el paquete'),
      toolBubble,
      { id: 'a1', role: 'assistant', content: 'basura', timestamp: '19:00', done: true },
    ];
    discardReplyInFlight(messages, 'a1');
    expect(messages[0].id).toBe('u1');
    expect(toolBubble.content).toBe('Voy a abrir el paquete.');
    expect(toolBubble.done).toBe(true);
    expect(toolBubble.toolCalls).toHaveLength(1);
  });

  test('a reply that is not there changes nothing', () => {
    const messages: ChatMessage[] = [fromUser('u1', 'hola')];
    expect(discardReplyInFlight(messages, 'missing')).toBeUndefined();
    expect(messages).toHaveLength(1);
  });

  // 07-12. Un reintento que descarta la respuesta no siempre viene precedido de
  // un aviso: el del idioma sustituía la respuesta sin avisar de nada. Sin id,
  // la burbuja que se vacía es la que se estaba escribiendo — la última — y la
  // respuesta nueva la sigue escribiendo ella. Antes, sin `_noticeSettledReplyId`,
  // el descarte se saltaba entero: el texto tirado se quedaba en pantalla y el
  // reintento abría una segunda burbuja.
  test('a retry with no notice to settle still leaves one reply on screen', () => {
    const discarded: ChatMessage = {
      id: 'a1',
      role: 'assistant',
      content: 'La habitación seguía igual y el paquete no aparecía…',
      thinkingContent: 'Let me look again…',
      isThinking: true,
      timestamp: '19:00',
      done: false,
    };
    const messages: ChatMessage[] = [fromUser('u1', 'abre el paquete'), discarded];

    const kept = discardReplyInFlight(messages, null);

    expect(kept).toBe(discarded);
    // Una sola respuesta en curso, y es la misma: no hay burbuja nueva.
    expect(messages.filter((message) => message.role === 'assistant')).toHaveLength(1);
    expect(messages.at(-1)).toMatchObject({
      id: 'a1',
      content: '',
      thinkingContent: '',
      isThinking: false,
      done: false,
    });
  });

  test('a retry with no notice never touches the answer before it', () => {
    const toolBubble: ChatMessage = {
      id: 'a0',
      role: 'assistant',
      content: 'Voy a abrir el paquete.',
      timestamp: '19:00',
      done: true,
      toolCalls: [{ id: 't1', name: 'workspace_exec', args: '{}', status: 'done', startedAt: 0 }],
    };
    const messages: ChatMessage[] = [
      fromUser('u1', 'abre el paquete'),
      toolBubble,
      { id: 'a1', role: 'assistant', content: 'basura', timestamp: '19:00', done: false },
    ];

    discardReplyInFlight(messages, null);

    expect(toolBubble.content).toBe('Voy a abrir el paquete.');
    expect(toolBubble.done).toBe(true);
    expect(messages.at(-1)?.id).toBe('a1');
    expect(messages.at(-1)?.content).toBe('');
  });

  test('with no reply at all there is nothing to discard', () => {
    const messages: ChatMessage[] = [fromUser('u1', 'hola')];
    expect(discardReplyInFlight(messages, null)).toBeUndefined();
    expect(messages).toHaveLength(1);
  });
});

// Two machines in one conversation (06-12). The one that opens the chat while
// the answer is being written gets the transcript and then the catch-up; the
// one that opened it a moment earlier is already on screen. A catch-up that
// arrives while the conversation is still being opened must not be dropped.
describe('pending catch-ups', () => {
  test('a catch-up that arrived before its transcript waits for it', () => {
    const pending: PendingCatchups = {};
    rememberCatchup(pending, 's1', { text: 'Hola, est', thinking: '' });
    expect(takeCatchup(pending, 's1')?.text).toBe('Hola, est');
    expect(takeCatchup(pending, 's1')).toBeUndefined();
  });

  test('each conversation keeps its own', () => {
    const pending: PendingCatchups = {};
    rememberCatchup(pending, 's1', { text: 'una', thinking: '' });
    rememberCatchup(pending, 's2', { text: 'otra', thinking: '' });
    expect(takeCatchup(pending, 's2')?.text).toBe('otra');
    expect(takeCatchup(pending, 's1')?.text).toBe('una');
  });

  test('a later catch-up for the same turn replaces the one waiting', () => {
    const pending: PendingCatchups = {};
    rememberCatchup(pending, 's1', { text: 'Hola', thinking: '' });
    rememberCatchup(pending, 's1', { text: 'Hola, est', thinking: '' });
    expect(takeCatchup(pending, 's1')?.text).toBe('Hola, est');
  });

  test('the turn ending leaves nothing to replay over the transcript', () => {
    const pending: PendingCatchups = {};
    rememberCatchup(pending, 's1', { text: 'Hola', thinking: '' });
    forgetCatchup(pending, 's1');
    expect(takeCatchup(pending, 's1')).toBeUndefined();
  });

  test('a frame with no conversation is not remembered', () => {
    const pending: PendingCatchups = {};
    rememberCatchup(pending, undefined, { text: 'Hola', thinking: '' });
    expect(Object.keys(pending)).toHaveLength(0);
  });

  test('the words it holds fill the bubble the snapshot left empty', () => {
    const pending: PendingCatchups = {};
    rememberCatchup(pending, 's1', { text: 'La respuesta va por la mitad.', thinking: '' });
    // The snapshot lands: the turn, with no reply in it.
    const messages: ChatMessage[] = [{ id: 'u1', role: 'user', content: 'sigue', timestamp: 't' }];
    const late = takeCatchup(pending, 's1');
    const fresh = (): ChatMessage => ({ id: 'a1', role: 'assistant', content: '', timestamp: 't', done: false });
    if (late) applyStreamCatchup(messages, late, fresh);
    expect(messages.at(-1)?.content).toBe('La respuesta va por la mitad.');
  });
});
