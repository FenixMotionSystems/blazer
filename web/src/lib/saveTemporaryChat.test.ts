import { describe, test, expect } from 'bun:test';
import { askToSaveTemporaryChat } from './saveTemporaryChat';

function harness() {
  const saved: string[] = [];
  const asked: { message: string; label?: string; onConfirm: () => void }[] = [];
  const run = (id: string | null) =>
    askToSaveTemporaryChat({
      id,
      message: '¿Guardar esta conversación?',
      confirmLabel: 'Guardar',
      ask: (message, onConfirm, label) => asked.push({ message, label, onConfirm }),
      save: (chatId) => saved.push(chatId),
    });
  return { saved, asked, run };
}

describe('askToSaveTemporaryChat', () => {
  test('asks first and saves nothing until the user confirms', () => {
    const { saved, asked, run } = harness();
    run('chat-1');
    expect(asked).toHaveLength(1);
    expect(asked[0].message).toBe('¿Guardar esta conversación?');
    expect(asked[0].label).toBe('Guardar');
    expect(saved).toEqual([]);
  });

  test('saves that chat once, only after the confirmation', () => {
    const { saved, asked, run } = harness();
    run('chat-1');
    asked[0].onConfirm();
    expect(saved).toEqual(['chat-1']);
  });

  test('dismissing the dialog leaves the chat temporary', () => {
    const { saved, asked, run } = harness();
    run('chat-1');
    // Cancel never calls onConfirm.
    expect(asked).toHaveLength(1);
    expect(saved).toEqual([]);
  });

  test('with no open chat there is nothing to save and nothing to ask', () => {
    const { saved, asked, run } = harness();
    run(null);
    expect(asked).toEqual([]);
    expect(saved).toEqual([]);
  });
});
