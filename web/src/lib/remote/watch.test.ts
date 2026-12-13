import { describe, test, expect } from 'bun:test';
import type { ChatMessage } from '$lib/types';
import {
  FROZEN_WATCH_MS,
  REMOTE_MODES,
  emptyRemoteView,
  modeLabelKey,
  reduceRemoteFrame,
  remoteModeFromWire,
  shouldReopenWatch,
  viewFromRow,
  withToolDecision,
  withUserMessage,
  type RemoteContext,
  type RemoteView,
} from './watch';

// A session on the person's computer speaks the browser's own vocabulary
// (crates/blazer-common/src/protocol.rs): a snapshot, then chunk / thinking /
// tool_request / tool_result / ask_user_question / done, plus two remote-only
// frames. The pane is the ordinary chat pane, so what arrives has to become
// ordinary ChatMessages.
const ctx: RemoteContext = {
  labels: {
    orderRejected: 'Ya contestado desde otro sitio',
    modeChangedTo: 'Modo cambiado a:',
    ownerGone: 'El equipo ya no está conectado',
    turnCutProvider: '_[Turno cortado: el proveedor falló.]_',
    turnCutOutputLimit: '_[Turno cortado: se agotó la salida.]_',
  },
  clock: () => '10:04',
  newId: (() => {
    let n = 0;
    return () => `gen-${++n}`;
  })(),
};

const reduce = (view: RemoteView, frame: Record<string, unknown>) => reduceRemoteFrame(view, frame, ctx);
const last = (view: RemoteView): ChatMessage => view.messages[view.messages.length - 1];

const snapshot = {
  type: 'session_loaded',
  session: {
    id: 'tui-1',
    name: 'Arreglar el build',
    origin: 'remote',
    machine: 'workstation',
    connected: true,
    state: 'working',
    workspace: '/home/user/proyectos/blazer',
    mode: 'chat',
    created_at: '2026-11-18T10:00:00+00:00',
    updated_at: '2026-11-18T10:04:00+00:00',
    message_count: 2,
    ephemeral: false,
  },
  messages: [
    { id: 'm1', role: 'user', content: 'arregla el build', thinking: null, tools: [], attachments: [], kind: null, timestamp: '2026-11-18T10:00:00+00:00' },
    {
      id: 'm2', role: 'assistant', content: 'Voy a mirar.', timestamp: '2026-11-18T10:01:00+00:00',
      tools: [{ id: 't0', tool_name: 'read_file', args: { path: 'a.rs' }, status: { success: {} }, result: { output: 'ok' } }],
    },
  ],
};

describe('remote watch: the snapshot', () => {
  test('the first frame says where the session is and what it was saying', () => {
    const view = reduce(emptyRemoteView('tui-1'), snapshot);
    expect(view.loading).toBe(false);
    expect(view.title).toBe('Arreglar el build');
    expect(view.machine).toBe('workstation');
    expect(view.workspace).toBe('/home/user/proyectos/blazer');
    expect(view.connected).toBe(true);
    expect(view.state).toBe('working');
    expect(view.mode).toBe('chat');
    expect(view.messages.map((m) => m.content)).toEqual(['arregla el build', 'Voy a mirar.']);
    // The stored tool keeps its name, its result and its closed status.
    expect(last(view).toolCalls?.[0]).toMatchObject({ id: 't0', name: 'read_file', status: 'done', output: 'ok' });
  });

  test('a second snapshot replaces the conversation instead of piling up', () => {
    const first = reduce(emptyRemoteView('tui-1'), snapshot);
    const again = reduce(first, { ...snapshot, messages: [snapshot.messages[0]] });
    expect(again.messages.map((m) => m.id)).toEqual(['m1']);
  });
});

describe('remote watch: the turn as it arrives', () => {
  test('a chunk opens one bubble and the rest of the text joins it', () => {
    const view = reduce(emptyRemoteView('tui-1'), snapshot);
    const thinking = reduce(view, { type: 'thinking', session_id: 'tui-1', content: 'Pensando…' });
    expect(last(thinking).role).toBe('assistant');
    expect(last(thinking).thinkingContent).toBe('Pensando…');

    const whole = reduce(thinking, { type: 'chunk', session_id: 'tui-1', content: 'Ya está: ' });
    const rest = reduce(whole, { type: 'chunk', session_id: 'tui-1', content: 'compila.' });
    expect(rest.messages).toHaveLength(view.messages.length + 1);
    expect(last(rest).content).toBe('Ya está: compila.');
    expect(last(rest).thinkingContent).toBe('Pensando…');
    expect(last(rest).done).toBe(false);

    const done = reduce(rest, { type: 'done', session_id: 'tui-1' });
    expect(last(done).done).toBe(true);
    // And the next turn starts its own bubble.
    expect(reduce(done, { type: 'chunk', session_id: 'tui-1', content: 'Otra vez.' }).messages).toHaveLength(done.messages.length + 1);
  });

  test('a tool arrives running, asks for permission, and closes with its result', () => {
    const asked = reduce(emptyRemoteView('tui-1'), {
      type: 'tool_request', session_id: 'tui-1', id: 't1', name: 'bash',
      args: { command: 'cargo test' }, requires_approval: true, risk_warning: null,
    });
    expect(last(asked).toolCalls?.[0]).toMatchObject({
      id: 't1', name: 'bash', args: '{"command":"cargo test"}', status: 'running', requires_approval: true,
    });

    const ran = reduce(asked, { type: 'tool_result', session_id: 'tui-1', id: 't1', output: 'ok', success: true, error: null });
    expect(last(ran).toolCalls?.[0]).toMatchObject({ id: 't1', status: 'done', output: 'ok', requires_approval: false });

    const failed = reduce(asked, { type: 'tool_result', session_id: 'tui-1', id: 't1', output: 'boom', success: false, error: 'boom' });
    expect(last(failed).toolCalls?.[0]).toMatchObject({ status: 'error', output: 'boom' });
  });

  test('the answer that comes after a tool starts its own bubble', () => {
    let view = reduce(emptyRemoteView('tui-1'), { type: 'chunk', session_id: 'tui-1', content: 'Miro el test. ' });
    view = reduce(view, { type: 'tool_request', session_id: 'tui-1', id: 't1', name: 'bash', args: {} });
    view = reduce(view, { type: 'tool_result', session_id: 'tui-1', id: 't1', output: 'ok', success: true });
    view = reduce(view, { type: 'chunk', session_id: 'tui-1', content: 'Arreglado.' });

    expect(view.messages.map((m) => m.content)).toEqual(['Miro el test. ', 'Arreglado.']);
    expect(view.messages[0].toolCalls?.[0]).toMatchObject({ id: 't1', status: 'done' });
  });

  test('a question waits for an answer, and the answer takes it away', () => {
    const asking = reduce(emptyRemoteView('tui-1'), {
      type: 'ask_user_question', session_id: 'tui-1', id: 'q1',
      question: '¿Rama nueva o main?', options: ['Rama nueva', 'main'], allow_freeform: true,
    });
    expect(asking.state).toBe('waiting_answer');
    expect(asking.question).toEqual({
      id: 'q1',
      text: '¿Rama nueva o main?',
      header: undefined,
      place: undefined,
      multiple: false,
      options: [{ label: 'Rama nueva' }, { label: 'main' }],
      allowFreeform: true,
    });

    // The owner says it is working again: whoever answered it, it is answered.
    const answered = reduce(asking, { type: 'remote_state_changed', session_id: 'tui-1', state: 'working' });
    expect(answered.question).toBeNull();
  });

  test('the words that follow a question are a new step, not more of the asking', () => {
    let view = reduce(emptyRemoteView('tui-1'), { type: 'chunk', session_id: 'tui-1', content: 'Una duda antes de nada.' });
    view = reduce(view, { type: 'ask_user_question', session_id: 'tui-1', id: 'q1', question: '¿Sigo?', options: [] });
    view = reduce(view, { type: 'chunk', session_id: 'tui-1', content: 'Vale: sigo.' });
    expect(view.messages.map((m) => m.content)).toEqual(['Una duda antes de nada.', 'Vale: sigo.']);
  });
});

describe('remote watch: the two frames only a remote session sends', () => {
  test('the state changes live', () => {
    const view = reduce(emptyRemoteView('tui-1'), { type: 'remote_state_changed', session_id: 'tui-1', state: 'waiting_permission' });
    expect(view.state).toBe('waiting_permission');
    expect(reduce(view, { type: 'remote_state_changed', session_id: 'tui-1', state: 'nonsense' }).state).toBe('idle');
  });

  test('a rejected order is shown and its button goes away', () => {
    const asked = reduce(emptyRemoteView('tui-1'), {
      type: 'tool_request', session_id: 'tui-1', id: 't1', name: 'bash', args: {}, requires_approval: true,
    });
    const rejected = reduce(asked, {
      type: 'remote_order_rejected', session_id: 'tui-1', id: 't1', reason: 'already answered by another watcher',
    });
    expect(rejected.messages.at(-2)?.toolCalls?.[0]).toMatchObject({
      id: 't1', status: 'error', requires_approval: false, output: 'Ya contestado desde otro sitio',
    });
    // A notice says it in words, where the person is reading.
    expect(rejected.messages.at(-1)).toMatchObject({ role: 'system', kind: 'skill_notice', content: 'Ya contestado desde otro sitio' });
  });

  test('a rejected answer takes the question away too', () => {
    const asking = reduce(emptyRemoteView('tui-1'), {
      type: 'ask_user_question', session_id: 'tui-1', id: 'q1', question: '¿Sigo?', options: [],
    });
    const rejected = reduce(asking, {
      type: 'remote_order_rejected', session_id: 'tui-1', id: 'q1', reason: 'already answered by another watcher',
    });
    expect(rejected.question).toBeNull();
  });

  test("an owner that has gone says so instead of looking alive", () => {
    const view = reduce(emptyRemoteView('tui-1'), snapshot);
    const gone = reduce(view, { type: 'error', session_id: 'tui-1', message: "the session's owner is not connected" });
    expect(gone.connected).toBe(false);
    expect(gone.state).toBe('idle');
    expect(last(gone).content).toBe('El equipo ya no está conectado');
  });
});

describe('remote watch: permission modes', () => {
  test('the six modes the TUI offers, in its order', () => {
    expect(REMOTE_MODES).toEqual(['ask', 'edit', 'auto', 'yolo', 'plan', 'chat']);
    expect(REMOTE_MODES.map(modeLabelKey)).toEqual([
      'remoteModeAsk', 'remoteModeEdit', 'remoteModeAuto', 'remoteModeYolo', 'remoteModePlan', 'remoteModeChat',
    ]);
  });

  test('both vocabularies land on the same six names', () => {
    expect(remoteModeFromWire('accept_edits')).toBe('edit');
    expect(remoteModeFromWire('bypass_permissions')).toBe('auto');
    expect(remoteModeFromWire('default')).toBe('chat');
    expect(remoteModeFromWire('plan')).toBe('plan');
    expect(remoteModeFromWire('yolo')).toBe('yolo');
    expect(remoteModeFromWire('swarm')).toBeNull();
    expect(remoteModeFromWire(undefined)).toBeNull();
  });

  test('a mode change announced by the session updates the selector', () => {
    const view = reduce(emptyRemoteView('tui-1'), { type: 'permission_mode_changed', session_id: 'tui-1', mode: 'accept_edits', previous: 'default' });
    expect(view.mode).toBe('edit');
    expect(last(view)).toMatchObject({ role: 'system', kind: 'skill_notice', content: 'Modo cambiado a: edit' });
  });
});

describe('remote watch: what the person types', () => {
  test('their own message shows at once, and the reply lands under it', () => {
    const view = withUserMessage(emptyRemoteView('tui-1'), '¿por qué falla?', ctx);
    expect(last(view)).toMatchObject({ role: 'user', content: '¿por qué falla?', done: true });
    const reply = reduce(view, { type: 'chunk', session_id: 'tui-1', content: 'Por la caché.' });
    expect(reply.messages).toHaveLength(2);
    expect(last(reply).role).toBe('assistant');
  });

  test('approving takes the buttons away; rejecting says so until the real result lands', () => {
    const asked = reduce(emptyRemoteView('tui-1'), {
      type: 'tool_request', session_id: 'tui-1', id: 't1', name: 'bash', args: {}, requires_approval: true,
    });
    const approved = withToolDecision(asked, 't1', 'approve', '');
    expect(last(approved).toolCalls?.[0]).toMatchObject({ status: 'running', requires_approval: false });

    const rejected = withToolDecision(asked, 't1', 'reject', 'Rechazada');
    expect(last(rejected).toolCalls?.[0]).toMatchObject({ status: 'error', requires_approval: false, output: 'Rechazada' });

    // An id that is not there is not an error, just nothing to change.
    expect(withToolDecision(rejected, 'nope', 'approve', '')).toBe(rejected);
  });
});

describe('remote watch: before the first frame', () => {
  test('the pane already says which computer and what it was doing', () => {
    const view = viewFromRow({
      id: 'tui-9', title: 'Cambiar el logo', machine: 'workstation', state: 'waiting_permission',
      connected: true, workspace: '/home/user/proyectos/blazer', lastAt: '2026-11-18T10:00:00+00:00',
    });
    expect(view).toMatchObject({
      id: 'tui-9', title: 'Cambiar el logo', machine: 'workstation', workspace: '/home/user/proyectos/blazer',
      state: 'waiting_permission', connected: true, loading: true, messages: [],
    });
    // Nothing is said about the model before the owner says it.
    expect(view.model).toBe('');

    // An owner that is gone says so from the first moment, not after a timeout.
    expect(viewFromRow({
      id: 'tui-9', title: 'x', machine: 'workstation', state: 'idle', connected: false, workspace: '', lastAt: '',
    }).connected).toBe(false);
  });
});

describe('remote watch: the model in the header', () => {
  test('the first frame names the model the session is on', () => {
    const withModel = {
      ...snapshot,
      session: { ...snapshot.session, model: 'muse-ember-1.1:free' },
    };
    expect(reduce(emptyRemoteView('tui-1'), withModel).model).toBe('muse-ember-1.1:free');

    // An owner that says nothing about it leaves the header without a model,
    // never with a blank one to draw.
    expect(reduce(emptyRemoteView('tui-2'), snapshot).model).toBe('');

    // A later photo that does not mention it keeps what was said: the header
    // does not flicker on every snapshot.
    expect(reduce(reduce(emptyRemoteView('tui-1'), withModel), snapshot).model).toBe('muse-ember-1.1:free');
  });
});

describe('remote watch: a question that was already waiting', () => {
  test('the photo and then the card, exactly as the live step sends it', () => {
    // What the owner sends when somebody opens the page mid-question: the
    // conversation, then the question it is waiting on, with the id an answer
    // is matched against.
    let view = reduce(emptyRemoteView('tui-1'), {
      ...snapshot,
      session: { ...snapshot.session, state: 'waiting_answer' },
    });
    view = reduce(view, {
      type: 'ask_user_question', session_id: 'tui-1', id: 'q-pending',
      question: '¿Sigo con el refactor?', options: ['Sí', 'No'], allow_freeform: true,
    });

    expect(view.loading).toBe(false);
    expect(view.state).toBe('waiting_answer');
    expect(view.question).toEqual({
      id: 'q-pending',
      text: '¿Sigo con el refactor?',
      header: undefined,
      place: undefined,
      multiple: false,
      options: [{ label: 'Sí' }, { label: 'No' }],
      allowFreeform: true,
    });
    // The conversation above it is the photo's, untouched by the card.
    expect(view.messages.map((m) => m.content)).toEqual(['arregla el build', 'Voy a mirar.']);
  });
});

describe('remote watch: coming back from the background', () => {
  test('a socket that is not open is opened again', () => {
    // CONNECTING / CLOSING / CLOSED: none of them is a subscription.
    expect(shouldReopenWatch(0, 0)).toBe(true);
    expect(shouldReopenWatch(2, 0)).toBe(true);
    expect(shouldReopenWatch(3, 0)).toBe(true);
  });

  test('an open socket is kept, unless the page was frozen for long', () => {
    expect(shouldReopenWatch(1, 0)).toBe(false);
    expect(shouldReopenWatch(1, FROZEN_WATCH_MS - 1)).toBe(false);
    // A phone that slept for longer may come back on another network, with a
    // socket that is open on paper and dead in fact.
    expect(shouldReopenWatch(1, FROZEN_WATCH_MS)).toBe(true);
  });
});
