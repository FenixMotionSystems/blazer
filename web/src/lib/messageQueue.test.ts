import { describe, expect, test } from 'bun:test';
import { enqueue, takeDelivered, takeById, takeAll, mergeForResend, goesToTheServerWhileWorking, canSendNow, heldByEdit, type QueuedMessage } from './messageQueue';

function item(id: string, content: string, extra: Partial<QueuedMessage> = {}): QueuedMessage {
  return { id, content, attachments: [], delivery: 'queue', timestamp: '2026-10-22T17:35:00Z', ...extra };
}

describe('message queue', () => {
  test('deliveries leave the queue in the order the messages were sent', () => {
    const queues: Record<string, QueuedMessage[]> = {};
    enqueue(queues, 's1', item('a', 'primero'));
    enqueue(queues, 's1', item('b', 'segundo'));
    expect(takeDelivered(queues, 's1')?.id).toBe('a');
    expect(takeDelivered(queues, 's1')?.id).toBe('b');
    expect(takeDelivered(queues, 's1')).toBeUndefined();
  });

  test('each chat has its own queue', () => {
    const queues: Record<string, QueuedMessage[]> = {};
    enqueue(queues, 's1', item('a', 'chat uno'));
    enqueue(queues, 's2', item('b', 'chat dos'));
    expect(takeDelivered(queues, 's2')?.content).toBe('chat dos');
    expect(queues.s1.map((m) => m.id)).toEqual(['a']);
  });

  test('a delivery that names its message takes that one, even out of order', () => {
    const queues: Record<string, QueuedMessage[]> = {};
    enqueue(queues, 's1', item('a', 'en edición'));
    enqueue(queues, 's1', item('b', 'listo'));
    expect(takeById(queues, 's1', 'b')?.content).toBe('listo');
    expect(queues.s1.map((m) => m.id)).toEqual(['a']);
    expect(takeById(queues, 's1', 'zzz')).toBeUndefined();
  });

  test('takeAll empties the chat queue and returns what was waiting', () => {
    const queues: Record<string, QueuedMessage[]> = {};
    enqueue(queues, 's1', item('a', 'uno'));
    enqueue(queues, 's1', item('b', 'dos'));
    expect(takeAll(queues, 's1').map((m) => m.id)).toEqual(['a', 'b']);
    expect(queues.s1 ?? []).toEqual([]);
  });

  test('messages that never reached the model go out again as one, attachments included', () => {
    const img = { id: 'f1', name: 'image.png', type: 'img', size: 10 } as any;
    const merged = mergeForResend([
      item('a', 'céntrate en la de 8 canales'),
      item('b', 'y mira esto', { attachments: [img] }),
    ]);
    expect(merged.content).toBe('céntrate en la de 8 canales\n\ny mira esto');
    expect(merged.attachments).toEqual([img]);
  });
});

// Lote 192: los tres tipos. Enter deja el mensaje a la cola del final del
// turno — y eso ocurre en esta pestaña, como la cola de la TUI: no se inyecta
// nada en la generación que corre. Los otros dos sí son inyecciones, y el
// agente que trabaja tiene que verlas.
describe('what goes to the server while the agent works', () => {
  test('the queue for the end of the turn stays in this tab', () => {
    expect(goesToTheServerWhileWorking('queue')).toBe(false);
  });

  test('«ya» and the redirect go to the running agent', () => {
    expect(goesToTheServerWhileWorking('now')).toBe(true);
    expect(goesToTheServerWhileWorking('steer')).toBe(true);
  });
});

// Encargo 267: la fila rediseñada ofrece «enviar ahora» solo cuando queda algo
// que enviar, y una edición en curso retiene la cola entera.
describe('when «send now» has something left to send', () => {
  test('while the agent works, only the end-of-turn queue can be hurried', () => {
    expect(canSendNow(item('a', 'luego', { delivery: 'queue' }), true)).toBe(true);
    expect(canSendNow(item('b', 'ya', { delivery: 'now' }), true)).toBe(false);
    expect(canSendNow(item('c', 'rumbo', { delivery: 'steer' }), true)).toBe(false);
  });

  test('with nothing running, a pinned message never left this tab and can go out', () => {
    expect(canSendNow(item('a', 'luego', { delivery: 'queue' }), false)).toBe(true);
    expect(canSendNow(item('b', 'ya', { delivery: 'now' }), false)).toBe(true);
  });
});

describe('an edit in progress holds the queue back', () => {
  test('any message being edited keeps the rest from going out', () => {
    expect(heldByEdit([item('a', 'uno'), item('b', 'dos', { editing: true })])).toBe(true);
  });

  test('a queue with no edit in progress is free to go', () => {
    expect(heldByEdit([item('a', 'uno'), item('b', 'dos')])).toBe(false);
    expect(heldByEdit([])).toBe(false);
  });
});
